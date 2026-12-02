use crate::private_state::private_dir;
use datastratum_activity::Journal;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Audit(PathBuf);

impl Audit {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self(directory)
    }

    pub(super) async fn record(
        &self,
        turn: Uuid,
        connection: Uuid,
        revision: u32,
        event: &'static str,
    ) -> Result<(), String> {
        let directory = self.0.clone();
        const UNAVAILABLE: &str = "The private activity journal could not record the AI turn.";
        tokio::task::spawn_blocking(move || {
            private_dir(&directory).map_err(|_| UNAVAILABLE.to_owned())?;
            Journal::open(&directory.join("activity.sqlite"))
                .and_then(|mut journal| journal.record_ai_event(turn, connection, revision, event))
                .map_err(|_| UNAVAILABLE.to_owned())
        })
        .await
        .map_err(|_| UNAVAILABLE.to_owned())?
    }
}
