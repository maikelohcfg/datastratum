use crate::{Row, Value};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FilterOperator {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    IsNull,
    IsNotNull,
    Contains,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableFilter {
    pub column: i16,
    pub operator: FilterOperator,
    pub value: Option<Value>,
}

impl std::fmt::Debug for TableFilter {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("TableFilter")
            .field("column", &self.column)
            .field("operator", &self.operator)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableSort {
    pub column: i16,
    pub descending: bool,
    pub nulls_first: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableQuery {
    pub filters: Vec<TableFilter>,
    pub order: Vec<TableSort>,
    pub limit: u16,
}

impl Default for TableQuery {
    fn default() -> Self {
        Self {
            filters: Vec::new(),
            order: Vec::new(),
            limit: 100,
        }
    }
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableColumnInfo {
    pub number: i16,
    pub name: String,
    pub native_type: String,
    pub comparable: bool,
    pub nullable: bool,
    pub has_default: bool,
    pub generated: bool,
    pub identity: bool,
    pub insertable: bool,
    pub updatable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enum_options: Option<Vec<String>>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableForeignKeyInfo {
    pub id: u32,
    pub name: String,
    pub columns: Vec<i16>,
    pub target_schema: String,
    pub target_table: String,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableDataInfo {
    pub tab_id: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub schema: String,
    pub name: String,
    pub kind: String,
    pub role: String,
    pub columns: Vec<TableColumnInfo>,
    pub key_columns: Vec<i16>,
    pub foreign_keys: Vec<TableForeignKeyInfo>,
    pub can_insert: bool,
    pub can_update: bool,
    pub can_delete: bool,
    pub read_only_reason: Option<String>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableDataRow {
    /// This handle refers to the captured native row on this tab.
    pub row_id: String,
    pub values: Row,
    pub has_edit_identity: bool,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableDataPage {
    /// Exact filtered count, returned only for an explicit count request.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub row_count: Option<String>,
    pub rows: Vec<TableDataRow>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
    /// Reads the rows before this page, backwards. Absent when the page starts at the first row.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub previous_cursor: Option<String>,
    /// The page starts at the first row of the query.
    pub at_start: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub paging: Option<TablePaging>,
    /// About how many rows the query returns, from the database's statistics. Shown only,
    /// never used to number pages. First pages only, where statistics exist.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub estimate: Option<String>,
}

/// How Table Data pages a relation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TablePaging {
    /// A primary or unique key completes the order: pages read forwards and backwards by key.
    Key,
    /// The engine's row identifier completes the order, for example PostgreSQL `ctid`.
    RowId,
    /// Rows are skipped by position, which gets slower with depth.
    Offset,
}

#[derive(Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TableReadError {
    SessionClosed { message: String },
    ReadFailed { message: String },
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableNavigation {
    pub table: TableDataInfo,
    pub query: TableQuery,
}

#[derive(Clone, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableFieldEdit {
    pub column: i16,
    /// PostgreSQL text input. None is SQL NULL. An empty string is a text value.
    pub value: Option<String>,
}

#[derive(Clone, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum TableEditRequest {
    Insert {
        change_id: String,
        fields: Vec<TableFieldEdit>,
        default_values: bool,
    },
    Update {
        row_id: String,
        fields: Vec<TableFieldEdit>,
    },
    Delete {
        row_id: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TableEditAction {
    Insert,
    Update,
    Delete,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableStagedChange {
    pub id: String,
    pub action: TableEditAction,
    pub fields: Vec<TableFieldEdit>,
    pub original: Option<Row>,
    pub default_values: bool,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableDraft {
    pub version: u32,
    pub changes: Vec<TableStagedChange>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableReviewParameter {
    pub label: String,
    pub native_type: String,
    pub value: Option<String>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableReviewStatement {
    pub change_id: String,
    pub sql: String,
    pub parameters: Vec<TableReviewParameter>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableChangeReview {
    pub id: String,
    pub version: u32,
    pub tab_id: String,
    pub statements: Vec<TableReviewStatement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TableApplyState {
    Applying,
    Committed,
    Conflict,
    Rejected,
    RolledBack,
    Aborted,
    CommitUnknown,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableApplyReceipt {
    pub review_id: String,
    pub state: TableApplyState,
    pub affected_rows: Vec<String>,
    pub change_id: Option<String>,
    pub sqlstate: Option<String>,
    pub message: Option<String>,
    /// None means an independent current-row read was unavailable. A missing
    /// or invisible row has current_read=true and current_row=None.
    pub current_row: Option<Row>,
    pub current_read: bool,
    pub current_version: Option<String>,
    pub original_version: Option<String>,
    pub matched_rows: Option<String>,
    pub audit_recorded: bool,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableObservation {
    pub change_id: String,
    pub key_description: String,
    pub checked: bool,
    pub current: Option<Row>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TableVerification {
    pub review_id: String,
    pub session_id: String,
    pub observations: Vec<TableObservation>,
}
