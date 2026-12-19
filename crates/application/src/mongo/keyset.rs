//! Table Data reads of one collection by key in both directions. Unlike a browse
//! session, no cursor stays open between pages: every page is its own bounded read,
//! journalled as a document browse. A read a person can cancel has no time limit and a
//! server-side cancel; a read nobody can cancel keeps the server and client time limits.
use super::Error;
use crate::{Activity, ObservedTerminal};
use datastratum_activity::{Action, Actor, SessionLease};
use datastratum_core::{MongoEqualityFilter, MongoGridQuery, OperationContext, OperationState};
use datastratum_mongodb::keyset::{Grid, Page, Stop, Window};
use mongodb::Database;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

pub struct GridReader {
    database: Database,
    grid: Grid,
    connection: Uuid,
    revision: u32,
    activity: Activity,
    lease: Arc<SessionLease>,
}

impl GridReader {
    pub(super) async fn new(
        database: Database,
        collection: &str,
        filter: Option<&MongoEqualityFilter>,
        query: Option<&MongoGridQuery>,
        owner: (Uuid, u32),
        activity: Activity,
    ) -> Result<Self, Error> {
        let grid = Grid::new(collection, filter, query)?;
        datastratum_mongodb::keyset::refuse_views(&database, collection).await?;
        let lease = Arc::new(activity.record(|log| log.register_session()).await?);
        Ok(Self {
            database,
            grid,
            connection: owner.0,
            revision: owner.1,
            activity,
            lease,
        })
    }

    pub fn lease(&self) -> Arc<SessionLease> {
        self.lease.clone()
    }

    /// Runs one journalled read. A read stopped through `cancelled` ends as Cancelled; any
    /// other error ends as Failed, even after a cancel.
    async fn journal<T>(
        &self,
        actor: Actor,
        cancelled: &AtomicBool,
        read: impl Future<Output = Result<T, datastratum_mongodb::Error>>,
    ) -> Result<T, Error> {
        let context = OperationContext {
            operation_id: Uuid::new_v4().to_string(),
            connection_id: self.connection.to_string(),
            connection_revision: self.revision,
            session_id: self.lease.id().to_string(),
        };
        let lease = self.lease.clone();
        let id = self
            .activity
            .record(move |log| log.begin_running(&lease, &context, actor, Action::DocumentBrowse))
            .await?;
        let result = read.await;
        let state = match &result {
            Ok(_) => OperationState::Completed,
            Err(error) if error.cancelled() && cancelled.load(Ordering::Acquire) => {
                OperationState::Cancelled
            }
            Err(_) => OperationState::Failed,
        };
        let terminal = ObservedTerminal {
            id,
            state,
            affected: None,
        };
        if self
            .activity
            .record(move |log| terminal.persist(log))
            .await
            .is_err()
        {
            return Err(match result {
                Err(database) => Error::DatabaseAndAudit(database),
                Ok(_) => Error::FinalAudit,
            });
        }
        Ok(result?)
    }

    pub async fn page(
        &self,
        actor: Actor,
        window: &Window,
        limit: u16,
        comment: &str,
        stop: Stop<'_>,
    ) -> Result<Page, Error> {
        self.journal(
            actor,
            stop.flag(),
            self.grid
                .read_until(&self.database, window, limit, comment, stop),
        )
        .await
    }

    pub async fn count(&self, actor: Actor, comment: &str, stop: Stop<'_>) -> Result<u64, Error> {
        self.journal(
            actor,
            stop.flag(),
            self.grid.count_until(&self.database, comment, stop),
        )
        .await
    }

    /// The whole collection's document count from its metadata, ignoring any filter.
    pub async fn estimate(&self) -> Option<u64> {
        self.grid.estimate(&self.database).await.ok()
    }

    /// Whether a filter narrows the documents below the collection's size.
    pub fn filtered(&self) -> bool {
        self.grid.filtered()
    }

    pub async fn close(self) -> Result<(), Error> {
        self.activity
            .record(move |log| log.end_session(&self.lease))
            .await?;
        Ok(())
    }
}
