//! One desktop-reviewed text update through a dedicated, column-privileged PostgreSQL writer.
use crate::{
    EditorParameter, Session, TransactionStatus,
    administration::{self, Identity},
    table::{next_safe_xmin_cycle, quote},
};
use futures_util::{FutureExt, TryStreamExt};
use serde::{Deserialize, Serialize};
use std::{pin::Pin, time::Duration};
use tokio::time::{Instant, timeout_at};
use tokio_postgres::{Client, Row, SimpleQueryStream, Statement};

pub const ROLE: &str = "ds_mcp_row_writer";
const STALE: &str = "The staging target, PostgreSQL shape or restricted writer authority changed.";
const LIMIT: &str = "The original and replacement text must each fit 256 UTF-8 bytes.";
const DEADLINE: &str = "The five-second staging transaction deadline elapsed.";
const CATALOG: &str = include_str!("row_proposal/binding.sql");
const SETTINGS: &str = "SET LOCAL search_path TO pg_catalog,pg_temp;
 SET LOCAL lock_timeout='2s'; SET LOCAL statement_timeout='5s';
 SET LOCAL idle_in_transaction_session_timeout='5s'; SET LOCAL row_security=off; SET LOCAL constraint_exclusion=off";
type Result<T> = std::result::Result<T, String>;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    pub schema: String,
    pub table: String,
    pub key_column: String,
    pub column: String,
    pub key: i64,
}
impl Cell {
    fn validate(&self) -> Result<()> {
        if self.key_column == self.column
            || self
                .names()
                .iter()
                .any(|n| n.is_empty() || n.len() > 63 || n.contains('\0'))
        {
            return Err(STALE.into());
        }
        Ok(())
    }
    fn names(&self) -> [&str; 4] {
        [&self.schema, &self.table, &self.key_column, &self.column]
    }
    fn relation(&self) -> String {
        format!("{}.{}", quote(&self.schema), quote(&self.table))
    }
    fn update(&self) -> String {
        let field = quote(&self.column);
        let key = quote(&self.key_column);
        format!(
            "UPDATE ONLY {}\nSET {field} = $1::pg_catalog.text\nWHERE {key} OPERATOR(pg_catalog.=) $2::pg_catalog.int8\n  AND {field} IS NOT DISTINCT FROM $3::pg_catalog.text\n  AND tableoid OPERATOR(pg_catalog.=) $4::pg_catalog.oid\n  AND xmin OPERATOR(pg_catalog.=) $5::pg_catalog.xid\n  AND (pg_catalog.pg_snapshot_xmax(pg_catalog.pg_current_snapshot())::pg_catalog.text::pg_catalog.numeric\n       + 2147483648) < $6::pg_catalog.numeric\nRETURNING tableoid;",
            self.relation()
        )
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    namespace: u32,
    relation: u32,
    owner: u32,
    writer: u32,
    index: u32,
    key: i16,
    field: i16,
    collation: u32,
    membership_grantor: u32,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guard {
    pub cell: Cell,
    pub expected: String,
    pub table_oid: u32,
    pub xmin: u32,
    pub next_xmin_cycle: u64,
    pub key_attnum: i16,
    pub field_attnum: i16,
    origin: Identity,
    binding: Binding,
}
impl Guard {
    pub fn sql(&self) -> String {
        self.cell.update()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Conflict,
    Rejected(String),
}
impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self::Rejected(error)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Committed,
    RolledBack(String),
    Unknown,
}

#[derive(PartialEq, Eq)]
pub enum Observation {
    WriterActive,
    Missing,
    Value(String),
    Oversized,
}

fn native(e: tokio_postgres::Error) -> String {
    e.code().map_or_else(
        || "The dedicated PostgreSQL staging connection is unavailable.".into(),
        |code| {
            format!(
                "PostgreSQL rejected the staged operation [SQLSTATE {}].",
                code.code()
            )
        },
    )
}

struct Tx<'a> {
    s: &'a mut Session,
    settled: bool,
}
impl<'a> Tx<'a> {
    async fn begin(s: &'a mut Session, origin: &Identity, write: bool) -> Result<Self> {
        if s.transaction_status() != TransactionStatus::Idle {
            return Err(STALE.into());
        }
        let tx = Self { s, settled: false };
        let c = tx.client()?;
        let access = if write { "READ WRITE" } else { "READ ONLY" };
        c.batch_execute(&format!(
            "BEGIN ISOLATION LEVEL READ COMMITTED {access}; {SETTINGS}"
        ))
        .await
        .map_err(native)?;
        if administration::current(c).await.map_err(|e| e.message)? != *origin {
            return Err(STALE.into());
        }
        c.batch_execute("SET LOCAL ROLE ds_mcp_row_writer")
            .await
            .map_err(native)?;
        Ok(tx)
    }
    fn client(&self) -> Result<&Client> {
        self.s.client.as_ref().ok_or_else(|| STALE.into())
    }
    async fn rollback(mut self) -> Result<()> {
        self.client()?
            .batch_execute("ROLLBACK")
            .await
            .map_err(native)?;
        self.settled = self.s.transaction_status() == TransactionStatus::Idle;
        if self.settled {
            Ok(())
        } else {
            Err(STALE.into())
        }
    }
}
impl Drop for Tx<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.s.retire()
        }
    }
}

