//! Engine-neutral contract of the natively enforced restricted read service.
//!
//! The service executes one statement on a dedicated session that never belongs
//! to an interactive editor. Engines enforce read-only execution natively. The
//! caps below bound what a caller may request. They are not a privilege grant.
use crate::{Column, Row};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub mod approved;

/// Results for AI and external clients return at most 200 rows within 30 seconds.
pub const RESTRICTED_READ_MAX_ROWS: u32 = 200;
pub const RESTRICTED_READ_MAX_SECONDS: u32 = 30;
pub const RESTRICTED_READ_DEFAULT_BYTES: u32 = 64 * 1024;
pub const RESTRICTED_READ_MIN_BYTES: u32 = 1024;
pub const RESTRICTED_READ_MAX_BYTES: u32 = 256 * 1024;
/// Submitted SQL text, in UTF-8 bytes.
pub const RESTRICTED_READ_MAX_SQL_BYTES: usize = 16 * 1024;
/// Upper bound of an estimated plan returned by `explain`.
pub const RESTRICTED_READ_MAX_PLAN_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestrictedReadCaps {
    pub max_rows: u32,
    /// Compact JSON of the returned rows array, including delimiters.
    pub max_bytes: u32,
    pub timeout_seconds: u32,
}

impl Default for RestrictedReadCaps {
    fn default() -> Self {
        Self {
            max_rows: RESTRICTED_READ_MAX_ROWS,
            max_bytes: RESTRICTED_READ_DEFAULT_BYTES,
            timeout_seconds: RESTRICTED_READ_MAX_SECONDS,
        }
    }
}

