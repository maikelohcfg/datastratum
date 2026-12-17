//! The restricted read service: one caller-supplied statement on a dedicated
//! session, enforced natively by the engine.
//!
//! This module is the single entry point for external MCP clients and the
//! embedded assistant. It does three things the engines cannot:
//!
//! - **Admission.** Bound the text, reject scripts with the `sql-text`
//!   segmenter of the engine's dialect, and reject bind parameters. This is a
//!   convenience for clear errors, not the security boundary: every engine
//!   also prepares exactly one statement natively and refuses writes in its
//!   own transaction or file mode (see each engine crate's `restricted_read`).
//! - **Identity.** Hash the exact submitted bytes as `sha256:<hex>` so the
//!   audit trail and the operator can tie a result to its statement without
//!   storing SQL in the journal.
//! - **Audit.** Write exactly one event per call, whatever the outcome. If the
//!   event cannot be written, the result is withheld.
//!
//! The caller owns authorization (grants, review, production exclusion) and
//! supplies a session it opened for this call alone. The session is consumed.
use datastratum_core::{
    RESTRICTED_READ_MAX_SQL_BYTES, RestrictedEngine, RestrictedExplain, RestrictedIdentity,
    RestrictedReadCaps, RestrictedReadError, RestrictedReadErrorKind, RestrictedReadResult,
    RestrictedTruncation,
};
use sha2::{Digest, Sha256};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A dedicated session opened for one restricted call. Never an editor session.
pub enum RestrictedTarget {
    Postgresql(datastratum_postgres::Session),
    Mysql(datastratum_mysql::MysqlConnection),
    Sqlite(datastratum_sqlite::Session),
}

impl RestrictedTarget {
    /// Observe the identity the statement would run as, natively.
    pub async fn inspect(&mut self) -> Result<RestrictedIdentity, RestrictedReadError> {
        match self {
            Self::Postgresql(s) => datastratum_postgres::restricted_read::inspect(s).await,
            Self::Mysql(c) => datastratum_mysql::restricted_read::inspect(c).await,
            Self::Sqlite(s) => datastratum_sqlite::restricted_read::inspect(s),
        }
    }

    fn dialect(&self) -> Dialect {
        match self {
            Self::Postgresql(_) => Dialect::Postgresql,
            Self::Mysql(_) => Dialect::Mysql,
            Self::Sqlite(_) => Dialect::Sqlite,
        }
    }