async fn binding(c: &Client, cell: &Cell) -> Result<Binding> {
    let [s, t, k, f] = cell.names();
    let row = c
        .query_opt(CATALOG, &[&s, &t, &k, &f])
        .await
        .map_err(native)?
        .ok_or(STALE)?;
    Ok(Binding {
        namespace: row.get(0),
        relation: row.get(1),
        owner: row.get(2),
        writer: row.get(3),
        index: row.get(4),
        key: row.get(5),
        field: row.get(6),
        collation: row.get(7),
        membership_grantor: row.get(8),
    })
}
async fn advisory(c: &Client, key: i64) -> Result<bool> {
    Ok(c.query_one("SELECT pg_try_advisory_xact_lock($1)", &[&key])
        .await
        .map_err(native)?
        .get(0))
}

async fn lock_source(c: &Client, cell: &Cell, b: &Binding, write: bool) -> Result<Statement> {
    // Parse/describe never executes row expressions. PostgreSQL retains the target
    // AccessShare/RowExclusive relation lock until transaction end. A concurrent
    // index build must wait for existing writers before it can start indexing writes.
    let sql = if write {
        cell.update()
    } else {
        format!(
            "SELECT {} FROM ONLY {}",
            quote(&cell.key_column),
            cell.relation()
        )
    };
    let stmt = c.prepare(&sql).await.map_err(native)?;
    let col = stmt.columns().first().ok_or(STALE)?;
    if col.table_oid() != Some(b.relation)
        || (!write && col.column_id() != Some(b.key))
        || binding(c, cell).await? != *b
    {
        return Err(STALE.into());
    }
    Ok(stmt)
}

async fn observed_row(c: &Client, cell: &Cell) -> Result<Option<Row>> {
    let field = quote(&cell.column);
    let sql=format!("SELECT CASE WHEN octet_length({field})<=256 THEN
         CASE WHEN octet_length(convert_to({field},'UTF8'))<=256 THEN {field} END END,
         tableoid, xmin::text, pg_snapshot_xmax(pg_current_snapshot())::text,
         (SELECT x.id::text FROM pg_snapshot_xip(pg_current_snapshot()) AS x(id) ORDER BY x.id LIMIT 1)
         FROM ONLY {} WHERE {} OPERATOR(pg_catalog.=) $1::bigint",cell.relation(),quote(&cell.key_column));
    let key = cell.key.to_string();
    c.query_opt(&sql, &[&EditorParameter::new(Some(&key))])
        .await
        .map_err(native)
}

fn guard(cell: &Cell, origin: &Identity, b: &Binding, row: &Row) -> Result<Guard> {
    let table_oid: u32 = row.get(1);
    if table_oid != b.relation {
        return Err(STALE.into());
    }
    let xmin = row.get::<_, String>(2).parse::<u32>().map_err(|_| STALE)?;
    let xmax = row.get::<_, String>(3).parse::<u64>().map_err(|_| STALE)?;
    let oldest = row
        .get::<_, Option<String>>(4)
        .map(|v| v.parse::<u64>())
        .transpose()
        .map_err(|_| STALE)?;
    Ok(Guard {
        cell: cell.clone(),
        expected: row.get::<_, Option<String>>(0).ok_or(LIMIT)?,
        table_oid,
        xmin,
        next_xmin_cycle: next_safe_xmin_cycle(xmin, xmax, oldest).ok_or(STALE)?,
        key_attnum: b.key,
        field_attnum: b.field,
        origin: origin.clone(),
        binding: b.clone(),
    })
}
pub async fn capture(s: &mut Session, origin: &Identity, cell: &Cell) -> Result<Guard> {
    cell.validate()?;
    timeout_at(Instant::now() + Duration::from_secs(5), async {
        let tx = Tx::begin(s, origin, false).await?;
        let c = tx.client()?;
        let b = binding(c, cell).await?;
        lock_source(c, cell, &b, false).await?;
        let row = observed_row(c, cell)
            .await?
            .ok_or("The selected staging row is missing.")?;
        let reviewed = guard(cell, origin, &b, &row)?;
        tx.rollback().await?;
        Ok(reviewed)
    })
    .await
    .map_err(|_| DEADLINE)?
}

/// Revalidate native authority before the desktop admits a job. The row version
/// is checked separately by the actual write so a concurrent user edit is a conflict.
pub async fn check_authority(s: &mut Session, origin: &Identity, review: &Guard) -> Result<()> {
    if origin != &review.origin {
        return Err(STALE.into());
    }
    review.cell.validate()?;
    timeout_at(Instant::now() + Duration::from_secs(5), async {
        let tx = Tx::begin(s, origin, false).await?;
        let current = binding(tx.client()?, &review.cell).await?;
        if current != review.binding {
            return Err(STALE.into());
        }
        lock_source(tx.client()?, &review.cell, &current, false).await?;
        tx.rollback().await
    })
    .await
    .map_err(|_| DEADLINE)?
}

pub struct Prepared<'a> {
    tx: Tx<'a>,
    deadline: Instant,
    commit: String,
}

