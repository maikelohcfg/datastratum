//! Desktop and CLI use cases. The host supplies a native database session and
//! a private local journal. The caller never supplies execution IDs from a row.

mod catalog_identifier;
pub mod comparison;
pub mod connection;
#[cfg(feature = "mongo")]
pub mod document_activity;
pub mod drafts;
pub mod editor;
pub mod history;
#[cfg(feature = "mongo")]
pub mod mongo;
pub mod physical_er;
pub mod read_activity;
pub mod restricted_read;
pub mod table;

use datastratum_activity::{Action, Actor, Journal, SessionLease};
use datastratum_core::{MetadataPage, ObjectSummary, OperationContext, OperationState};
use datastratum_postgres::Session;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum Error {
    #[error("metadata pages must contain between 1 and 500 objects")]
    InvalidLimit,
    #[error("local operation journal is unavailable")]
    Journal,
    #[error("metadata inspection ended, but its terminal audit write failed")]
    FinalAudit,
    #[error("{0} (the local audit write also failed)")]
    DatabaseAndAudit(#[source] datastratum_postgres::Error),
    #[error(transparent)]
    Database(#[from] datastratum_postgres::Error),
}

#[derive(Clone)]
pub struct Activity(Arc<Mutex<Journal>>);

impl Activity {
    pub fn new(journal: Journal) -> Self {
        Self(Arc::new(Mutex::new(journal)))
    }

    async fn record<T: Send + 'static>(
        &self,
        record: impl FnOnce(&mut Journal) -> Result<T, datastratum_activity::Error> + Send + 'static,
    ) -> Result<T, Error> {
        self.worker(record).await.map_err(|_| Error::Journal)?
    }

    fn worker<T: Send + 'static>(
        &self,
        record: impl FnOnce(&mut Journal) -> Result<T, datastratum_activity::Error> + Send + 'static,
    ) -> tokio::task::JoinHandle<Result<T, Error>> {
        let journal = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut journal = journal.lock().map_err(|_| Error::Journal)?;
            record(&mut journal).map_err(|_| Error::Journal)
        })
    }
}

pub struct MetadataSession {
    native: Session,
    native_generation: Uuid,
    connection: Uuid,
    revision: u32,
    lease: Arc<SessionLease>,
    activity: Activity,
    pending: Option<ObservedTerminal>,
    /// How long one metadata read may wait for the server.
    deadline: Option<Duration>,
    /// A read outlived the deadline and its native session was retired.
    expired: bool,
}

#[derive(Clone, Copy)]
struct ObservedTerminal {
    id: Uuid,
    state: OperationState,
    affected: Option<u64>,
}

impl ObservedTerminal {
    fn persist(self, journal: &mut Journal) -> Result<(), datastratum_activity::Error> {
        // A cancelled caller can lose the blocking worker's acknowledgement
        // after SQLite has committed. Replaying the same observation is safe.
        if journal.current(self.id)? != Some(self.state) {
            journal.transition(self.id, OperationState::Running, self.state, self.affected)?;
        }
        Ok(())
    }
}

impl MetadataSession {
    pub async fn new(
        native: Session,
        connection: Uuid,
        revision: u32,
        activity: Activity,
    ) -> Result<Self, Error> {
        let lease = Arc::new(
            activity
                .record(|journal| journal.register_session())
                .await?,
        );
        Ok(Self {
            native,
            native_generation: Uuid::new_v4(),
            connection,
            revision,
            lease,
            activity,
            pending: None,
            deadline: None,
            expired: false,
        })
    }

    /// Bound every metadata read. A read that outlives `deadline` is recorded with an
    /// unknown outcome and retires only this session's native connection; the session's
    /// identity and audit lease stay, so [`Self::replace_native`] can reopen it.
    pub fn with_read_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Whether a read outlived the deadline, so the native connection was retired on
    /// purpose rather than lost.
    pub fn expired(&self) -> bool {
        self.expired
    }

    /// Reopen an expired session on a new native connection to the same database. The
    /// identity, revision and audit lease stay, so work bound to this session keeps its
    /// binding. Returns the retired connection.
    pub fn replace_native(&mut self, native: Session) -> Session {
        self.expired = false;
        self.native_generation = Uuid::new_v4();
        std::mem::replace(&mut self.native, native)
    }

    pub fn native_generation(&self) -> Uuid {
        self.native_generation
    }

    pub fn session_id(&self) -> Uuid {
        self.lease.id()
    }

    pub fn transaction_status(&self) -> datastratum_postgres::TransactionStatus {
        self.native.transaction_status()
    }

    async fn flush_terminal(&mut self) -> Result<(), Error> {
        if let Some(observed) = self.pending {
            self.activity
                .record(move |journal| observed.persist(journal))
                .await
                .map_err(|_| Error::FinalAudit)?;
            self.pending = None;
        }
        Ok(())
    }

    pub async fn columns(
        &mut self,
        schema: &str,
        table: &str,
    ) -> Result<datastratum_core::MetadataColumns, Error> {
        let (context, mut columns) = self
            .inspect(Actor::Desktop, async |native| {
                native.completion_columns(schema, table).await
            })
            .await?;
        let truncated = columns.len() > 256;
        columns.truncate(256);
        Ok(datastratum_core::MetadataColumns {
            session_id: context.session_id,
            connection_revision: context.connection_revision,
            schema: schema.to_owned(),
            table: table.to_owned(),
            columns,
            truncated,
        })
    }

    pub async fn list(
        &mut self,
        actor: Actor,
        schema: &str,
        after: Option<&str>,
        limit: u16,
    ) -> Result<MetadataPage, Error> {
        self.list_matching(actor, schema, after, limit, "").await
    }

