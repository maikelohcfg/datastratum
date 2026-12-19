//! File-bound rows and receipts for a single reviewed SQLite integer edit.
use crate::{
    SqliteCatalogError, SqliteFileAccess, SqliteObjectKind, TableApplyReceipt, TableChangeReview,
    TableDraft, TableEditRequest, TableQuery, TableVerification, Value,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteTableField {
    pub name: String,
    pub declared_type: String,
    pub editable: bool,
    pub nullable: bool,
    pub has_default: bool,
    pub insertable: bool,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteTableRow {
    pub row_id: String,
    pub read_only_reason: Option<String>,
    /// An absent cell exceeded the capture budget. SQL NULL is Value::Null.
    pub values: Vec<Option<Value>>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteTableDraft {
    pub row: Vec<Value>,
    pub column: usize,
    pub integer: String,
    pub review_id: Option<String>,
    pub sql: Option<String>,
    pub bindings: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteTableOutcome {
    Committed,
    Conflict,
    RolledBack,
    Failed,
    OutcomeUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteTableObservation {
    Proposed,
    Original,
    Different,
    Missing,
    Unavailable,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteTableReceipt {
    pub state: SqliteTableOutcome,
    pub review_id: String,
    pub message: String,
    pub code: Option<i32>,
    pub current: Option<Vec<Value>>,
    pub verification: Option<SqliteTableObservation>,
    pub verification_session: Option<String>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteTableSnapshot {
    /// Exact filtered count, returned only for an explicit count request.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub row_count: Option<String>,
    /// Zero-based position of the first row in the filtered order, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub row_start: Option<u32>,
    /// The page was read from the end and is the final page; its distance
    /// from the start is unknown until a count.
    pub from_end: bool,
    /// The tab holds no rows yet: it was opened, or a save, apply or
    /// resolution changed the table. The window reads them with a read token,
    /// so the read can run as long as it needs and be cancelled.
    pub needs_read: bool,
    /// Approximate total from the database's statistics. Shown as "about",
    /// never used for page arithmetic.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub estimate: Option<String>,
    pub session_id: String,
    pub request_id: String,
    pub data_id: String,
    pub object_name: String,
    pub object_kind: SqliteObjectKind,
    pub schema_version: i32,
    pub access: SqliteFileAccess,
    pub version: u32,
    pub columns: Vec<SqliteTableField>,
    pub column_options: Vec<String>,
    pub column_limit: usize,
    pub key_columns: Vec<usize>,
    pub rows: Vec<SqliteTableRow>,
    pub page: u32,
    pub has_next: bool,
    pub has_previous: bool,
    pub limited: bool,
    pub read_only_reason: Option<String>,
    pub draft: Option<SqliteTableDraft>,
    pub receipt: Option<SqliteTableReceipt>,
    pub read_error: Option<SqliteCatalogError>,
    pub query: TableQuery,
    pub can_delete: bool,
    pub batch: TableDraft,
    pub batch_review: Option<TableChangeReview>,
    pub batch_receipt: Option<TableApplyReceipt>,
    pub batch_verification: Option<TableVerification>,
}

#[derive(Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SqliteGridCommand {
    Query {
        query: TableQuery,
    },
    Columns {
        columns: Vec<String>,
        query: TableQuery,
    },
    Stage {
        changes: Vec<TableEditRequest>,
    },
    Review,
    Apply {
        review_id: String,
    },
    Discard {
        change_id: Option<String>,
    },
    Verify {
        review_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteTableDirection {
    First,
    Count(String),
    CancelCount(String),
    Seek(u32),
    Refresh,
    Next,
    Previous,
    /// Read the final page from the end, without a count.
    Last,
    /// Start at the row with these key values, in key column order. A table
    /// without a declared key may accept its row identifier instead.
    GoToKey(Vec<Value>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteTableResolution {
    Discard,
    Rebase,
}