async fn commit_check(c: &Client, cell: &Cell, b: &Binding) -> Result<String> {
    // Keep user identifiers in bound values, including on the simple-protocol COMMIT.
    // The fixed second catalog observation runs in a fresh READ COMMITTED statement
    // after native broker authorization. A false proof aborts before COMMIT is reached.
    let [s, t, k, f] = cell.names();
    c.query_one("SELECT set_config('datastratum.cell_schema',$1,true), set_config('datastratum.cell_table',$2,true),
        set_config('datastratum.cell_key',$3,true),set_config('datastratum.cell_field',$4,true)",&[&s,&t,&k,&f]).await.map_err(native)?;
    let mut sql = CATALOG.to_owned();
    for (i, name) in ["schema", "table", "key", "field"].iter().enumerate() {
        sql = sql.replace(
            &format!("${}", i + 1),
            &format!("current_setting('datastratum.cell_{name}')"),
        );
    }
    Ok(format!("SELECT 1 / CASE WHEN clock_timestamp()<transaction_timestamp()+interval '5 seconds'
        AND EXISTS(SELECT FROM ({sql}) binding WHERE namespace={} AND relation={} AND owner_role={} AND writer={}
        AND primary_index={} AND key_number={} AND field_number={} AND field_collation={} AND membership_grantor={}) THEN 1 ELSE 0 END; COMMIT",
        b.namespace,b.relation,b.owner,b.writer,b.index,b.key,b.field,b.collation,b.membership_grantor))
}

pub async fn stage<'a>(
    s: &'a mut Session,
    origin: &Identity,
    review: &Guard,
    replacement: &str,
    writer_key: i64,
) -> std::result::Result<Prepared<'a>, Failure> {
    review.cell.validate()?;
    if origin != &review.origin
        || replacement.as_bytes().contains(&0)
        || replacement.len() > 256
        || review.expected.len() > 256
        || replacement == review.expected
    {
        return Err(Failure::Rejected(
            "The reviewed target or replacement is invalid.".into(),
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    timeout_at(deadline, async {
        let tx = Tx::begin(s, origin, true).await?;
        let c = tx.client()?;
        if !advisory(c, writer_key).await? {
            return Err(Failure::Rejected(
                "The original staging writer is still active.".into(),
            ));
        }
        let b = binding(c, &review.cell).await?;
        if b != review.binding {
            return Err(Failure::Rejected(STALE.into()));
        }
        let stmt = lock_source(c, &review.cell, &b, true).await?;
        let row = observed_row(c, &review.cell)
            .await?
            .ok_or(Failure::Conflict)?;
        if guard(&review.cell, origin, &b, &row).ok().as_ref() != Some(review) {
            return Err(Failure::Conflict);
        }
        let key = review.cell.key.to_string();
        let xmin = review.xmin.to_string();
        let wrap = review.next_xmin_cycle.to_string();
        let affected = c
            .query(
                &stmt,
                &[
                    &EditorParameter::new(Some(replacement)),
                    &EditorParameter::new(Some(&key)),
                    &EditorParameter::new(Some(&review.expected)),
                    &review.table_oid,
                    &EditorParameter::new(Some(&xmin)),
                    &EditorParameter::new(Some(&wrap)),
                ],
            )
            .await
            .map_err(native)?;
        match affected.as_slice() {
            [] => return Err(Failure::Conflict),
            [one] if one.get::<_, u32>(0) == review.table_oid => (),
            _ => return Err(Failure::Rejected(STALE.into())),
        }
        if binding(c, &review.cell).await? != b {
            return Err(Failure::Rejected(STALE.into()));
        }
        let commit = commit_check(c, &review.cell, &b).await?;
        Ok(Prepared {
            tx,
            deadline,
            commit,
        })
    })
    .await
    .map_err(|_| Failure::Rejected(DEADLINE.into()))?
}

pub struct Commit<'a> {
    tx: Tx<'a>,
    deadline: Instant,
    reply: Pin<Box<SimpleQueryStream>>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum DispatchFailure {
    BeforeEnqueue(String),
    Uncertain(String),
}

impl<'a> Prepared<'a> {
    pub fn ready_to_dispatch(&self) -> Result<()> {
        if Instant::now() >= self.deadline {
            return Err(DEADLINE.into());
        }
        if self.tx.s.transaction_status() != TransactionStatus::Active {
            return Err("The staging transaction is no longer active.".into());
        }
        Ok(())
    }

    /// Call while the desktop's revocation, approval and source locks are held.
    /// The pinned tokio-postgres driver queues this simple query on its first poll;
    /// this function never waits on network I/O or holds those locks for a DB reply.
    pub fn dispatch(self) -> std::result::Result<Commit<'a>, DispatchFailure> {
        self.ready_to_dispatch()
            .map_err(DispatchFailure::BeforeEnqueue)?;
        let client = self.tx.client().map_err(DispatchFailure::BeforeEnqueue)?;
        let reply = match client.simple_query_raw(&self.commit).now_or_never() {
            Some(Ok(reply)) => reply,
            // In the pinned driver the only immediate errors originate from encoding
            // the request or the local send queue rejecting it. Neither sends COMMIT.
            Some(Err(error)) => return Err(DispatchFailure::BeforeEnqueue(native(error))),
            // A different implementation could first enqueue and then yield.
            None => {
                return Err(DispatchFailure::Uncertain(
                    "PostgreSQL commit dispatch could not be confirmed.".into(),
                ));
            }
        };
        Ok(Commit {
            tx: self.tx,
            deadline: self.deadline,
            reply: Box::pin(reply),
        })
    }
}
impl Commit<'_> {
    pub async fn finish(mut self) -> Outcome {
        let mut proof_completed = false;
        let result = timeout_at(self.deadline, async {
            while let Some(message) = self.reply.try_next().await? {
                if matches!(
                    message,
                    tokio_postgres::SimpleQueryMessage::CommandComplete(_)
                ) {
                    proof_completed = true;
                }
            }
            Ok::<_, tokio_postgres::Error>(())
        })
        .await;
        match result {
            Ok(Ok(())) if self.tx.s.transaction_status() == TransactionStatus::Idle => {
                let tag = self
                    .tx
                    .s
                    .wire
                    .command
                    .lock()
                    .expect("PostgreSQL command tag")
                    .clone();
                self.tx.settled = true;
                if tag.as_deref() == Some("COMMIT") {
                    Outcome::Committed
                } else if tag.as_deref() == Some("ROLLBACK") {
                    Outcome::RolledBack("PostgreSQL rolled back the staging update.".into())
                } else {
                    Outcome::Unknown
                }
            }
            Ok(Err(e))
                if e.code().is_some_and(|s| {
                    matches!(s.code(), "40001" | "40P01")
                        || (!proof_completed
                            && !s.code().starts_with("08")
                            && !s.code().starts_with("57P")
                            && !matches!(s.code(), "40003" | "25P03"))
                }) =>
            {
                Outcome::RolledBack(native(e))
            }
            _ => Outcome::Unknown,
        }
    }
}

pub async fn verify(
    s: &mut Session,
    origin: &Identity,
    review: &Guard,
    writer_key: i64,
) -> Result<Observation> {
    if origin != &review.origin {
        return Err(STALE.into());
    }
    review.cell.validate()?;
    timeout_at(Instant::now() + Duration::from_secs(5), async {
        let tx = Tx::begin(s, origin, false).await?;
        let c = tx.client()?;
        let result = if !advisory(c, writer_key).await? {
            Observation::WriterActive
        } else {
            let b = binding(c, &review.cell).await?;
            if b != review.binding {
                return Err(STALE.into());
            }
            lock_source(c, &review.cell, &b, false).await?;
            match observed_row(c, &review.cell).await? {
                None => Observation::Missing,
                Some(row) if row.get::<_, u32>(1) != b.relation => return Err(STALE.into()),
                Some(row) => row
                    .get::<_, Option<String>>(0)
                    .map_or(Observation::Oversized, Observation::Value),
            }
        };
        tx.rollback().await?;
        Ok(result)
    })
    .await
    .map_err(|_| DEADLINE)?
}
