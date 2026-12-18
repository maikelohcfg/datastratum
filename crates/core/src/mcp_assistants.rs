//! Assistants signed in through the loopback MCP endpoint (ADR 0027): the endpoint
//! switch, sign-in requests, trust and its sessions. No code, token or session header
//! value ever reaches the renderer. Client names are unverified text from the client.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum McpAssistantEndpointStatus {
    /// The default. No listener and nothing stored.
    Off,
    On,
    /// No native peer-owner check on this platform (Windows today).
    Unavailable,
    /// Another program holds the installation's port.
    PortInUse,
    Failed,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAssistantEndpoint {
    pub status: McpAssistantEndpointStatus,
    /// The installation's fixed port, once chosen. For diagnostics only.
    pub port: Option<u16>,
    /// `http://127.0.0.1:<port>/mcp` while on.
    pub url: Option<String>,
    /// Operator text for unavailable, port in use and failed.
    pub message: Option<String>,
    /// A second line for port in use: an assistant may be talking to an impostor.
    pub warning: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum McpAssistantTrust {
    SessionOnly,
    Day,
    UntilRevoked,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAssistantLogin {
    pub id: String,
    /// Self-reported by the client at registration.
    pub client_name: String,
    pub redirect_port: u16,
    pub remaining_seconds: u32,
    pub attempts_left: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum McpAssistantApproveResult {
    Approved,
    /// Zero attempts left means the request was cancelled.
    WrongCode {
        #[serde(rename = "attemptsLeft")]
        attempts_left: u8,
    },
    /// The request expired, was answered, denied or cancelled.
    Ended,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAssistantSessionView {
    pub id: String,
    /// Unix seconds.
    pub opened_at: u32,
    /// A request is running.
    pub busy: bool,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAssistantTrustView {
    pub id: String,
    /// Self-reported by the client at registration.
    pub client_name: String,
    pub trust: McpAssistantTrust,
    /// Unix seconds.
    pub created_at: u32,
    /// Day trust only. Unix seconds.
    pub expires_at: Option<u32>,
    /// Revoked in memory; nothing it holds works any more.
    pub disabled: bool,
    /// The saved sign-in is still being removed, retried every second.
    pub removal_pending: bool,
    /// Nothing about the revocation could be saved: restarting now would restore
    /// access. Shown until false.
    pub restart_restores: bool,
    pub sessions: Vec<McpAssistantSessionView>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum McpAssistantEndReason {
    /// The client closed the session.
    Client,
    /// Revoked or ended in DataStratum.
    Operator,
    /// 24 hours passed.
    Expired,
    /// Unused for 30 minutes.
    Idle,
    /// The session lost its connection to the desktop's database side and could do no
    /// more work.
    Disconnected,
    /// Session-only trust ended with its session.
    SessionEnded,
    /// A superseded sign-in token was used: possible theft.
    TokenReuse,
    /// The operator turned the endpoint off.
    EndpointOff,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAssistantEnded {
    pub trust_id: String,
    /// None when the whole trust ended.
    pub session_id: Option<String>,
    pub client_name: String,
    pub reason: McpAssistantEndReason,
    /// Unix seconds.
    pub at: u32,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpAssistantsState {
    pub endpoint: McpAssistantEndpoint,
    pub logins: Vec<McpAssistantLogin>,
    pub trusts: Vec<McpAssistantTrustView>,
    /// Newest first, at most 16.
    pub ended: Vec<McpAssistantEnded>,
    /// The trust store could not be read: no trust is listed or started.
    pub store_error: Option<String>,
}
