//! Review a bounded local dataset against a real PostgreSQL table, then append on
//! an explicitly authorized job connection and verify uncertain commits separately.
mod rows;
mod transaction;
use super::{
    BoundText, ReadTransaction, Table, TableColumn, TableError, catalog, catalog_rows, command,
};
use crate::Session;
use datastratum_core::Value;
use datastratum_import::{Input, Problem};
pub use rows::{MAX_REJECTED, Plan, Prepared, Review, Reviewer};
use sha2::{Digest, Sha256};
pub use transaction::{
    Observation, Original, Outcome, Phase, RowState, SourceRow, Verification, append, append_rows,
    verify, verify_rows,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetColumn {
    pub attnum: i16,
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub has_default: bool,
    pub primary: bool,
    pub can_map: bool,
}
#[derive(Clone, Debug)]
pub struct Target {
    pub columns: Vec<TargetColumn>,
    table: Table,
    fingerprint: String,
}
impl Target {
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
    /// Read the table's definition. A lock held on the table ends the read after
    /// [`LOCK_WAIT`]; anything else that keeps it past 30 s is cancelled on
    /// the server, so no statement of it is left waiting there.
    pub async fn inspect(session: &mut Session, table: &Table) -> Result<Self, TableError> {
        let cancel = session.backend_cancel();
        bounded(cancel, Self::inspect_session(session, table)).await
    }
    async fn inspect_session(session: &mut Session, table: &Table) -> Result<Self, TableError> {
        let mut read = ReadTransaction::begin_for_import(session).await?;
        let result = async {
            command(read.session, "SET LOCAL search_path TO pg_catalog, pg_temp").await?;
            command(read.session, LOCK_WAIT_SETTING).await?;
            let current = catalog::describe(read.session, &table.schema, &table.name).await?;
            current.verify_locked(read.session).await?;
            if table.definition != current.definition {
                return Err(TableError::Changed);
            }
            inspect_locked(read.session, &current).await
        }
        .await;
        read.finish(result).await
    }
    pub fn prepare(&self, input: &Input, mapping: &[Option<i16>]) -> Result<Prepared, Problem> {
        rows::prepare(self, input, mapping)
    }
    /// The mapping of a source read row by row; see [`Plan`].
    pub fn plan(
        &self,
        fields: &[datastratum_import::SourceField],
        format: datastratum_core::ExportFormat,
        mapping: &[Option<i16>],
    ) -> Result<Plan, Problem> {
        rows::plan(self, fields, format, mapping)
    }
    async fn recheck(&self, session: &mut Session, writing: bool) -> Result<(), TableError> {
        if writing {
            // Protocol Parse/Describe acquires the INSERT relation lock until
            // this transaction ends. Never bind or execute this statement.
            // Explicit LOCK TABLE would require a table-wide write privilege.
            let key = self
                .table
                .key
                .as_ref()
                .and_then(|key| key.columns.first())
                .and_then(|n| self.table.column(*n))
                .ok_or(TableError::Unsupported)?;
            let sql = format!(
                "INSERT INTO {} AS reviewed ({}) VALUES ({}) RETURNING reviewed.tableoid",
                self.table.qualified_name(),
                key.quoted_name(),
                key.bind_text(1)
            );
            // The Parse is sent outside the session's operations, so it gets their bound
            // here: unanswered, the session is retired with a cancel request.
            let wait = session.statement_wait();
            let client = session.client.as_ref().ok_or(crate::Error::SessionClosed)?;
            let statement = match tokio::time::timeout(wait, client.prepare(&sql)).await {
                Ok(parsed) => parsed.map_err(|e| session.error(e, false))?,
                Err(_) => {
                    session.settle(true);
                    return Err(crate::Error::Deadline.into());
                }
            };
            if statement.columns().first().and_then(|c| c.table_oid()) != Some(self.table.oid) {
                return Err(TableError::Changed);
            }
        }
        let fresh = catalog::describe(session, &self.table.schema, &self.table.name).await?;
        fresh.verify_locked(session).await?;
        let actual = inspect_locked(session, &fresh).await?;
        if actual.fingerprint == self.fingerprint {
            Ok(())
        } else {
            Err(TableError::Changed)
        }
    }
}
async fn inspect_locked(session: &mut Session, t: &Table) -> Result<Target, TableError> {
    let key = t
        .key
        .as_ref()
        .filter(|k| k.primary)
        .ok_or(TableError::Unsupported)?;
    if !t.mutable_relation()
        || t.row_security
        || t.force_row_security
        || key.columns.is_empty()
        || t.columns.len() > 256
    {
        return Err(TableError::Unsupported);
    }
    let oid = t.oid;
    // CHECK, UNIQUE and exclusion constraints as well as additional indexes
    // can change which rows are accepted without changing the column list.
    // Bring only bounded digests of those catalog objects across the wire.
    let proof = catalog_rows(session, r#"
        WITH objects AS (
            SELECT oid, pg_catalog.pg_get_constraintdef(oid) AS ddl, convalidated AS valid
            FROM pg_catalog.pg_constraint WHERE conrelid=$1
            UNION ALL
            SELECT indexrelid, pg_catalog.pg_get_indexdef(indexrelid), indisvalid AND indisready
            FROM pg_catalog.pg_index WHERE indrelid=$1
            LIMIT 513
        )
        SELECT NOT EXISTS(SELECT FROM pg_catalog.pg_trigger WHERE tgrelid=$1 AND NOT tgisinternal),
            NOT EXISTS(SELECT FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_collation c ON c.oid=a.attcollation
                WHERE a.attrelid=$1 AND a.attnum=ANY($2) AND NOT c.collisdeterministic),
            COALESCE(pg_catalog.inet_server_addr()::pg_catalog.text,''),COALESCE(pg_catalog.inet_server_port(),0)::pg_catalog.text,
            pg_catalog.current_setting('server_encoding'), (SELECT count(*) <= 512 FROM objects),
            (SELECT COALESCE(string_agg(oid::text || ':' || valid::text || ':' ||
                encode(sha256(convert_to(ddl,'UTF8')),'hex'), ',' ORDER BY oid, ddl),'') FROM objects)
        "#, &[&oid, &key.columns], 1).await?;
    let Some(
        [
            Value::Bool(true),
            Value::Bool(true),
            Value::Text(addr),
            Value::Text(port),
            Value::Text(encoding),
            Value::Bool(true),
            Value::Text(objects),
        ],
    ) = proof.first().map(Vec::as_slice)
    else {
        return Err(TableError::Unsupported);
    };
    if encoding != "UTF8" {
        return Err(TableError::Unsupported);
    }
    let columns: Vec<_> = t
        .columns
        .iter()
        .map(|c| TargetColumn {
            attnum: c.attnum,
            name: c.name.clone(),
            native_type: c.native_type.clone(),
            nullable: c.nullable,
            has_default: c.has_default || c.generated || c.identity,
            primary: key.columns.contains(&c.attnum),
            can_map: can_map(c),
        })
        .collect();
    if columns
        .iter()
        .any(|c| (c.primary || (!c.nullable && !c.has_default)) && !c.can_map)
    {
        return Err(TableError::Unsupported);
    }
    // The table definition contains immutable database, row type, attribute, default,
    // collation, role and index identities. It excludes physical session ownership.
    let body = format!(
        "pg-import-v1\n{addr:?}\n{port:?}\n{objects:?}\n{:?}",
        t.definition
    );
    let fingerprint = format!("{:x}", Sha256::digest(body.as_bytes()));
    Ok(Target {
        table: t.clone(),
        columns,
        fingerprint,
    })
}
fn can_map(c: &TableColumn) -> bool {
    supported(c) && !c.generated && !c.identity_always && c.insertable && c.selectable
}
fn supported(c: &TableColumn) -> bool {
    c.type_schema == "pg_catalog"
        && (matches!(c.type_oid, 20 | 25) || c.type_oid == 1700 && numeric_type(c).is_some())
}
fn numeric_type(c: &TableColumn) -> Option<(usize, usize)> {
    let m = c.type_modifier.checked_sub(4)?;
    if m < 0 {
        return None;
    }
    let precision = ((m >> 16) & 0xffff) as usize;
    let scale = ((m & 0x7ff) ^ 0x400) - 0x400;
    (precision > 0 && precision <= 1000 && scale >= 0 && scale as usize <= precision)
        .then_some((precision, scale as usize))
}
/// How long an import's catalog reads wait for a lock on the table: the
/// append's own `lock_timeout`.
const LOCK_WAIT_SETTING: &str = "SET LOCAL lock_timeout TO '3s'";
/// What a step reports when the table stayed locked for that long.
pub const LOCKED: &str = "The table is locked by another session. Try again.";

/// Run an import's catalog read for at most 30 s. At the deadline, ask the
/// server to cancel the statement the session is running before it is
/// dropped: a dropped statement would otherwise run on, for example waiting
/// for a lock, until the server noticed the closed connection.
async fn bounded<T>(
    cancel: Option<crate::BackendCancel>,
    read: impl std::future::Future<Output = Result<T, TableError>>,
) -> Result<T, TableError> {
    tokio::pin!(read);
    match tokio::time::timeout(std::time::Duration::from_secs(30), &mut read).await {
        Ok(result) => result,
        Err(_) => {
            if let Some(cancel) = cancel {
                let _ = cancel.request().await;
            }
            Err(TableError::QueryLimit)
        }
    }
}

/// Whether PostgreSQL ended the statement because a lock was not granted in time.
pub fn lock_refused(e: &TableError) -> bool {
    e.sqlstate() == Some("55P03")
}

fn table_problem(e: TableError) -> Problem {
    if lock_refused(&e) {
        let mut p = Problem::new(LOCKED);
        p.sqlstate = Some("55P03".into());
        return p;
    }
    let mut p = Problem::new(match e {
        TableError::Changed | TableError::Unavailable | TableError::WrongSession => {
            "The target identity or definition changed. Review the table again."
        }
        TableError::Unsupported => "The target cannot support a verified append.",
        _ => "PostgreSQL could not confirm the import target or operation.",
    });
    p.sqlstate = e.sqlstate().map(str::to_owned);
    p
}
