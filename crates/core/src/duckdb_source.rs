use crate::{
    Column, Row, TableApplyReceipt, TableChangeReview, TableColumnInfo, TableDraft,
    TableEditAction, TableEditRequest, TableFieldEdit, TableQuery, TableVerification, Value,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DuckdbSourceKind {
    Database,
    Parquet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DuckdbSourceErrorKind {
    Missing,
    Replaced,
    Protected,
    Invalid,
    Permission,
    Stale,
    Busy,
    Limit,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbSourceError {
    pub kind: DuckdbSourceErrorKind,
    pub message: String,
    pub native_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbSourceChoice {
    pub selection_id: String,
    pub kind: DuckdbSourceKind,
    pub name: String,
    pub path: String,
    pub can_write: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbSourceTable {
    pub table_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbDataRelation {
    pub table_id: String,
    pub schema: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbSourceReceipt {
    pub session_id: String,
    pub selection_id: String,
    pub request_id: String,
    pub kind: DuckdbSourceKind,
    pub name: String,
    pub path: String,
    pub database_name: String,
    pub duckdb_version: String,
    pub tables: Vec<DuckdbSourceTable>,
    pub tables_limited: bool,
    #[serde(default)]
    pub data_tables: Vec<DuckdbDataRelation>,
    #[serde(default)]
    pub data_tables_limited: bool,
    #[serde(default)]
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbSourcePreview {
    pub session_id: String,
    pub table_id: Option<String>,
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    pub limited: bool,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbDataPage {
    /// Exact filtered count, returned only for an explicit count request.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub row_count: Option<String>,
    /// Zero-based position of the first row in the filtered order, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub row_start: Option<u32>,
    /// Approximate unfiltered rows from DuckDB's table statistics, shown as "about".
    /// Never used for page arithmetic. Absent while a filter applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub estimate: Option<String>,
    /// The page was read backwards from the end and its position is unknown.
    pub from_end: bool,
    /// A cancel stopped the read or count, and this is the page that was already shown.
    pub stopped: bool,
    /// A save or discard took effect, and the rows could not be read again within the
    /// 5-second bound of that refresh: the page is empty until the rows are read again.
    pub rows_unread: bool,
    /// The order ends in a primary key or DuckDB row identifier: Last, Previous and
    /// going to a key read by key at any depth, without a count.
    pub keyed_paging: bool,
    pub session_id: String,
    pub table_id: Option<String>,
    pub data_id: String,
    pub version: u32,
    pub page: u32,
    pub query: TableQuery,
    pub columns: Vec<TableColumnInfo>,
    pub column_options: Vec<String>,
    pub column_limit: usize,
    pub key_columns: Vec<i16>,
    pub rows: Vec<Row>,
    pub row_ids: Vec<String>,
    pub has_next: bool,
    pub has_previous: bool,
    pub limited: bool,
    pub can_write: bool,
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
pub enum DuckdbDataCommand {
    /// Opens the tab and reads its first page, and counts when the table is small.
    /// With a token the read has no deadline and `Cancel` stops it; without one it stops
    /// after 5 s.
    Open {
        table_id: Option<String>,
        #[serde(default)]
        #[ts(optional)]
        token: Option<String>,
    },
    Page {
        version: u32,
        direction: DuckdbDataDirection,
        /// Identifies this read for `Cancel`. Without a token the read stops after 5 s.
        #[serde(default)]
        #[ts(optional)]
        token: Option<String>,
    },
    Query {
        version: u32,
        query: TableQuery,
        #[serde(default)]
        #[ts(optional)]
        token: Option<String>,
    },
    /// Interrupts the running read or count started with this token.
    Cancel {
        token: String,
    },
    Columns {
        version: u32,
        columns: Vec<String>,
        query: TableQuery,
        #[serde(default)]
        #[ts(optional)]
        token: Option<String>,
    },
    Stage {
        version: u32,
        changes: Vec<TableEditRequest>,
    },
    Review {
        version: u32,
    },
    Apply {
        review_id: String,
    },
    Discard {
        version: u32,
        change_id: Option<String>,
    },
    Verify {
        review_id: String,
    },
    Close,
}

/// One Table Data navigation step on a DuckDB source.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DuckdbDataDirection {
    First,
    /// The final rows, read backwards when the order has a key; otherwise after a count.
    Last,
    Next,
    Previous,
    Refresh,
    /// Starts at this zero-based row. Deep positions read slowly and can be cancelled.
    Seek(u32),
    /// Goes to the row with these primary key values, one per key column.
    Key(Vec<Value>),
    /// Counts the matching rows exactly.
    Count,
}

/// Internal stdio worker input generated from a desktop-owned captured row.
#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct DuckdbWriteChange {
    pub id: String,
    pub action: TableEditAction,
    pub fields: Vec<TableFieldEdit>,
    pub original: Option<Row>,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct DuckdbWritePlan {
    pub schema: String,
    pub table: String,
    pub definition: String,
    pub changes: Vec<DuckdbWriteChange>,
}

#[derive(Deserialize, Serialize)]
pub enum DuckdbWriteApplied {
    Committed,
    Conflict {
        index: usize,
        current: Option<Row>,
    },
    RolledBack {
        native_type: Option<String>,
        message: String,
    },
    Unknown {
        native_type: Option<String>,
        message: String,
    },
}
