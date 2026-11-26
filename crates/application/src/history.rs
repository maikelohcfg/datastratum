//! Private query history for one verified connection revision.

use crate::Activity;
use datastratum_activity::{Error as StorageError, Journal};
use datastratum_core::{HistoryDetail, HistoryPage, HistoryPolicy};
use uuid::Uuid;

pub struct QueryHistory {
    activity: Activity,
    connection: Uuid,
    revision: u32,
}

impl Activity {
    pub fn query_history(&self, connection: Uuid, revision: u32) -> QueryHistory {
        QueryHistory {
            activity: self.clone(),
            connection,
            revision,
        }
    }
}

impl QueryHistory {
    async fn access<T: Send + 'static>(
        &self,
        task: impl FnOnce(&mut Journal, Uuid, u32) -> Result<T, StorageError> + Send + 'static,
    ) -> Result<T, String> {
        let (connection, revision) = (self.connection, self.revision);
        self.activity
            .record(move |journal| Ok(task(journal, connection, revision)))
            .await
            .map_err(|_| "The local query history worker is unavailable.".to_owned())?
            .map_err(|error| error.to_string())
    }

    pub async fn policy(&self) -> Result<HistoryPolicy, String> {
        self.access(|journal, connection, revision| journal.history_policy(connection, revision))
            .await
    }

    pub async fn set_policy(&self, policy: HistoryPolicy) -> Result<HistoryPolicy, String> {
        self.access(move |journal, connection, revision| {
            journal.set_history_policy(connection, revision, policy)
        })
        .await
    }

    pub async fn list(&self, before: Option<String>, limit: u16) -> Result<HistoryPage, String> {
        self.access(move |journal, connection, revision| {
            journal.history_list(connection, revision, before.as_deref(), limit)
        })
        .await
    }

    pub async fn detail(&self, entry: Uuid) -> Result<Option<HistoryDetail>, String> {
        self.access(move |journal, connection, revision| {
            journal.history_detail(connection, revision, entry)
        })
        .await
    }

    pub async fn delete(&self, entry: Uuid) -> Result<bool, String> {
        self.access(move |journal, connection, revision| {
            journal.history_delete(connection, revision, entry)
        })
        .await
    }

    pub async fn clear(&self) -> Result<usize, String> {
        self.access(|journal, connection, revision| journal.history_clear(connection, revision))
            .await
    }
}
