use super::{Activity, Error, ObservedTerminal};
use datastratum_activity::{Action, Actor, SessionLease};
use datastratum_core::{OperationContext, OperationState};
use std::sync::Arc;
use uuid::Uuid;

/// The update is bound to its collection read. A verification receives a new
/// lease, so an independent observation can never settle the original write.
#[derive(Clone)]
pub struct DocumentOperation {
    activity: Activity,
    lease: Arc<SessionLease>,
    id: Uuid,
    verification: bool,
}

impl DocumentOperation {
    pub async fn begin_edit(
        activity: &Activity,
        connection: Uuid,
        revision: u32,
        review: Uuid,
        lease: Arc<SessionLease>,
    ) -> Result<Self, Error> {
        Self::begin(activity, connection, revision, review, Some(lease)).await
    }

    pub async fn begin_verification(
        activity: &Activity,
        connection: Uuid,
        revision: u32,
    ) -> Result<Self, Error> {
        Self::begin(activity, connection, revision, Uuid::new_v4(), None).await
    }

    async fn begin(
        activity: &Activity,
        connection: Uuid,
        revision: u32,
        id: Uuid,
        owning_lease: Option<Arc<SessionLease>>,
    ) -> Result<Self, Error> {
        let verification = owning_lease.is_none();
        let lease = activity
            .record(move |log| {
                let (lease, action) = match owning_lease {
                    Some(lease) => (lease, Action::DocumentEdit),
                    None => (Arc::new(log.register_session()?), Action::DocumentVerify),
                };
                let context = OperationContext {
                    operation_id: id.to_string(),
                    connection_id: connection.to_string(),
                    connection_revision: revision,
                    session_id: lease.id().to_string(),
                };
                if let Err(cause) = log.begin_running(&lease, &context, Actor::Desktop, action) {
                    if verification {
                        let _ = log.end_session(&lease);
                    }
                    return Err(cause);
                }
                Ok(lease)
            })
            .await?;
        Ok(Self {
            activity: activity.clone(),
            lease,
            id,
            verification,
        })
    }

    pub fn session_id(&self) -> Uuid {
        self.lease.id()
    }

    pub async fn finish(&self, state: OperationState, affected: Option<u64>) -> Result<(), Error> {
        let terminal = ObservedTerminal {
            id: self.id,
            state,
            affected,
        };
        let lease = self.verification.then(|| self.lease.clone());
        self.activity
            .record(move |log| {
                terminal.persist(log)?;
                if let Some(lease) = lease {
                    log.end_session(&lease)?;
                }
                Ok(())
            })
            .await
    }
}
