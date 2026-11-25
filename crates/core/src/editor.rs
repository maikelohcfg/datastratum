use crate::{Column, ResultPage};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EditorScope {
    Statement,
    Selection,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorRange {
    /// End-exclusive offsets in the UTF-16 source snapshot held by the editor.
    pub from: u32,
    pub to: u32,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EditorTransaction {
    Idle,
    Active,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EditorState {
    Queued,
    Running,
    Streaming,
    Cancelling,
    Completed,
    Failed,
    Cancelled,
    OutcomeUnknown,
    NotRun,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorStatement {
    pub range: EditorRange,
    pub state: EditorState,
    pub pages: u32,
    pub rows: String,
    pub affected_rows: Option<String>,
    pub command_tag: Option<String>,
    pub sqlstate: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorBatch {
    pub id: String,
    pub scope: EditorScope,
    pub active: bool,
    pub cancel_requested: bool,
    pub statements: Vec<EditorStatement>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorSnapshot {
    pub editor_id: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub transaction: EditorTransaction,
    pub batch: Option<EditorBatch>,
}

/// A transport failure can lose the start acknowledgement after native acceptance.
#[derive(Debug, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EditorStartError {
    Rejected { message: String },
    Unconfirmed { message: String },
}

#[derive(Debug, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EditorCloseError {
    Released { message: String },
    Unconfirmed { message: String },
}

#[derive(Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorPage {
    pub columns: Vec<Column>,
    pub page: ResultPage,
    /// One-based row number at the beginning of this byte-bounded page.
    pub first_row: String,
}
