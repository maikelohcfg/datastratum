//! Desktop-only assistant setup, database sharing and incoming review requests.
//! A scope is a description for the operator. Only the host can turn its opaque
//! ID into a live binding, and only for the same client, window and session.
use crate::{McpCatalogGrant, McpSqlGrant, McpSqlReview, RestrictedReadCaps};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSetupPreview {
    pub id: String,
    pub assistant: String,
    pub path: String,
    pub remove: bool,
    /// Only DataStratum's entry. Other server configuration can contain secrets.
    pub configuration: String,
    pub notice: String,
    pub can_apply: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpAccessObject {
    pub namespace: String,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAccessPage {
    pub objects: Vec<McpAccessObject>,
    pub next: Option<String>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAccessScope {
    pub id: String,
    pub client_id: String,
    pub workspace_id: String,
    pub session_id: String,
    pub connection_name: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub database: String,
    pub engine: String,
    pub environment: String,
    pub role: String,
    pub capabilities: Vec<String>,
    pub warnings: Vec<String>,
    pub production_enabled: bool,
}

/// Operator policy for one group of actions within a reviewed database grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum McpPermission {
    Block,
    Ask,
    Allow,
}

/// SQL execution and result disclosure are separate decisions. These settings
/// cover restricted reads, estimates and unsent drafts, never database writes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpPermissions {
    pub schema: McpPermission,
    pub sql: McpPermission,
    pub explain: McpPermission,
    pub monitoring: McpPermission,
    pub navigate: McpPermission,
    pub propose: McpPermission,
}

/// Untimed grants are explicit choices. Missing, zero and arbitrary minute
/// counts never request an untimed grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum McpGrantBound {
    Session,
    Persistent,
}

/// Numeric durations keep existing saved preferences and callers compatible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum McpGrantDuration {
    Minutes(u32),
    Bound(McpGrantBound),
}

impl From<u32> for McpGrantDuration {
    fn from(minutes: u32) -> Self {
        Self::Minutes(minutes)
    }
}

impl Default for McpGrantDuration {
    fn default() -> Self {
        Self::Minutes(15)
    }
}

impl McpGrantDuration {
    pub fn valid(self) -> bool {
        matches!(self, Self::Minutes(15 | 60 | 480) | Self::Bound(_))
    }
    pub fn persistent(self) -> bool {
        self == Self::Bound(McpGrantBound::Persistent)
    }
    pub fn seconds(self) -> Option<u64> {
        match self {
            Self::Minutes(minutes) => Some(u64::from(minutes) * 60),
            Self::Bound(_) => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpAccessOptions {
    pub capabilities: Vec<String>,
    /// An older desktop requests the original capability-specific behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub permissions: Option<McpPermissions>,
    /// None means all eligible objects. An explicit list is never SQL authority.
    pub objects: Option<Vec<McpAccessObject>>,
    pub minutes: McpGrantDuration,
    pub caps: RestrictedReadCaps,
    pub automatic_release: bool,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAccessReview {
    pub id: String,
    pub scope: McpAccessScope,
    pub options: McpAccessOptions,
    pub sql: Option<McpSqlReview>,
    pub warnings: Vec<String>,
    pub operations: Vec<String>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAccessGrant {
    pub id: String,
    pub client_id: String,
    pub scope: McpAccessScope,
    pub options: McpAccessOptions,
    pub operations: Vec<String>,
    pub expires_at: Option<String>,
    pub sql_grant_id: Option<String>,
}

/// Database membership is always resolved by the native host on the reviewed server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum McpSetMode {
    Selected,
    Current,
    Future,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSetDatabase {
    pub name: String,
    pub system: bool,
    pub shared: bool,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSetScope {
    pub server: McpAccessScope,
    pub databases: Vec<McpSetDatabase>,
    pub remaining: u32,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpSetOverride {
    pub database: String,
    pub options: McpAccessOptions,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpSetSelection {
    pub mode: McpSetMode,
    /// Only Selected accepts a list. All other modes use the reviewed native inventory.
    pub databases: Vec<String>,
    pub defaults: McpAccessOptions,
    pub overrides: Vec<McpSetOverride>,
}

/// A local preference, never an access token. Review under a fresh paired
/// session and verify the saved connection revision before issuing grants.
#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpProfileEntry {
    pub connection_id: String,
    pub connection_revision: u32,
    pub connection_name: String,
    pub engine: String,
    pub environment: String,
    pub database: Option<String>,
    pub options: Option<McpAccessOptions>,
    pub selection: Option<McpSetSelection>,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpAccessProfile {
    pub id: String,
    pub name: String,
    pub entries: Vec<McpProfileEntry>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSetReview {
    pub id: String,
    pub server: McpAccessScope,
    pub selection: McpSetSelection,
    pub members: Vec<McpAccessReview>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSetGrant {
    pub id: String,
    pub server: McpAccessScope,
    pub mode: McpSetMode,
    pub defaults: McpAccessOptions,
    pub expires_at: Option<String>,
    pub grant_ids: Vec<String>,
    pub excluded: Vec<String>,
    pub notice: Option<String>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAssistantRequest {
    pub id: String,
    pub client_id: String,
    pub grant_id: String,
    pub operation: String,
    pub preflight: bool,
    pub automatic: bool,
    pub connection_name: String,
    pub database: String,
    pub expires_at: String,
}

/// Only returned to the operator opening one review, never included in status polls.
#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpRequestReview {
    pub request: McpAssistantRequest,
    pub scope: McpAccessScope,
    pub object: Option<McpAccessObject>,
    pub sql: Option<String>,
    pub reason: String,
    pub digest: String,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpSessionAllowance {
    pub grant_ids: Vec<String>,
    pub operation: String,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAssistantSummary {
    pub client_id: String,
    pub client_label: String,
    pub paused: bool,
    pub query_count: u32,
    pub session_allowances: Vec<McpSessionAllowance>,
    /// A context receipt belongs to a single live bridge. Reconnectable
    /// registrations with several sessions cannot verify a specific one.
    pub verification_key: Option<String>,
    pub context_requests: u32,
    pub catalog: Option<McpCatalogGrant>,
    pub access: Vec<McpAccessGrant>,
    pub sets: Vec<McpSetGrant>,
    pub sql: Vec<McpSqlGrant>,
    pub pending_sql: u32,
    pub requests: Vec<McpAssistantRequest>,
}

/// Counts and permissions only. No SQL text, query results or proposal values.
#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpInbox {
    pub paired: u32,
    pub pending: u32,
    pub clients: Vec<McpAssistantSummary>,
    /// Assistant processes waiting for pairing, oldest first. No codes.
    pub pairing: Vec<crate::McpPending>,
    /// Recently ended pairing requests, newest first: at most 16, each kept
    /// for about five minutes.
    pub pairing_ended: Vec<crate::McpPairingOutcome>,
}
