//! Natively enforced restricted reads of caller-supplied SQL on MySQL and MariaDB.
//!
//! The explicitly approved API rechecks the reviewed identity in this transaction
//! and applies a positive SELECT grammar with native InnoDB table bindings to
//! elevated accounts.
//!
//! * The caller supplies a dedicated, freshly authenticated [`MysqlConnection`]
//!   and this module consumes it, so session variables, temporary tables,
//!   user-level locks and prepared statements cannot reach a later request.
//! * `SET SESSION TRANSACTION READ ONLY` makes every transaction on the session
//!   read-only, including one implicitly started after a statement commits.
//!   `START TRANSACTION READ ONLY` then rejects writes, DDL and stored routines
//!   that modify non-temporary tables (MySQL/MariaDB error 1792, SQLSTATE 25006).
//! * The standard SQL screen accepts statements whose first keyword
//!   (after whitespace, comments and opening parentheses) is `SELECT`, `WITH`,
//!   `SHOW`, `EXPLAIN`, `DESCRIBE`/`DESC`, `TABLE` or `VALUES` reach the server.
//!   `CALL` matters most: a procedure can run `START TRANSACTION READ WRITE` and
//!   `COMMIT`, which no session default prevents. Stored functions cannot commit
//!   (error 1422). Optimizer hints and executable comments are refused
//!   anywhere in the statement, because a hint such as `MAX_EXECUTION_TIME` or
//!   `SET_VAR` overrides the session's limits. `EXPLAIN FOR CONNECTION`, `SHOW
//!   EXPLAIN FOR` and `SHOW ANALYZE FOR` are refused because they report
//!   another session's running statement. The explicitly approved elevated
//!   path uses the positive SELECT grammar instead of this screen.
//! * The prepared-statement protocol accepts exactly one statement.
//! * The session's client character set is set to utf8mb4 and confirmed before
//!   any submitted text is sent. A server can force a multibyte client
//!   character set such as GBK, Big5 or SJIS on every login
//!   (`init_connect='SET NAMES gbk'`, `skip-character-set-client-handshake`).
//!   In those, the last byte of a UTF-8 character and a following backtick or
//!   quote form one character, so the server would read text that the grammar
//!   saw as a name or string as SQL. `ANSI_QUOTES` and `NO_BACKSLASH_ESCAPES`
//!   need no check: the approved grammar refuses double quotes and
//!   backslashes, so both readings of its text agree.
//! * `MAX_EXECUTION_TIME` (MySQL, SELECT only) or `max_statement_time`
//!   (MariaDB, every statement) bound execution natively. A client deadline or
//!   caller cancellation sends `KILL QUERY` on a separate verified connection.
//! * `sql_select_limit` stops the server one row past the row cap unless the
//!   statement has its own larger `LIMIT`; the client then stops reading and
//!   discards the connection. The byte cap is applied to the decoded values.
//! * The server's transaction status flags after the statement must still
//!   report a read-only transaction, so `COMMIT`/`ROLLBACK` withhold the result.
//!   A truncated result is checked too: the statement is stopped with `KILL
//!   QUERY`, its remainder discarded, and the state confirmed before release.
//!
//! MySQL and MariaDB permit `CREATE TEMPORARY TABLE`, `GET_LOCK()`, `SLEEP()` and
//! locking reads in read-only transactions. They end with the discarded session
//! and the time limit. `SELECT … INTO OUTFILE` requires FILE, which makes the
//! account ineligible for the standard path. The approved grammar refuses
//! `INTO OUTFILE` and routine calls. EXECUTE is reported as write-capable
//! because a routine can write in its own transaction when called directly.
use crate::catalog::{CatalogAuthority, observe_authority};
use crate::{Family, MysqlConnection, Report, editor::values};
use datastratum_core::approved;
use datastratum_core::{
    Column, RESTRICTED_READ_MAX_PLAN_BYTES, RestrictedEngine, RestrictedExplain,
    RestrictedIdentity, RestrictedReadCaps, RestrictedReadError, RestrictedReadErrorKind,
    RestrictedReadResult, RestrictedTruncation, Value,
};
use mysql_async::{Conn, Opts, consts::StatusFlags, prelude::Queryable};
use std::{future::Future, time::Instant};
use tokio::time::{Duration, timeout};

type Result<T> = std::result::Result<T, RestrictedReadError>;
const GRACE: Duration = Duration::from_secs(3);
/// Privileges that can change data, schema, files or other sessions outside a
/// read-only transaction.
const WRITE: &[&str] = &[
    "INSERT",
    "UPDATE",
    "DELETE",
    "CREATE",
    "DROP",
    "ALTER",
    "INDEX",
    "CREATE VIEW",
    "CREATE ROUTINE",
    "ALTER ROUTINE",
    "TRIGGER",
    "EVENT",
    "FILE",
    "SUPER",
    "CREATE USER",
    "GRANT OPTION",
    "RELOAD",
    "SHUTDOWN",
    "LOCK TABLES",
    "DELETE HISTORY",
    "CREATE TABLESPACE",
    "EXECUTE",
];

/// First keywords of statements that read. Everything else is refused before it
/// reaches the server.
const READ_KEYWORDS: &[&str] = &[
    "SELECT", "WITH", "SHOW", "EXPLAIN", "DESCRIBE", "DESC", "TABLE", "VALUES",
];

