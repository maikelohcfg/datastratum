use super::{Activity, Error, ObservedTerminal};
use datastratum_activity::{Action, Actor, SessionLease};
use datastratum_core::{OperationContext, OperationState};
use std::sync::Arc;
use uuid::Uuid;

/// Updates use their collection's lease. Independent reads and aggregation
/// runs own a fresh lease and record their own terminal outcome.
#[derive(Clone)]
pub struct DocumentOperation {
    activity: Activity,
    lease: Arc<SessionLease>,
    id: Uuid,
    owns_lease: bool,
}

impl DocumentOperation {
    pub async fn begin_edit(
        activity: &Activity,
        connection: Uuid,
        revision: u32,
        review: Uuid,
        lease: Arc<SessionLease>,
    ) -> Result<Self, Error> {
        Self::begin(
            activity,
            connection,
            revision,
            review,
            Action::DocumentEdit,
            Some(lease),
        )
        .await
    }

    pub async fn begin_verification(
        activity: &Activity,
        connection: Uuid,
        revision: u32,
    ) -> Result<Self, Error> {
        Self::begin(
            activity,
            connection,
            revision,
            Uuid::new_v4(),
            Action::DocumentVerify,
            None,
        )
        .await
    }

    pub async fn begin_grid(
        activity: &Activity,
        connection: Uuid,
        revision: u32,
        review: Uuid,
    ) -> Result<Self, Error> {
        Self::begin(
            activity,
            connection,
            revision,
            review,
            Action::DocumentEdit,
            None,
        )
        .await
    }

    pub async fn begin_validator(
        activity: &Activity,
        connection: Uuid,
        revision: u32,
        review: Uuid,
    ) -> Result<Self, Error> {
        Self::begin(
            activity,
            connection,
            revision,
            review,
            Action::DocumentValidator,
            None,
        )
        .await
    }

    pub async fn begin_aggregation(
        activity: &Activity,
        connection: Uuid,
        revision: u32,
        run: Uuid,
    ) -> Result<Self, Error> {
        Self::begin(
            activity,
            connection,
            revision,
            run,
            Action::DocumentAggregate,
            None,
        )
        .await
    }

    async fn begin(
        activity: &Activity,
        connection: Uuid,
        revision: u32,
        id: Uuid,
        action: Action,
        owning_lease: Option<Arc<SessionLease>>,
    ) -> Result<Self, Error> {
        let owns_lease = owning_lease.is_none();
        let lease = activity
            .record(move |log| {
                let lease = match owning_lease {
                    Some(lease) => lease,
                    None => Arc::new(log.register_session()?),
                };
                let context = OperationContext {
                    operation_id: id.to_string(),
                    connection_id: connection.to_string(),
                    connection_revision: revision,
                    session_id: lease.id().to_string(),
                };
                if let Err(cause) = log.begin_running(&lease, &context, Actor::Desktop, action) {
                    if owns_lease {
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
            owns_lease,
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
        let lease = self.owns_lease.then(|| self.lease.clone());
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
