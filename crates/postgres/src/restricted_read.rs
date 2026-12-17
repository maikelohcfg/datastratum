//! Natively enforced restricted reads of caller-supplied SQL.
//!
//! The explicitly approved API rechecks the reviewed identity in this transaction
//! and applies a separate positive SELECT grammar to elevated accounts.
//!
//! Both paths enforce PostgreSQL's native read-only transaction:
//!
//! * The caller supplies a dedicated, freshly authenticated [`Session`] and this
//!   module consumes it. It is never an editor session and never reused, so a
//!   session-level `set_config`, advisory lock, prepared statement or temporary
//!   object cannot reach a later request.
//! * Both paths require the login to run as itself
//!   (`current_user = session_user`). The ordinary API excludes superusers,
//!   server file and program roles, and roles that can read other sessions or
//!   sensitive system tables. The approved API matches the reviewed identity
//!   inside the transaction, then constrains elevated accounts to supported
//!   SELECT expressions and verified application tables.
//! * `BEGIN … READ ONLY` (SQLSTATE 25006 for writes, DDL, `nextval`, locking
//!   clauses and data-modifying CTEs). A snapshot is taken before the statement,
//!   so `SET TRANSACTION READ WRITE` fails with 25001.
//! * The extended query protocol: Parse accepts exactly one statement (42601).
//! * `statement_timeout`, `lock_timeout`, `client_connection_check_interval`
//!   and a client-side deadline that sends a native cancel request. Because
//!   `statement_timeout` restarts with each protocol Execute, it is set to the
//!   time left of one deadline for the whole statement before every batch.
//! * The portal is executed in batches of 16 rows, streamed and decoded as
//!   they arrive. Execution stops at the row cap (one row past it detects
//!   truncation) or within one batch of the byte cap, which is applied to each
//!   decoded row. Both mark explicit truncation.
//! * After the statement the transaction start time, read-only setting and
//!   identities must be unchanged, so `COMMIT`, `ROLLBACK` or a role switch
//!   withholds the result.
//! * The ordinary SQL screen also refuses statements naming functions that
//!   signal other sessions or the server (`pg_terminate_backend`,
//!   `pg_cancel_backend`, `pg_reload_conf`, `pg_rotate_logfile`,
//!   `pg_promote`), run SQL text or read a relation named at run time (`…_to_xml…`), open other connections
//!   (`dblink…`) or read other sessions' statement text (`pg_stat_activity`,
//!   `pg_stat_get_activity`, `pg_stat_get_backend_activity`,
//!   `pg_stat_statements`) are refused, and so is `PREPARE` (including `PREPARE
//!   TRANSACTION`). PostgreSQL lets every login signal its own other sessions
//!   by default. Revoking EXECUTE on those functions or using a dedicated
//!   login protects those sessions at the database level.
use crate::{Error, Session, TransactionStatus, administration, cancel_backend, value};
use datastratum_core::approved;
use datastratum_core::{
    Column, RESTRICTED_READ_MAX_PLAN_BYTES, RestrictedEngine, RestrictedExplain,
    RestrictedIdentity, RestrictedReadCaps, RestrictedReadError, RestrictedReadErrorKind,
    RestrictedReadResult, RestrictedTruncation,
};
use futures_util::TryStreamExt;
use std::{collections::HashMap, future::Future, time::Instant};
use tokio::time::{Duration, timeout};
use tokio_postgres::{Client, GenericClient, IsolationLevel, Transaction};

const APPROVED_RELATIONS: &str = include_str!("restricted_read/approved_relations.sql");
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

/// Require the current dedicated reader to match the reviewed catalog origin
/// inside the database transaction, including when a proxy assigns backends.
pub fn bind_origin(session: &mut Session, origin: administration::Identity) {
    session.restricted_origin = Some(origin);
}

async fn confirm_origin(
    tx: &Transaction<'_>,
    origin: Option<&administration::Identity>,
) -> Result<()> {
    if let Some(origin) = origin {
        let matches = administration::current(tx)
            .await
            .is_ok_and(|observed| observed == *origin);
        if !matches {
            return Err(
                changed("PostgreSQL reached a different or unverified database identity.")
                    .infrastructure(),
            );
        }
    }
    Ok(())
}

