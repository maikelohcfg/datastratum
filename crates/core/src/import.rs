//! PostgreSQL file import receipts shared by the native desktop and renderer.
use crate::{Column, ExportFormat, Row};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportSourceField {
    pub name: String,
    pub native_type: String,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportTargetColumn {
    pub number: i16,
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub has_default: bool,
    pub primary: bool,
    pub can_map: bool,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportSelection {
    pub token: String,
    pub file_name: String,
    pub format: ExportFormat,
    pub rows: u32,
    pub fields: Vec<ImportSourceField>,
    pub targets: Vec<ImportTargetColumn>,
    pub mapping: Vec<Option<i16>>,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportProblem {
    pub row: Option<u32>,
    pub field: Option<String>,
    pub message: String,
    pub sqlstate: Option<String>,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportReview {
    pub review_id: Option<String>,
    pub rows: u32,
    pub columns: Vec<Column>,
    pub preview: Vec<Row>,
    pub key_preview: Vec<String>,
    pub problem: Option<ImportProblem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ImportPhase {
    Queued,
    Inserting,
    Cancelling,
    Committing,
    Committed,
    Cancelled,
    RolledBack,
    Rejected,
    CommitUnknown,
    VerificationPending,
    VerifiedMatch,
    VerifiedAbsent,
    VerifiedMixed,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ImportObserved {
    Matched,
    Absent,
    Different,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportObservation {
    pub key: String,
    pub outcome: ImportObserved,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportJob {
    pub id: String,
    pub format: ExportFormat,
    pub file_name: String,
    pub schema: String,
    pub table: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub rows: u32,
    pub sent: u32,
    pub phase: ImportPhase,
    pub problem: Option<ImportProblem>,
    pub requires_source: bool,
    pub matched: u32,
    pub absent: u32,
    pub different: u32,
    /// Key labels are available only during a live verification.
    #[serde(default, skip_deserializing)]
    pub observations: Vec<ImportObservation>,
}
