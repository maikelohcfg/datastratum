//! Bounded customer transfer on a dedicated MySQL connection.
pub(crate) mod metadata;
pub(crate) mod rows;

use super::{Family, IO_TIMEOUT, MysqlConnection, TableError, TableFailure};
use datastratum_core::{TRANSFER_MAX_CHUNK_BYTES, TRANSFER_MAX_CHUNK_ROWS, TransferCustomer};
use mysql_async::{Params, Value, prelude::Queryable};
use std::time::Duration;
use tokio::time::timeout;

type Result<T> = std::result::Result<T, TableError>;
#[derive(Default, PartialEq)]
pub(super) enum State {
    #[default]
    Idle,
    Reading(String),
    Preparing,
    Staged,
    Unusable,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub identity: String,
    pub database: String,
    pub table: String,
    pub role: String,
    pub server_uuid: String,
    pub writer: u32,
}
impl Target {
    pub(crate) fn qualified(&self) -> String {
        format!("{}.{}", quoted(&self.database), quoted(&self.table))
    }
}
pub(crate) fn quoted(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 64 && !name.contains('\0')
}
pub(crate) fn idle(c: &MysqlConnection) -> Result<()> {
    if !c.usable || c.report.family != Some(Family::Mysql) || c.transfer != State::Idle {
        return Err(TableFailure::Changed.into());
    }
    Ok(())
}
async fn start(c: &mut MysqlConnection, path: &str, write: bool) -> Result<()> {
    idle(c)?;
    c.transfer = State::Preparing;
    let work = async {
        c.conn
            .query_drop("SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .await?;
        c.conn
            .query_drop("SET NAMES utf8mb4 COLLATE utf8mb4_0900_bin")
            .await?;
        c.conn
            .query_drop(
                "SET SESSION lock_wait_timeout=5,innodb_lock_wait_timeout=5,time_zone='+00:00'",
            )
            .await?;
        if write {
            c.conn.query_drop("SET SESSION sql_mode=IF(FIND_IN_SET('STRICT_ALL_TABLES',@@sql_mode),@@sql_mode,CONCAT_WS(',',NULLIF(@@sql_mode,''),'STRICT_ALL_TABLES'))").await?;
        }
        c.conn
            .query_drop(if write {
                "START TRANSACTION READ WRITE"
            } else {
                "START TRANSACTION READ ONLY"
            })
            .await?;
        // The first non-locking table read establishes the read view and holds MDL to transaction end.
        c.conn
            .query_drop(format!("SELECT id FROM {path} ORDER BY id LIMIT 1"))
            .await?;
        Ok::<_, mysql_async::Error>(())
    };
    match timeout(IO_TIMEOUT, work).await {
        Ok(v) => Ok(v?),
        Err(_) => {
            c.usable = false;
            c.transfer = State::Unusable;
            Err(TableFailure::Connection.into())
        }
    }
}

pub async fn inspect(c: &mut MysqlConnection, table: &str, writes: bool) -> Result<Target> {
    let db = c
        .report
        .database
        .clone()
        .filter(|n| valid_name(n))
        .ok_or(TableFailure::Invalid)?;
    if !valid_name(table) {
        return Err(TableFailure::Invalid.into());
    }
    let path = format!("{}.{}", quoted(&db), quoted(table));
    idle(c)?;
    let result = async {
        start(c, &path, writes).await?;
        metadata::target(c, &db, table, writes).await
    }
    .await;
    rollback(c).await?;
    result
}

pub async fn begin_read(c: &mut MysqlConnection, target: &Target) -> Result<()> {
    idle(c)?;
    let result = async {
        start(c, &target.qualified(), false).await?;
        let actual = metadata::target(c, &target.database, &target.table, false).await?;
        if target.identity != actual.identity {
            return Err(TableFailure::Changed.into());
        }
        Ok(())
    }
    .await;
    match result {
        Ok(()) => {
            c.transfer = State::Reading(target.identity.clone());
            Ok(())
        }
        Err(e) => {
            let _ = rollback(c).await;
            Err(e)
        }
    }
}
pub async fn end_read(c: &mut MysqlConnection) -> Result<()> {
    if !matches!(c.transfer, State::Reading(_)) {
        return Err(TableFailure::Changed.into());
    }
    rollback(c).await
}
fn reading(c: &MysqlConnection, target: &Target) -> Result<()> {
    if !matches!(&c.transfer,State::Reading(id) if *id==target.identity) {
        return Err(TableFailure::Changed.into());
    }
    Ok(())
}
pub async fn page(
    c: &mut MysqlConnection,
    target: &Target,
    after: Option<i64>,
) -> Result<Vec<TransferCustomer>> {
    reading(c, target)?;
    let (clause, values) = after.map_or(("", vec![]), |key| ("WHERE id>?", vec![Value::Int(key)]));
    rows::fetch(c, target, clause, values, true).await
}
pub async fn by_keys(
    c: &mut MysqlConnection,
    target: &Target,
    keys: &[i64],
) -> Result<Vec<TransferCustomer>> {
    reading(c, target)?;
    rows::keys(c, target, keys).await
}
pub async fn by_emails(
    c: &mut MysqlConnection,
    target: &Target,
    emails: &[String],
) -> Result<Vec<TransferCustomer>> {
    reading(c, target)?;
    if emails.len() > TRANSFER_MAX_CHUNK_ROWS || emails.iter().any(|s| s.len() > 1016) {
        return Err(TableFailure::Limit.into());
    }
    if emails.is_empty() {
        return Ok(vec![]);
    }
    let filter = format!("WHERE email IN ({})", rows::marks(emails.len()));
    rows::fetch(
        c,
        target,
        &filter,
        emails.iter().map(|s| Value::from(s.as_bytes())).collect(),
        false,
    )
    .await
}

/// Stage one bulk INSERT. On any error the caller must obtain a rollback acknowledgement
/// or dispose of the socket. No commit is sent until the caller explicitly calls commit().
pub async fn stage(
    c: &mut MysqlConnection,
    target: &Target,
    customers: &[TransferCustomer],
) -> Result<()> {
    idle(c)?;
    if target.writer != c.conn.id()
        || customers.is_empty()
        || customers.len() > TRANSFER_MAX_CHUNK_ROWS
        || !customers.windows(2).all(|r| r[0].id < r[1].id)
    {
        return Err(TableFailure::Invalid.into());
    }
    let mut bytes = 0;
    for row in customers {
        if !rows::admissible(row) {
            return Err(TableFailure::Invalid.into());
        }
        bytes += row.canonical_bytes().len();
        if bytes > TRANSFER_MAX_CHUNK_BYTES {
            return Err(TableFailure::Limit.into());
        }
    }
    start(c, &target.qualified(), true).await?;
    let current = metadata::target(c, &target.database, &target.table, true).await?;
    if current.identity != target.identity || current.writer != target.writer {
        return Err(TableFailure::Changed.into());
    }
    let marks = std::iter::repeat_n("(?,?,?,?,?,?,?)", customers.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "INSERT INTO {} (id,name,email,credit_limit,joined_at,notes,phone) VALUES {marks}",
        target.qualified()
    );
    let mut params = Vec::with_capacity(customers.len() * 7);
    for row in customers {
        params.extend([
            Value::Int(row.id),
            Value::from(row.name.as_bytes()),
            Value::from(row.email.as_bytes()),
            Value::from(row.credit_limit.as_bytes()),
            Value::from(row.joined_at.as_bytes()),
            row.notes
                .as_ref()
                .map_or(Value::NULL, |v| Value::from(v.as_bytes())),
            row.phone
                .as_ref()
                .map_or(Value::NULL, |v| Value::from(v.as_bytes())),
        ]);
    }
    if let Ok(result) = timeout(
        Duration::from_secs(30),
        c.conn.exec_drop(sql, Params::Positional(params)),
    )
    .await
    {
        result?;
    } else {
        c.usable = false;
        c.transfer = State::Unusable;
        return Err(TableFailure::Connection.into());
    }
    if c.conn.affected_rows() != customers.len() as u64 {
        return Err(TableFailure::Changed.into());
    }
    // Strict mode handles overflow; read back native results to also detect any
    // trigger/coercion that changed an approved value before COMMIT.
    let keys = customers.iter().map(|r| r.id).collect::<Vec<_>>();
    if rows::keys(c, target, &keys).await? != customers {
        return Err(TableFailure::Changed.into());
    }
    c.transfer = State::Staged;
    Ok(())
}
/// An error here leaves the commit outcome unknown. Dispose of the connection and verify.
pub async fn commit(c: &mut MysqlConnection) -> Result<()> {
    if c.transfer != State::Staged {
        return Err(TableFailure::Invalid.into());
    }
    c.transfer = State::Unusable;
    match timeout(IO_TIMEOUT, c.conn.query_drop("COMMIT")).await {
        Ok(Ok(())) => {
            c.transfer = State::Idle;
            Ok(())
        }
        result => {
            c.usable = false;
            Err(result
                .ok()
                .and_then(|r| r.err())
                .map_or_else(|| TableFailure::Connection.into(), Into::into))
        }
    }
}
pub async fn rollback(c: &mut MysqlConnection) -> Result<()> {
    if !c.usable || c.transfer == State::Unusable {
        return Err(TableFailure::Connection.into());
    }
    c.transfer = State::Unusable;
    match timeout(IO_TIMEOUT, c.conn.query_drop("ROLLBACK")).await {
        Ok(Ok(())) => {
            c.transfer = State::Idle;
            Ok(())
        }
        result => {
            c.usable = false;
            Err(result
                .ok()
                .and_then(|r| r.err())
                .map_or_else(|| TableFailure::Connection.into(), Into::into))
        }
    }
}
pub async fn writer_active(c: &mut MysqlConnection, target: &Target, writer: u32) -> Result<bool> {
    if writer == 0 || !c.usable {
        return Err(TableFailure::Invalid.into());
    }
    let row:Option<(String,String,String,u64)>=timeout(IO_TIMEOUT,c.conn.exec_first(
      "SELECT @@server_uuid,DATABASE(),CURRENT_USER(),EXISTS(SELECT 1 FROM information_schema.processlist WHERE id=?)",
      (writer,))).await.map_err(|_|TableFailure::Connection)??;
    let (server, db, role, active) = row.ok_or(TableFailure::Unavailable)?;
    if server != target.server_uuid || db != target.database || role != target.role {
        return Err(TableFailure::Changed.into());
    }
    Ok(active != 0)
}
