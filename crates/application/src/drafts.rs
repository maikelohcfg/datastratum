//! Private SQL source owned by one saved PostgreSQL profile. No database
//! connection or execution state is needed to persist or inspect a document.

use crate::Activity;
use datastratum_activity::{DraftError, Journal};
use datastratum_core::{
    PrivateDraftDocument, PrivateDraftError, PrivateDraftErrorKind as Kind, PrivateDraftSummary,
};
use uuid::Uuid;

pub struct PrivateDrafts {
    activity: Activity,
    connection: Uuid,
    revision: u32,
}

impl Activity {
    pub fn private_drafts(&self, connection: Uuid, revision: u32) -> PrivateDrafts {
        PrivateDrafts {
            activity: self.clone(),
            connection,
            revision,
        }
    }
}

impl PrivateDrafts {
    async fn access<T: Send + 'static>(
        &self,
        task: impl FnOnce(&mut Journal, Uuid, u32) -> Result<T, DraftError> + Send + 'static,
    ) -> Result<T, PrivateDraftError> {
        let (connection, revision) = (self.connection, self.revision);
        self.activity
            .record(move |journal| Ok(task(journal, connection, revision)))
            .await
            .map_err(|_| {
                PrivateDraftError::new(Kind::Unavailable, "The local draft worker is unavailable.")
            })?
            .map_err(|error| {
                let kind = match error {
                    DraftError::Missing => Kind::Missing,
                    DraftError::Conflict => Kind::Conflict,
                    DraftError::Limit => Kind::Limit,
                    DraftError::Invalid => Kind::Invalid,
                    DraftError::Unavailable => Kind::Unavailable,
                };
                PrivateDraftError::new(kind, error.to_string())
            })
    }

    pub async fn list(&self, earlier: bool) -> Result<Vec<PrivateDraftSummary>, PrivateDraftError> {
        self.access(move |store, owner, revision| {
            if earlier {
                store.draft_earlier(owner, revision)
            } else {
                store.draft_list(owner, revision)
            }
        })
        .await
    }

    pub async fn prepare(&self) -> Result<Uuid, PrivateDraftError> {
        self.access(|store, owner, revision| store.draft_create_generation(owner, revision))
            .await
    }

    pub async fn receipt(
        &self,
        request: Uuid,
    ) -> Result<Option<PrivateDraftDocument>, PrivateDraftError> {
        self.access(move |store, owner, revision| store.draft_by_request(owner, revision, request))
            .await
    }

    pub async fn create(
        &self,
        request: Uuid,
        generation: Uuid,
        title: String,
        source: String,
    ) -> Result<PrivateDraftSummary, PrivateDraftError> {
        self.access(move |store, owner, revision| {
            store.draft_create(owner, revision, request, generation, &title, &source)
        })
        .await
    }

    pub async fn update(
        &self,
        draft: Uuid,
        expected_version: u32,
        source: String,
    ) -> Result<PrivateDraftSummary, PrivateDraftError> {
        self.access(move |store, owner, revision| {
            store.draft_update(owner, revision, draft, expected_version, &source)
        })
        .await
    }

    fn check_readable_revision(&self, revision: u32) -> Result<(), PrivateDraftError> {
        if revision == 0 || revision > self.revision {
            return Err(PrivateDraftError::new(
                Kind::Missing,
                "This draft revision is unavailable.",
            ));
        }
        Ok(())
    }

    /// Earlier revisions of this same saved profile can be inspected and removed.
    pub async fn read(
        &self,
        revision: u32,
        draft: Uuid,
    ) -> Result<PrivateDraftDocument, PrivateDraftError> {
        self.check_readable_revision(revision)?;
        self.access(move |store, owner, _| store.draft_load(owner, revision, draft))
            .await
    }

    pub async fn remove(
        &self,
        revision: u32,
        draft: Uuid,
        expected_version: u32,
    ) -> Result<(), PrivateDraftError> {
        self.check_readable_revision(revision)?;
        self.access(move |store, owner, _| {
            store.draft_remove(owner, revision, draft, expected_version)
        })
        .await
    }

    /// Only a matching draft on the current revision may become a SQL tab.
    pub async fn source_for_editor(
        &self,
        draft: Uuid,
        expected_version: u32,
    ) -> Result<String, PrivateDraftError> {
        let document = self.read(self.revision, draft).await?;
        if document.summary.version != expected_version {
            return Err(PrivateDraftError::new(
                Kind::Conflict,
                "The device copy changed. Refresh Private drafts before opening it.",
            ));
        }
        Ok(document.source)
    }
}
