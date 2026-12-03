//! Natively enforced restricted reads of caller-supplied SQL.
//!
//! The SQL is never trusted to be read-only. Enforcement is PostgreSQL's:
//!
//! * The caller supplies a dedicated, freshly authenticated [`Session`] and this
//!   module consumes it. It is never an editor session and never reused, so a
//!   session-level `set_config`, advisory lock, prepared statement or temporary
//!   object cannot reach a later request.
//! * The login must run as itself (`current_user = session_user`), must not be a
//!   superuser and must not be able to assume a superuser role. A role reached
//!   with `SET ROLE` is not a boundary against submitted SQL: `RESET ROLE` or
//!   `set_config('role', …)` inside a statement returns to the session user.
//! * `BEGIN … READ ONLY` (SQLSTATE 25006 for writes, DDL, `nextval`, locking
//!   clauses and data-modifying CTEs). A snapshot is taken before the statement,
//!   so `SET TRANSACTION READ WRITE` fails with 25001.
//! * The extended query protocol: Parse accepts exactly one statement (42601).
//! * `statement_timeout`, `lock_timeout`, `client_connection_check_interval`
//!   and a client-side deadline that sends a native cancel request.
//! * The portal is executed in batches of 16 rows, streamed and decoded as
//!   they arrive. Execution stops at the row cap (one row past it detects
//!   truncation) or within one batch of the byte cap, which is applied to each
//!   decoded row. Both mark explicit truncation.
//! * After the statement the transaction start time, read-only setting and
//!   identities must be unchanged, so `COMMIT`, `ROLLBACK` or a role switch
//!   withholds the result.
//! * Defence in depth, not a guarantee: statements naming functions that
//!   signal other sessions or the server (`pg_terminate_backend`,
//!   `pg_cancel_backend`, `pg_reload_conf`, `pg_rotate_logfile`,
//!   `pg_promote`), run SQL text (`query_to_xml…`) or open other connections
//!   (`dblink…`) are refused, and so is `PREPARE` (including `PREPARE
//!   TRANSACTION`). PostgreSQL lets every login signal its own other sessions;
//!   only revoking EXECUTE on those functions or a dedicated login prevents it.
use crate::{Error, Session, TransactionStatus, cancel_backend, value};
use datastratum_core::{
    Column, RESTRICTED_READ_MAX_PLAN_BYTES, RestrictedEngine, RestrictedExplain,
    RestrictedIdentity, RestrictedReadCaps, RestrictedReadError, RestrictedReadErrorKind,
    RestrictedReadResult, RestrictedTruncation,
};
use futures_util::TryStreamExt;
use std::{future::Future, time::Instant};
use tokio::time::{Duration, timeout};
use tokio_postgres::{Client, GenericClient, IsolationLevel, Transaction};

const PRIVILEGES: &str = include_str!("restricted_read/privileges.sql");
const OBSERVE: &str = "SELECT now()::text, current_user::text, session_user::text, \
    current_setting('transaction_read_only')";
/// Allow PostgreSQL to report its own statement timeout before cancelling.
const GRACE: Duration = Duration::from_secs(3);

type Result<T> = std::result::Result<T, RestrictedReadError>;

fn refused(e: tokio_postgres::Error) -> RestrictedReadError {
    match e.as_db_error() {
        Some(db) => RestrictedReadError::native(
            Some(db.code().code().to_owned()),
            None,
            db.message().to_owned(),
        ),
        None => RestrictedReadError::new(
            RestrictedReadErrorKind::Unavailable,
            "The dedicated PostgreSQL read connection closed.",
        ),
    }
}
fn changed(message: &str) -> RestrictedReadError {
    RestrictedReadError::new(RestrictedReadErrorKind::SessionChanged, message)
}

/// Observe the login, its role attributes and write-capable privileges.
pub async fn inspect(session: &mut Session) -> Result<RestrictedIdentity> {
    let client = live(session)?;
    timeout(Duration::from_secs(10), identity(&*client))
        .await
        .map_err(|_| {
            RestrictedReadError::new(
                RestrictedReadErrorKind::Timeout,
                "Inspecting the PostgreSQL role exceeded ten seconds.",
            )
        })?
}