/// Skip whitespace and comments. Executable comments never reach here: they
/// are refused anywhere in the statement first.
fn trivia(mut rest: &str) -> Option<&str> {
    loop {
        rest = rest.trim_start();
        if let Some(body) = rest.strip_prefix("/*") {
            rest = &body[body.find("*/")? + 2..];
        } else if rest.starts_with('#')
            || rest.strip_prefix("--").is_some_and(|r| {
                r.is_empty() || r.starts_with(|c: char| c.is_whitespace() || c.is_control())
            })
        {
            rest = rest.split_once('\n').map_or("", |(_, r)| r);
        } else {
            return Some(rest);
        }
    }
}

/// The leading tokens of a statement: words, quoted names or strings (as one
/// token each) and single punctuation characters, with comments skipped.
fn tokens(mut rest: &str, n: usize) -> Vec<&str> {
    let mut out = Vec::new();
    while out.len() < n {
        let Some(r) = trivia(rest).filter(|r| !r.is_empty()) else {
            break;
        };
        let first = r.chars().next().unwrap_or(' ');
        let len = if matches!(first, '\'' | '"' | '`') {
            r[1..].find(first).map_or(r.len(), |end| end + 2)
        } else if first.is_ascii_alphanumeric() || matches!(first, '_' | '$') {
            r.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '$')))
                .unwrap_or(r.len())
        } else {
            first.len_utf8()
        };
        out.push(&r[..len]);
        rest = &r[len..];
    }
    out
}

/// `EXPLAIN [FORMAT = name] FOR CONNECTION n` (both engines, with `DESCRIBE`
/// or `DESC`), `SHOW EXPLAIN … FOR n` and `SHOW ANALYZE … FOR n` (MariaDB)
/// report another session's running statement. `SHOW ENGINE … STATUS` shows
/// running transactions' statements, and `SHOW BINLOG EVENTS` and `SHOW
/// RELAYLOG EVENTS` can show other accounts' statement text.
fn other_session(head: &[&str]) -> bool {
    let is = |i: usize, word: &str| head.get(i).is_some_and(|t| t.eq_ignore_ascii_case(word));
    if is(0, "SHOW") {
        return ["EXPLAIN", "ANALYZE", "ENGINE", "BINLOG", "RELAYLOG"]
            .iter()
            .any(|w| is(1, w));
    }
    if !(is(0, "EXPLAIN") || is(0, "DESCRIBE") || is(0, "DESC")) {
        return false;
    }
    let mut i = 1;
    loop {
        if is(i, "FORMAT") {
            i += if head.get(i + 1) == Some(&"=") { 3 } else { 2 };
        } else if is(i, "EXTENDED") || is(i, "PARTITIONS") || is(i, "ANALYZE") {
            i += 1;
        } else {
            return is(i, "FOR") && is(i + 1, "CONNECTION");
        }
    }
}

/// Refuse statements that do not start with a read keyword. The read-only
/// transaction remains the guarantee; this keeps `CALL`, `KILL`, `SET`
/// (including MariaDB's `SET STATEMENT … FOR`), `HANDLER`, `DO`, `PREPARE` and
/// the rest away from the server.
///
/// Optimizer hints (`/*+ MAX_EXECUTION_TIME(…) */`, `/*+ SET_VAR(…) */`) and
/// executable comments (`/*!…*/`, `/*M!…*/`) are refused anywhere in the
/// statement, even inside a string literal, because a hint overrides the
/// session's execution limits for that statement. Statements that report
/// another session's running statement are refused too, and so is any
/// statement naming `processlist` (`SHOW PROCESSLIST`,
/// `information_schema.PROCESSLIST`, `sys.processlist`) or
/// `performance_schema`, which show the statement text of the login's own
/// other sessions, or of every account with PROCESS. A SELECT has no dynamic
/// SQL once `PREPARE` and `CALL` are refused, so these names cannot be built
/// at run time; a view an administrator defines over these tables can still
/// reach them.
pub fn screen(sql: &str) -> Result<()> {
    let refuse = || {
        Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unsupported,
            "MySQL and MariaDB accept only SELECT, WITH, SHOW, EXPLAIN, DESCRIBE, TABLE or VALUES statements.",
        ))
    };
    if sql.contains("/*+") || sql.contains("/*!") || sql.contains("/*M!") || sql.contains("/*m!") {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unsupported,
            "Restricted reads cannot carry optimizer hints or executable comments.",
        ));
    }
    let other = || {
        Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Unsupported,
            "Restricted reads cannot read other sessions' statements, the process list or the server's logs.",
        ))
    };
    let lower = sql.to_ascii_lowercase();
    if ["processlist", "performance_schema"]
        .iter()
        .any(|name| lower.contains(name))
    {
        return other();
    }
    let mut rest = sql;
    loop {
        let Some(r) = trivia(rest) else {
            return refuse();
        };
        match r.strip_prefix('(') {
            Some(r) => rest = r,
            None => {
                rest = r;
                break;
            }
        }
    }
    let head = tokens(rest, 12);
    let word = head.first().copied().unwrap_or("");
    if !READ_KEYWORDS.iter().any(|k| word.eq_ignore_ascii_case(k)) {
        return refuse();
    }
    if other_session(&head) {
        return other();
    }
    Ok(())
}

