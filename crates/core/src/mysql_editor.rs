use crate::{EditorRange, EditorScope, EditorState, EditorTransaction, MysqlCatalogSource};
use serde::Serialize;
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlEditorOutlineEntry {
    pub range: EditorRange,
    pub core_from: u32,
    pub core_to: u32,
    pub through: u32,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlEditorOutline {
    pub entries: Vec<MysqlEditorOutlineEntry>,
    pub directives: Vec<[u32; 2]>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlResultSummary {
    pub rows: String,
    pub pages: u32,
    pub limited: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlEditorStatement {
    pub range: EditorRange,
    pub state: EditorState,
    pub results: Vec<MysqlResultSummary>,
    pub affected_rows: Option<String>,
    pub code: Option<u16>,
    pub sqlstate: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlEditorBatch {
    pub id: String,
    pub scope: EditorScope,
    pub active: bool,
    pub cancel_requested: bool,
    pub cancel_message: Option<String>,
    pub statements: Vec<MysqlEditorStatement>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlEditorSnapshot {
    pub source: MysqlCatalogSource,
    pub editor_id: String,
    pub available: bool,
    pub sql_mode: Option<String>,
    pub autocommit: Option<bool>,
    pub transaction: EditorTransaction,
    pub batch: Option<MysqlEditorBatch>,
}