fn live(session: &mut Session) -> Result<&mut Client> {
    if session.transaction_status() != TransactionStatus::Idle {
        return Err(changed("The dedicated PostgreSQL session is not idle."));
    }
    session
        .client
        .as_mut()
        .filter(|c| !c.is_closed())
        .ok_or_else(|| {
            RestrictedReadError::new(
                RestrictedReadErrorKind::Unavailable,
                "The dedicated PostgreSQL read connection closed.",
            )
        })
}

async fn identity(client: &impl GenericClient) -> Result<RestrictedIdentity> {
    let row = client.query_one(PRIVILEGES, &[]).await.map_err(refused)?;
    let login: String = row.get(1);
    let role: String = row.get(0);
    let write_privileges: Vec<String> = row.get(6);
    Ok(RestrictedIdentity {
        engine: RestrictedEngine::Postgresql,
        server_version: row.get(2),
        database: row.get(3),
        login,
        role,
        superuser: row.get(4),
        can_write: !write_privileges.is_empty(),
        write_privileges,
        assumable_roles: row.get(5),
        signals_sessions: row.get(7),
    })
}

/// Eligibility is rechecked inside every restricted transaction.
fn eligible(id: &RestrictedIdentity) -> Result<()> {
    if id.role != id.login {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Ineligible,
            "The login starts as another role. Restricted reads run as the login itself.",
        ));
    }
    if id.superuser {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Ineligible,
            "A superuser, or a login that can assume one, cannot run restricted reads.",
        ));
    }
    Ok(())
}

async fn begin<'a>(
    client: &'a mut Client,
    caps: RestrictedReadCaps,
) -> Result<(Transaction<'a>, RestrictedIdentity, tokio_postgres::Row)> {
    let tx = client
        .build_transaction()
        .isolation_level(IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()
        .await
        .map_err(refused)?;
    let ms = u64::from(caps.timeout_seconds) * 1000;
    tx.batch_execute(&format!(
        "SET LOCAL statement_timeout = {ms}; SET LOCAL lock_timeout = {}; \
         SET LOCAL idle_in_transaction_session_timeout = {}; \
         SET LOCAL client_connection_check_interval = 1000",
        ms.min(2000),
        ms + 10_000
    ))
    .await
    .map_err(refused)?;
    // This SELECT takes the transaction snapshot before the submitted statement.
    let id = identity(&tx).await?;
    eligible(&id)?;
    let before = tx.query_one(OBSERVE, &[]).await.map_err(refused)?;
    if before.get::<_, String>(3) != "on" {
        return Err(changed("PostgreSQL did not start a read-only transaction."));
    }
    Ok((tx, id, before))
}

async fn unchanged(tx: &Transaction<'_>, before: &tokio_postgres::Row) -> Result<()> {
    let after = tx
        .query_one(OBSERVE, &[])
        .await
        .map_err(|_| changed("The restricted transaction ended during the statement."))?;
    for i in 0..4 {
        if after.get::<_, String>(i) != before.get::<_, String>(i) {
            return Err(changed(
                "The statement ended the restricted transaction or changed its identity.",
            ));
        }
    }
    Ok(())
}

/// Run the native work under the client deadline and caller cancellation.
/// Either one sends a PostgreSQL cancel request before the session is dropped.
async fn guarded<T>(
    mut session: Session,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
    work: impl AsyncFnOnce(&mut Client) -> Result<T>,
) -> Result<T> {
    let token = session
        .client
        .as_ref()
        .map(Client::cancel_token)
        .ok_or_else(|| changed("The dedicated PostgreSQL read connection closed."))?;
    let transport = session.transport.clone();
    let deadline = Duration::from_secs(u64::from(caps.timeout_seconds)) + GRACE;
    let outcome = {
        let client = live(&mut session)?;
        let run = work(client);
        tokio::pin!(run);
        tokio::pin!(cancel);
        tokio::select! {
            biased;
            () = &mut cancel => Err(RestrictedReadErrorKind::Cancelled),
            r = timeout(deadline, &mut run) => r.map_err(|_| RestrictedReadErrorKind::Timeout),
        }
    };
    match outcome {
        Ok(result) => {
            // A completed read-only transaction has nothing to preserve.
            session.retire();
            result
        }
        Err(kind) => {
            let _ = cancel_backend(&token, &transport).await;
            session.retire();
            Err(RestrictedReadError::new(
                kind,
                if kind == RestrictedReadErrorKind::Timeout {
                    "The restricted read exceeded its time limit and was cancelled."
                } else {
                    "The restricted read was cancelled."
                },
            ))
        }
    }
}

/// Functions refused by name. PostgreSQL itself allows them in a read-only
/// transaction.
const REFUSED_NAMES: &[&str] = &[
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "pg_promote",
    "query_to_xml",
    "dblink",
];

/// The first keyword after whitespace, (nested) comments and parentheses.
fn first_keyword(sql: &str) -> &str {
    let mut rest = sql;
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("--") {
            rest = r.split_once('\n').map_or("", |(_, r)| r);
        } else if rest.starts_with("/*") {
            let mut depth = 0usize;
            let mut i = 0;
            let b = rest.as_bytes();
            while i < b.len() {
                if b[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            rest = if depth == 0 { &rest[i..] } else { "" };
        } else if let Some(r) = rest.strip_prefix('(') {
            rest = r;
        } else {
            break;
        }
    }
    &rest[..rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len())]
}

/// Defence in depth before the native boundary. A statement that hides a
/// name through dynamic SQL in an existing function is not caught here.
pub fn screen(sql: &str) -> Result<()> {
    let lower = sql.to_lowercase();
    if let Some(name) = REFUSED_NAMES.iter().find(|n| lower.contains(*n)) {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unsupported,
            format!("Restricted reads cannot call {name} or functions like it."),
        ));
    }
    if first_keyword(sql).eq_ignore_ascii_case("prepare") {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unsupported,
            "Restricted reads cannot prepare statements or transactions.",
        ));
    }
    Ok(())
}

