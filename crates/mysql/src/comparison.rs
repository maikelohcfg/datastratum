//! One reviewed, read-only InnoDB transaction owned by one verified TLS socket.
use crate::{
    IO_TIMEOUT, MysqlConnection, TableError, TableFailure,
    transfer::{Target, idle, metadata, quoted, rows, valid_name},
};
use datastratum_core::TransferCustomer;
use mysql_async::{Value, prelude::Queryable};
use tokio::time::timeout;

type Result<T> = std::result::Result<T, TableError>;

pub struct Snapshot {
    pub identity: String,
    pub database: String,
    pub role: String,
    pub login: String,
    pub table: String,
    pub version: String,
    pub observed_at: String,
    target: Target,
    connection: Option<MysqlConnection>,
    after: Option<i64>,
    exhausted: bool,
}

async fn verify_access(connection: &mut MysqlConnection, qualified: &str) -> Result<()> {
    // Ask the server for each column even when the credentials only expose a subset
    // of INFORMATION_SCHEMA. SQLSTATE and the native denial number survive this probe.
    connection
        .conn
        .query_drop(format!(
            "SELECT id,name,email,credit_limit,joined_at,notes,phone FROM {qualified} LIMIT 0"
        ))
        .await?;
    Ok(())
}

async fn pin(
    connection: &mut MysqlConnection,
    database: &str,
    table: &str,
) -> Result<(Target, String, String)> {
    let conn = &mut connection.conn;
    conn.query_drop("SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    conn.query_drop("SET NAMES utf8mb4 COLLATE utf8mb4_0900_bin")
        .await?;
    conn.query_drop(
        "SET SESSION lock_wait_timeout=5, max_execution_time=10000, time_zone='+00:00'",
    )
    .await?;
    conn.query_drop("START TRANSACTION READ ONLY").await?;

    // InnoDB establishes a repeatable-read view on the first consistent read.
    // Acquire the selected relation's metadata lock before pinning that view, so
    // DDL cannot replace its physical table between snapshot start and table open.
    let path = format!("{}.{}", quoted(database), quoted(table));
    verify_access(connection, &path).await?;
    let target = metadata::comparison_target(connection, database, table).await?;
    connection
        .conn
        .query_drop(format!("SELECT 1 FROM {path} ORDER BY id LIMIT 1"))
        .await?;

    // USER() identifies the requested login. CURRENT_USER() identifies the effective grant.
    let (observed_at, account, effective, read_only, isolation): (
        String,
        String,
        String,
        u8,
        String,
    ) = connection
        .conn
        .query_first(
            "SELECT DATE_FORMAT(UTC_TIMESTAMP(6),'%Y-%m-%dT%H:%i:%s.%fZ'),
            USER(),CURRENT_USER(),@@session.transaction_read_only,@@session.transaction_isolation",
        )
        .await?
        .ok_or(TableFailure::Connection)?;
    if read_only != 1 || isolation != "REPEATABLE-READ" {
        return Err(TableFailure::Changed.into());
    }
    let (login, _) = account.rsplit_once('@').ok_or(TableFailure::Changed)?;
    if effective != target.role {
        return Err(TableFailure::Changed.into());
    }
    Ok((target, observed_at, login.to_owned()))
}

impl Snapshot {
    pub async fn begin(mut connection: MysqlConnection, table: &str) -> Result<Self> {
        idle(&connection)?;
        let database = connection
            .report()
            .database
            .clone()
            .filter(|name| valid_name(name))
            .ok_or(TableFailure::Invalid)?;
        if !valid_name(table) {
            return Err(TableFailure::Invalid.into());
        }
        let (target, observed_at, login) =
            timeout(IO_TIMEOUT, pin(&mut connection, &database, table))
                .await
                .map_err(|_| TableFailure::Connection)??;
        Ok(Self {
            identity: target.identity.clone(),
            database,
            role: target.role.clone(),
            login,
            table: table.to_owned(),
            version: connection.report().version.clone(),
            observed_at,
            target,
            connection: Some(connection),
            after: None,
            exhausted: false,
        })
    }

    pub async fn next_page(&mut self) -> Result<Vec<TransferCustomer>> {
        // Taking exclusive ownership also makes dropping this in-flight future terminal.
        let mut c = self.connection.take().ok_or(TableFailure::Connection)?;
        let page = if self.exhausted {
            Vec::new()
        } else {
            let (clause, params) = match self.after {
                Some(key) => ("WHERE id>?", vec![Value::Int(key)]),
                None => ("", Vec::new()),
            };
            rows::fetch(&mut c, &self.target, clause, params, true).await?
        };
        if let Some(last) = page.last() {
            self.after = Some(last.id);
        } else {
            self.exhausted = true;
        }
        self.connection = Some(c);
        Ok(page)
    }

    pub async fn finish(mut self) -> Result<()> {
        let mut c = self.connection.take().ok_or(TableFailure::Connection)?;
        let current =
            metadata::comparison_target(&mut c, &self.target.database, &self.target.table).await?;
        if current != self.target {
            return Err(TableFailure::Changed.into());
        }
        timeout(IO_TIMEOUT, async {
            verify_access(&mut c, &self.target.qualified()).await?;
            c.conn.query_drop("ROLLBACK").await?;
            Ok::<_, TableError>(())
        })
        .await
        .map_err(|_| TableFailure::Connection)??;
        c.close().await.map_err(|_| TableFailure::Connection.into())
    }
}