    /// Close a session that will not run a statement. PostgreSQL and MySQL
    /// sessions abort their connection when dropped.
    pub fn close(self) {
        if let Self::Sqlite(s) = self {
            let _ = s.close();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Postgresql,
    Mysql,
    Sqlite,
}

impl From<RestrictedEngine> for Dialect {
    fn from(engine: RestrictedEngine) -> Self {
        match engine {
            RestrictedEngine::Postgresql => Self::Postgresql,
            RestrictedEngine::Mysql | RestrictedEngine::Mariadb => Self::Mysql,
            RestrictedEngine::Sqlite => Self::Sqlite,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestrictedOperation {
    /// Run the statement and return bounded rows.
    Execute,
    /// Return the engine's estimated plan. The statement is never executed.
    Explain,
}

impl RestrictedOperation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Execute => "execute",
            Self::Explain => "explain",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RestrictedReadRequest {
    /// The verified caller (MCP client id, or the embedded assistant).
    pub client: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub operation: RestrictedOperation,
    pub sql: String,
    pub caps: RestrictedReadCaps,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestrictedOutput {
    Rows(RestrictedReadResult),
    Plan(RestrictedExplain),
}

/// One audit event per call. It never contains SQL text or values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestrictedReadAudit {
    pub client: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub operation: RestrictedOperation,
    pub statement_digest: String,
    pub row_count: u32,
    pub truncated: Option<RestrictedTruncation>,
    /// `completed` or the error kind code, e.g. `native_refusal`.
    pub outcome: &'static str,
    pub sqlstate: Option<String>,
    pub native_code: Option<i32>,
}

/// The journal could not record the event; the result must be withheld.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditUnavailable;

pub trait RestrictedReadAuditSink: Sync {
    fn record(&self, event: &RestrictedReadAudit) -> Result<(), AuditUnavailable>;
}

/// The outcome of one call. `result` is withheld when the audit write failed.
#[derive(Debug)]
pub struct RestrictedRun {
    pub statement_digest: String,
    pub result: Result<RestrictedOutput, RestrictedReadError>,
}

/// `sha256:` followed by the lowercase hex digest of the exact UTF-8 bytes.
pub fn statement_digest(sql: &str) -> String {
    let digest = Sha256::digest(sql.as_bytes());
    let mut text = String::with_capacity(7 + 64);
    text.push_str("sha256:");
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// Admission checks that do not need a session. Engines enforce again natively.
pub fn admit(dialect: Dialect, sql: &str) -> Result<(), RestrictedReadError> {
    let invalid = |kind, message: &str| Err(RestrictedReadError::new(kind, message));
    if sql.len() > RESTRICTED_READ_MAX_SQL_BYTES {
        return invalid(
            RestrictedReadErrorKind::TooLarge,
            "Submitted SQL is limited to 16 KiB.",
        );
    }
    if sql.trim().is_empty() || sql.contains('\0') {
        return invalid(
            RestrictedReadErrorKind::InvalidRequest,
            "Submit one SQL statement.",
        );
    }
    let units = sql.encode_utf16().count() as u32;
    let segmented = match dialect {
        Dialect::Postgresql => {
            match datastratum_sql_text::plan(sql, 0, units, datastratum_sql_text::Scope::All) {
                Ok(statements) => Ok(statements),
                Err(datastratum_sql_text::Error::TooManyStatements) => Ok(Vec::new()),
                Err(e) => Err(e.to_string()),
            }
        }
        Dialect::Mysql => {
            // The session SQL mode is not known before connecting; segmenting
            // with the default mode can only refuse more, never admit more,
            // because the server prepares exactly one statement natively.
            match datastratum_sql_text::mysql::plan(
                sql,
                0,
                units,
                datastratum_sql_text::Scope::All,
                "",
            ) {
                Ok(statements) => Ok(statements),
                Err(datastratum_sql_text::mysql::Error::TooManyStatements) => Ok(Vec::new()),
                Err(e) => Err(e.to_string()),
            }
        }
        // SQLite has no sql-text dialect. Its prepare reports any trailing
        // statement natively and the engine refuses it.
        Dialect::Sqlite => return Ok(()),
    };
    match segmented {
        Ok(statements) if statements.len() == 1 => {
            if statements[0].parameters().is_empty() {
                Ok(())
            } else {
                invalid(
                    RestrictedReadErrorKind::Parameters,
                    "Bind parameters are not supported.",
                )
            }
        }
        Ok(_) => invalid(
            RestrictedReadErrorKind::MultipleStatements,
            "Submit exactly one statement.",
        ),
        Err(message) => Err(RestrictedReadError::new(
            RestrictedReadErrorKind::InvalidRequest,
            message,
        )),
    }
}

/// Run one restricted call and record exactly one audit event.
pub async fn run(
    target: RestrictedTarget,
    request: &RestrictedReadRequest,
    cancel: impl Future<Output = ()>,
    audit: &dyn RestrictedReadAuditSink,
) -> RestrictedRun {
    run_verified(target, request, cancel, audit, None).await
}

/// Run with the identity explicitly approved by the operator and record the
/// same statement audit as the normal restricted path.
pub async fn run_guided(
    target: RestrictedTarget,
    request: &RestrictedReadRequest,
    cancel: impl Future<Output = ()>,
    audit: &dyn RestrictedReadAuditSink,
    expected: &RestrictedIdentity,
) -> RestrictedRun {
    run_verified(target, request, cancel, audit, Some(expected)).await
}

async fn run_verified(
    target: RestrictedTarget,
    request: &RestrictedReadRequest,
    cancel: impl Future<Output = ()>,
    audit: &dyn RestrictedReadAuditSink,
    expected: Option<&RestrictedIdentity>,
) -> RestrictedRun {
    let statement_digest = statement_digest(&request.sql);
    let result = match request
        .caps
        .checked()
        .and_then(|_| admit(target.dialect(), &request.sql))
    {
        Ok(()) => dispatch(target, request, cancel, expected).await,
        Err(e) => {
            target.close();
            Err(e)
        }
    };
    let (row_count, truncated) = match &result {
        Ok(RestrictedOutput::Rows(r)) => (r.row_count, r.truncated),
        _ => (0, None),
    };
    let (outcome, sqlstate, native_code) = match &result {
        Ok(_) => ("completed", None, None),
        Err(e) => (e.kind.code(), e.sqlstate.clone(), e.native_code),
    };
    let event = RestrictedReadAudit {
        client: request.client.clone(),
        connection_id: request.connection_id.clone(),
        connection_revision: request.connection_revision,
        operation: request.operation,
        statement_digest: statement_digest.clone(),
        row_count,
        truncated,
        outcome,
        sqlstate,
        native_code,
    };
    let result = match audit.record(&event) {
        Ok(()) => result,
        Err(AuditUnavailable) => Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unavailable,
            "The restricted read audit event could not be written. The result was withheld.",
        )
        .infrastructure()),
    };
    RestrictedRun {
        statement_digest,
        result,
    }
}

async fn dispatch(
    target: RestrictedTarget,
    request: &RestrictedReadRequest,
    cancel: impl Future<Output = ()>,
    expected: Option<&RestrictedIdentity>,
) -> Result<RestrictedOutput, RestrictedReadError> {
    let (sql, caps) = (request.sql.as_str(), request.caps);
    match (target, request.operation) {
        (RestrictedTarget::Postgresql(s), RestrictedOperation::Execute) => {
            use datastratum_postgres::restricted_read;
            match expected {
                Some(expected) => {
                    restricted_read::execute_approved(s, sql, caps, cancel, expected).await
                }
                None => restricted_read::execute(s, sql, caps, cancel).await,
            }
            .map(RestrictedOutput::Rows)
        }
        (RestrictedTarget::Postgresql(s), RestrictedOperation::Explain) => {
            use datastratum_postgres::restricted_read;
            match expected {
                Some(expected) => {
                    restricted_read::explain_approved(s, sql, caps, cancel, expected).await
                }
                None => restricted_read::explain(s, sql, caps, cancel).await,
            }
            .map(RestrictedOutput::Plan)
        }
        (RestrictedTarget::Mysql(c), RestrictedOperation::Execute) => {
            use datastratum_mysql::restricted_read;
            match expected {
                Some(expected) => {
                    restricted_read::execute_approved(c, sql, caps, cancel, expected).await
                }
                None => restricted_read::execute(c, sql, caps, cancel).await,
            }
            .map(RestrictedOutput::Rows)
        }
        (RestrictedTarget::Mysql(c), RestrictedOperation::Explain) => {
            use datastratum_mysql::restricted_read;
            match expected {
                Some(expected) => {
                    restricted_read::explain_approved(c, sql, caps, cancel, expected).await
                }
                None => restricted_read::explain(c, sql, caps, cancel).await,
            }
            .map(RestrictedOutput::Plan)
        }
        (RestrictedTarget::Sqlite(s), operation) => {
            if let Some(expected) = expected {
                let observed = datastratum_sqlite::restricted_read::inspect(&s)?;
                datastratum_core::approved::verify(expected, &observed)?;
            }
            sqlite(s, sql.to_owned(), caps, operation, cancel).await
        }
    }
}

/// SQLite runs on a blocking thread; cancellation sets the flag its progress
/// handler polls, then waits for the interrupted statement to return.
async fn sqlite(
    session: datastratum_sqlite::Session,
    sql: String,
    caps: RestrictedReadCaps,
    operation: RestrictedOperation,
    cancel: impl Future<Output = ()>,
) -> Result<RestrictedOutput, RestrictedReadError> {
    use datastratum_sqlite::restricted_read::{execute, explain};
    let flag = Arc::new(AtomicBool::new(false));
    let worker_flag = flag.clone();
    let mut work = tokio::task::spawn_blocking(move || match operation {
        RestrictedOperation::Execute => {
            execute(session, &sql, caps, worker_flag).map(RestrictedOutput::Rows)
        }
        RestrictedOperation::Explain => {
            explain(session, &sql, caps, worker_flag).map(RestrictedOutput::Plan)
        }
    });
    let joined = tokio::select! {
        joined = &mut work => joined,
        () = cancel => {
            flag.store(true, Ordering::Release);
            work.await
        }
    };
    joined.unwrap_or_else(|_| {
        Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unavailable,
            "The SQLite read worker stopped.",
        ))
    })
}

#[cfg(test)]
mod tests;