/// Rows per protocol Execute of the submitted statement's portal.
const PORTAL_BATCH: usize = 16;

/// Execute one caller-supplied statement and return at most `caps` of its result.
pub async fn execute(
    session: Session,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
) -> Result<RestrictedReadResult> {
    screen(sql)?;
    let caps = caps.checked()?;
    guarded(session, caps, cancel, async move |client| {
        let started = Instant::now();
        let (tx, _, before) = begin(client, caps).await?;
        // Parse/Describe: PostgreSQL rejects more than one statement here.
        let statement = tx.prepare(sql).await.map_err(refused)?;
        if !statement.params().is_empty() {
            return Err(RestrictedReadError::new(
                RestrictedReadErrorKind::Parameters,
                "Restricted reads do not bind parameters.",
            ));
        }
        let columns: Vec<Column> = statement
            .columns()
            .iter()
            .map(|c| Column {
                name: c.name().to_owned(),
                native_type: value::type_name(c.type_()),
            })
            .collect();
        let portal = tx.bind(&statement, &[]).await.map_err(refused)?;
        // The portal is executed in small batches whose rows are decoded as they
        // arrive, so at most one undecoded row is held and neither this process
        // nor the server runs far past the byte cap. The final Execute asks for
        // one row past the row cap to detect row truncation.
        let budget = caps.max_bytes as usize;
        let mut rows = Vec::new();
        let mut bytes = 2usize;
        let mut truncated = None;
        'portal: loop {
            let wanted = (caps.max_rows as usize + 1 - rows.len()).min(PORTAL_BATCH);
            let stream = tx
                .query_portal_raw(&portal, wanted as i32)
                .await
                .map_err(refused)?;
            futures_util::pin_mut!(stream);
            let mut received = 0;
            while let Some(row) = stream.try_next().await.map_err(refused)? {
                received += 1;
                if rows.len() as u32 == caps.max_rows {
                    truncated = Some(RestrictedTruncation::Rows);
                    break 'portal;
                }
                let separator = usize::from(!rows.is_empty());
                let remaining = budget.saturating_sub(bytes + separator);
                match value::decode_row(&row, remaining) {
                    Ok((values, size)) if size <= remaining => {
                        bytes += size + separator;
                        rows.push(values);
                    }
                    Ok(_) | Err(Error::RowTooLarge) => {
                        truncated = Some(RestrictedTruncation::Bytes);
                        break 'portal;
                    }
                    Err(e) => {
                        return Err(RestrictedReadError::new(
                            RestrictedReadErrorKind::Unsupported,
                            e.to_string(),
                        ));
                    }
                }
            }
            if received < wanted {
                break;
            }
        }
        unchanged(&tx, &before).await?;
        tx.rollback().await.map_err(refused)?;
        Ok(RestrictedReadResult {
            columns,
            row_count: rows.len() as u32,
            rows,
            truncated,
            encoded_bytes: bytes as u32,
            elapsed_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
        })
    })
    .await
}

