//! Desktop review of external MCP clients and bounded PostgreSQL metadata grants.
use crate::AiColumn;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpPending {
    pub id: String,
    pub label: String,
    pub key_fingerprint: String,
    pub remaining_seconds: u32,
    pub attempts_left: u32,
    pub client_key_fingerprint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpGrant {
    pub connection_name: String,
    pub connection_revision: String,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub role: String,
    pub columns: Vec<String>,
    pub expires_at: String,
    pub reconnect: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpClient {
    pub id: String,
    pub label: String,
    pub key_fingerprint: String,
    pub client_key_fingerprint: Option<String>,
    pub connected: bool,
    pub status: String,
    pub grant: Option<McpGrant>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpScope {
    pub id: String,
    pub connection_name: String,
    pub connection_revision: String,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub role: String,
    pub columns: Vec<AiColumn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpClientsState {
    pub configuration: Option<String>,
    pub message: String,
    pub pending: Vec<McpPending>,
    pub clients: Vec<McpClient>,
    pub activity: Vec<String>,
}
