use crate::{Column, Row};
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DuckdbSourceTable {
    pub table_id: String,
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
