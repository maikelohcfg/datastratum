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

/// What is known about one transaction of a run, in plan order: the main
/// transaction, then the validation transaction when the plan has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MigrationTransactionOutcome {
    /// No statement of this transaction has been sent.
    NotStarted,
    /// Statements are running or have run. Nothing is committed yet.
    Open,
    /// COMMIT was sent and PostgreSQL has not replied yet.
    Committing,
    /// PostgreSQL acknowledged COMMIT, or a fresh observation showed its effects.
    Committed,
    /// Rolled back, refused at COMMIT or ended before COMMIT was sent, or a
    /// fresh observation showed none of its effects.
    NotCommitted,
    /// COMMIT may have reached PostgreSQL and no reply arrived.
    Unknown,
}

/// The `statement_timeout` the operator chose for the reviewed statements.
/// Each lock wait stays bounded at 2 seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub enum MigrationStatementBound {
    #[default]
    #[serde(rename = "15s")]
    Seconds15,
    #[serde(rename = "1min")]
    Minutes1,
    #[serde(rename = "5min")]
    Minutes5,
    #[serde(rename = "15min")]
    Minutes15,
}
impl MigrationStatementBound {
    pub fn seconds(self) -> u64 {
        match self {
            Self::Seconds15 => 15,
            Self::Minutes1 => 60,
            Self::Minutes5 => 300,
            Self::Minutes15 => 900,
        }
    }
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
    /// Steps whose transaction PostgreSQL acknowledged as committed.
    pub completed_steps: u32,
    /// Statements PostgreSQL ran, including those of a transaction whose
    /// COMMIT is not acknowledged yet. Earlier builds recorded none.
    #[serde(default)]
    pub executed_steps: u32,
    /// One entry per transaction in plan order. Earlier builds recorded none.
    #[serde(default)]
    pub transactions: Vec<MigrationTransactionOutcome>,
    /// The bound applied to every reviewed statement. Runs recorded by
    /// earlier builds used 15 seconds.
    #[serde(default)]
    pub statement_bound: MigrationStatementBound,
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