/// Return PostgreSQL's estimated plan without executing the statement.
pub async fn explain(
    session: Session,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
) -> Result<RestrictedExplain> {
    screen(sql)?;
    let caps = caps.checked()?;
    guarded(session, caps, cancel, async move |client| {
        let started = Instant::now();
        let (tx, _, before) = begin(client, caps).await?;
        // Parsing the statement alone proves it is exactly one statement. The
        // EXPLAIN grammar then accepts only that explainable statement without
        // ANALYZE, which PostgreSQL plans but never executes.
        let statement = tx.prepare(sql).await.map_err(refused)?;
        if !statement.params().is_empty() {
            return Err(RestrictedReadError::new(
                RestrictedReadErrorKind::Parameters,
                "Restricted reads do not bind parameters.",
            ));
        }
        let rows = tx
            .query(&format!("EXPLAIN (FORMAT JSON, COSTS TRUE) {sql}"), &[])
            .await
            .map_err(refused)?;
        unchanged(&tx, &before).await?;
        tx.rollback().await.map_err(refused)?;
        let plan: String = match rows.as_slice() {
            [row] => match value::decode_row(row, RESTRICTED_READ_MAX_PLAN_BYTES * 2) {
                Ok((values, _)) => match values.as_slice() {
                    [datastratum_core::Value::Json(text) | datastratum_core::Value::Text(text)] => {
                        text.clone()
                    }
                    _ => return Err(changed("PostgreSQL returned an unexpected plan.")),
                },
                Err(Error::RowTooLarge) => {
                    return Err(RestrictedReadError::new(
                        RestrictedReadErrorKind::TooLarge,
                        "The estimated plan exceeds 64 KiB.",
                    ));
                }
                Err(_) => return Err(changed("PostgreSQL returned an unexpected plan.")),
            },
            _ => return Err(changed("PostgreSQL returned an unexpected plan.")),
        };
        // Actual timings would prove execution. The grammar excludes them; check anyway.
        if plan.contains("\"Actual ") {
            return Err(changed("The plan reports execution. It was withheld."));
        }
        if plan.len() > RESTRICTED_READ_MAX_PLAN_BYTES {
            return Err(RestrictedReadError::new(
                RestrictedReadErrorKind::TooLarge,
                "The estimated plan exceeds 64 KiB.",
            ));
        }
        Ok(RestrictedExplain {
            plan_json: plan,
            elapsed_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::{first_keyword, screen};

    #[test]
    fn signalling_dynamic_and_prepare_statements_are_screened() {
        for sql in [
            "SELECT pg_terminate_backend(42)",
            "select PG_CANCEL_BACKEND(pid) from pg_stat_activity",
            "SELECT \"pg_terminate_backend\"(1)",
            "SELECT pg_catalog.pg_reload_conf()",
            "SELECT pg_rotate_logfile()",
            "SELECT pg_promote()",
            "SELECT query_to_xml('select 1', true, true, '')",
            "SELECT dblink_exec('dbname=x', 'DELETE FROM t')",
            "PREPARE TRANSACTION 'x'",
            "/* a /* nested */ note */ prepare transaction 'x'",
            "-- note\nPREPARE s AS SELECT 1",
        ] {
            assert!(screen(sql).is_err(), "{sql}");
        }
        for sql in [
            "SELECT 1",
            "WITH a AS (SELECT 1) SELECT * FROM a",
            "COMMIT PREPARED 'x'",
            "SELECT 'prepared'",
            "(SELECT 1)",
        ] {
            assert!(screen(sql).is_ok(), "{sql}");
        }
        assert_eq!(first_keyword("/* x */ ( -- y\n Select 1"), "Select");
    }
}
