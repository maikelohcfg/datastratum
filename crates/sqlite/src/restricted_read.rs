//! Restricted reads on a dedicated, read-only SQLite file handle.
//!
//! Enforcement is SQLite's own, layered so that no single mechanism is the
//! boundary:
//!
//! 1. The handle is opened with `SQLITE_OPEN_READ_ONLY` through the same
//!    pinned-file admission as editor sessions, but it is a separate handle
//!    that no editor ever receives. The pager refuses writes to `main`
//!    (`SQLITE_READONLY`).
//! 2. `PRAGMA query_only = 1` makes SQLite refuse every change, including to
//!    the connection-private `temp` schema a read-only open still permits.
//! 3. An authorizer installed before the client statement is prepared allows
//!    only `SELECT`, column reads, function calls and recursive CTEs. Every
//!    other action (`PRAGMA`, `ATTACH`, DDL, DML, `SAVEPOINT`, transactions)
//!    fails during preparation with `SQLITE_AUTH`. That also stops a statement
//!    from turning `query_only` off again.
//! 4. `ATTACH` is limited to zero databases, extension loading is disabled,
//!    the schema is untrusted and only built-in virtual table modules remain
//!    (configured for every handle by `catalog::configure`).
//! 5. `sqlite3_stmt_readonly` must report a read-only statement.
//!
//! Exactly one statement is prepared. Bind parameters are refused. A progress
//! handler interrupts the statement (`SQLITE_INTERRUPT`) at the deadline or
//! when the caller cancels. Rows and bytes are bounded while stepping.
use crate::{Access, Error as FileError, Failure, Session};
use datastratum_core::{
    Column, RESTRICTED_READ_MAX_PLAN_BYTES, RestrictedEngine, RestrictedExplain,
    RestrictedIdentity, RestrictedReadCaps, RestrictedReadError, RestrictedReadErrorKind,
    RestrictedReadResult, RestrictedTruncation, Row, Value,
};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Statement, ffi};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_COLUMNS: usize = 1000;

/// Native identity of a restricted SQLite handle. The handle is the only
/// principal; SQLite has no roles.
pub fn inspect(session: &Session) -> Result<RestrictedIdentity, RestrictedReadError> {
    eligible(session)?;
    let database = session
        .path()
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(RestrictedIdentity {
        engine: RestrictedEngine::Sqlite,
        server_version: session.version().to_owned(),
        database,
        login: "read-only file handle".into(),
        role: "query_only".into(),
        superuser: false,
        can_write: false,
        write_privileges: Vec::new(),
        assumable_roles: Vec::new(),
        signals_sessions: false,
        reads_other_sessions: false,
    })
}

/// Execute one statement. The session is consumed and closed afterwards.
pub fn execute(
    mut session: Session,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: Arc<AtomicBool>,
) -> Result<RestrictedReadResult, RestrictedReadError> {
    let caps = caps.checked()?;
    let started = Instant::now();
    restrict(&mut session, caps, cancel.clone(), started)?;
    let result = (|| {
        let mut statement = prepare(&session.db, sql)?;
        let columns = columns(&statement)?;
        let width = columns.len();
        let budget = caps.max_bytes as usize;
        let mut rows: Vec<Row> = Vec::new();
        let mut bytes = 2usize;
        let mut truncated = None;
        let mut cursor = statement.raw_query();
        loop {
            let row = match cursor.next() {
                Ok(Some(row)) => row,
                Ok(None) => break,
                Err(e) => return Err(stopped(&cancel, started, caps, e)),
            };
            if rows.len() as u32 == caps.max_rows {
                truncated = Some(RestrictedTruncation::Rows);
                break;
            }
            let separator = usize::from(!rows.is_empty());
            let remaining = budget.saturating_sub(bytes + separator);
            match decode(row, width, remaining)? {
                Some((values, size)) => {
                    bytes += size + separator;
                    rows.push(values);
                }
                None => {
                    truncated = Some(RestrictedTruncation::Bytes);
                    break;
                }
            }
        }
        drop(cursor);
        // query_only and the authorizer would refuse any change; confirm that
        // the handle never left autocommit or gained a transaction.
        if !session.db.is_autocommit() {
            return Err(RestrictedReadError::new(
                RestrictedReadErrorKind::SessionChanged,
                "The statement left an open transaction.",
            ));
        }
        Ok(RestrictedReadResult {
            columns,
            row_count: rows.len() as u32,
            rows,
            truncated,
            encoded_bytes: bytes as u32,
            elapsed_ms: elapsed(started),
        })
    })();
    let _ = session.close();
    result
}

