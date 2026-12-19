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
    /// Rows copied, as a decimal string.
    pub rows: String,
    /// Disk the copy takes in the workspace file, when the workspace is on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stored_bytes: Option<String>,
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
    /// Rows the source holds according to its metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub estimated_rows: Option<String>,
    /// Disk the copy is expected to take, estimated from the source's metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub needed_bytes: Option<String>,
    /// Disk left for copies: the workspace budget less what it uses, and no more than
    /// the free disk space less a reserve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub available_bytes: Option<String>,
    /// False when the estimate is larger than the space left. This only warns: the
    /// estimate can be several times the stored size, and the copy stops at the budget.
    pub fits: bool,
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
    /// All rows the join matched. `joined_rows` holds at most the first 1,000.
    pub matched_rows: String,
    /// `joined_rows` stops before a row that holds a value too large to show.
    #[serde(default)]
    pub joined_value_too_large: bool,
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
    /// Rows copied so far by a running copy, as a decimal string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub copied_rows: Option<String>,
    /// The rows the source was expected to hold when the copy started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_rows: Option<String>,
}

/// Where the workspace keeps its copies and how much disk it may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsStorage {
    pub used_bytes: String,
    pub budget_bytes: String,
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
    /// Absent when the workspace is held in memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub storage: Option<AnalyticsStorage>,
}
