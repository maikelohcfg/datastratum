//! Desktop review of external MCP clients and bounded PostgreSQL metadata grants.
use crate::{AiColumn, SnapshotReceipt};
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub comparison: Option<McpComparisonGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub row_read: Option<McpRowGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub query: Option<McpQueryGrant>,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpComparisonReview {
    pub id: String,
    pub reference: SnapshotReceipt,
    pub target: SnapshotReceipt,
    pub result_json: String,
    pub can_propose: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpComparisonGrant {
    pub id: String,
    pub review: McpComparisonReview,
    pub expires_at: String,
    pub allow_proposal: bool,
    pub delivered: bool,
    pub opened: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpComparisonOpen {
    pub reference: SnapshotReceipt,
    pub target: SnapshotReceipt,
    pub plan_fingerprint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpRowScope {
    pub id: String,
    pub connection_name: String,
    pub connection_revision: String,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub role: String,
    pub primary_key: String,
    pub columns: Vec<AiColumn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpRowReview {
    pub id: String,
    pub scope: McpRowScope,
    pub columns: Vec<String>,
    pub after_key: Option<String>,
    pub limit: u32,
    pub result_json: String,
    pub row_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpRowGrant {
    pub id: String,
    pub expires_at: String,
    pub status: String,
    pub review: McpRowReview,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpQueryReview {
    pub id: String,
    pub scope: McpRowScope,
    pub columns: Vec<String>,
    pub after_key: String,
    pub sql: String,
    pub result_json: String,
    pub node_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpQueryGrant {
    pub id: String,
    pub expires_at: String,
    pub status: String,
    pub allow_editor: bool,
    pub review: McpQueryReview,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpQueryOpen {
    pub editor: crate::EditorSnapshot,
    pub sql: String,
    pub sql_fingerprint: String,
    pub session_id: String,
    pub connection_id: String,
    pub connection_revision: u32,
}