/// Return SQLite's `EXPLAIN QUERY PLAN` rows as JSON. The plan is produced
/// by preparing and stepping the EXPLAIN statement only; the client statement
/// itself is never stepped.
pub fn explain(
    mut session: Session,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: Arc<AtomicBool>,
) -> Result<RestrictedExplain, RestrictedReadError> {
    let caps = caps.checked()?;
    let started = Instant::now();
    restrict(&mut session, caps, cancel.clone(), started)?;
    let result = (|| {
        // The statement must stand on its own before it is wrapped.
        drop(prepare(&session.db, sql)?);
        let mut plan = session
            .db
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .map_err(native)?;
        let mut nodes = Vec::new();
        let mut size = 0usize;
        let mut cursor = plan.raw_query();
        loop {
            let row = match cursor.next() {
                Ok(Some(row)) => row,
                Ok(None) => break,
                Err(e) => return Err(stopped(&cancel, started, caps, e)),
            };
            let id: i64 = row.get(0).map_err(native)?;
            let parent: i64 = row.get(1).map_err(native)?;
            let detail: String = row.get(3).map_err(native)?;
            size += detail.len() + 48;
            if size > RESTRICTED_READ_MAX_PLAN_BYTES {
                return Err(RestrictedReadError::new(
                    RestrictedReadErrorKind::TooLarge,
                    "The estimated plan exceeds 64 KiB.",
                ));
            }
            nodes.push(serde_json::json!({"id": id, "parent": parent, "detail": detail}));
        }
        Ok(RestrictedExplain {
            plan_json: serde_json::Value::Array(nodes).to_string(),
            elapsed_ms: elapsed(started),
        })
    })();
    let _ = session.close();
    result
}

fn eligible(session: &Session) -> Result<(), RestrictedReadError> {
    if session.access() != Access::ReadOnly {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Ineligible,
            "Restricted reads require a dedicated read-only SQLite handle.",
        ));
    }
    session.status().map_err(file)
}

fn restrict(
    session: &mut Session,
    caps: RestrictedReadCaps,
    cancel: Arc<AtomicBool>,
    started: Instant,
) -> Result<(), RestrictedReadError> {
    eligible(session)?;
    let db = &mut session.db;
    if !db.is_readonly(rusqlite::MAIN_DB).map_err(native)? {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Ineligible,
            "The SQLite handle is writable.",
        ));
    }
    db.pragma_update(None, "query_only", true).map_err(native)?;
    let on: bool = db
        .query_row("PRAGMA query_only", [], |r| r.get(0))
        .map_err(native)?;
    if !on {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unavailable,
            "SQLite did not enable query_only.",
        ));
    }
    db.busy_timeout(Duration::from_secs(2)).map_err(native)?;
    let deadline = started + Duration::from_secs(u64::from(caps.timeout_seconds));
    db.progress_handler(
        1000,
        Some(move || cancel.load(Ordering::Acquire) || Instant::now() >= deadline),
    )
    .map_err(native)?;
    // Installed last: from here on nothing but reads can be prepared.
    db.authorizer(Some(authorize)).map_err(native)?;
    Ok(())
}

fn authorize(ctx: AuthContext<'_>) -> Authorization {
    match ctx.action {
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => {
            Authorization::Allow
        }
        AuthAction::Function { function_name } => {
            // Built-in functions cannot write. Extension loading is disabled
            // on the handle; refuse the name anyway.
            if function_name.eq_ignore_ascii_case("load_extension") {
                Authorization::Deny
            } else {
                Authorization::Allow
            }
        }
        _ => Authorization::Deny,
    }
}