/// Global privileges a read-only transaction either refuses natively or that
/// cannot change anything. Any other global privilege (SUPER, FILE, RELOAD,
/// SHUTDOWN, CREATE USER, GRANT OPTION, MySQL dynamic privileges such as
/// SYSTEM_VARIABLES_ADMIN or CONNECTION_ADMIN, MariaDB's split SUPER
/// privileges) acts outside the transaction (`SET GLOBAL`, `KILL`, `INTO
/// OUTFILE`, `FLUSH`, `SHUTDOWN`) and makes the account ineligible.
const TRANSACTIONAL_GLOBAL: &[&str] = &[
    "USAGE",
    "SELECT",
    "SHOW DATABASES",
    "SHOW VIEW",
    "SHOW CREATE ROUTINE",
    "REFERENCES",
    "EXECUTE",
    "CREATE TEMPORARY TABLES",
    "INSERT",
    "UPDATE",
    "DELETE",
    "CREATE",
    "DROP",
    "ALTER",
    "INDEX",
    "CREATE VIEW",
    "CREATE ROUTINE",
    "ALTER ROUTINE",
    "TRIGGER",
    "EVENT",
    "LOCK TABLES",
    "DELETE HISTORY",
    "CREATE TABLESPACE",
];

/// Global privileges that change nothing but show other accounts' statement
/// text (PROCESS: `SHOW PROCESSLIST`, `INNODB_TRX`, `SHOW ENGINE INNODB
/// STATUS`) or the binary and relay logs and replication status (`SHOW
/// BINLOG EVENTS`, `SHOW RELAYLOG EVENTS`). They make the account ineligible
/// and are named as such in the review.
const MONITORING: &[&str] = &[
    "PROCESS",
    "REPLICATION CLIENT",
    "REPLICATION SLAVE",
    "BINLOG MONITOR",
    "SLAVE MONITOR",
    "REPLICA MONITOR",
];

/// Whether the account can act outside a read-only transaction. Privileges
/// reached through a granted role are not listed in `USER_PRIVILEGES`, and a
/// statement may activate any granted role, so any applicable role counts.
fn administrative(held: &[(String, String)], roles: u64) -> bool {
    roles > 0
        || held.iter().any(|(p, scope)| {
            scope == "all databases"
                && !TRANSACTIONAL_GLOBAL.contains(&p.as_str())
                && !MONITORING.contains(&p.as_str())
        })
}

/// Schemas whose tables and views show other accounts' statements
/// (`performance_schema` and the `sys` views over it, which run with the
/// caller's privileges), the account table with its password hashes, and the
/// general and slow query logs (`mysql`).
const SYSTEM_SCHEMAS: &[&str] = &["mysql", "performance_schema", "sys"];

/// Whether the account can read other accounts' statements, the binary log or
/// the account table. Decided by privilege rather than by name, so every view
/// over these tables is covered: a monitoring privilege, or SELECT on all
/// databases or anywhere in a system schema. A schema-level grant may be a
/// wildcard pattern (`%`, `_`), which counts if it matches a system schema.
fn monitoring(held: &[(String, String)]) -> bool {
    held.iter().any(|(p, scope)| {
        if scope == "all databases" {
            return MONITORING.contains(&p.as_str()) || p == "SELECT";
        }
        if p != "SELECT" {
            return false;
        }
        let scope = scope.to_ascii_lowercase();
        SYSTEM_SCHEMAS.iter().any(|system| {
            scope
                .strip_prefix(system)
                .is_some_and(|rest| rest.starts_with('.'))
                || (!scope.contains('.') && like(scope.as_bytes(), system.as_bytes()))
        })
    })
}

/// MySQL's database-name grant pattern: `%` matches any run, `_` one
/// character, and a backslash makes the next character literal.
fn like(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'%', rest)) => (0..=name.len()).any(|i| like(rest, &name[i..])),
        Some((b'_', rest)) => !name.is_empty() && like(rest, &name[1..]),
        Some((b'\\', rest)) if !rest.is_empty() => {
            name.first() == Some(&rest[0]) && like(&rest[1..], &name[1..])
        }
        Some((c, rest)) => name.first() == Some(c) && like(rest, &name[1..]),
    }
}

/// A row or result packet larger than the connection's packet limit.
pub(crate) fn packet_too_large(e: &mysql_async::Error) -> bool {
    use mysql_common::proto::codec::error::PacketCodecError;
    match e {
        mysql_async::Error::Driver(mysql_async::DriverError::PacketTooLarge) => true,
        mysql_async::Error::Io(mysql_async::IoError::Io(io)) => io
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<PacketCodecError>())
            .is_some_and(|c| matches!(c, PacketCodecError::PacketTooLarge)),
        _ => false,
    }
}

fn native(e: mysql_async::Error) -> RestrictedReadError {
    if packet_too_large(&e) {
        // The statement chose a value larger than any byte cap permits.
        return RestrictedReadError::new(
            RestrictedReadErrorKind::TooLarge,
            "A row exceeds the 1 MiB packet limit of restricted reads.",
        );
    }
    match e {
        mysql_async::Error::Server(s) => {
            let mut e =
                RestrictedReadError::native(Some(s.state), Some(i32::from(s.code)), s.message);
            // MySQL MAX_EXECUTION_TIME (3024) and MariaDB max_statement_time (1969).
            if matches!(s.code, 3024 | 1969) {
                e.kind = RestrictedReadErrorKind::Timeout;
            }
            e
        }
        _ => RestrictedReadError::new(
            RestrictedReadErrorKind::Unavailable,
            "The dedicated MySQL-protocol read connection failed.",
        ),
    }
}
fn changed(message: &str) -> RestrictedReadError {
    RestrictedReadError::new(RestrictedReadErrorKind::SessionChanged, message)
}
fn engine(conn: &MysqlConnection) -> RestrictedEngine {
    match conn.report.family {
        Some(Family::Mariadb) => RestrictedEngine::Mariadb,
        _ => RestrictedEngine::Mysql,
    }
}

