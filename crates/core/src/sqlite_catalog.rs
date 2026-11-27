use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteCatalogDirection {
    First,
    Previous,
    Next,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteObjectKind {
    Table,
    View,
    Virtual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteColumnKind {
    Ordinary,
    Hidden,
    GeneratedVirtual,
    GeneratedStored,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteCatalogObject {
    pub object_id: String,
    pub name: String,
    pub kind: SqliteObjectKind,
    pub strict: bool,
    pub without_rowid: bool,
    pub column_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteCatalogColumn {
    pub cid: i32,
    pub name: String,
    pub declared_type: String,
    pub not_null: bool,
    pub pk_position: u32,
    pub kind: SqliteColumnKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteCatalogObjects {
    pub session_id: String,
    pub page_id: String,
    pub schema_version: i32,
    pub offset: u32,
    pub has_previous: bool,
    pub has_next: bool,
    pub objects: Vec<SqliteCatalogObject>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteCatalogColumns {
    pub session_id: String,
    pub page_id: String,
    pub object_id: String,
    pub columns_page_id: String,
    pub schema_version: i32,
    pub offset: u32,
    pub has_previous: bool,
    pub has_next: bool,
    pub columns: Vec<SqliteCatalogColumn>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SqliteCatalogErrorKind {
    Closed,
    Changed,
    Stale,
    Limit,
    Busy,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SqliteCatalogError {
    pub kind: SqliteCatalogErrorKind,
    pub message: String,
    pub code: Option<i32>,
    pub symbol: Option<String>,
}
