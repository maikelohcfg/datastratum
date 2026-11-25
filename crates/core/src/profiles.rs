use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProfileEnvironment {
    Development,
    Staging,
    Production,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProfileStorage {
    Native,
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SshSettings {
    pub host: String,
    pub port: u16,
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProfileFields {
    pub name: String,
    pub environment: ProfileEnvironment,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub storage: ProfileStorage,
    pub ssh: Option<SshSettings>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSummary {
    pub id: String,
    pub revision: u32,
    pub fields: ProfileFields,
    pub credential_attached: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProfileDraft {
    pub draft_id: String,
    pub profile_id: Option<String>,
    pub revision: u32,
    pub fields: ProfileFields,
    pub credential_attached: bool,
    pub vault_available: bool,
    pub credential_session_override: bool,
    pub credential_pending: bool,
    pub credential_outcome_unconfirmed: bool,
    pub pinned_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProfileCheckStatus {
    Ok,
    Unavailable,
    NeedsHostKey,
    ChangedHostKey,
    TlsError,
    AuthError,
    Error,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProfileCheck {
    pub status: ProfileCheckStatus,
    pub message: String,
    pub sqlstate: Option<String>,
    pub presented_fingerprint: Option<String>,
    pub pinned_fingerprint: Option<String>,
}
