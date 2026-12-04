use crate::{Column, DuckdbSourceKind, EditorRange, EditorScope};
use serde::Serialize;
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DuckdbEditorState {
    Queued,
    Checking,
    Running,
    Completed,
    Refused,
    Failed,
    Interrupted,
    NotSent,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbEditorResult {
    pub rows: String,
    pub pages: u32,
    pub limited: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbEditorStatement {
    pub range: EditorRange,
    pub state: DuckdbEditorState,
    pub result: Option<DuckdbEditorResult>,
    pub native_type: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbEditorBatch {
    pub id: String,
    pub scope: EditorScope,
    pub active: bool,
    pub cancel_requested: bool,
    pub statements: Vec<DuckdbEditorStatement>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbEditorSnapshot {
    pub session_id: String,
    pub request_id: String,
    pub editor_id: String,
    pub kind: DuckdbSourceKind,
    pub table_id: Option<String>,
    pub relation: String,
    pub relation_name: String,
    pub columns: Vec<Column>,
    pub starter_sql: String,
    pub available: bool,
    pub batch: Option<DuckdbEditorBatch>,
}
