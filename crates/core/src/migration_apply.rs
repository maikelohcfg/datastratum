//! Human-approved execution of an immutable PostgreSQL migration plan.
use crate::{ComparisonObject, SnapshotReceipt};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MigrationApplyPhase {
    Disconnected,
    Connected,
    Ready,
    Denied,
    Stale,
    Running,
    Cancelling,
    Committing,
    /// The main transaction committed. Its separate validation transaction is running.
    Validating,
    RolledBack,
    Committed,
    /// The main transaction committed. Validation did not commit, so constraints remain NOT VALID.
    Partial,
    Unknown,
    Failed,
}

/// Fresh observations never overwrite the original transaction outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MigrationVerification {
    Unchecked,
    WriterActive,
    Unavailable,
    Expected,
    Baseline,
    Different,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MigrationApplyStatus {
    pub reference_id: String,
    pub target_id: String,
    pub plan_fingerprint: String,
    pub sql_hash: String,
    pub phase: MigrationApplyPhase,
    pub verification: MigrationVerification,
    pub run_id: Option<String>,
    pub approval_id: Option<String>,
    pub endpoint: Option<String>,
    pub lock_summary: String,
    pub step_count: u32,
    /// Step numbers that remove target objects and need explicit confirmation.
    #[serde(default)]
    pub destructive_steps: Vec<u32>,
    pub completed_steps: u32,
    pub omission_count: u32,
    pub unexpected_count: u32,
    pub message: String,
    pub sqlstate: Option<String>,
    /// Available after live drift detection or a complete fresh observation.
    pub fresh_target: Option<SnapshotReceipt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MigrationEvidenceSection {
    Steps,
    Omissions,
    Unexpected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MigrationApplyEvidence {
    pub object: ComparisonObject,
    pub label: String,
    pub expected: String,
    pub observed: Option<String>,
    pub matches: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MigrationApplyEvidencePage {
    pub reference_id: String,
    pub target_id: String,
    pub plan_fingerprint: String,
    pub section: MigrationEvidenceSection,
    pub offset: u32,
    pub items: Vec<MigrationApplyEvidence>,
    pub next_offset: Option<u32>,
}
