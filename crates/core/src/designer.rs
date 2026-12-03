//! Types for reviewing and verifying PostgreSQL table creation and additive table DDL.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerSource {
    pub connection_id: String,
    pub connection_revision: u32,
    pub session_id: String,
    pub database: String,
    pub schema: String,
    pub table: String,
}

/// PostgreSQL column types the designer can create. Length, precision and scale travel
/// beside the type and are validated natively.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DesignerType {
    Text,
    Bigint,
    Integer,
    Boolean,
    Smallint,
    Numeric,
    Real,
    DoublePrecision,
    Varchar,
    Char,
    Date,
    Time,
    Timestamp,
    Timestamptz,
    Uuid,
    Json,
    Jsonb,
    Bytea,
}

/// A column default the designer can emit. Literals are parsed for the column type and
/// quoted natively; the remaining variants are the only expressions offered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum DesignerDefault {
    Literal(String),
    Now,
    CurrentDate,
    RandomUuid,
    Null,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DesignerIdentity {
    Always,
    ByDefault,
}

/// One column of a table the designer creates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerColumnDraft {
    pub name: String,
    pub data_type: DesignerType,
    #[serde(default)]
    pub length: Option<u32>,
    #[serde(default)]
    pub precision: Option<u32>,
    #[serde(default)]
    pub scale: Option<u32>,
    pub nullable: bool,
    #[serde(default)]
    pub default: Option<DesignerDefault>,
    #[serde(default)]
    pub identity: Option<DesignerIdentity>,
}

/// A primary key or unique constraint over one or more drafted columns, in key order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerKey {
    pub name: Option<String>,
    pub columns: Vec<String>,
}

/// A complete new table. The schema and table names come from the designer source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerTableDraft {
    pub columns: Vec<DesignerColumnDraft>,
    pub primary_key: Option<DesignerKey>,
    #[serde(default)]
    pub uniques: Vec<DesignerKey>,
    #[serde(default)]
    pub comment: Option<String>,
}

/// Either one nullable column added to the existing table (`column`, `data_type` and
/// their parameters), or, when `create` is present, a whole new table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerDraft {
    pub column: String,
    pub data_type: DesignerType,
    pub unique_name: Option<String>,
    #[serde(default)]
    pub length: Option<u32>,
    #[serde(default)]
    pub precision: Option<u32>,
    #[serde(default)]
    pub scale: Option<u32>,
    #[serde(default)]
    pub default: Option<DesignerDefault>,
    #[serde(default)]
    pub create: Option<DesignerTableDraft>,
}

impl DesignerDraft {
    /// One nullable column added to an existing table, without parameters or a default.
    pub fn add_column(column: &str, data_type: DesignerType, unique_name: Option<&str>) -> Self {
        Self {
            column: column.into(),
            data_type,
            unique_name: unique_name.map(str::to_owned),
            length: None,
            precision: None,
            scale: None,
            default: None,
            create: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerColumn {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub expression: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerDefinition {
    pub kind: String,
    pub name: String,
    pub definition: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerBaseline {
    pub database: String,
    pub schema: String,
    pub table: String,
    pub login: String,
    pub role: String,
    pub server_version: String,
    pub fingerprint: String,
    pub can_alter: bool,
    pub max_identifier_bytes: u32,
    pub columns: Vec<DesignerColumn>,
    pub definitions: Vec<DesignerDefinition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DesignerPhase {
    Draft,
    Reviewed,
    Applying,
    Committing,
    Committed,
    Unknown,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DesignerVerification {
    Unchecked,
    Expected,
    Original,
    Different,
    WriterActive,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DesignerErrorKind {
    Expired,
    Invalid,
    Stale,
    Denied,
    Busy,
    Unavailable,
    Limit,
    Database,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerError {
    pub kind: DesignerErrorKind,
    pub message: String,
    pub sqlstate: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerView {
    pub source: DesignerSource,
    pub baseline_id: String,
    pub review_id: Option<String>,
    pub phase: DesignerPhase,
    pub draft: Option<DesignerDraft>,
    pub sql: Vec<String>,
    pub baseline: DesignerBaseline,
    pub verification: DesignerVerification,
    pub observed: Option<DesignerBaseline>,
    pub error: Option<DesignerError>,
}
