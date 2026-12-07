use crate::{EditorRange, EditorScope, EditorState, EditorTransaction, SqliteFileAccess};
use serde::Serialize;
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteEditorResult {
    pub rows: String,
    pub pages: u32,
    pub limited: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub retention_warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteEditorStatement {
    pub range: EditorRange,
    pub state: EditorState,
    pub result: Option<SqliteEditorResult>,
    pub affected_rows: Option<String>,
    pub code: Option<i32>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteEditorBatch {
    pub id: String,
    pub scope: EditorScope,
    pub active: bool,
    pub cancel_requested: bool,
    pub statements: Vec<SqliteEditorStatement>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteEditorSnapshot {
    pub session_id: String,
    pub request_id: String,
    pub editor_id: String,
    pub access: SqliteFileAccess,
    pub available: bool,
    pub autocommit: Option<bool>,
    pub transaction: EditorTransaction,
    pub batch: Option<SqliteEditorBatch>,
}