/// Observe the login, its role attributes and write-capable privileges.
pub async fn inspect(session: &mut Session) -> Result<RestrictedIdentity> {
    let origin = session.restricted_origin.clone();
    let client = live(session)?;
    timeout(Duration::from_secs(10), async {
        if let Some(origin) = origin.as_ref() {
            let tx = client
                .build_transaction()
                .read_only(true)
                .start()
                .await
                .map_err(refused)?;
            confirm_origin(&tx, Some(origin)).await?;
            let id = identity(&tx).await?;
            tx.rollback().await.map_err(refused)?;
            Ok(id)
        } else {
            identity(&*client).await
        }
    })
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
        reads_other_sessions: row.get(8),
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
    if id.reads_other_sessions {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Ineligible,
            "A login that can read every session's statements (pg_read_all_stats, pg_monitor) or the account table's password hashes (pg_read_all_data or SELECT on pg_authid) cannot run restricted reads.",
        ));
    }
    Ok(())
}

async fn begin<'a>(
    client: &'a mut Client,
    caps: RestrictedReadCaps,
    origin: Option<&administration::Identity>,
    expected: Option<&RestrictedIdentity>,
) -> Result<(Transaction<'a>, Option<Vec<String>>, tokio_postgres::Row)> {
    let elevated = expected
        .map(|id| approved::verify(id, id))
        .transpose()?
        .unwrap_or(false);
    let tx = client
        .build_transaction()
        .isolation_level(if elevated {
            // Inspect relation metadata after acquiring every relation lock.
            // A snapshot taken before waiting could describe an older shape.
            IsolationLevel::ReadCommitted
        } else {
            IsolationLevel::RepeatableRead
        })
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
    let path = if elevated {
        let path = tx
            .query_one(
                "SELECT pg_catalog.current_schemas(true)::pg_catalog.text[]",
                &[],
            )
            .await
            .map_err(refused)?
            .get::<_, Vec<String>>(0);
        tx.batch_execute(
            "SET LOCAL search_path = pg_catalog; SET LOCAL constraint_exclusion = off",
        )
        .await
        .map_err(refused)?;
        Some(path)
    } else {
        None
    };
    // Observe the same native target and account before preparing submitted SQL.
    confirm_origin(&tx, origin).await?;
    let id = identity(&tx).await?;
    if let Some(expected) = expected {
        approved::verify(expected, &id)?;
    } else {
        eligible(&id)?;
    }
    let before = tx.query_one(OBSERVE, &[]).await.map_err(refused)?;
    if before.get::<_, String>(3) != "on" {
        return Err(changed("PostgreSQL did not start a read-only transaction."));
    }
    Ok((tx, path, before))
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
    work: impl AsyncFnOnce(&mut Client, Option<&administration::Identity>) -> Result<T>,
) -> Result<T> {
    let token = session
        .client
        .as_ref()
        .map(Client::cancel_token)
        .ok_or_else(|| {
            changed("The dedicated PostgreSQL read connection closed.").infrastructure()
        })?;
    let transport = session.transport.clone();
    let origin = session.restricted_origin.clone();
    let deadline = Duration::from_secs(u64::from(caps.timeout_seconds)) + GRACE;
    let outcome = {
        let client = live(&mut session).map_err(RestrictedReadError::infrastructure)?;
        let run = work(client, origin.as_ref());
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

/// Names refused as substrings of the lower-cased statement. PostgreSQL itself
/// allows these calls in a read-only transaction. A refusal counts toward a
/// grant's failure budget even when the name appears only in a literal or an
/// alias.
const REFUSED_NAMES: &[&str] = &[
    // Signal other sessions or the server.
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "pg_promote",
    // Run a query passed as text, where any name can be assembled at run time.
    // `ts_stat` and `ts_rewrite` are callable by every login; `xpath_table`
    // comes with the xml2 extension.
    "ts_stat",
    "ts_rewrite",
    "xpath_table",
    // `query_to_xml`, `cursor_to_xml`, and `table_`, `schema_` and
    // `database_to_xml` with their `_and_xmlschema` variants: each reads a
    // relation or query chosen at run time.
    // A `regclass` built from text at run time is not refused: casts to it
    // are common in ordinary catalog reads, and none of the built-in
    // functions left can read a relation's rows from it.
    "_to_xml",
    // Open another connection that is not read-only.
    "dblink",
    // Read other sessions' statement text. A login always sees its own other
    // sessions here; `pg_read_all_stats` and `pg_monitor` (ineligible) see all.
    "pg_stat_activity",
    "pg_stat_get_activity",
    "pg_stat_get_backend_activity",
    "pg_stat_statements",
];

/// Whether the statement contains a Unicode-escape identifier or string
/// (`U&"…"`, `U&'…'`), which can spell any refused name without containing it.
/// The PostgreSQL scanner reads `U&` as an escape prefix only when it starts a
/// token, so an identifier ending in `u` followed by `&'…'` is not one.
fn unicode_escape(lower: &str) -> bool {
    let b = lower.as_bytes();
    b.windows(3).enumerate().any(|(i, w)| {
        w[0] == b'u'
            && w[1] == b'&'
            && matches!(w[2], b'"' | b'\'')
            && (i == 0
                || !(b[i - 1].is_ascii_alphanumeric()
                    || matches!(b[i - 1], b'_' | b'$')
                    || b[i - 1] >= 0x80))
    })
}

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

/// A safeguard before the native boundary, not a guarantee. It refuses the
/// listed names, Unicode-escape spellings and the built-in functions that run
/// query text. A function the login can already call that runs dynamic SQL
/// (for example a PL/pgSQL `EXECUTE`) can still reach a refused name.
///
/// `E'…'` strings are not refused: their `\x`, `\u` and octal escapes only
/// produce string values, and a string runs as SQL only through a function
/// that executes query text, which is refused by name. Such a function would
/// also accept a name assembled by concatenation, so decoding escapes would
/// add nothing.
pub fn screen(sql: &str) -> Result<()> {
    let lower = sql.to_lowercase();
    if unicode_escape(&lower) {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unsupported,
            "Restricted reads cannot use Unicode-escape identifiers or strings (U&).",
        ));
    }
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

/// The approved tables of an elevated statement, by name and by the OID that
/// the checks observed while this transaction held all of them, and the
/// qualified names that must be their columns.
struct Approved {
    relations: Vec<approved::Relation>,
    columns: Vec<approved::ColumnRef>,
    oids: Vec<u32>,
}

impl Approved {
    async fn observe(
        tx: &Transaction<'_>,
        relations: &[approved::Relation],
        columns: &[approved::ColumnRef],
    ) -> Result<Vec<u32>> {
        let (schemas, names): (Vec<&str>, Vec<&str>) = relations
            .iter()
            .map(|r| (r.schema.as_str(), r.name.as_str()))
            .unzip();
        let column_schemas: Vec<&str> =
            columns.iter().map(|c| c.relation.schema.as_str()).collect();
        let column_tables: Vec<&str> = columns.iter().map(|c| c.relation.name.as_str()).collect();
        let column_names: Vec<&str> = columns.iter().map(|c| c.column.as_str()).collect();
        let row = tx
            .query_one(
                APPROVED_RELATIONS,
                &[
                    &schemas,
                    &names,
                    &column_schemas,
                    &column_tables,
                    &column_names,
                ],
            )
            .await
            .map_err(refused)?;
        let (oids, approved, alone): (Vec<u32>, bool, bool) = (row.get(0), row.get(1), row.get(2));
        if oids.len() != relations.len() || !approved || !alone {
            return Err(approved::unsupported());
        }
        let exposed: Option<i64> = row.get(4);
        if let Some(r) = exposed.and_then(|i| relations.get(usize::try_from(i - 1).ok()?)) {
            return Err(RestrictedReadError::new(
                RestrictedReadErrorKind::Ineligible,
                format!(
                    "This login has administrator or server file rights, and a role without them \
                     can change {}.{}, its schema or a parent table so that reading it would run \
                     that role's code with those rights. Use a login without administrator or \
                     server file rights for SQL access.",
                    approved::Dialect::Postgres.quote(&r.schema),
                    approved::Dialect::Postgres.quote(&r.name),
                ),
            ));
        }
        let missing: Option<i64> = row.get(3);
        if let Some(column) = missing.and_then(|i| columns.get(usize::try_from(i - 1).ok()?)) {
            return Err(approved::not_a_column(&column.written));
        }
        Ok(oids)
    }

    /// Planning may evaluate functions of the tables' indexes and statistics.
    /// Planning must have used exactly the checked tables, still unchanged.
    async fn confirm(&self, tx: &Transaction<'_>) -> Result<()> {
        match Self::observe(tx, &self.relations, &self.columns).await {
            Ok(oids) if oids == self.oids => Ok(()),
            Ok(_)
            | Err(RestrictedReadError {
                kind: RestrictedReadErrorKind::Unsupported | RestrictedReadErrorKind::Ineligible,
                ..
            }) => Err(changed(
                "The tables of the statement changed while it was planned. The result was withheld.",
            )),
            Err(e) => Err(e),
        }
    }
}

async fn checked_sql<'a>(
    tx: &Transaction<'_>,
    sql: &'a str,
    path: Option<&[String]>,
) -> Result<(std::borrow::Cow<'a, str>, Option<Approved>)> {
    let Some(path) = path else {
        screen(sql)?;
        return Ok((std::borrow::Cow::Borrowed(sql), None));
    };
    let dialect = approved::Dialect::Postgres;
    let parsed = approved::parse(sql, dialect)?;
    let mut resolved = HashMap::new();
    for name in parsed.unqualified_relations() {
        if resolved.contains_key(name) {
            continue;
        }
        let row = tx
            .query_opt(
                "SELECT n.nspname::text
             FROM pg_catalog.unnest($1::text[]) WITH ORDINALITY AS path(schema_name, position)
             JOIN pg_catalog.pg_namespace n ON n.nspname=path.schema_name
             JOIN pg_catalog.pg_class c ON c.relnamespace=n.oid
             WHERE c.relname=$2 ORDER BY path.position LIMIT 1",
                &[&path, &name],
            )
            .await
            .map_err(refused)?
            .ok_or_else(approved::unsupported)?;
        resolved.insert(name.to_owned(), row.get::<_, String>(0));
    }
    let select = parsed.bind(None, |name| resolved.get(name).cloned())?;
    // Lock every table in one statement before checking any. Checking each one
    // as it is locked would let the owner of an earlier table change it while
    // this transaction waits for a later one. Lock in one order, by schema and
    // name, so that two reads of the same tables cannot deadlock.
    let mut order: Vec<&approved::Relation> = select.relations.iter().collect();
    order.sort_by(|x, y| (&x.schema, &x.name).cmp(&(&y.schema, &y.name)));
    order.dedup_by(|x, y| x.schema == y.schema && x.name == y.name);
    let tables: Vec<String> = order
        .into_iter()
        .map(|r| {
            format!(
                "ONLY {}.{}",
                dialect.quote(&r.schema),
                dialect.quote(&r.name)
            )
        })
        .collect();
    if !tables.is_empty() {
        tx.batch_execute(&format!(
            "LOCK TABLE {} IN ACCESS SHARE MODE",
            tables.join(", ")
        ))
        .await
        .map_err(refused)?;
    }
    let oids = Approved::observe(tx, &select.relations, &select.columns).await?;
    let approved = Approved {
        relations: select.relations,
        columns: select.columns,
        oids,
    };
    Ok((std::borrow::Cow::Owned(select.sql), Some(approved)))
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
    execute_statement(session, sql, caps, cancel, None).await
}

