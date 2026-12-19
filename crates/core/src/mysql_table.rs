//! Snapshots of a host-owned MySQL-family table and its reviewed edits.
use crate::{MysqlCatalogError, MysqlCatalogSource, TableEditAction, TableQuery, Value};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MysqlTableEditKind {
    Int64,
    #[serde(rename = "uint64")]
    UInt64,
    Decimal,
    Text,
    Date,
    Datetime,
    Time,
    Boolean,
    Enum,
    Json,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlTableField {
    pub name: String,
    pub native_type: String,
    pub editable: bool,
    pub nullable: bool,
    pub edit_kind: Option<MysqlTableEditKind>,
    pub comparable: bool,
    pub insertable: bool,
    pub has_default: bool,
    pub options: Vec<String>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlTableDraft {
    pub row: Vec<Option<Value>>,
    pub column: usize,
    pub proposed: Value,
    pub review_id: Option<String>,
    pub sql: Option<String>,
    pub bindings: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MysqlTableOutcome {
    Committed,
    Conflict,
    Denied,
    Failed,
    OutcomeUnknown,
    Archived,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MysqlTableObservation {
    Proposed,
    Original,
    Different,
    Missing,
    Unavailable,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlTableReceipt {
    pub state: MysqlTableOutcome,
    pub review_id: String,
    pub message: String,
    pub code: Option<u16>,
    pub sqlstate: Option<String>,
    pub current: Option<Vec<Option<Value>>>,
    pub observed: bool,
    pub verification: Option<MysqlTableObservation>,
    pub verification_session: Option<String>,
    pub affected_rows: Option<usize>,
    pub change_id: Option<String>,
    pub observations: Vec<MysqlGridObservation>,
}

#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MysqlGridFieldEdit {
    pub column: usize,
    pub value: Value,
}

#[derive(Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum MysqlGridEdit {
    Update {
        row: usize,
        field: MysqlGridFieldEdit,
    },
    Insert {
        fields: Vec<MysqlGridFieldEdit>,
    },
    Delete {
        rows: Vec<usize>,
    },
    Discard {
        change_id: String,
    },
    UndoDelete {
        change_id: String,
    },
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlGridChange {
    pub id: String,
    pub action: TableEditAction,
    pub original: Option<Vec<Option<Value>>>,
    pub fields: Vec<MysqlGridFieldEdit>,
    pub sql: Option<String>,
    pub bindings: Vec<Value>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlGridBatch {
    pub review_id: Option<String>,
    pub changes: Vec<MysqlGridChange>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlGridObservation {
    pub change_id: String,
    pub state: MysqlTableObservation,
    pub current: Option<Vec<Option<Value>>>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlTableSnapshot {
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
    pub source: MysqlCatalogSource,
    pub data_id: String,
    pub object_name: String,
    pub version: u32,
    pub columns: Vec<MysqlTableField>,
    pub column_options: Vec<String>,
    pub column_limit: usize,
    /// None represents an unavailable cell. SQL NULL is encoded as Value::Null.
    pub rows: Vec<Vec<Option<Value>>>,
    pub page: u32,
    pub has_next: bool,
    pub has_previous: bool,
    pub key_column: Option<usize>,
    pub key_columns: Vec<usize>,
    pub can_insert: bool,
    pub can_delete: bool,
    pub query: TableQuery,
    pub batch: Option<MysqlGridBatch>,
    pub read_only_reason: Option<String>,
    pub draft: Option<MysqlTableDraft>,
    pub receipt: Option<MysqlTableReceipt>,
    pub read_error: Option<MysqlCatalogError>,
}

#[derive(Clone, Debug, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MysqlTableDirection {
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

#[derive(Clone, Copy, Debug, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MysqlTableResolution {
    Discard,
    DiscardConflict,
    Rebase,
    Archive,
    Resume,
}
