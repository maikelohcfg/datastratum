//! Versioned PostgreSQL schema observations. Expressions are inert catalog text.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotCoverage {
    CapturedScope,
    Limited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotKeyKind {
    Primary,
    Foreign,
    /// Captures record the following constraints when `table_constraints` is set.
    Check,
    /// A UNIQUE constraint. Its backing index is also listed among the indexes.
    Unique,
    /// An EXCLUDE constraint. Its backing index is also listed among the indexes.
    Exclusion,
    /// A NOT NULL constraint that existing rows have not been validated against
    /// (PostgreSQL 18 NOT VALID). Its column is captured as nullable.
    NotNull,
}

impl SnapshotKeyKind {
    /// Kinds that only captures with `table_constraints` record.
    pub fn table_constraint(self) -> bool {
        matches!(self, Self::Check | Self::Unique | Self::Exclusion)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotColumn {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub default_expression: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotKey {
    pub name: String,
    pub kind: SnapshotKeyKind,
    /// A foreign key whose referenced relation is private has no visible definition.
    pub definition: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotIndex {
    pub name: String,
    pub definition: String,
    /// True when the table uses this index as `REPLICA IDENTITY USING INDEX`.
    /// Captures omit the field for every other index, so their digests and
    /// those saved before the field existed are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub replica_identity: Option<bool>,
}

/// Native storage representation. The desktop requests individual pages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotTable {
    pub name: String,
    pub columns: Vec<SnapshotColumn>,
    pub keys: Vec<SnapshotKey>,
    pub indexes: Vec<SnapshotIndex>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotContent {
    pub format_version: u32,
    pub schema: String,
    pub coverage: SnapshotCoverage,
    pub tables: Vec<SnapshotTable>,
    /// Set when the capture recorded CHECK, UNIQUE and EXCLUDE constraints among
    /// its keys. Captures saved before they were recorded leave this unset.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub table_constraints: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotReceipt {
    pub id: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub connection_name: String,
    pub database: String,
    pub schema: String,
    pub role: String,
    pub server: String,
    /// Observed on the capture session. Older receipts omit this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server_version: Option<String>,
    pub captured_at: String,
    pub format_version: u32,
    pub fingerprint: String,
    pub coverage: SnapshotCoverage,
    pub table_count: u32,
    pub definition_count: u32,
    pub sequence: u32,
    pub previous_sequence: Option<u32>,
    pub previous_fingerprint: Option<String>,
    /// Present and true when the capture recorded CHECK, UNIQUE and EXCLUDE
    /// constraints. Older receipts omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub table_constraints: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotErrorKind {
    Denied,
    Limit,
    Interrupted,
    Stale,
    Storage,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotErrorInfo {
    pub kind: SnapshotErrorKind,
    pub message: String,
    pub sqlstate: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotPhase {
    Capturing,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotJob {
    pub request_id: String,
    pub session_id: String,
    pub phase: SnapshotPhase,
    pub receipt: Option<SnapshotReceipt>,
    pub error: Option<SnapshotErrorInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotReceiptPage {
    pub offset: u32,
    pub items: Vec<SnapshotReceipt>,
    pub next_offset: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotTableSummary {
    pub name: String,
    pub column_count: u32,
    pub key_count: u32,
    pub index_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotTablesPage {
    pub snapshot_id: String,
    pub offset: u32,
    pub items: Vec<SnapshotTableSummary>,
    pub next_offset: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotSection {
    Columns,
    Keys,
    Indexes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotDefinitionsPage {
    pub snapshot_id: String,
    pub table: String,
    pub section: SnapshotSection,
    pub offset: u32,
    pub columns: Vec<SnapshotColumn>,
    pub keys: Vec<SnapshotKey>,
    pub indexes: Vec<SnapshotIndex>,
    pub next_offset: Option<u32>,
}

/// Keyset page of schema names available for capture on the active PostgreSQL session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotSchemasPage {
    pub session_id: String,
    pub after: Option<String>,
    pub names: Vec<String>,
    pub next_after: Option<String>,
}
