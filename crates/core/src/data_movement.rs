//! Contracts for reviewed data copies and schema-and-data migrations.
use crate::DiagramObjectRef;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MovementMode {
    Copy,
    Migrate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MovementEngine {
    Postgres,
    Mysql,
    Mariadb,
    Sqlite,
    Duckdb,
    Parquet,
    Sqlserver,
    Mongodb,
    Redis,
    Valkey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementEndpointId {
    pub workspace_id: String,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementEndpoint {
    pub id: MovementEndpointId,
    pub engine: MovementEngine,
    pub name: String,
    pub database: String,
    pub environment: String,
    pub write_blocker: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementObjects {
    pub objects: Vec<DiagramObjectRef>,
    pub next_after: Option<DiagramObjectRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementColumnMapping {
    pub source: String,
    pub destination: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementRequest {
    pub mode: MovementMode,
    pub source: MovementEndpointId,
    pub source_objects: Vec<DiagramObjectRef>,
    pub destination: MovementEndpointId,
    pub destination_object: Option<DiagramObjectRef>,
    pub destination_namespace: Option<String>,
    /// None proposes exact-name mappings. Some is the operator's mapping.
    pub mappings: Option<Vec<MovementColumnMapping>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementColumnInfo {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub writable: bool,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementMappingReview {
    pub mapping: MovementColumnMapping,
    pub source_type: String,
    pub destination_type: String,
    pub issue: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementStep {
    pub description: String,
    pub statement: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementReview {
    pub id: String,
    pub request: MovementRequest,
    pub source: MovementEndpoint,
    pub destination: MovementEndpoint,
    pub source_columns: Vec<MovementColumnInfo>,
    pub destination_columns: Vec<MovementColumnInfo>,
    pub mappings: Vec<MovementMappingReview>,
    pub steps: Vec<MovementStep>,
    pub issues: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MovementPhase {
    Running,
    Verified,
    Failed,
    Partial,
    Stopped,
    OutcomeUnknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementReceipt {
    pub id: String,
    pub phase: MovementPhase,
    pub rows_committed: String,
    pub rows_verified: String,
    pub steps_committed: u32,
    pub steps_verified: u32,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementHistory {
    pub mode: MovementMode,
    pub source: String,
    pub destination: String,
    pub receipt: MovementReceipt,
}
