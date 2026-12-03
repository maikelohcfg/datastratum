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
//! * The row cap is the protocol Execute row limit. The byte cap is applied to
//!   the decoded values. Both mark explicit truncation.
//! * After the statement the transaction start time, read-only setting and
//!   identities must be unchanged, so `COMMIT`, `ROLLBACK` or a role switch
//!   withholds the result.
use crate::{Error, Session, TransactionStatus, cancel_backend, value};
use datastratum_core::{
    Column, RESTRICTED_READ_MAX_PLAN_BYTES, RestrictedEngine, RestrictedExplain,
    RestrictedIdentity, RestrictedReadCaps, RestrictedReadError, RestrictedReadErrorKind,
    RestrictedReadResult, RestrictedTruncation,
};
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

/// Execute one caller-supplied statement and return at most `caps` of its result.
pub async fn execute(
    session: Session,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
) -> Result<RestrictedReadResult> {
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
        // The Execute row limit stops PostgreSQL after one row past the cap.
        let fetched = tx
            .query_portal(&portal, caps.max_rows as i32 + 1)
            .await
            .map_err(refused)?;
        unchanged(&tx, &before).await?;
        let budget = caps.max_bytes as usize;
        let mut rows = Vec::new();
        let mut bytes = 2usize;
        let mut truncated = None;
        for (i, row) in fetched.iter().enumerate() {
            if i as u32 == caps.max_rows {
                truncated = Some(RestrictedTruncation::Rows);
                break;
            }
            let separator = usize::from(i != 0);
            let remaining = budget.saturating_sub(bytes + separator);
            match value::decode_row(row, remaining) {
                Ok((values, size)) if size <= remaining => {
                    bytes += size + separator;
                    rows.push(values);
                }
                Ok(_) | Err(Error::RowTooLarge) => {
                    truncated = Some(RestrictedTruncation::Bytes);
                    break;
                }
                Err(e) => {
                    return Err(RestrictedReadError::new(
                        RestrictedReadErrorKind::Unsupported,
                        e.to_string(),
                    ));
                }
            }
        }
        drop(fetched);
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
