//! Bounded PostgreSQL administration observations from a dedicated read-only transaction.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AdminSource {
    pub connection_id: String,
    pub connection_revision: u32,
    pub session_id: String,
    pub database: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AdminServer {
    pub database: String,
    pub login: String,
    pub role: String,
    pub version: String,
    pub version_number: String,
    pub encoding: String,
    pub time_zone: String,
    pub started_at: String,
    pub in_recovery: bool,
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AdminSession {
    pub pid: i32,
    pub login: String,
    pub is_self: bool,
    pub readable: bool,
    pub state: Option<String>,
    pub wait_type: Option<String>,
    pub wait_event: Option<String>,
    pub started_at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AdminScopeKind {
    Database,
    Schema,
    Table,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AdminPrivilege {
    pub name: String,
    pub granted: bool,
    pub column_grant: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AdminScope {
    pub kind: AdminScopeKind,
    pub oid: u32,
    pub schema: Option<String>,
    pub name: String,
    pub privileges: Vec<AdminPrivilege>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AdminErrorKind {
    Denied,
    Stale,
    Unavailable,
    Timeout,
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AdminError {
    pub kind: AdminErrorKind,
    pub message: String,
    pub sqlstate: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AdminReadError {
    pub kind: AdminErrorKind,
    pub message: String,
    pub sqlstate: Option<String>,
    pub retain_for_observation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AdminData {
    pub observed_at: String,
    pub backend_pid: i32,
    pub server: AdminServer,
    pub sessions: Vec<AdminSession>,
    pub sessions_limited: bool,
    pub sessions_error: Option<AdminError>,
    pub scopes: Vec<AdminScope>,
    pub scopes_limited: bool,
    pub scopes_error: Option<AdminError>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AdminObservation {
    pub source: AdminSource,
    pub observation_id: String,
    pub data: AdminData,
}