/// Run under the identity explicitly reviewed for an AI SQL grant.
pub async fn execute_approved(
    session: Session,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
    expected: &RestrictedIdentity,
) -> Result<RestrictedReadResult> {
    execute_statement(session, sql, caps, cancel, Some(expected)).await
}

async fn execute_statement(
    session: Session,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
    expected: Option<&RestrictedIdentity>,
) -> Result<RestrictedReadResult> {
    let caps = caps.checked()?;
    guarded(session, caps, cancel, async move |client, origin| {
        let started = Instant::now();
        let (tx, path, before) = begin(client, caps, origin, expected)
            .await
            .map_err(RestrictedReadError::infrastructure)?;
        let (sql, approved) = checked_sql(&tx, sql, path.as_deref()).await?;
        // Parse/Describe: PostgreSQL rejects more than one statement here.
        let statement = tx.prepare(sql.as_ref()).await.map_err(refused)?;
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
        // Bind plans the statement. Nothing runs before the plan's tables are confirmed.
        let portal = tx.bind(&statement, &[]).await.map_err(refused)?;
        if let Some(approved) = &approved {
            approved.confirm(&tx).await?;
        }
        // The portal is executed in small batches whose rows are decoded as they
        // arrive, so at most one undecoded row is held and neither this process
        // nor the server runs far past the byte cap. The final Execute asks for
        // one row past the row cap to detect row truncation.
        let budget = caps.max_bytes as usize;
        let mut rows = Vec::new();
        let mut bytes = 2usize;
        let mut truncated = None;
        let deadline = started + Duration::from_secs(u64::from(caps.timeout_seconds));
        'portal: loop {
            // statement_timeout restarts with each Execute, so every batch gets
            // only what remains of one deadline for the whole statement. This
            // also restores a limit the statement turned off with set_config.
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(RestrictedReadError::new(
                    RestrictedReadErrorKind::Timeout,
                    "The restricted read exceeded its time limit.",
                ));
            }
            let wanted = (caps.max_rows as usize + 1 - rows.len()).min(PORTAL_BATCH);
            let limit = format!("SET LOCAL statement_timeout = {}", left.as_millis().max(1));
            // Both messages are sent before either reply is awaited, so the
            // limit costs no extra round trip.
            let (_, stream) = futures_util::future::try_join(
                tx.batch_execute(&limit),
                tx.query_portal_raw(&portal, wanted as i32),
            )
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
    explain_statement(session, sql, caps, cancel, None).await
}

/// Run under the identity explicitly reviewed for an AI SQL grant.
pub async fn explain_approved(
    session: Session,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
    expected: &RestrictedIdentity,
) -> Result<RestrictedExplain> {
    explain_statement(session, sql, caps, cancel, Some(expected)).await
}

async fn explain_statement(
    session: Session,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
    expected: Option<&RestrictedIdentity>,
) -> Result<RestrictedExplain> {
    let caps = caps.checked()?;
    guarded(session, caps, cancel, async move |client, origin| {
        let started = Instant::now();
        let (tx, path, before) = begin(client, caps, origin, expected)
            .await
            .map_err(RestrictedReadError::infrastructure)?;
        let (sql, approved) = checked_sql(&tx, sql, path.as_deref()).await?;
        // Parsing the statement alone proves it is exactly one statement. The
        // EXPLAIN grammar then accepts only that explainable statement without
        // ANALYZE, which PostgreSQL plans but never executes.
        let statement = tx.prepare(sql.as_ref()).await.map_err(refused)?;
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
        if let Some(approved) = &approved {
            approved.confirm(&tx).await?;
        }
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
            // Unicode escapes spell any name without containing it.
            "SELECT U&\"pg_terminate_backen\\0064\"(pid) FROM pg_stat_activity",
            "SELECT u&\"dblin\\006b_exec\"('dbname=x', 'DELETE FROM t')",
            "SELECT U&\"d!0061ta\" UESCAPE '!' FROM t",
            "SELECT U&'\\0041'",
            "SELECT 1, U&'x'",
            "SELECT (U&\"x\")",
            // Built-ins that run a query passed as text.
            "SELECT * FROM ts_stat('SELECT to_tsvector(pg_terminate_' || 'backend(pid)::text) FROM t')",
            "SELECT TS_STAT('SELECT v FROM t', 'ab')",
            "SELECT ts_rewrite('a'::tsquery, 'SELECT t, s FROM aliases')",
            "SELECT query_to_xmlschema('SELECT 1', true, true, '')",
            "SELECT query_to_xml_and_xmlschema('SELECT 1', true, true, '')",
            "SELECT cursor_to_xml('c', 1, true, true, '')",
            "SELECT cursor_to_xmlschema('c', true, true, '')",
            // Relations named at run time.
            "SELECT table_to_xml(('pg_stat_' || 'activity')::regclass, true, false, '')",
            "SELECT TABLE_TO_XML_AND_XMLSCHEMA(to_regclass('t'), true, false, '')",
            "SELECT table_to_xmlschema('t'::regclass, true, false, '')",
            "SELECT schema_to_xml('pg_catalog', true, false, '')",
            "SELECT database_to_xml_and_xmlschema(true, false, '')",
            "SELECT * FROM xpath_table('id', 'doc', 't', '/a', 'true') AS x(id int, a text)",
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
            // Casts to regclass are ordinary in catalog reads.
            "SELECT relid::regclass, n_live_tup FROM pg_stat_user_tables",
            "SELECT xmlelement(name a, 'to_xml')",
            // Not Unicode escapes: `&` here is the bitwise operator.
            "SELECT bitu&'1'::bit(1) FROM t",
            "SELECT u & 1 FROM t",
            "SELECT u_&'1' FROM t",
            // E strings only produce values.
            "SELECT E'pg_terminate_backen\\x64'",
            "SELECT E'\\u0041\\101'",
            "(SELECT 1)",
        ] {
            assert!(screen(sql).is_ok(), "{sql}");
        }
        assert_eq!(first_keyword("/* x */ ( -- y\n Select 1"), "Select");
    }
}
