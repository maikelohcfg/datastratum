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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProfileTransport {
    #[default]
    VerifiedTls,
    Plain,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProfileAuthentication {
    #[default]
    Password,
    None,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProfileCredentialScope {
    #[default]
    Database,
    Server,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum ProfileEngine {
    Postgresql,
    Mysql,
    Mariadb,
    Sqlserver,
    Mongodb,
    Redis,
    Valkey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum MysqlProfileEngine {
    Mysql,
    Mariadb,
}

impl MysqlProfileEngine {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mysql => "MySQL",
            Self::Mariadb => "MariaDB",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MysqlProfileSettings {
    pub engine: MysqlProfileEngine,
    pub ca: Option<ProfileCaIdentity>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SqlServerProfileSettings {
    pub ca: Option<ProfileCaIdentity>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MysqlIdentityState {
    Reported,
    Mismatch,
    Unknown,
    Conflicting,
    Unavailable,
    DatabaseMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MysqlProfileIdentity {
    pub state: MysqlIdentityState,
    pub family: Option<MysqlProfileEngine>,
    pub version: Option<String>,
    pub comment: Option<String>,
    pub database: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum KeyProfileEngine {
    Redis,
    Valkey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyProfileSettings {
    pub engine: KeyProfileEngine,
    pub ca: Option<ProfileCaIdentity>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyProfileIdentity {
    pub engine: KeyProfileEngine,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProfileCaIdentity {
    pub name: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MongoProfileSettings {
    pub auth_database: Option<String>,
    pub ca: Option<ProfileCaIdentity>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub transport: Option<ProfileTransport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub authentication: Option<ProfileAuthentication>,
    /// Retained for compatibility with profiles and receipts that encoded this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub credential_scope: Option<ProfileCredentialScope>,
    /// Absent in earlier PostgreSQL profiles and clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub mongo: Option<MongoProfileSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub key: Option<KeyProfileSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub mysql: Option<MysqlProfileSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub sqlserver: Option<SqlServerProfileSettings>,
}

impl ProfileFields {
    pub fn engine(&self) -> ProfileEngine {
        if self.sqlserver.is_some() {
            ProfileEngine::Sqlserver
        } else if let Some(settings) = &self.mysql {
            match settings.engine {
                MysqlProfileEngine::Mysql => ProfileEngine::Mysql,
                MysqlProfileEngine::Mariadb => ProfileEngine::Mariadb,
            }
        } else if let Some(key) = &self.key {
            match key.engine {
                KeyProfileEngine::Redis => ProfileEngine::Redis,
                KeyProfileEngine::Valkey => ProfileEngine::Valkey,
            }
        } else if self.mongo.is_some() {
            ProfileEngine::Mongodb
        } else {
            ProfileEngine::Postgresql
        }
    }

    pub fn ca(&self) -> Option<&ProfileCaIdentity> {
        if let Some(settings) = &self.sqlserver {
            settings.ca.as_ref()
        } else if let Some(settings) = &self.mysql {
            settings.ca.as_ref()
        } else if let Some(key) = &self.key {
            key.ca.as_ref()
        } else {
            self.mongo.as_ref().and_then(|mongo| mongo.ca.as_ref())
        }
    }

    pub fn uses_tls(&self) -> bool {
        self.transport.unwrap_or_default() == ProfileTransport::VerifiedTls
    }

    pub fn uses_password(&self) -> bool {
        self.authentication.unwrap_or_default() == ProfileAuthentication::Password
    }

    pub fn credential_scope(&self) -> ProfileCredentialScope {
        self.credential_scope.unwrap_or_default()
    }

    /// Saved logins may attempt a named database on the same server. The
    /// driver validates the name and the server authorizes the connection.
    pub fn allows_database(&self, database: &str) -> bool {
        !database.is_empty()
    }

    /// The database used to establish a connection when the profile has no default.
    pub fn initial_database(&self) -> &str {
        if !self.database.is_empty() {
            return &self.database;
        }
        match self.engine() {
            ProfileEngine::Postgresql => "postgres",
            ProfileEngine::Sqlserver => "master",
            ProfileEngine::Mongodb => "admin",
            ProfileEngine::Redis | ProfileEngine::Valkey => "0",
            ProfileEngine::Mysql | ProfileEngine::Mariadb => "",
        }
    }

    pub fn authentication_database(&self) -> &str {
        self.mongo
            .as_ref()
            .and_then(|mongo| mongo.auth_database.as_deref())
            .unwrap_or_else(|| self.initial_database())
    }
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
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub server_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub key_identity: Option<Box<KeyProfileIdentity>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub mysql_identity: Option<Box<MysqlProfileIdentity>>,
    pub presented_fingerprint: Option<String>,
    pub pinned_fingerprint: Option<String>,
}
