//! A dedicated session owns the table descriptor, row originals, and the exact reviewed batch.
mod apply;
mod builder;
mod draft;
mod progress;
mod proposal;
pub use proposal::SelectedCell;
#[cfg(all(test, feature = "fixtures"))]
mod tests;
mod verify;

use crate::{Activity, ObservedTerminal, editor::EditorGuard};
use datastratum_activity::{Action, Actor, SessionLease};
use datastratum_core::{
    OperationContext, OperationState, TableApplyReceipt, TableApplyState, TableChangeReview,
    TableColumnInfo, TableDataInfo, TableDataPage, TableDataRow, TableDraft, TableForeignKeyInfo,
    TableQuery, TableReviewParameter, TableReviewStatement,
};
use datastratum_postgres::{
    Session, TransactionStatus,
    table::{
        BuilderCatalog, ForeignTarget, PageCursor, Table, TableError, TableRow,
        changes::{self, PreparedChanges},
    },
};
use draft::Entry;
use progress::{Active, Progress};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use thiserror::Error;
use tokio::sync::{Mutex as AsyncMutex, MutexGuard};
use uuid::Uuid;

/// How long a close waits for the server's answer to a page read it cancels: the same
/// bound as a SQL tab statement at close.
const CLOSE_READ_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Error)]
pub enum TableDataError {
    #[error("This table session is closed. Open a fresh Data tab.")]
    Closed,
    #[error("Another table operation is active.")]
    Busy,
    #[error("This page, row, draft or review has changed. Refresh it before continuing.")]
    Stale,
    #[error("The query builder catalog has expired. Reload its fields and relationships.")]
    BuilderExpired,
    #[error("This field or change is unavailable for the current table.")]
    Invalid,
    #[error("The staged changes exceed the table editor's limits.")]
    Limit,
    #[error("This row has no editable identity.")]
    ReadOnly,
    #[error("This read stopped. Open a fresh Data tab to continue.")]
    Interrupted,
    #[error("The saved target revision changed or could not be verified. Reopen the connection.")]
    Target,
    #[error("The table activity journal is unavailable.")]
    Audit,
    #[error("The database session did not acknowledge disconnect.")]
    Disconnect,
    #[error(transparent)]
    Driver(#[from] TableError),
    #[error(transparent)]
    Change(#[from] changes::MutationError),
    #[error("The native table worker stopped. Check the operation receipt before retrying.")]
    Worker,
}

pub struct TableOwner {
    pub connection: Uuid,
    pub revision: u32,
    pub activity: Activity,
    pub actor: Actor,
    pub guard: Option<EditorGuard>,
}

impl TableOwner {
    async fn check(&self) -> Result<(), TableDataError> {
        if let Some(guard) = &self.guard {
            guard().await.map_err(|_| TableDataError::Target)?;
        }
        Ok(())
    }
}

pub struct TableTab {
    owner: TableOwner,
    table: Table,
    lease: Arc<SessionLease>,
    progress: Arc<Mutex<Progress>>,
    inner: AsyncMutex<Inner>,
}

struct Inner {
    native: Option<Session>,
    rows: HashMap<Uuid, Arc<TableRow>>,
    cursors: VecDeque<(Uuid, PageCursor)>,
    builder_catalogs: VecDeque<(Uuid, Arc<BuilderCatalog>)>,
    version: u32,
    entries: Vec<Entry>,
    review: Option<Review>,
    conflict: Option<(Uuid, Uuid, Arc<TableRow>)>,
    pending: Option<ObservedTerminal>,
    ended: bool,
    disconnect_failed: bool,
    uncertain_write: bool,
}
impl Inner {
    /// Stop using a session that cannot be reused. A request that ended this way on its
    /// own reported that to its caller, and the session is dropped. During the tab's close
    /// it is kept for that close, which confirms the end only from the server's answer on
    /// it: `ROLLBACK` for an open transaction, never `COMMIT`, and none for a session
    /// whose statement was abandoned.
    fn retire_native(&mut self, closing: bool) {
        if !closing {
            self.native = None;
        }
    }
}
struct Review {
    id: Uuid,
    view: TableChangeReview,
    prepared: PreparedChanges,
}

impl TableTab {
    pub async fn open(
        mut native: Session,
        owner: TableOwner,
        schema: &str,
        name: &str,
    ) -> Result<Arc<Self>, TableDataError> {
        owner.check().await?;
        let table = Table::describe(&mut native, schema, name).await?;
        owner.check().await?;
        let lease = owner
            .activity
            .record(|log| log.register_session())
            .await
            .map_err(|_| TableDataError::Audit)?;
        Ok(Arc::new(Self {
            table,
            owner,
            lease: Arc::new(lease),
            progress: Arc::default(),
            inner: AsyncMutex::new(Inner {
                native: Some(native),
                rows: HashMap::new(),
                cursors: VecDeque::new(),
                builder_catalogs: VecDeque::new(),
                version: 0,
                entries: vec![],
                review: None,
                conflict: None,
                pending: None,
                ended: false,
                disconnect_failed: false,
                uncertain_write: false,
            }),
        }))
    }

    pub fn id(&self) -> Uuid {
        self.lease.id()
    }

    /// An export captures only native catalog metadata. Staged edits, cached
    /// rows, cursors and the interactive PostgreSQL session stay with the tab.
    pub async fn export_source(&self) -> Result<Table, TableDataError> {
        self.owner.check().await?;
        if !self.available().await {
            return Err(TableDataError::Closed);
        }
        Ok(self.table.clone())
    }

    pub fn export_connection(&self) -> (Uuid, u32) {
        (self.owner.connection, self.owner.revision)
    }

    pub fn info(&self) -> TableDataInfo {
        let t = &self.table;
        let mutable = t.mutable_relation();
        let columns: Vec<_> = t
            .visible_columns()
            .map(|c| {
                let writable =
                    mutable && !c.generated && !c.identity_always && changes::editable_type(c);
                TableColumnInfo {
                    number: c.attnum,
                    name: c.name.clone(),
                    native_type: c.native_type.clone(),
                    comparable: c.comparable(),
                    nullable: c.nullable,
                    has_default: c.has_default,
                    generated: c.generated,
                    identity: c.identity,
                    insertable: writable && c.insertable,
                    updatable: writable && c.updatable,
                }
            })
            .collect();
        let can_insert = mutable
            && (columns.iter().any(|c| c.insertable)
                || t.privileges.insert
                    && t.columns
                        .iter()
                        .all(|c| c.nullable || c.has_default || c.generated || c.identity));
        let can_update = columns.iter().any(|c| c.updatable);
        let can_delete = mutable && t.privileges.delete;
        let read_only_reason = if can_insert || can_update || can_delete {
            None
        } else if t.read_only_connection {
            Some("PostgreSQL reports a read-only connection.".into())
        } else if matches!(t.kind.as_str(), "view" | "materialized_view") {
            Some("This view is read-only in Table Data.".into())
        } else if t.key.is_none() {
            Some("This relation has no supported, selectable, unambiguous key.".into())
        } else if !mutable {
            Some("This relation does not support safe row editing with this role.".into())
        } else {
            Some("This role has no supported row editing privileges.".into())
        };
        TableDataInfo {
            tab_id: self.id().to_string(),
            connection_id: self.owner.connection.to_string(),
            connection_revision: self.owner.revision,
            schema: t.schema.clone(),
            name: t.name.clone(),
            kind: t.kind.clone(),
            role: t.role.clone(),
            columns,
            key_columns: t.key.as_ref().map_or_else(Vec::new, |k| k.columns.clone()),
            foreign_keys: t
                .foreign_keys
                .iter()
                .map(|f| TableForeignKeyInfo {
                    id: f.oid,
                    name: f.name.clone(),
                    columns: f.columns.iter().map(|c| c.source).collect(),
                    target_schema: f.target_schema.clone(),
                    target_table: f.target_name.clone(),
                })
                .collect(),
            can_insert,
            can_update,
            can_delete,
            read_only_reason,
        }
    }

    async fn audit_start(&self, id: Uuid, action: Action) -> Result<(), TableDataError> {
        let context = OperationContext {
            operation_id: id.to_string(),
            connection_id: self.owner.connection.to_string(),
            connection_revision: self.owner.revision,
            session_id: self.id().to_string(),
        };
        let lease = self.lease.clone();
        let actor = self.owner.actor;
        self.owner
            .activity
            .record(move |log| log.begin_running(&lease, &context, actor, action))
            .await
            .map(|_| ())
            .map_err(|_| TableDataError::Audit)
    }

    async fn flush(&self, inner: &mut Inner) -> Result<(), TableDataError> {
        if let Some(observed) = inner.pending {
            self.owner
                .activity
                .record(move |log| observed.persist(log))
                .await
                .map_err(|_| TableDataError::Audit)?;
            inner.pending = None;
            self.progress
                .lock()
                .expect("table progress")
                .mark_recorded(observed.id);
        }
        Ok(())
    }

    async fn editable(&self, version: u32) -> Result<MutexGuard<'_, Inner>, TableDataError> {
        let inner = self.draft_at(version).await?;
        if inner
            .native
            .as_ref()
            .is_none_or(|s| s.transaction_status() != TransactionStatus::Idle)
        {
            return Err(TableDataError::Closed);
        }
        Ok(inner)
    }

    async fn draft_at(&self, version: u32) -> Result<MutexGuard<'_, Inner>, TableDataError> {
        self.progress.lock().expect("table progress").idle()?;
        self.owner.check().await?;
        let mut inner = self.inner.lock().await;
        self.progress.lock().expect("table progress").idle()?;
        if inner.uncertain_write {
            return Err(TableDataError::Closed);
        }
        if inner.version != version {
            return Err(TableDataError::Stale);
        }
        self.flush(&mut inner).await?;
        Ok(inner)
    }

