//! Desktop-visible PostgreSQL utility receipts. Credentials and file handles stay native.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum BackupOperation {
    Backup,
    Restore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum BackupPhase {
    Selected,
    Dumping,
    Incomplete,
    Saved,
    Blocked,
    Ready,
    Restoring,
    Stopping,
    Restored,
    Failed,
    Unknown,
    WriterActive,
    Verified,
    Partial,
    Empty,
    Different,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackupEndpoint {
    pub profile_id: String,
    pub revision: u32,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub role: String,
    pub version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackupUtilities {
    pub dump_path: String,
    pub restore_path: String,
    pub version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackupSummary {
    pub id: String,
    pub source: BackupEndpoint,
    pub label: String,
    pub phase: BackupPhase,
    pub operation: BackupOperation,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub source: BackupEndpoint,
    pub utilities: Option<BackupUtilities>,
    pub estimated_bytes: Option<String>,
    pub message: String,
    pub destinations: Vec<BackupEndpoint>,
    pub receipts: Vec<BackupSummary>,
    pub next_receipt: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackupCheck {
    pub label: String,
    pub expected: String,
    pub observed: String,
    pub matched: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackupDifference {
    pub object: String,
    pub expected: String,
    pub observed: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackupTableSample {
    pub relation: String,
    pub key_columns: Vec<String>,
    pub keys: Vec<String>,
    pub total: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackupStatus {
    pub id: String,
    pub operation: BackupOperation,
    pub archive_id: Option<String>,
    pub phase: BackupPhase,
    pub stage: String,
    pub source: BackupEndpoint,
    pub target: Option<BackupEndpoint>,
    pub archive_path: String,
    pub archive_bytes: Option<String>,
    pub archive_hash: Option<String>,
    pub baseline_hash: Option<String>,
    pub utilities: Option<BackupUtilities>,
    pub estimated_bytes: Option<String>,
    pub approval_id: Option<String>,
    pub message: String,
    pub exit_code: Option<i32>,
    pub sqlstate: Option<String>,
    /// Original outcome, independent of what the subsequent target observation found.
    pub unknown_outcome: bool,
    /// The receipt still excludes other restores into its target until a fresh observation resolves it.
    #[serde(default)]
    pub holds_target: bool,
    pub updated_ms: String,
    pub checks: Vec<BackupCheck>,
    pub differences: Vec<BackupDifference>,
    #[serde(default)]
    pub baseline_samples: Vec<BackupTableSample>,
    #[serde(default)]
    pub target_samples: Vec<BackupTableSample>,
}
