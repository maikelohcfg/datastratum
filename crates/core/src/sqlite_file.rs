use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteFileIntent {
    Open,
    Create,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteFileAccess {
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteFileErrorKind {
    Missing,
    Replaced,
    Protected,
    Invalid,
    Permission,
    Occupied,
    Uncertain,
    Unavailable,
    Stale,
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteFileChoice {
    pub selection_id: String,
    pub intent: SqliteFileIntent,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteFileError {
    pub kind: SqliteFileErrorKind,
    pub message: String,
    pub code: Option<i32>,
    pub symbol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteFileReceipt {
    pub session_id: String,
    pub selection_id: String,
    pub request_id: String,
    pub name: String,
    pub path: String,
    pub access: SqliteFileAccess,
    pub sqlite_version: String,
    pub size_bytes: String,
    pub created: bool,
    /// Only set for the host's disposable example, never inferred from a file name.
    #[serde(default)]
    pub sample: bool,
}
