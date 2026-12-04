//! Snapshots of a host-owned MySQL-family table and its single reviewed edit.
use crate::{MysqlCatalogError, MysqlCatalogSource, Value};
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
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlTableField {
    pub name: String,
    pub native_type: String,
    pub editable: bool,
    pub nullable: bool,
    pub edit_kind: Option<MysqlTableEditKind>,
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
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlTableSnapshot {
    pub source: MysqlCatalogSource,
    pub data_id: String,
    pub object_name: String,
    pub version: u32,
    pub columns: Vec<MysqlTableField>,
    /// None represents an unavailable cell. SQL NULL is encoded as Value::Null.
    pub rows: Vec<Vec<Option<Value>>>,
    pub page: u32,
    pub has_next: bool,
    pub has_previous: bool,
    pub key_column: Option<usize>,
    pub read_only_reason: Option<String>,
    pub draft: Option<MysqlTableDraft>,
    pub receipt: Option<MysqlTableReceipt>,
    pub read_error: Option<MysqlCatalogError>,
}

#[derive(Clone, Copy, Debug, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MysqlTableDirection {
    Refresh,
    Next,
    Previous,
}

#[derive(Clone, Copy, Debug, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MysqlTableResolution {
    Discard,
    Rebase,
    Archive,
}