impl RestrictedReadCaps {
    /// Reject rather than silently widen or narrow a requested cap.
    pub fn checked(self) -> Result<Self, RestrictedReadError> {
        if (1..=RESTRICTED_READ_MAX_ROWS).contains(&self.max_rows)
            && (RESTRICTED_READ_MIN_BYTES..=RESTRICTED_READ_MAX_BYTES).contains(&self.max_bytes)
            && (1..=RESTRICTED_READ_MAX_SECONDS).contains(&self.timeout_seconds)
        {
            Ok(self)
        } else {
            Err(RestrictedReadError::new(
                RestrictedReadErrorKind::InvalidRequest,
                "Choose 1–200 rows, 1–256 KiB and 1–30 seconds.",
            ))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum RestrictedEngine {
    Postgresql,
    Mysql,
    Mariadb,
    Sqlite,
}

impl RestrictedEngine {
    pub fn name(self) -> &'static str {
        match self {
            Self::Postgresql => "postgresql",
            Self::Mysql => "mysql",
            Self::Mariadb => "mariadb",
            Self::Sqlite => "sqlite",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum RestrictedTruncation {
    Rows,
    Bytes,
}

/// What the dedicated session authenticated as, observed natively before use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RestrictedIdentity {
    pub engine: RestrictedEngine,
    pub server_version: String,
    pub database: String,
    /// The authenticated login (PostgreSQL `session_user`, MySQL `CURRENT_USER()`).
    pub login: String,
    /// The privilege identity a statement runs with (PostgreSQL `current_user`).
    pub role: String,
    pub superuser: bool,
    /// The role holds at least one privilege that could change data or schema
    /// outside the read-only transaction (bounded sample in `write_privileges`).
    pub can_write: bool,
    pub write_privileges: Vec<String>,
    /// Other roles this login may assume. Reviewed elevated reads disable
    /// role changes and use a restricted SELECT grammar.
    pub assumable_roles: Vec<String>,
    /// Submitted SQL could cancel or end other sessions of the same login
    /// (PostgreSQL `pg_cancel_backend`/`pg_terminate_backend` are executable).
    pub signals_sessions: bool,
    /// The login can read other accounts' statement text, the binary log or
    /// the account table's password hashes (MySQL/MariaDB PROCESS,
    /// replication and binlog monitoring privileges, or SELECT on all
    /// databases or on `mysql`, `sys` or `performance_schema`; PostgreSQL
    /// `pg_read_all_stats`, `pg_monitor`, or SELECT on `pg_authid`,
    /// `pg_shadow` or `pg_user_mapping`, as `pg_read_all_data` grants).
    /// Such a login needs explicit approval and restricted SELECT.
    pub reads_other_sessions: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RestrictedReadResult {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    pub row_count: u32,
    pub truncated: Option<RestrictedTruncation>,
    /// Compact JSON size of `rows`.
    pub encoded_bytes: u32,
    pub elapsed_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RestrictedExplain {
    /// Native estimated plan (PostgreSQL/MySQL JSON format, SQLite query plan rows as JSON).
    pub plan_json: String,
    pub elapsed_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RestrictedReadErrorKind {
    InvalidRequest,
    MultipleStatements,
    Parameters,
    TooLarge,
    /// The engine refused the statement. `sqlstate`/`native_code` say why.
    Refused,
    /// The login is a superuser or otherwise outside the restricted contract.
    Ineligible,
    /// The statement ended or altered the restricted transaction or identity.
    SessionChanged,
    Timeout,
    Cancelled,
    Unavailable,
    Unsupported,
}

impl RestrictedReadErrorKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::MultipleStatements => "multiple_statements",
            Self::Parameters => "parameters_unsupported",
            Self::TooLarge => "too_large",
            Self::Refused => "native_refusal",
            Self::Ineligible => "ineligible_role",
            Self::SessionChanged => "session_changed",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Unavailable => "unavailable",
            Self::Unsupported => "unsupported",
        }
    }
}

/// `message` may contain database values. It is for the operator only and is
/// never released to an external client; `sqlstate` and `native_code` are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RestrictedReadError {
    pub kind: RestrictedReadErrorKind,
    pub sqlstate: Option<String>,
    pub native_code: Option<i32>,
    pub message: String,
    /// The failure cannot depend on the submitted statement: it happened
    /// before the statement reached the server (connecting, starting the
    /// restricted transaction, checking eligibility) or while recording the
    /// local audit event. Everything from native prepare onwards is the
    /// statement's. Not serialized.
    #[serde(skip)]
    #[ts(skip)]
    pub infrastructure: bool,
}

impl RestrictedReadError {
    pub fn new(kind: RestrictedReadErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            sqlstate: None,
            native_code: None,
            message: message.into(),
            infrastructure: false,
        }
    }
    /// Mark a failure that happened before the submitted statement reached the server.
    pub fn infrastructure(mut self) -> Self {
        self.infrastructure = true;
        self
    }
    pub fn native(
        sqlstate: Option<String>,
        native_code: Option<i32>,
        message: impl Into<String>,
    ) -> Self {
        let kind = match sqlstate.as_deref() {
            Some("57014") => RestrictedReadErrorKind::Timeout,
            _ => RestrictedReadErrorKind::Refused,
        };
        Self {
            kind,
            sqlstate,
            native_code,
            message: message.into(),
            infrastructure: false,
        }
    }
}

impl std::fmt::Display for RestrictedReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.kind.code())?;
        if let Some(code) = &self.sqlstate {
            write!(f, " [SQLSTATE {code}]")?;
        }
        if let Some(code) = self.native_code {
            write!(f, " [{code}]")?;
        }
        Ok(())
    }
}
impl std::error::Error for RestrictedReadError {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caps_reject_values_outside_the_allowed_budget() {
        assert!(RestrictedReadCaps::default().checked().is_ok());
        for caps in [
            RestrictedReadCaps {
                max_rows: 201,
                ..Default::default()
            },
            RestrictedReadCaps {
                max_rows: 0,
                ..Default::default()
            },
            RestrictedReadCaps {
                max_bytes: RESTRICTED_READ_MAX_BYTES + 1,
                ..Default::default()
            },
            RestrictedReadCaps {
                timeout_seconds: 31,
                ..Default::default()
            },
        ] {
            assert_eq!(
                caps.checked().unwrap_err().kind,
                RestrictedReadErrorKind::InvalidRequest
            );
        }
        let e = RestrictedReadError::native(Some("57014".into()), None, "canceling");
        assert_eq!(e.kind, RestrictedReadErrorKind::Timeout);
        assert_eq!(e.to_string(), "timeout [SQLSTATE 57014]");
    }
}
