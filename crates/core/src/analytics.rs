use crate::{Column, DuckdbSourceKind, DuckdbSourceTable, Row};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnalyticsInput {
    pub kind: DuckdbSourceKind,
    pub alias: String,
    pub columns: Vec<Column>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsDataset {
    pub kind: DuckdbSourceKind,
    pub alias: String,
    pub columns: Vec<Column>,
    pub rows: u32,
    pub encoded_bytes: u32,
    pub name: String,
    pub path: String,
    pub table: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsSelection {
    pub selection_id: String,
    pub kind: DuckdbSourceKind,
    pub name: String,
    pub path: String,
    pub tables: Vec<DuckdbSourceTable>,
    pub tables_limited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsReview {
    pub review_id: String,
    pub selection_id: String,
    pub kind: DuckdbSourceKind,
    pub name: String,
    pub path: String,
    pub table: Option<String>,
    pub columns: Vec<Column>,
    pub schema_matches: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnalyticsConfig {
    pub left_key: String,
    pub right_key: String,
    pub group: String,
    pub measure: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsOutput {
    pub config: AnalyticsConfig,
    pub joined_columns: Vec<Column>,
    pub joined_rows: Vec<Row>,
    pub chart_columns: Vec<Column>,
    pub chart_rows: Vec<Row>,
    pub joined_sql: String,
    pub chart_sql: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticsOperation {
    Copy,
    Join,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticsJobState {
    Running,
    Cancelling,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsJob {
    pub id: String,
    pub operation: AnalyticsOperation,
    pub state: AnalyticsJobState,
    pub kind: Option<DuckdbSourceKind>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnalyticsDefinition {
    pub id: String,
    pub name: String,
    pub inputs: Vec<AnalyticsInput>,
    pub config: AnalyticsConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsSnapshot {
    pub duckdb_version: String,
    pub workspace_id: String,
    pub revision: u32,
    pub datasets: Vec<AnalyticsDataset>,
    pub definition: Option<AnalyticsDefinition>,
    pub job: Option<AnalyticsJob>,
    pub output: Option<AnalyticsOutput>,
}
