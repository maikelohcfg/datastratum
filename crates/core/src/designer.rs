//! Types for reviewing and verifying additive PostgreSQL table DDL.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DesignerType {
    Text,
    Bigint,
    Integer,
    Boolean,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DesignerDraft {
    pub column: String,
    pub data_type: DesignerType,
    pub unique_name: Option<String>,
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
