//! Desktop review of external MCP clients submitting their own SQL to the
//! restricted read service.
use crate::{
    ProfileEnvironment, RestrictedEngine, RestrictedIdentity, RestrictedReadCaps,
    RestrictedReadError, RestrictedReadResult, RestrictedTruncation,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A saved connection the operator may consider for an SQL query grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSqlConnection {
    pub id: String,
    pub revision: u32,
    pub name: String,
    pub engine: String,
    pub environment: ProfileEnvironment,
    pub database: String,
    /// Production is excluded until the operator enables this connection revision.
    pub production_enabled: bool,
    /// MongoDB, Redis and Valkey keep structured reads only.
    pub supported: bool,
}

/// The native observation the operator reviews before granting SQL access.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSqlReview {
    pub id: String,
    pub client_id: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub connection_name: String,
    pub environment: ProfileEnvironment,
    pub identity: RestrictedIdentity,
    pub warnings: Vec<String>,
    /// Eligibility under the current target and production policy. Elevated
    /// privileges require informed operator consent during issuance.
    pub grantable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSqlGrant {
    pub id: String,
    pub client_id: String,
    pub client_label: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub connection_name: String,
    pub engine: RestrictedEngine,
    pub environment: ProfileEnvironment,
    pub database: String,
    pub login: String,
    pub role: String,
    pub caps: RestrictedReadCaps,
    /// Release results inside the caps without a per-result desktop review.
    pub automatic_release: bool,
    pub duration: crate::McpGrantDuration,
    pub expires_at: Option<String>,
    /// active, suspended, expired, revoked, ended or stale
    pub status: String,
    pub warnings: Vec<String>,
    /// Failed statements since the grant began or was last resumed. In review
    /// mode the grant suspends when this reaches `failure_budget`.
    pub failures: u32,
    pub failure_budget: u32,
}

/// One executed statement or estimate awaiting (or past) the operator's decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSqlResult {
    pub id: String,
    pub grant_id: String,
    pub client_label: String,
    pub connection_name: String,
    /// execute or explain
    pub operation: String,
    pub sql: String,
    pub statement_digest: String,
    /// pendingReview, released, declined, dispatched, delivered, uncertain, withdrawn
    pub status: String,
    /// The exact UTF-8 JSON the client receives when released.
    pub payload_json: String,
    pub row_count: u32,
    pub truncated: Option<RestrictedTruncation>,
    pub result: Option<RestrictedReadResult>,
    pub plan_json: Option<String>,
    /// Native diagnostic for the operator. The client receives only its codes.
    pub error: Option<RestrictedReadError>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSqlState {
    pub connections: Vec<McpSqlConnection>,
    pub grants: Vec<McpSqlGrant>,
    pub results: Vec<McpSqlResult>,
    /// One line per restricted read call: digest, rows and outcome, never SQL text.
    pub activity: Vec<String>,
}
