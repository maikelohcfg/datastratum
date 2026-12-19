//! A dedicated session owns the table descriptor, row originals, and the exact reviewed batch.
mod apply;
mod builder;
mod draft;
mod progress;
mod proposal;
pub use proposal::SelectedCell;
#[cfg(all(test, feature = "fixtures"))]
mod big;
#[cfg(all(test, feature = "fixtures"))]
mod tests;
mod verify;

use crate::{Activity, ObservedTerminal, editor::EditorGuard};
use datastratum_activity::{Action, Actor, SessionLease};
use datastratum_core::{
    OperationContext, OperationState, TableApplyReceipt, TableApplyState, TableChangeReview,
    TableColumnInfo, TableDataInfo, TableDataPage, TableDataRow, TableDraft, TableForeignKeyInfo,
    TablePaging, TableQuery, TableReviewParameter, TableReviewStatement,
};
use datastratum_postgres::{
    Session, TransactionStatus,
    table::{
        BuilderCatalog, ForeignTarget, PageCursor, PageRequest, Paging, Table, TableError,
        TableRow,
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

#[derive(Debug, Error)]
pub enum TableDataError {
    #[error("This table session is closed. Open a fresh Data tab.")]
    Closed,
    #[error("Another table operation is active.")]
    Busy,
    #[error("This page, row, draft or review has changed. Refresh it before continuing.")]
    Stale,
    #[error("That page is outside the current table rows. Refresh to check its current size.")]
    PageUnavailable,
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
    #[error("The read was cancelled on the server. The rows shown are unchanged.")]
    Cancelled,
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

/// Which page to read, relative to the pages this tab returned.
pub enum PageMove {
    First,
    /// The page after the one whose `next_cursor` this is.
    Next(Uuid),
    /// The page before the one whose `previous_cursor` this is, read backwards.
    Previous(Uuid),
    /// The last rows, read backwards without a count.
    Last,
    /// Skip rows of a keyed table, up to the direct navigation limit.
    Seek(usize),
    /// Go to a value of the first key column. PostgreSQL parses the text.
    Key(String),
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
    /// Sessions this tab stopped using, kept for its close.
    retired: Vec<Session>,
}
impl Inner {
    /// Stop using a session that cannot be reused. During the tab's close the session is
    /// kept for that close, which waits for its settle (see `Session::settle`: the rest of
    /// the reply is read, an open transaction is rolled back, never committed, and the
    /// session ends) and reports how it ended. Otherwise the request that ended this way
    /// has reported that to its caller, and the session is dropped without a settle: a
    /// Data tab read was cancelled, the drop disconnects the session, and the server rolls
    /// back at the disconnect. The tab's close does not report it again.
    fn retire_native(&mut self, closing: bool) {
        if let Some(mut native) = self.native.take() {
            if closing {
                self.retired.push(native);
            } else {
                native.retire();
            }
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
                retired: Vec::new(),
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
                    enum_options: c.is_enum.then(|| c.enum_options.clone()),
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
            Some("A selectable primary or unique key could not be verified. Row changes are disabled.".into())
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
        let remaining = query.limit;
        let movement = after.map_or(PageMove::First, PageMove::Next);
        self.browse(request, query, movement, remaining).await
    }

    pub async fn page_window(
        self: &Arc<Self>,
        request: Uuid,
        query: TableQuery,
        after: Option<Uuid>,
        seek: Option<usize>,
        remaining: u16,
    ) -> Result<TableDataPage, TableDataError> {
        let movement = match (after, seek) {
            (Some(_), Some(_)) => return Err(TableDataError::Invalid),
            (Some(cursor), None) => PageMove::Next(cursor),
            (None, Some(offset)) => PageMove::Seek(offset),
            (None, None) => PageMove::First,
        };
        self.browse(request, query, movement, remaining).await
    }

    /// Read a page. The read has no deadline: `cancel` with the same request stops it on
    /// the server and keeps the session when PostgreSQL confirms.
    pub async fn browse(
        self: &Arc<Self>,
        request: Uuid,
        query: TableQuery,
        movement: PageMove,
        remaining: u16,
    ) -> Result<TableDataPage, TableDataError> {
        let active = Active::begin(&self.progress, request)?;
        let me = self.clone();
        tokio::spawn(async move { me.read_page(active, query, movement, remaining).await })
            .await
            .map_err(|_| TableDataError::Worker)?
    }

    async fn read_page(
        &self,
        mut active: Active,
        query: TableQuery,
        movement: PageMove,
        remaining: u16,
    ) -> Result<TableDataPage, TableDataError> {
        let mut inner = self.inner.lock().await;
        self.owner.check().await?;
        self.flush(&mut inner).await?;
        let Inner {
            native, cursors, ..
        } = &mut *inner;
        let native = native.as_mut().ok_or(TableDataError::Closed)?;
        let cursor = |id: &Uuid| {
            cursors
                .iter()
                .find(|c| c.0 == *id)
                .map(|c| &c.1)
                .ok_or(TableDataError::Stale)
        };
        let request = match &movement {
            PageMove::First => PageRequest::First,
            PageMove::Next(id) => PageRequest::After(cursor(id)?),
            PageMove::Previous(id) => PageRequest::Before(cursor(id)?),
            PageMove::Last => PageRequest::Last,
            PageMove::Seek(offset) => PageRequest::Seek(*offset),
            PageMove::Key(value) => PageRequest::Key(value),
        };
        self.audit_start(active.id, Action::TableBrowse).await?;
        let read = self.table.browse(
            native,
            &query,
            request,
            remaining,
            Some(active.stop.clone()),
        );
        let result = tokio::select! { biased;
            page = read => page.map_err(|error| match error {
                TableError::Native(native) if native.operation_state() == OperationState::Cancelled => TableDataError::Cancelled,
                other => TableDataError::from(other),
            }),
            // A statement stops on the server and the read returns. Between statements, as
            // while waiting for a lock, give it the same short grace before abandoning it.
            _ = async {
                if active.stop.wait_for(|v| *v).await.is_err() {
                    std::future::pending::<()>().await;
                }
                tokio::time::sleep(Duration::from_secs(7)).await;
            } => Err(TableDataError::Interrupted),
        };
        let state = match &result {
            Ok(_) => OperationState::Completed,
            Err(TableDataError::Interrupted | TableDataError::Cancelled) => {
                OperationState::Cancelled
            }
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
        if matches!(movement, PageMove::Seek(offset) if offset > 0) && page.rows.is_empty() {
            return Err(TableDataError::PageUnavailable);
        }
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
        let mut keep = |cursor: PageCursor| {
            if let Some((id, _)) = inner.cursors.iter().find(|(_, known)| *known == cursor) {
                return id.to_string();
            }
            let id = Uuid::new_v4();
            // The renderer keeps only the current page's two cursors. A few more stay
            // valid for a read that is already on its way.
            if inner.cursors.len() >= 16 {
                inner.cursors.pop_front();
            }
            inner.cursors.push_back((id, cursor));
            id.to_string()
        };
        let next_cursor = page.next.map(&mut keep);
        let previous_cursor = page.previous.map(&mut keep);
        Ok(TableDataPage {
            row_count: None,
            rows,
            has_more: page.has_more,
            next_cursor,
            previous_cursor,
            at_start: page.at_start,
            paging: Some(match page.paging {
                Paging::Key => TablePaging::Key,
                Paging::RowId => TablePaging::RowId,
                Paging::Offset => TablePaging::Offset,
            }),
            estimate: page.estimate.map(|rows| rows.to_string()),
        })
    }

    pub async fn count(
        self: &Arc<Self>,
        request: Uuid,
        query: TableQuery,
    ) -> Result<TableDataPage, TableDataError> {
        let active = Active::begin(&self.progress, request)?;
        let me = self.clone();
        tokio::spawn(async move { me.read_count(active, query).await })
            .await
            .map_err(|_| TableDataError::Worker)?
    }

    async fn read_count(
        &self,
        mut active: Active,
        query: TableQuery,
    ) -> Result<TableDataPage, TableDataError> {
        let mut inner = self.inner.lock().await;
        self.owner.check().await?;
        self.flush(&mut inner).await?;
        let native = inner.native.as_mut().ok_or(TableDataError::Closed)?;
        self.audit_start(active.id, Action::TableBrowse).await?;
        // No deadline: Cancel stops the count on the server.
        let read = self.table.count(native, &query, active.stop.clone());
        let count = tokio::select! { biased;
            count = read => count.map_err(TableDataError::from),
            // Between statements, as while waiting for a lock, Cancel cannot reach a
            // running statement. Give it the same short grace as a page read, then
            // abandon the count and retire its session.
            _ = async {
                if active.stop.wait_for(|v| *v).await.is_err() {
                    std::future::pending::<()>().await;
                }
                tokio::time::sleep(Duration::from_secs(7)).await;
            } => Err(TableDataError::Interrupted),
        };
        let interrupted = matches!(count, Err(TableDataError::Interrupted));
        let closed = interrupted
            || native.transaction_status() != TransactionStatus::Idle
            || matches!(count, Err(TableDataError::Closed));
        if closed {
            inner.retire_native(self.closing());
            inner.review = None;
            inner.cursors.clear();
            inner.rows.clear();
        }
        let cancelled = matches!(&count, Err(TableDataError::Driver(TableError::Native(error)))
            if error.operation_state() == OperationState::Cancelled);
        let state = if cancelled || interrupted {
            OperationState::Cancelled
        } else if count.is_ok() && !closed {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        inner.pending = Some(ObservedTerminal {
            id: active.id,
            state,
            affected: None,
        });
        self.flush(&mut inner).await?;
        self.owner.check().await?;
        if closed {
            return Err(count.err().unwrap_or(TableDataError::Closed));
        }
        Ok(TableDataPage {
            row_count: if cancelled {
                None
            } else {
                Some(count?.to_string())
            },
            rows: vec![],
            has_more: false,
            next_cursor: None,
            previous_cursor: None,
            at_start: false,
            paging: None,
            estimate: None,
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
        let sessions: Vec<Session> = inner
            .native
            .take()
            .into_iter()
            .chain(inner.retired.drain(..))
            .collect();
        for native in sessions {
            inner.disconnect_failed |= native.close().await.is_err();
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