    pub async fn page(
        self: &Arc<Self>,
        request: Uuid,
        query: TableQuery,
        after: Option<Uuid>,
    ) -> Result<TableDataPage, TableDataError> {
        let active = Active::begin(&self.progress, request)?;
        let me = self.clone();
        tokio::spawn(async move { me.read_page(active, query, after).await })
            .await
            .map_err(|_| TableDataError::Worker)?
    }

    async fn read_page(
        &self,
        mut active: Active,
        query: TableQuery,
        after: Option<Uuid>,
    ) -> Result<TableDataPage, TableDataError> {
        let mut inner = self.inner.lock().await;
        self.owner.check().await?;
        self.flush(&mut inner).await?;
        let Inner {
            native, cursors, ..
        } = &mut *inner;
        let native = native.as_mut().ok_or(TableDataError::Closed)?;
        let cursor = after
            .map(|id| {
                cursors
                    .iter()
                    .find(|c| c.0 == id)
                    .map(|c| &c.1)
                    .ok_or(TableDataError::Stale)
            })
            .transpose()?;
        self.audit_start(active.id, Action::TableBrowse).await?;
        let cancel = native.backend_cancel();
        let result = {
            let read = tokio::time::timeout(
                Duration::from_secs(60),
                self.table.page(native, &query, cursor),
            );
            tokio::pin!(read);
            let page = tokio::select! { biased;
                _ = active.stop.wait_for(|v| *v) => None,
                page = &mut read => Some(page),
            };
            let page = match (page, cancel) {
                (Some(page), _) => Some(page),
                // A close stops the read on the server and waits, within the close's bound,
                // for its answer, which ends the read transaction with ROLLBACK and leaves the
                // session idle for the close to confirm. A plain Stop drops the read at once.
                (None, Some(cancel)) if self.closing() => {
                    tokio::time::timeout(CLOSE_READ_WAIT, async {
                        cancel.request().await.ok()?;
                        Some((&mut read).await)
                    })
                    .await
                    .ok()
                    .flatten()
                }
                (None, _) => None,
            };
            match page {
                Some(Ok(Ok(page))) => Ok(page),
                Some(Ok(Err(error))) if !self.closing() => Err(TableDataError::from(error)),
                _ => Err(TableDataError::Interrupted),
            }
        };
        let state = match &result {
            Ok(_) => OperationState::Completed,
            Err(TableDataError::Interrupted) => OperationState::Cancelled,
            Err(_) => OperationState::Failed,
        };
        // Dropping an interrupted read retires its native transaction. Never reuse that session.
        if matches!(result, Err(TableDataError::Interrupted))
            || native.transaction_status() != TransactionStatus::Idle
        {
            inner.retire_native(self.closing());
            inner.review = None;
            inner.cursors.clear();
            inner.rows.clear();
        }
        inner.pending = Some(ObservedTerminal {
            id: active.id,
            state,
            affected: None,
        });
        self.flush(&mut inner).await?;
        self.owner.check().await?;
        let page = result?;
        inner.rows.clear();
        let mut rows = Vec::with_capacity(page.rows.len());
        for row in page.rows {
            let id = row
                .identity
                .as_ref()
                .and_then(|identity| {
                    inner
                        .entries
                        .iter()
                        .find(|e| {
                            e.original
                                .as_ref()
                                .and_then(|r| r.identity.as_ref())
                                .is_some_and(|i| {
                                    i.key == identity.key
                                        && i.table_oid == identity.table_oid
                                        && i.xmin == identity.xmin
                                })
                        })
                        .map(|e| e.id)
                })
                .unwrap_or_else(Uuid::new_v4);
            rows.push(TableDataRow {
                row_id: id.to_string(),
                values: row.values.clone(),
                has_edit_identity: row.identity.is_some(),
            });
            inner.rows.insert(id, Arc::new(row));
        }
        let next_cursor = page.next.map(|cursor| {
            if let Some((id, _)) = inner.cursors.iter().find(|(_, known)| *known == cursor) {
                return id.to_string();
            }
            let id = Uuid::new_v4();
            // The renderer retains 32 previous pages plus its current and next cursor.
            if inner.cursors.len() >= 34 {
                inner.cursors.pop_front();
            }
            inner.cursors.push_back((id, cursor));
            id.to_string()
        });
        Ok(TableDataPage {
            rows,
            has_more: page.has_more,
            next_cursor,
        })
    }

