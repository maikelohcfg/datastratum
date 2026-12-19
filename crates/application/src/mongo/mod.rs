//! Native collection browsing. Each handle owns one live, forward-only read
//! on a single database and connection revision.
mod connection;
mod keyset;
pub use connection::{MongoConnection, connection_from_environment};
pub use datastratum_mongodb::keyset::{Bound, Page as GridPage, Window as GridWindow};
pub use keyset::GridReader;

use crate::{Activity, ObservedTerminal};
use datastratum_activity::{Action, Actor, SessionLease};
use datastratum_core::{
    MONGO_MAX_PAGE_ROWS, MongoBrowseResponse, MongoEqualityFilter, MongoGridQuery, MongoPageEnd,
    MongoReadPage, OperationContext, OperationState,
};
use datastratum_mongodb::{CollectionCursor, DocumentCursor};
use mongodb::Database;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("missing or invalid MongoDB setting {0}")]
    Setting(&'static str),
    #[error("the MongoDB password file must contain a readable UTF-8 password")]
    PasswordFile,
    #[cfg(feature = "fixtures")]
    #[error("plaintext MongoDB fixtures require a literal loopback IP address")]
    FixtureHost,
    #[error("the MongoDB client could not open its configuration or trust settings")]
    Configuration,
    #[error(
        "MongoDB TLS verification failed for the selected hostname and certificate authorities"
    )]
    Tls,
    #[error("MongoDB pages must contain between 1 and 100 entries")]
    PageSize,
    #[error("this MongoDB cursor has ended; start a new read")]
    Closed,
    #[error("the MongoDB client did not finish closing within the deadline")]
    ShutdownTimeout,
    #[error(transparent)]
    Audit(#[from] crate::Error),
    #[error("MongoDB read ended, but the operation journal could not record the outcome")]
    FinalAudit,
    #[error("{0} (the operation journal also failed)")]
    DatabaseAndAudit(#[source] datastratum_mongodb::Error),
    #[error(transparent)]
    Database(#[from] datastratum_mongodb::Error),
}

pub enum BrowseRequest {
    Collections,
    Documents {
        collection: String,
        filter: Option<MongoEqualityFilter>,
    },
    GridDocuments {
        collection: String,
        filter: Option<MongoEqualityFilter>,
        query: MongoGridQuery,
    },
}

enum Reader {
    Start(BrowseRequest),
    Active(Cursor),
}

enum Cursor {
    Collections(CollectionCursor),
    Documents(DocumentCursor),
}

impl Reader {
    async fn read(
        self,
        database: &Database,
        limit: u16,
    ) -> Result<(MongoReadPage, Option<Self>), datastratum_mongodb::Error> {
        let cursor = match self {
            Self::Start(BrowseRequest::Collections) => {
                Cursor::Collections(CollectionCursor::open(database).await?)
            }
            Self::Start(BrowseRequest::Documents { collection, filter }) => Cursor::Documents(
                DocumentCursor::open(database, &collection, filter.as_ref()).await?,
            ),
            Self::Start(BrowseRequest::GridDocuments {
                collection,
                filter,
                query,
            }) => Cursor::Documents(
                DocumentCursor::open_grid(database, &collection, filter.as_ref(), Some(&query))
                    .await?,
            ),
            Self::Active(cursor) => cursor,
        };
        match cursor {
            Cursor::Collections(mut cursor) => {
                let page = cursor.page(limit).await?;
                let next = page
                    .has_more
                    .then_some(Self::Active(Cursor::Collections(cursor)));
                Ok((MongoReadPage::Collections(page), next))
            }
            Cursor::Documents(mut cursor) => {
                let page = cursor.page(limit).await?;
                let next = (page.end == MongoPageEnd::More)
                    .then_some(Self::Active(Cursor::Documents(cursor)));
                Ok((MongoReadPage::Documents(page), next))
            }
        }
    }
}

pub struct BrowseSession {
    database: Database,
    connection: Uuid,
    revision: u32,
    activity: Activity,
    action: Action,
    lease: Arc<SessionLease>,
    reader: Option<Reader>,
    pending: Option<ObservedTerminal>,
}

impl BrowseSession {
    pub fn lease(&self) -> Arc<SessionLease> {
        self.lease.clone()
    }
    async fn new(
        database: Database,
        request: BrowseRequest,
        connection: Uuid,
        revision: u32,
        activity: Activity,
    ) -> Result<Self, Error> {
        let lease = Arc::new(activity.record(|log| log.register_session()).await?);
        let action = match &request {
            BrowseRequest::Collections => Action::Metadata,
            BrowseRequest::Documents { .. } | BrowseRequest::GridDocuments { .. } => {
                Action::DocumentBrowse
            }
        };
        Ok(Self {
            database,
            connection,
            revision,
            activity,
            action,
            lease,
            reader: Some(Reader::Start(request)),
            pending: None,
        })
    }

    pub async fn page(&mut self, actor: Actor, limit: u16) -> Result<MongoBrowseResponse, Error> {
        if !(1..=MONGO_MAX_PAGE_ROWS).contains(&limit) {
            return Err(Error::PageSize);
        }
        if self.reader.is_none() {
            return Err(Error::Closed);
        }
        let context = OperationContext {
            operation_id: Uuid::new_v4().to_string(),
            connection_id: self.connection.to_string(),
            connection_revision: self.revision,
            session_id: self.lease.id().to_string(),
        };
        let started = context.clone();
        let lease = self.lease.clone();
        let action = self.action;
        let id = self
            .activity
            .record(move |log| log.begin_running(&lease, &started, actor, action))
            .await?;
        let reader = self.reader.take().ok_or(Error::Closed)?;
        // If the caller drops this future, the cursor closes and the same page
        // cannot be dispatched a second time. Close records the last observation.
        self.pending = Some(ObservedTerminal {
            id,
            state: OperationState::OutcomeUnknown,
            affected: None,
        });
        let result = reader.read(&self.database, limit).await;
        let state = match &result {
            Err(_) => OperationState::Failed,
            Ok((MongoReadPage::Documents(page), _))
                if matches!(
                    page.end,
                    MongoPageEnd::DocumentTooLarge | MongoPageEnd::Unrepresentable
                ) =>
            {
                OperationState::Failed
            }
            Ok(_) => OperationState::Completed,
        };
        let terminal = ObservedTerminal {
            id,
            state,
            affected: None,
        };
        self.pending = Some(terminal);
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
        self.pending = None;
        let (page, next) = result?;
        self.reader = next;
        Ok(MongoBrowseResponse { context, page })
    }

    pub async fn close(self) -> Result<(), Error> {
        drop(self.reader);
        self.activity
            .record(move |log| {
                if let Some(terminal) = self.pending {
                    terminal.persist(log)?;
                }
                log.end_session(&self.lease)
            })
            .await?;
        Ok(())
    }
}