fn grantee(current: &str) -> Option<String> {
    let (user, host) = current.rsplit_once('@')?;
    Some(format!("'{user}'@'{host}'"))
}

async fn identity(conn: &mut Conn, engine: RestrictedEngine) -> Result<RestrictedIdentity> {
    let (version, database, current, role): (String, Option<String>, String, Option<String>) = conn
        .query_first("SELECT VERSION(), DATABASE(), CURRENT_USER(), CAST(CURRENT_ROLE() AS CHAR)")
        .await
        .map_err(native)?
        .ok_or_else(|| changed("The server did not report its identity."))?;
    let who =
        grantee(&current).ok_or_else(|| changed("The server did not report its identity."))?;
    let held: Vec<(String, String)> = conn
        .exec(
            "SELECT PRIVILEGE_TYPE, 'all databases' FROM information_schema.USER_PRIVILEGES WHERE GRANTEE = ? \
             UNION ALL SELECT PRIVILEGE_TYPE, TABLE_SCHEMA FROM information_schema.SCHEMA_PRIVILEGES WHERE GRANTEE = ? \
             UNION ALL SELECT PRIVILEGE_TYPE, CONCAT(TABLE_SCHEMA, '.', TABLE_NAME) FROM information_schema.TABLE_PRIVILEGES WHERE GRANTEE = ? \
             UNION ALL SELECT PRIVILEGE_TYPE, CONCAT(TABLE_SCHEMA, '.', TABLE_NAME, '.', COLUMN_NAME) FROM information_schema.COLUMN_PRIVILEGES WHERE GRANTEE = ? \
             LIMIT 2000",
            (&who, &who, &who, &who),
        )
        .await
        .map_err(native)?;
    let roles: Option<u64> = conn
        .query_first("SELECT COUNT(*) FROM information_schema.APPLICABLE_ROLES")
        .await
        .map_err(native)?;
    let superuser = administrative(&held, roles.unwrap_or(u64::MAX));
    let mut write_privileges: Vec<String> = held
        .iter()
        .filter(|(p, _)| WRITE.contains(&p.as_str()))
        .map(|(p, scope)| format!("{p} on {scope}"))
        .collect();
    write_privileges.sort();
    write_privileges.dedup();
    write_privileges.truncate(12);
    let assumable_roles = role
        .filter(|r| !r.is_empty() && r != "NONE")
        .map(|r| vec![r])
        .unwrap_or_default();
    Ok(RestrictedIdentity {
        engine,
        server_version: version,
        database: database.unwrap_or_default(),
        login: current.clone(),
        role: current,
        superuser,
        can_write: !write_privileges.is_empty(),
        write_privileges,
        assumable_roles,
        // KILL never passes the keyword screen.
        signals_sessions: false,
        reads_other_sessions: monitoring(&held),
    })
}

/// Observe the authenticated account and its write-capable privileges.
pub async fn inspect(conn: &mut MysqlConnection) -> Result<RestrictedIdentity> {
    if !conn.usable {
        return Err(changed("The dedicated read connection is unavailable."));
    }
    let engine = engine(conn);
    let expected = conn.ai_catalog_authority().cloned();
    let report = conn.report().clone();
    let reader = &mut conn.conn;
    timeout(Duration::from_secs(10), async {
        utf8mb4(reader).await?;
        if expected.is_some() {
            reader
                .query_drop("START TRANSACTION READ ONLY")
                .await
                .map_err(native)?;
            let observed = async {
                confirm_authority(reader, &report, expected.as_ref()).await?;
                identity(reader, engine).await
            }
            .await;
            reader.query_drop("ROLLBACK").await.map_err(native)?;
            observed
        } else {
            identity(reader, engine).await
        }
    })
    .await
    .map_err(|_| {
        RestrictedReadError::new(
            RestrictedReadErrorKind::Timeout,
            "Inspecting the account exceeded ten seconds.",
        )
    })?
}

async fn confirm_authority(
    conn: &mut Conn,
    report: &Report,
    expected: Option<&CatalogAuthority>,
) -> Result<()> {
    if let Some(expected) = expected {
        let current = observe_authority(conn, report).await.ok().flatten();
        if current.as_ref() != Some(expected) {
            return Err(changed(
                "The server or authenticated account of the restricted read changed.",
            )
            .infrastructure());
        }
    }
    Ok(())
}

/// Read every later statement as utf8mb4, whatever the server forced at login.
async fn utf8mb4(conn: &mut Conn) -> Result<()> {
    conn.query_drop("SET NAMES utf8mb4").await.map_err(native)?;
    let observed: Option<(String, String, String)> = conn
        .query_first(
            "SELECT @@session.character_set_client, @@session.character_set_connection, \
             @@session.character_set_results",
        )
        .await
        .map_err(native)?;
    if observed.is_none_or(|(client, connection, results)| {
        [client, connection, results].iter().any(|c| c != "utf8mb4")
    }) {
        return Err(changed(
            "The server did not keep the utf8mb4 client character set.",
        ));
    }
    Ok(())
}

fn in_read_only_transaction(conn: &Conn) -> bool {
    conn.last_ok_packet().is_some_and(|ok| {
        ok.status_flags()
            .contains(StatusFlags::SERVER_STATUS_IN_TRANS)
            && ok
                .status_flags()
                .contains(StatusFlags::SERVER_STATUS_IN_TRANS_READONLY)
    })
}