    pub async fn list_matching(
        &mut self,
        actor: Actor,
        schema: &str,
        after: Option<&str>,
        limit: u16,
        search: &str,
    ) -> Result<MetadataPage, Error> {
        if !(1..=500).contains(&limit) {
            return Err(Error::InvalidLimit);
        }
        let (context, mut relations) = self
            .inspect(actor, async |native| {
                native
                    .relations_matching(schema, after, limit + 1, search)
                    .await
            })
            .await?;
        let more = relations.len() > usize::from(limit);
        relations.truncate(limit.into());
        let next_after = if more {
            relations.last().map(|r| r.name.clone())
        } else {
            None
        };
        Ok(MetadataPage {
            context,
            schema: schema.into(),
            next_after,
            objects: relations
                .into_iter()
                .map(|r| ObjectSummary {
                    name: r.name,
                    kind: r.kind,
                })
                .collect(),
        })
    }

    /// Bind a backup to the cluster and database on the original Explorer connection.
    pub async fn backup_origin(
        &mut self,
    ) -> Result<datastratum_postgres::backup::Database, datastratum_postgres::backup::Error> {
        datastratum_postgres::backup::probe(&mut self.native).await
    }

    /// Identify the live Explorer authority before opening or publishing an administration read.
    pub async fn administration_identity(
        &mut self,
    ) -> Result<datastratum_postgres::administration::Identity, datastratum_core::AdminError> {
        datastratum_postgres::administration::identity(&mut self.native).await
    }

    pub async fn snapshot_origin(
        &mut self,
    ) -> Result<datastratum_postgres::snapshot::CatalogOrigin, Error> {
        self.inspect(Actor::Desktop, async |native| {
            datastratum_postgres::snapshot::catalog_origin(native).await
        })
        .await
        .map(|(_, origin)| origin)
    }

    pub async fn live_diagram(
        &mut self,
        page: &datastratum_core::DiagramPage,
    ) -> Result<datastratum_core::LiveDiagram, Error> {
        self.inspect(Actor::Desktop, async |native| {
            native.live_diagram(page).await
        })
        .await
        .map(|(_, diagram)| diagram)
    }

    pub async fn snapshot_schemas(
        &mut self,
        after: Option<&str>,
    ) -> Result<datastratum_core::SnapshotSchemasPage, Error> {
        let (ctx, mut names) = self
            .inspect(Actor::Desktop, async |native| {
                datastratum_postgres::snapshot::schemas(native, after).await
            })
            .await?;
        let more = names.len() > 40;
        names.truncate(40);
        let next_after = if more { names.last().cloned() } else { None };
        Ok(datastratum_core::SnapshotSchemasPage {
            session_id: ctx.session_id,
            after: after.map(str::to_owned),
            names,
            next_after,
        })
    }

    pub async fn discover_databases(&mut self, after: Option<&str>) -> Result<Vec<String>, Error> {
        self.inspect(Actor::Desktop, async |native| {
            native.discover_databases(after).await
        })
        .await
        .map(|(_, names)| names)
    }

    pub async fn ai_catalog_databases(
        &mut self,
        exact: Option<&str>,
    ) -> Result<
        (
            datastratum_postgres::administration::Identity,
            Vec<datastratum_postgres::administration::CatalogDatabase>,
        ),
        datastratum_core::AdminError,
    > {
        datastratum_postgres::administration::catalog_databases(&mut self.native, exact).await
    }

    async fn inspect<T>(
        &mut self,
        actor: Actor,
        read: impl AsyncFnOnce(&mut Session) -> Result<T, datastratum_postgres::Error>,
    ) -> Result<(OperationContext, T), Error> {
        self.flush_terminal().await?;
        let context = OperationContext {
            operation_id: Uuid::new_v4().to_string(),
            connection_id: self.connection.to_string(),
            connection_revision: self.revision,
            session_id: self.session_id().to_string(),
        };
        let started = context.clone();
        let lease = self.lease.clone();
        let id = self
            .activity
            .record(move |log| log.begin_running(&lease, &started, actor, Action::Metadata))
            .await?;
        let result = match self.deadline {
            Some(limit) => match tokio::time::timeout(limit, read(&mut self.native)).await {
                Ok(result) => result,
                // Dropping the read retires the native connection; nothing else is lost.
                Err(_) => {
                    self.expired = true;
                    Err(datastratum_postgres::Error::Deadline)
                }
            },
            None => read(&mut self.native).await,
        };
        let state = result
            .as_ref()
            .map_or_else(|e| e.operation_state(), |_| OperationState::Completed);
        self.pending = Some(ObservedTerminal {
            id,
            state,
            affected: None,
        });
        if self.flush_terminal().await.is_err() {
            return Err(match result {
                Err(error) => Error::DatabaseAndAudit(error),
                Ok(_) => Error::FinalAudit,
            });
        }
        Ok((context, result?))
    }

    pub async fn close(self) -> Result<(), Error> {
        // A connection retired at the read deadline was reported as ended without an
        // answer when that read failed, so its close is not reported a second time.
        let native = if self.expired {
            drop(self.native);
            Ok(())
        } else {
            self.native.close().await
        };
        let audit = self
            .activity
            .record(move |log| {
                if let Some(observed) = self.pending {
                    observed.persist(log)?;
                }
                log.end_session(&self.lease)
            })
            .await;
        match (native, audit) {
            (Err(error), Err(_)) => Err(Error::DatabaseAndAudit(error)),
            (Err(error), Ok(())) => Err(Error::Database(error)),
            (Ok(()), audit) => audit,
        }
    }
}
