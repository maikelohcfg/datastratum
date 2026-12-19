//! Local run records for bounded streaming exports. Only the native file picker
//! creates a Destination. The renderer addresses jobs by opaque identifiers.
mod files;
mod space;
mod store;

use datastratum_core::{ExportJob, ExportPhase};
pub use files::Destination;
use files::{Partial, Proof};
use serde::{Deserialize, Serialize};
pub use space::{FreeSpace, RESERVE, SPACE_CHECK};
use std::time::{SystemTime, UNIX_EPOCH};
pub use store::{Admission, Prepared, Run, Store};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Serialize, Deserialize)]
struct Record {
    job: ExportJob,
    destination: Destination,
    partial: Option<Partial>,
    proof: Option<Proof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unconfirmed_read: Option<String>,
}

fn active(phase: ExportPhase) -> bool {
    matches!(
        phase,
        ExportPhase::Queued
            | ExportPhase::Streaming
            | ExportPhase::Cancelling
            | ExportPhase::Publishing
    )
}

impl Record {
    fn file_outcome(&mut self, phase: ExportPhase, message: String) {
        self.job.phase = phase;
        self.job.message = Some(match &self.unconfirmed_read {
            Some(detail) => format!("{message} {detail}"),
            None => message,
        });
    }

    fn phase(&mut self, phase: ExportPhase, message: Option<String>) {
        self.job.elapsed_ms = now_ms().saturating_sub(self.job.started_at_ms);
        self.job.phase = phase;
        self.job.message = message;
    }
}