async fn begin(
    conn: &mut Conn,
    engine: RestrictedEngine,
    caps: RestrictedReadCaps,
    target: &CancellationTarget,
    expected: Option<&RestrictedIdentity>,
) -> Result<(u32, bool)> {
    // Before any submitted or generated text reaches the server.
    utf8mb4(conn).await?;
    let seconds = caps.timeout_seconds;
    let limit = match engine {
        RestrictedEngine::Mariadb => format!("SET SESSION max_statement_time = {seconds}"),
        _ => format!(
            "SET SESSION MAX_EXECUTION_TIME = {}",
            u64::from(seconds) * 1000
        ),
    };
    for statement in [
        "SET SESSION TRANSACTION READ ONLY".to_owned(),
        limit,
        format!("SET SESSION sql_select_limit = {}", caps.max_rows + 1),
        "SET SESSION lock_wait_timeout = 2".to_owned(),
        "SET SESSION innodb_lock_wait_timeout = 2".to_owned(),
        "START TRANSACTION READ ONLY".to_owned(),
    ] {
        conn.query_drop(statement).await.map_err(native)?;
    }
    confirm_authority(conn, &target.report, target.authority.as_ref()).await?;
    let id = identity(conn, engine).await?;
    let elevated = if let Some(expected) = expected {
        approved::verify(expected, &id)?
    } else {
        eligible(&id)?;
        false
    };
    let (read_only,): (i64,) = conn
        .query_first("SELECT @@session.transaction_read_only")
        .await
        .map_err(native)?
        .ok_or_else(|| changed("The server did not report the transaction mode."))?;
    if read_only != 1 || !in_read_only_transaction(conn) {
        return Err(changed("The server did not start a read-only transaction."));
    }
    Ok((conn.id(), elevated))
}

fn eligible(id: &RestrictedIdentity) -> Result<()> {
    if id.superuser {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Ineligible,
            "An account with administrative privileges or granted roles cannot run restricted reads.",
        ));
    }
    if id.reads_other_sessions {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Ineligible,
            "An account that can read other accounts' statements, the binary log or the account table (PROCESS, replication privileges, or SELECT on all databases or on mysql, sys or performance_schema) cannot run restricted reads.",
        ));
    }
    Ok(())
}

struct CancellationTarget {
    opts: Opts,
    report: Report,
    authority: Option<CatalogAuthority>,
    thread: u32,
}

impl CancellationTarget {
    async fn interrupt(&self) {
        let Some(expected) = &self.authority else {
            return;
        };
        let _ = timeout(Duration::from_secs(5), async {
            let Ok(mut control) = Conn::new(self.opts.clone()).await else {
                return;
            };
            // Thread IDs are local to a server. The control socket can land on a
            // different server through the same hostname or private route.
            if observe_authority(&mut control, &self.report)
                .await
                .ok()
                .flatten()
                .is_some_and(|observed| observed.same_reader(expected))
            {
                let _ = control
                    .query_drop(format!("KILL QUERY {}", self.thread))
                    .await;
            }
            let _ = control.disconnect().await;
        })
        .await;
    }
}

