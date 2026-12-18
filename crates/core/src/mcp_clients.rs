//! Desktop review of external MCP clients and bounded PostgreSQL metadata grants.
use crate::{AiColumn, SnapshotReceipt};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One assistant process asking to be paired. It never carries a code.
///
/// A request starts in `waiting`. Nothing is shown outside DataStratum until the
/// operator calls `mcp_clients_review`; the desktop then creates a six-digit code
/// and asks that exact bridge process to display it in its own window
/// (`codeShown`). The operator types it into `mcp_clients_confirm`. Closing the
/// bridge window or calling `mcp_clients_dismiss` keeps the request; only
/// `mcp_clients_reject` (or expiry, exhausted attempts or a disconnect) ends it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpPending {
    pub id: String,
    /// Untrusted presentation text from the client process.
    pub label: String,
    pub key_fingerprint: String,
    /// Seconds until this request ends if the operator does not decide.
    pub remaining_seconds: u32,
    /// Wrong codes still allowed for this request: three in total, shared by
    /// every code it shows. Review request never resets them. At most five
    /// codes are shown per request.
    pub attempts_left: u32,
    pub client_key_fingerprint: Option<String>,
    /// `waiting` (no code exists) or `codeShown` (the bridge window shows one).
    pub phase: String,
    /// Seconds left for the shown code. Null while `waiting`.
    pub code_remaining_seconds: Option<u32>,
    /// Equal for requests with the same client label, so they can be shown
    /// together. Each request still needs its own decision.
    pub group: String,
    /// Arrival order across all requests, oldest first.
    pub sequence: u32,
    /// The operator hid the in-app notice. The request is still pending.
    pub dismissed: bool,
}

/// How a pairing request ended, kept briefly so every window can close its
/// review with the right message. No code, key or client-supplied text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpPairingOutcome {
    pub request_id: String,
    /// `confirmed`, `rejected`, `expired`, `attemptsExhausted` or `disconnected`.
    pub outcome: String,
    /// The paired client's id. Present only when `confirmed`.
    pub client_id: Option<String>,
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

/// What the desktop's loopback endpoint verified about a signed-in session (ADR 0027).
/// Neither value is a credential, and neither comes from the assistant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSignedIn {
    /// The trust in `McpAssistantsState.trusts`.
    pub trust_id: String,
    /// The session of that trust. Not the session header value the assistant holds.
    pub session_id: String,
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
    /// Present only for a session signed in through the loopback endpoint. A label never
    /// says this: any assistant can choose any name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub signed_in: Option<McpSignedIn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub comparison: Option<McpComparisonGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub row_read: Option<McpRowGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub query: Option<McpQueryGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub change: Option<McpChangeGrant>,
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

/// Revocable authorizations, including those waiting for the verified client
/// and the original database to be available. No session handles or keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpPersistentAccess {
    pub id: String,
    pub client_id: String,
    pub connection_name: String,
    pub database: Option<String>,
    pub engine: String,
    pub environment: String,
    pub active: bool,
    pub paused: bool,
    pub databases: Vec<String>,
    pub future: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpClientsState {
    pub configuration: Option<String>,
    pub message: String,
    pub pending: Vec<McpPending>,
    pub clients: Vec<McpClient>,
    #[serde(default)]
    pub persistent: Vec<McpPersistentAccess>,
    pub activity: Vec<String>,
    #[serde(default)]
    pub change_receipts: Vec<McpChangeReceipt>,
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

/// Desktop-only display of the cell resolved from a native table row handle.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpChangeScope {
    pub id: String,
    pub connection_id: String,
    pub connection_name: String,
    pub connection_revision: u32,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub key_column: String,
    pub key_value: String,
    pub column: String,
    pub expected: String,
    pub writer: String,
    pub relation_oid: String,
    pub xmin: String,
    pub wrap_boundary: String,
    pub sql: String,
}

impl std::fmt::Debug for McpChangeScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpChangeScope")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpChangeGrant {
    pub id: String,
    pub can_revoke: bool,
    pub scope: McpChangeScope,
    pub phase: String,
    pub expires_at: String,
    pub proposal_id: Option<String>,
    pub approval_id: Option<String>,
    pub job_id: Option<String>,
    pub digest: Option<String>,
    pub decision_expires_at: Option<String>,
    pub replacement: Option<String>,
    pub observed: Option<String>,
    pub observation: Option<String>,
}

impl std::fmt::Debug for McpChangeGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpChangeGrant")
            .field("id", &self.id)
            .field("phase", &self.phase)
            .finish_non_exhaustive()
    }
}

/// Redacted local history remains available after the paired transport ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpChangeReceipt {
    pub job_id: String,
    pub approval_id: String,
    pub status: String,
    pub observation: Option<String>,
    pub can_verify: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sqlstate: Option<String>,
}