fn prepare<'c>(db: &'c Connection, sql: &str) -> Result<Statement<'c>, RestrictedReadError> {
    let statement = db.prepare(sql).map_err(|e| match e {
        rusqlite::Error::MultipleStatement => RestrictedReadError::new(
            RestrictedReadErrorKind::MultipleStatements,
            "Submit exactly one statement.",
        ),
        e => native(e),
    })?;
    if statement.parameter_count() != 0 {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Parameters,
            "Bind parameters are not supported.",
        ));
    }
    if !statement.readonly() {
        return Err(RestrictedReadError {
            kind: RestrictedReadErrorKind::Refused,
            sqlstate: None,
            native_code: Some(ffi::SQLITE_READONLY),
            message: "SQLite reports that the statement can write.".into(),
            infrastructure: false,
        });
    }
    Ok(statement)
}

fn columns(statement: &Statement<'_>) -> Result<Vec<Column>, RestrictedReadError> {
    let count = statement.column_count();
    if count > MAX_COLUMNS {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::TooLarge,
            "The statement returns too many columns.",
        ));
    }
    Ok(statement
        .columns()
        .map(|c| Column {
            name: c.name().to_owned(),
            native_type: c.decl_type().unwrap_or("SQLite value").to_owned(),
        })
        .collect())
}

/// Decode one row losslessly when its compact JSON fits in `remaining`.
fn decode(
    row: &rusqlite::Row<'_>,
    width: usize,
    remaining: usize,
) -> Result<Option<(Row, usize)>, RestrictedReadError> {
    let mut values = Vec::with_capacity(width);
    let mut raw = 0usize;
    for i in 0..width {
        let value = row.get_ref(i).map_err(native)?;
        // Check the native length before copying it.
        raw += match value {
            ValueRef::Text(b) | ValueRef::Blob(b) => b.len(),
            _ => 0,
        };
        if raw > remaining {
            return Ok(None);
        }
        values.push(match value {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) => Value::Int64(n.to_string()),
            // Rust prints the shortest representation that round-trips.
            ValueRef::Real(f) => Value::Float(f.to_string()),
            ValueRef::Text(b) => match std::str::from_utf8(b) {
                Ok(text) => Value::Text(text.to_owned()),
                Err(_) => Value::NativeBinary(b.to_vec()),
            },
            ValueRef::Blob(b) => Value::Bytes(b.to_vec()),
        });
    }
    let size = serde_json::to_vec(&values)
        .map_err(|e| RestrictedReadError::new(RestrictedReadErrorKind::Unsupported, e.to_string()))?
        .len();
    Ok((size <= remaining).then_some((values, size)))
}

fn stopped(
    cancel: &AtomicBool,
    started: Instant,
    caps: RestrictedReadCaps,
    e: rusqlite::Error,
) -> RestrictedReadError {
    let interrupted = code(&e) == Some(ffi::SQLITE_INTERRUPT);
    if !interrupted {
        return native(e);
    }
    let mut error = native(e);
    error.kind = if cancel.load(Ordering::Acquire) {
        RestrictedReadErrorKind::Cancelled
    } else if started.elapsed() >= Duration::from_secs(u64::from(caps.timeout_seconds)) {
        RestrictedReadErrorKind::Timeout
    } else {
        RestrictedReadErrorKind::Refused
    };
    error
}

fn native(e: rusqlite::Error) -> RestrictedReadError {
    RestrictedReadError::native(None, code(&e), e.to_string())
}

/// The extended result code, including errors rusqlite reports with an offset.
fn code(e: &rusqlite::Error) -> Option<i32> {
    match e {
        rusqlite::Error::SqliteFailure(error, _) | rusqlite::Error::SqlInputError { error, .. } => {
            Some(error.extended_code)
        }
        _ => None,
    }
}

fn file(e: FileError) -> RestrictedReadError {
    let kind = match e.kind {
        Failure::Permission | Failure::Protected => RestrictedReadErrorKind::Refused,
        _ => RestrictedReadErrorKind::Unavailable,
    };
    RestrictedReadError {
        kind,
        sqlstate: None,
        native_code: e.code,
        message: e.to_string(),
        infrastructure: false,
    }
}

fn elapsed(started: Instant) -> u32 {
    started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32
}