async fn guarded<T>(
    mut conn: MysqlConnection,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
    work: impl AsyncFnOnce(&mut Conn, RestrictedEngine, &CancellationTarget) -> Result<(T, bool)>,
) -> Result<T> {
    if !conn.usable {
        return Err(changed("The dedicated read connection is unavailable.").infrastructure());
    }
    let engine = engine(&conn);
    let target = CancellationTarget {
        opts: conn.conn.opts().clone(),
        report: conn.report().clone(),
        authority: conn.ai_catalog_authority().cloned(),
        thread: conn.conn.id(),
    };
    let deadline = Duration::from_secs(u64::from(caps.timeout_seconds)) + GRACE;
    let outcome = {
        let mut run = std::pin::pin!(timeout(deadline, work(&mut conn.conn, engine, &target)));
        let mut cancel = std::pin::pin!(cancel);
        std::future::poll_fn(|cx| {
            if cancel.as_mut().poll(cx).is_ready() {
                return std::task::Poll::Ready(Err(RestrictedReadErrorKind::Cancelled));
            }
            run.as_mut()
                .poll(cx)
                .map(|r| r.map_err(|_| RestrictedReadErrorKind::Timeout))
        })
        .await
    };
    match outcome {
        Ok(Ok((result, false))) => {
            // A drained session rolls back on disconnect.
            let _ = timeout(Duration::from_secs(2), conn.conn.disconnect()).await;
            Ok(result)
        }
        Ok(Ok((result, true))) => {
            // Stop the server instead of draining a result past the caps.
            target.interrupt().await;
            drop(conn);
            Ok(result)
        }
        Ok(Err(e)) => {
            target.interrupt().await;
            drop(conn);
            Err(e)
        }
        Err(kind) => {
            target.interrupt().await;
            drop(conn);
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

async fn prepare(conn: &mut Conn, sql: &str) -> Result<mysql_async::Statement> {
    let statement = conn.prep(sql).await.map_err(native)?;
    if statement.num_params() != 0 {
        return Err(RestrictedReadError::new(
            RestrictedReadErrorKind::Parameters,
            "Restricted reads do not bind parameters.",
        ));
    }
    Ok(statement)
}

async fn ordinary_relation(conn: &mut Conn, relation: &approved::Relation) -> Result<bool> {
    let result: Option<(u8,)> = conn
        .exec_first(
            "SELECT 1 FROM information_schema.TABLES t
             WHERE BINARY t.TABLE_SCHEMA=BINARY ? AND BINARY t.TABLE_NAME=BINARY ?
               AND t.TABLE_TYPE='BASE TABLE' AND t.ENGINE='InnoDB'
               AND NOT EXISTS (
                   SELECT 1 FROM information_schema.COLUMNS c
                   WHERE BINARY c.TABLE_SCHEMA=BINARY t.TABLE_SCHEMA
                     AND BINARY c.TABLE_NAME=BINARY t.TABLE_NAME
                     AND COALESCE(OCTET_LENGTH(c.GENERATION_EXPRESSION),0)>0)
             LIMIT 1",
            (&relation.schema, &relation.name),
        )
        .await
        .map_err(native)?;
    Ok(result.is_some())
}

async fn checked_sql<'a>(
    conn: &mut Conn,
    sql: &'a str,
    elevated: bool,
    expected: Option<&RestrictedIdentity>,
    screened: bool,
) -> Result<std::borrow::Cow<'a, str>> {
    if !elevated {
        if screened {
            screen(sql)?;
        }
        return Ok(std::borrow::Cow::Borrowed(sql));
    }
    let dialect = approved::Dialect::Mysql;
    let database = &expected.ok_or_else(approved::unsupported)?.database;
    let select = approved::select(sql, dialect, database)?;
    for (index, relation) in select.relations.iter().enumerate() {
        if !ordinary_relation(conn, relation).await? {
            return Err(approved::unsupported());
        }
        let qualified = format!(
            "{}.{}",
            dialect.quote(&relation.schema),
            dialect.quote(&relation.name)
        );
        // HANDLER OPEN accepts base tables and holds their metadata. Use a
        // no-row read to pin the normal transactional lock before validation.
        conn.query_drop(format!("HANDLER {qualified} OPEN AS ds_guard_{index}"))
            .await
            .map_err(native)?;
        conn.query_drop(format!("SELECT 1 FROM {qualified} LIMIT 0"))
            .await
            .map_err(native)?;
        if !ordinary_relation(conn, relation).await? || !in_read_only_transaction(conn) {
            return Err(approved::unsupported());
        }
    }
    Ok(std::borrow::Cow::Owned(select.sql))
}

/// Execute one caller-supplied statement and return at most `caps` of its result.
pub async fn execute(
    conn: MysqlConnection,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
) -> Result<RestrictedReadResult> {
    screen(sql)?;
    execute_statement(conn, sql, caps, cancel, None, true).await
}

/// Run under the identity explicitly reviewed for an AI SQL grant.
pub async fn execute_approved(
    conn: MysqlConnection,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
    expected: &RestrictedIdentity,
) -> Result<RestrictedReadResult> {
    execute_statement(conn, sql, caps, cancel, Some(expected), true).await
}

/// [`execute`] without the keyword screen, so conformance tests can show that
/// the read-only transaction alone refuses a statement.
#[cfg(feature = "fixtures")]
pub async fn execute_unscreened(
    conn: MysqlConnection,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
) -> Result<RestrictedReadResult> {
    execute_statement(conn, sql, caps, cancel, None, false).await
}

async fn execute_statement(
    conn: MysqlConnection,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
    expected: Option<&RestrictedIdentity>,
    screened: bool,
) -> Result<RestrictedReadResult> {
    let caps = caps.checked()?;
    guarded(conn, caps, cancel, async move |conn, engine, target| {
        let started = Instant::now();
        // Everything before the submitted statement's prepare is infrastructure.
        let (thread, elevated) = begin(conn, engine, caps, target, expected)
            .await
            .map_err(RestrictedReadError::infrastructure)?;
        let sql = checked_sql(conn, sql, elevated, expected, screened).await?;
        let statement = prepare(conn, sql.as_ref()).await?;
        let mut result = conn.exec_iter(&statement, ()).await.map_err(native)?;
        let fields = result.columns().unwrap_or_default();
        let columns: Vec<Column> = fields.iter().map(values::descriptor).collect();
        let budget = caps.max_bytes as usize;
        let mut rows = Vec::new();
        let mut bytes = 2usize;
        let mut truncated = None;
        while let Some(row) = result.next().await.map_err(native)? {
            if rows.len() as u32 == caps.max_rows {
                truncated = Some(RestrictedTruncation::Rows);
                break;
            }
            let typed: Vec<Value> = row
                .unwrap()
                .into_iter()
                .zip(fields.iter())
                .map(|(v, c)| values::cell(v, c))
                .collect();
            let size = serde_json::to_vec(&typed)
                .map(|v| v.len())
                .unwrap_or(usize::MAX);
            let separator = usize::from(!rows.is_empty());
            if bytes.saturating_add(size + separator) > budget {
                truncated = Some(RestrictedTruncation::Bytes);
                break;
            }
            bytes += size + separator;
            rows.push(typed);
        }
        let complete = truncated.is_none();
        if !complete {
            // Stop the server, then discard what remains so the session's
            // transaction state can be read before anything is released.
            target.interrupt().await;
            let drained = timeout(Duration::from_secs(5), async {
                while let Ok(Some(_)) = result.next().await {}
            })
            .await;
            if drained.is_err() {
                return Err(changed("The server did not stop the truncated statement."));
            }
        }
        // Drain any further result sets (CALL) and confirm the server state.
        drop(result);
        // A completed statement's final OK packet reports the state it left.
        if (complete && !in_read_only_transaction(conn)) || conn.id() != thread {
            return Err(changed(
                "The statement ended the restricted read-only transaction.",
            ));
        }
        let (read_only,): (i64,) = conn
            .query_first("SELECT @@session.transaction_read_only")
            .await
            .map_err(native)?
            .ok_or_else(|| changed("The server did not report the transaction mode."))?;
        // This query's own OK packet reports the current state on every path.
        if read_only != 1 || !in_read_only_transaction(conn) {
            return Err(changed(
                "The statement changed the session transaction mode.",
            ));
        }
        confirm_authority(conn, &target.report, target.authority.as_ref()).await?;
        conn.query_drop("ROLLBACK").await.map_err(native)?;
        let result = RestrictedReadResult {
            columns,
            row_count: rows.len() as u32,
            rows,
            truncated,
            encoded_bytes: bytes as u32,
            elapsed_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
        };
        Ok((result, false))
    })
    .await
}

/// Return the server's estimated plan. `EXPLAIN` without `ANALYZE` does not execute it.
pub async fn explain(
    conn: MysqlConnection,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
) -> Result<RestrictedExplain> {
    screen(sql)?;
    explain_statement(conn, sql, caps, cancel, None).await
}

/// Return an estimated plan under the identity reviewed for an AI SQL grant.
pub async fn explain_approved(
    conn: MysqlConnection,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
    expected: &RestrictedIdentity,
) -> Result<RestrictedExplain> {
    explain_statement(conn, sql, caps, cancel, Some(expected)).await
}

async fn explain_statement(
    conn: MysqlConnection,
    sql: &str,
    caps: RestrictedReadCaps,
    cancel: impl Future<Output = ()>,
    expected: Option<&RestrictedIdentity>,
) -> Result<RestrictedExplain> {
    let caps = caps.checked()?;
    guarded(conn, caps, cancel, async move |conn, engine, target| {
        let started = Instant::now();
        let (thread, elevated) = begin(conn, engine, caps, target, expected)
            .await
            .map_err(RestrictedReadError::infrastructure)?;
        let sql = checked_sql(conn, sql, elevated, expected, true).await?;
        // The statement alone must prepare as exactly one statement first.
        drop(prepare(conn, sql.as_ref()).await?);
        let plan: Option<String> = conn
            .exec_first(format!("EXPLAIN FORMAT=JSON {sql}"), ())
            .await
            .map_err(native)?;
        if conn.id() != thread || !in_read_only_transaction(conn) {
            return Err(changed(
                "The estimated plan left the restricted read-only transaction.",
            ));
        }
        confirm_authority(conn, &target.report, target.authority.as_ref()).await?;
        conn.query_drop("ROLLBACK").await.map_err(native)?;
        let plan = plan.ok_or_else(|| changed("The server returned no plan."))?;
        if plan.contains("\"actual_") || plan.contains("\"r_loops\"") {
            return Err(changed("The plan reports execution. It was withheld."));
        }
        if plan.len() > RESTRICTED_READ_MAX_PLAN_BYTES {
            return Err(RestrictedReadError::new(
                RestrictedReadErrorKind::TooLarge,
                "The estimated plan exceeds 64 KiB.",
            ));
        }
        let plan = RestrictedExplain {
            plan_json: plan,
            elapsed_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
        };
        Ok((plan, false))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::{administrative, monitoring};

    fn held(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(p, s)| ((*p).to_owned(), (*s).to_owned()))
            .collect()
    }

    #[test]
    fn privileges_acting_outside_the_transaction_are_administrative() {
        let reader = held(&[("USAGE", "all databases"), ("SELECT", "app")]);
        assert!(!administrative(&reader, 0));
        let writer = held(&[("INSERT", "all databases"), ("SELECT", "all databases")]);
        assert!(!administrative(&writer, 0));
        for privilege in [
            "SUPER",
            "FILE",
            "RELOAD",
            "SHUTDOWN",
            "CREATE USER",
            "GRANT OPTION",
            "SYSTEM_VARIABLES_ADMIN",
            "CONNECTION_ADMIN",
            "CONNECTION ADMIN",
            "READ_ONLY ADMIN",
        ] {
            let mut account = reader.clone();
            account.push((privilege.to_owned(), "all databases".to_owned()));
            assert!(administrative(&account, 0), "{privilege}");
        }
        // A role's privileges are not listed for the account itself.
        assert!(administrative(&reader, 1));
        // Monitoring privileges change nothing but read other accounts'
        // statements or the binary log: ineligible, and named as such.
        assert!(!monitoring(&reader));
        for privilege in [
            "PROCESS",
            "REPLICATION CLIENT",
            "REPLICATION SLAVE",
            "BINLOG MONITOR",
            "SLAVE MONITOR",
            "REPLICA MONITOR",
        ] {
            let mut account = reader.clone();
            account.push((privilege.to_owned(), "all databases".to_owned()));
            assert!(!administrative(&account, 0), "{privilege}");
            assert!(monitoring(&account), "{privilege}");
        }
        // SELECT on all databases or in a system schema reads other accounts'
        // statements through `sys` and the account table's password hashes.
        for scope in [
            "all databases",
            "mysql",
            "sys",
            "performance_schema",
            "PERFORMANCE_SCHEMA",
            "mysql.user",
            "sys.x$session",
            "performance_schema.events_statements_current",
            "%",
            "m%",
            "s_s",
            "performance\\_schema",
        ] {
            let mut account = reader.clone();
            account.push(("SELECT".to_owned(), scope.to_owned()));
            assert!(!administrative(&account, 0), "{scope}");
            assert!(monitoring(&account), "{scope}");
        }
        for scope in [
            "app",
            "app.orders",
            "mysqlx",
            "sys_app",
            "s\\_s",
            "my\\%",
            "app.mysql",
        ] {
            let mut account = reader.clone();
            account.push(("SELECT".to_owned(), scope.to_owned()));
            assert!(!monitoring(&account), "{scope}");
        }
        let mut account = reader.clone();
        account.push(("EXECUTE".to_owned(), "sys".to_owned()));
        assert!(!monitoring(&account));
    }

    #[test]
    fn only_read_statements_pass_the_keyword_screen() {
        for sql in [
            "SELECT 1",
            "  select 1",
            "WITH a AS (SELECT 1) SELECT * FROM a",
            "SHOW TABLES",
            "EXPLAIN SELECT 1",
            "DESCRIBE t",
            "desc t",
            "TABLE t",
            "VALUES ROW(1)",
            "(SELECT 1) UNION (SELECT 2)",
            "/* note */ SELECT 1",
            "-- note\nSELECT 1",
            "# note\nSELECT 1",
            "--\tnote\nSELECT 1",
            "EXPLAIN FORMAT=JSON SELECT 1",
            "EXPLAIN FORMAT=TREE SELECT * FROM t WHERE c = 'for connection'",
            "DESCRIBE t",
            "SHOW WARNINGS",
            "SELECT 'for connection'",
            "SELECT 'a /* b */ c'",
            "SELECT * FROM t FOR UPDATE",
            "SHOW ENGINES",
            "SHOW BINARY LOGS",
            "SELECT * FROM information_schema.TABLES",
        ] {
            assert!(super::screen(sql).is_ok(), "{sql}");
        }
        for sql in [
            "CALL p()",
            " call p()",
            "/* x */ CALL p()",
            "-- x\nCALL p()",
            "KILL 7",
            "KILL QUERY 7",
            "SET @a = 1",
            "SET GLOBAL x = 1",
            "HANDLER t OPEN",
            "DO SLEEP(1)",
            "PREPARE s FROM 'SELECT 1'",
            "EXECUTE s",
            "INSERT INTO t VALUES (1)",
            "START TRANSACTION READ WRITE",
            "COMMIT",
            "XA START 'x'",
            "LOCK TABLES t WRITE",
            "/*!50000 CALL p() */",
            "/*M! CALL p() */",
            "/*+ BKA(t) */ SELECT 1",
            // Hints anywhere override the session's execution limits.
            "SELECT /*+ MAX_EXECUTION_TIME(100000) */ SLEEP(60)",
            "SELECT /*+ SET_VAR(max_execution_time = 0) */ SLEEP(60)",
            "SELECT /*+ SET_VAR(sql_select_limit = 100000) */ * FROM t",
            "WITH a AS (SELECT /*+ BKA(t) */ 1) SELECT * FROM a",
            "EXPLAIN SELECT /*+ NO_ICP(t) */ * FROM t",
            "SELECT 1 /*!80000 , SLEEP(60) */",
            "SELECT 1 /*M!100000 , SLEEP(60) */",
            "SELECT '/*+ in a string */'",
            "SET STATEMENT max_statement_time = 0 FOR SELECT SLEEP(60)",
            "set statement max_statement_time=0 for select 1",
            "/* x */ SET STATEMENT max_statement_time = 0 FOR SELECT 1",
            "(SET STATEMENT max_statement_time = 0 FOR SELECT 1)",
            // Another session's running statement.
            "EXPLAIN FOR CONNECTION 7",
            "explain for connection 7",
            "EXPLAIN FORMAT=JSON FOR CONNECTION 7",
            "EXPLAIN FORMAT = TREE FOR CONNECTION 7",
            "EXPLAIN FORMAT='JSON' FOR CONNECTION 7",
            "EXPLAIN FORMAT=\"JSON\" FOR CONNECTION 7",
            "DESCRIBE FOR CONNECTION 7",
            "DESC /* x */ FOR -- y\n CONNECTION 7",
            "EXPLAIN EXTENDED FOR CONNECTION 7",
            "SHOW EXPLAIN FOR 7",
            "SHOW EXPLAIN FORMAT=JSON FOR 7",
            "show analyze for 7",
            "SHOW /* x */ ANALYZE FORMAT=JSON FOR 7",
            // Process lists, statement history and logs of other sessions.
            "SHOW PROCESSLIST",
            "show full processlist",
            "SELECT USER, INFO FROM information_schema.PROCESSLIST",
            "SELECT info FROM INFORMATION_SCHEMA.processlist WHERE id <> CONNECTION_ID()",
            "SELECT * FROM `information_schema`.`ProcessList`",
            "SELECT * FROM sys.processlist",
            "SELECT * FROM sys.x$processlist",
            "SELECT sql_text FROM performance_schema.events_statements_current",
            "SELECT * FROM PERFORMANCE_SCHEMA.threads",
            "WITH p AS (SELECT * FROM information_schema.processlist) SELECT * FROM p",
            "SHOW ENGINE INNODB STATUS",
            "show engine innodb mutex",
            "SHOW BINLOG EVENTS",
            "SHOW BINLOG EVENTS IN 'binlog.000001'",
            "SHOW RELAYLOG EVENTS",
            "/* unterminated SELECT 1",
            "--x\nSELECT 1",
            "SELECTED",
            "DESCRIBED",
            "",
            "(",
        ] {
            assert!(super::screen(sql).is_err(), "{sql}");
        }
    }
}
