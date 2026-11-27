use super::{Activity, Error, ObservedTerminal};
use datastratum_activity::{Action, Actor, SessionLease};
use datastratum_core::{OperationContext, OperationState};
use std::sync::Arc;
use uuid::Uuid;

/// One native reader session. Only opaque identifiers and outcomes reach SQLite.
pub struct ReadActivity {
    activity: Activity,
    lease: Arc<SessionLease>,
    connection: Uuid,
    revision: u32,
    admission: Option<tokio::task::JoinHandle<Result<Uuid, Error>>>,
    pending: Option<ObservedTerminal>,
}

impl ReadActivity {
    pub async fn open(activity: Activity, connection: Uuid, revision: u32) -> Result<Self, Error> {
        let lease = activity
            .record(|log| Ok(Arc::new(log.register_session()?)))
            .await?;
        Ok(Self {
            activity,
            lease,
            connection,
            revision,
            admission: None,
            pending: None,
        })
    }

    pub fn session_id(&self) -> Uuid {
        self.lease.id()
    }

    pub async fn flush(&mut self) -> Result<(), Error> {
        self.await_admission().await?;
        if let Some(terminal) = self.pending {
            self.activity
                .record(move |log| terminal.persist(log))
                .await?;
            self.pending = None;
        }
        Ok(())
    }

    async fn await_admission(&mut self) -> Result<(), Error> {
        let Some(task) = &mut self.admission else {
            return Ok(());
        };
        let result = task.await.unwrap_or(Err(Error::Journal));
        self.admission = None;
        if result.is_err() {
            self.pending = None;
        }
        result.map(|_| ())
    }

    pub async fn begin(&mut self, action: Action) -> Result<(), Error> {
        self.begin_read(action, Uuid::new_v4()).await
    }

    /// Track an interruptible read using the same operation ID as its job receipt.
    pub async fn begin_read(&mut self, action: Action, id: Uuid) -> Result<(), Error> {
        self.admit(action, id, OperationState::Failed).await
    }

    /// SQL can commit before its acknowledgement reaches the desktop.
    pub async fn begin_sql(&mut self, statement: Uuid) -> Result<(), Error> {
        self.admit(Action::Sql, statement, OperationState::OutcomeUnknown)
            .await
    }

    /// The apply receipt remains uncertain if the desktop loses the COMMIT acknowledgement.
    pub async fn begin_table_apply(&mut self, review: Uuid) -> Result<(), Error> {
        self.admit(Action::TableApply, review, OperationState::OutcomeUnknown)
            .await
    }

    /// A review ID is a one-shot write identity. A lost worker cannot claim that
    /// a dispatched replacement failed without its EXEC result.
    pub async fn begin_key_edit(&mut self, review: Uuid) -> Result<(), Error> {
        self.admit(Action::KeyEditApply, review, OperationState::OutcomeUnknown)
            .await
    }

    async fn admit(
        &mut self,
        action: Action,
        id: Uuid,
        fallback: OperationState,
    ) -> Result<(), Error> {
        self.flush().await?;
        let context = OperationContext {
            operation_id: id.to_string(),
            connection_id: self.connection.to_string(),
            connection_revision: self.revision,
            session_id: self.lease.id().to_string(),
        };
        let lease = self.lease.clone();
        // A dropped caller may abandon an unfinished read. It cannot produce a
        // successful receipt until its native outcome has actually been observed.
        self.pending = Some(ObservedTerminal {
            id,
            state: fallback,
            affected: None,
        });
        self.admission = Some(
            self.activity
                .worker(move |log| log.begin_running(&lease, &context, Actor::Desktop, action)),
        );
        self.await_admission().await
    }

    pub async fn finish(&mut self, state: OperationState) -> Result<(), Error> {
        self.finish_counted(state, None).await
    }

    pub async fn finish_counted(
        &mut self,
        state: OperationState,
        affected: Option<u64>,
    ) -> Result<(), Error> {
        let terminal = self.pending.as_mut().ok_or(Error::Journal)?;
        terminal.state = state;
        terminal.affected = affected;
        self.flush().await
    }

    pub async fn close(&mut self) -> Result<(), Error> {
        self.flush().await?;
        let lease = self.lease.clone();
        self.activity
            .record(move |log| log.end_session(&lease))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_activity::Journal;

    #[tokio::test]
    async fn a_dropped_admission_is_settled_before_the_next_read() {
        let directory = tempfile::tempdir().unwrap();
        let activity =
            Activity::new(Journal::open(&directory.path().join("activity.sqlite")).unwrap());
        let mut session = ReadActivity::open(activity.clone(), Uuid::new_v4(), 1)
            .await
            .unwrap();
        let (locked, acquired) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let barrier = activity.worker(move |_| {
            locked.send(()).unwrap();
            wait.recv().unwrap();
            Ok(())
        });
        acquired.await.unwrap();
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                session.begin(Action::KeyScan)
            )
            .await
            .is_err()
        );
        let abandoned = session.pending.unwrap().id;
        release.send(()).unwrap();
        barrier.await.unwrap().unwrap();
        session.begin(Action::KeyInspect).await.unwrap();
        let finished = session.pending.unwrap().id;
        session.finish(OperationState::Completed).await.unwrap();
        session.close().await.unwrap();
        let states = activity
            .record(move |log| Ok((log.current(abandoned)?, log.current(finished)?)))
            .await
            .unwrap();
        assert_eq!(
            states,
            (
                Some(OperationState::Failed),
                Some(OperationState::Completed)
            )
        );
    }
}
