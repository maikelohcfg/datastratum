//! Contracts for reviewed data copies and schema-and-data migrations.
use crate::DiagramObjectRef;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const MOVEMENT_MAX_TABLES: usize = 64;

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
    /// Opaque binding for a saved network connection route and database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub setup_binding: Option<String>,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MovementWriteMode {
    #[default]
    Append,
    InsertMissing,
    Upsert,
    UpdateOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementRowDisposition {
    Inserted,
    Updated,
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MovementTableAction {
    Copy,
    Create,
    Skip,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementTableRequest {
    pub source: DiagramObjectRef,
    pub destination: Option<DiagramObjectRef>,
    pub action: MovementTableAction,
    pub mappings: Option<Vec<MovementColumnMapping>>,
    #[serde(default)]
    pub write_mode: MovementWriteMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub match_columns: Option<Vec<String>>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub tables: Option<Vec<MovementTableRequest>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub resume_from: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementColumnInfo {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub writable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub updatable: Option<bool>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tables: Option<Vec<MovementTableReview>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub setup_available: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementSetupEndpoint {
    pub engine: MovementEngine,
    pub name: String,
    pub database: String,
    pub environment: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementSetupSummary {
    pub id: String,
    pub revision: u32,
    pub name: String,
    pub source: MovementSetupEndpoint,
    pub destination: MovementSetupEndpoint,
    pub table_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementSetupDraft {
    pub setup: MovementSetupSummary,
    pub review: MovementReview,
    pub changed_tables: Vec<DiagramObjectRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementTableReview {
    pub table: MovementTableRequest,
    pub source_columns: Vec<MovementColumnInfo>,
    pub destination_columns: Vec<MovementColumnInfo>,
    pub mappings: Vec<MovementMappingReview>,
    pub match_columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub match_candidates: Option<Vec<Vec<String>>>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tables: Option<Vec<MovementTableReceipt>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resumable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verification_target: Option<MovementVerificationTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub destination_observation: Option<MovementDestinationObservation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementVerificationTarget {
    pub engine: MovementEngine,
    pub database: String,
    pub object: DiagramObjectRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementDestinationObservation {
    pub matched: u32,
    pub different: u32,
    pub missing: u32,
    pub observed_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MovementTablePhase {
    Pending,
    Running,
    Verified,
    Failed,
    Partial,
    Stopped,
    OutcomeUnknown,
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementTableReceipt {
    pub source: DiagramObjectRef,
    pub destination: Option<DiagramObjectRef>,
    pub phase: MovementTablePhase,
    pub rows_inserted: String,
    pub rows_updated: String,
    pub rows_skipped: String,
    pub rows_verified: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MovementHistory {
    /// Unix milliseconds. Older receipts do not record their start time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub started_at_ms: Option<u64>,
    pub mode: MovementMode,
    pub source: String,
    pub destination: String,
    pub receipt: MovementReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub request: Option<MovementRequest>,
}