    pub async fn foreign_target(
        &self,
        row: Uuid,
        fk: u32,
    ) -> Result<Option<ForeignTarget>, TableDataError> {
        self.owner.check().await?;
        let _active = Active::begin(&self.progress, Uuid::new_v4())?;
        let mut inner = self.inner.lock().await;
        let row = inner.rows.get(&row).cloned().ok_or(TableDataError::Stale)?;
        let native = inner.native.as_mut().ok_or(TableDataError::Closed)?;
        tokio::time::timeout(Duration::from_secs(30), self.table.verify_current(native))
            .await
            .map_err(|_| TableDataError::Interrupted)??;
        self.owner.check().await?;
        Ok(self.table.foreign_target(&row, fk)?)
    }

    pub fn related_query(
        &self,
        target: &ForeignTarget,
        limit: u16,
    ) -> Result<TableQuery, TableDataError> {
        Ok(target.query(&self.table, limit)?)
    }

    pub fn receipt(&self, review: Uuid) -> Option<TableApplyReceipt> {
        self.progress
            .lock()
            .expect("table progress")
            .receipt(review)
    }
    pub fn closing(&self) -> bool {
        self.progress.lock().expect("table progress").closed
    }
    pub async fn available(&self) -> bool {
        let inner = self.inner.lock().await;
        !self.closing()
            && inner
                .native
                .as_ref()
                .is_some_and(|s| s.transaction_status() == TransactionStatus::Idle)
    }
    pub async fn audit(&self, review: Uuid) -> Result<TableApplyReceipt, TableDataError> {
        if self.receipt(review).is_none() {
            return Err(TableDataError::Stale);
        }
        let mut inner = self.inner.lock().await;
        self.flush(&mut inner).await?;
        self.receipt(review).ok_or(TableDataError::Stale)
    }
    pub fn cancel(&self, request: Uuid) -> Result<(), TableDataError> {
        self.progress.lock().expect("table progress").stop(request)
    }
    pub fn request_close(&self) {
        self.progress.lock().expect("table progress").close();
    }
    pub async fn close(&self) -> Result<(), TableDataError> {
        let active = self.progress.lock().expect("table progress").close();
        if let Some(mut active) = active {
            let _ = active.wait_for(|v| *v).await;
        }
        let mut inner = self.inner.lock().await;
        if let Some(native) = inner.native.take() {
            inner.disconnect_failed = native.close().await.is_err();
        }
        inner.builder_catalogs.clear();
        self.flush(&mut inner).await?;
        if !inner.ended {
            let lease = self.lease.clone();
            self.owner
                .activity
                .record(move |j| j.end_session(&lease))
                .await
                .map_err(|_| TableDataError::Audit)?;
            inner.ended = true;
        }
        if inner.disconnect_failed {
            return Err(TableDataError::Disconnect);
        }
        Ok(())
    }
}
