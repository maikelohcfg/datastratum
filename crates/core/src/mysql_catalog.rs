use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MysqlCatalogSource {
    pub connection_id: String,
    pub connection_revision: u32,
    pub session_id: String,
    pub database: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlCatalogObject {
    pub name: String,
    pub object_type: String,
    pub engine: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlCatalogColumn {
    pub ordinal: u32,
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub primary_key_ordinal: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlCatalogObjects {
    pub source: MysqlCatalogSource,
    pub page_id: String,
    pub after: Option<String>,
    pub next_after: Option<String>,
    pub objects: Vec<MysqlCatalogObject>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlCatalogColumns {
    pub source: MysqlCatalogSource,
    pub page_id: String,
    pub object: MysqlCatalogObject,
    pub after: Option<u32>,
    pub next_after: Option<u32>,
    pub columns: Vec<MysqlCatalogColumn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MysqlCatalogErrorKind {
    Denied,
    Read,
    Limit,
    Gone,
    StalePage,
    Revised,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlCatalogError {
    pub kind: MysqlCatalogErrorKind,
    pub message: String,
    pub code: Option<u16>,
    pub sqlstate: Option<String>,
}
