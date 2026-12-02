//! Apply one immutable, typed additive change and compare it from another PostgreSQL session.
mod catalog;
use crate::{
    PageLimits, Session, TransactionStatus,
    migration::{Failure, MigrationError, Outcome},
    snapshot,
    table::quote,
};
use datastratum_core::{
    DesignerColumn, DesignerDefinition, DesignerDraft, DesignerType, MigrationVerification,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::time::timeout;
use tokio_postgres::Client;

type Result<T> = std::result::Result<T, MigrationError>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Baseline {
    pub database: String,
    pub schema: String,
    pub table: String,
    pub login: String,
    pub role: String,
    pub server: String,
    pub server_start: String,
    pub cluster: Option<String>,
    pub server_version: String,
    pub database_oid: u32,
    pub schema_oid: u32,
    pub table_oid: u32,
    pub login_oid: u32,
    pub role_oid: u32,
    pub max_identifier_bytes: u32,
    pub can_alter: bool,
    pub columns: Vec<DesignerColumn>,
    pub definitions: Vec<DesignerDefinition>,
    pub fingerprint: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Writer {
    pub pid: i32,
    pub backend_start: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub baseline: Baseline,
    pub draft: DesignerDraft,
    pub sql: Vec<String>,
    pub writer: Writer,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof {
    pub verification: MigrationVerification,
    pub baseline: Option<Baseline>,
}

fn error(kind: Failure, msg: &str, sqlstate: Option<&str>) -> MigrationError {
    MigrationError {
        kind,
        message: msg.into(),
        sqlstate: sqlstate.map(str::to_owned),
    }
}
fn diagnostic(mut e: MigrationError) -> MigrationError {
    if let Some(code) = e.sqlstate.as_deref() {
        e.message = match code {
            "55P03" => "PostgreSQL could not acquire the table lock before the lock timeout.",
            "42501" | "25006" => {
                "PostgreSQL denied this table designer operation for the current role or database."
            }
            "42P07" | "42710" => {
                "PostgreSQL reported an occupied constraint or backing index name."
            }
            "42701" => "PostgreSQL reported a duplicate column name.",
            "57014" => "PostgreSQL interrupted the table designer statement.",
            "42P01" | "3F000" => "The reviewed schema or table is no longer available.",
            _ => "PostgreSQL could not complete the table designer operation.",
        }
        .into();
    } else if e.kind == Failure::Interrupted {
        return interrupted();
    }
    e
}
fn limit() -> MigrationError {
    error(
        Failure::Limit,
        "The complete table definition exceeds the designer's catalog limits.",
        None,
    )
}
fn stale() -> MigrationError {
    error(
        Failure::Stale,
        "The selected table, role or database changed. Read the current definition and review the change again.",
        None,
    )
}
fn duplicate() -> MigrationError {
    error(
        Failure::Database,
        "A column already has this exact name.",
        None,
    )
}
fn collision() -> MigrationError {
    error(
        Failure::Database,
        "That constraint or backing index name is already in use.",
        None,
    )
}
fn interrupted() -> MigrationError {
    error(
        Failure::Interrupted,
        "The PostgreSQL table designer connection or deadline was interrupted.",
        None,
    )
}
fn validate(name: &str, max: u32) -> Result<()> {
    if name.trim().is_empty() || name.contains('\0') || name.len() > max as usize {
        return Err(error(
            Failure::Limit,
            &format!("Enter a PostgreSQL identifier of 1–{max} UTF-8 bytes."),
            None,
        ));
    }
    Ok(())
}
fn type_name(kind: DesignerType) -> &'static str {
    match kind {
        DesignerType::Text => "text",
        DesignerType::Bigint => "bigint",
        DesignerType::Integer => "integer",
        DesignerType::Boolean => "boolean",
    }
}
fn qualified(schema: &str, table: &str) -> String {
    format!("{}.{}", quote(schema), quote(table))
}
impl Baseline {
    fn same_object_and_role(&self, b: &Self) -> bool {
        self.database_oid == b.database_oid
            && self.schema_oid == b.schema_oid
            && self.table_oid == b.table_oid
            && self.login_oid == b.login_oid
            && self.role_oid == b.role_oid
            && self.database == b.database
            && self.schema == b.schema
            && self.table == b.table
            && self.login == b.login
            && self.role == b.role
            && self.server == b.server
    }

    pub fn same_target(&self, b: &Self) -> bool {
        self.same_object_and_role(b)
            && self.server_start == b.server_start
            && self
                .cluster
                .as_ref()
                .is_none_or(|id| b.cluster.as_ref() == Some(id))
    }

    fn cluster_id(&self) -> Option<u64> {
        self.cluster.as_ref()?.parse().ok().filter(|id| *id != 0)
    }

    /// A fresh read can cross a postmaster restart when both observations prove
    /// the same cluster. Reviewed writes remain tied to their original incarnation.
    pub fn same_verification_target(&self, live: &Self) -> bool {
        self.same_target(live)
            || (self.same_object_and_role(live)
                && self
                    .cluster_id()
                    .is_some_and(|id| Some(id) == live.cluster_id()))
    }

    /// Distinct physical objects cannot inherit each other's operation receipts.
    /// A changed server start alone does not establish that a target was replaced.
    pub fn different_object(&self, live: &Self) -> bool {
        let same_cluster = match (self.cluster_id(), live.cluster_id()) {
            (Some(prior), Some(current)) if prior != current => return true,
            (Some(_), Some(_)) => true,
            _ => self.server == live.server && self.server_start == live.server_start,
        };
        same_cluster
            && (self.database_oid, self.schema_oid, self.table_oid)
                != (live.database_oid, live.schema_oid, live.table_oid)
    }
}
pub fn preview(base: &Baseline, d: &DesignerDraft) -> Result<Vec<String>> {
    let max = base.max_identifier_bytes;
    for name in [&base.schema, &base.table, &d.column] {
        validate(name, max)?;
    }
    // Negative attribute numbers have stable PostgreSQL system column names.
    if base.columns.iter().any(|c| c.name == d.column)
        || ["tableoid", "xmin", "xmax", "cmin", "cmax", "ctid"].contains(&d.column.as_str())
    {
        return Err(duplicate());
    }
    let table = qualified(&base.schema, &base.table);
    let col = quote(&d.column);
    let mut sql = vec![format!(
        "ALTER TABLE ONLY {table}\n  ADD COLUMN {col} {};",
        type_name(d.data_type)
    )];
    if let Some(key) = &d.unique_name {
        validate(key, max)?;
        if key == &base.table
            || base
                .definitions
                .iter()
                .any(|v| v.name == *key && matches!(v.kind.as_str(), "index" | "constraint"))
        {
            return Err(collision());
        }
        sql.push(format!(
            "ALTER TABLE ONLY {table}\n  ADD CONSTRAINT {}\n  UNIQUE ({col});",
            quote(key)
        ));
    }
    Ok(sql)
}

struct Dedicated<'a> {
    s: &'a mut Session,
    keep: bool,
}
impl Drop for Dedicated<'_> {
    fn drop(&mut self) {
        if !self.keep {
            self.s.retire();
        }
    }
}
impl<'a> Dedicated<'a> {
    fn open(s: &'a mut Session) -> Result<Self> {
        if s.transaction_status() != TransactionStatus::Idle {
            return Err(error(
                Failure::Interrupted,
                "The table designer requires a dedicated idle PostgreSQL connection.",
                None,
            ));
        }
        Ok(Self { s, keep: false })
    }
    fn client(&self) -> Result<&Client> {
        self.s
            .client
            .as_ref()
            .filter(|c| !c.is_closed())
            .ok_or_else(interrupted)
    }
}

async fn begin(c: &Client, write: bool) -> Result<()> {
    let begin = if write {
        "BEGIN ISOLATION LEVEL REPEATABLE READ"
    } else {
        "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"
    };
    c.batch_execute(begin).await?;
    c.batch_execute(snapshot::SETTINGS).await?;
    Ok(())
}

async fn lock(c: &Client, schema: &str, table: &str, write: bool) -> Result<()> {
    // Names from Explorer and persisted receipts are always fully quoted. The native
    // OID, actual relation lock and namespace object lock are checked inside inspect.
    if schema.is_empty()
        || table.is_empty()
        || schema.contains('\0')
        || table.contains('\0')
        || schema.len() > 1024
        || table.len() > 1024
    {
        return Err(stale());
    }
    let mode = if write {
        "ACCESS EXCLUSIVE"
    } else {
        "ACCESS SHARE"
    };
    c.batch_execute(&format!(
        "LOCK TABLE ONLY {} IN {mode} MODE",
        qualified(schema, table)
    ))
    .await?;
    Ok(())
}

async fn reading<T>(s: &mut Session, work: impl AsyncFnOnce(&Client) -> Result<T>) -> Result<T> {
    let mut guard = Dedicated::open(s)?;
    let c = guard.client()?;
    let result = timeout(Duration::from_secs(35), async {
        begin(c, false).await?;
        let result = work(c).await;
        c.batch_execute("ROLLBACK").await?;
        Ok::<_, MigrationError>(result)
    })
    .await
    .map_err(|_| interrupted())?
    .map_err(diagnostic)?;
    if guard.s.transaction_status() != TransactionStatus::Idle {
        return Err(interrupted());
    }
    guard.keep = true;
    result.map_err(diagnostic)
}

/// Read only the physical target identity without waiting for the writer's table lock.
pub async fn authority(s: &mut Session, schema: &str, table: &str) -> Result<Baseline> {
    reading(s, async |c| catalog::authority(c, schema, table).await).await
}

pub async fn capture(s: &mut Session, schema: &str, table: &str) -> Result<Baseline> {
    reading(s, async |c| {
        lock(c, schema, table, false).await?;
        Ok(catalog::inspect(c, schema, table).await?.base)
    })
    .await
}
async fn writer(c: &Client) -> Result<Writer> {
    let r=c.query_one("SELECT pid,extract(epoch FROM backend_start)::numeric(30,6)::text FROM pg_stat_activity WHERE pid=pg_backend_pid()",&[]).await?;
    Ok(Writer {
        pid: r.try_get(0)?,
        backend_start: r.try_get(1)?,
    })
}
pub async fn prepare(s: &mut Session, b: &Baseline, d: &DesignerDraft) -> Result<Plan> {
    let sql = preview(b, d)?;
    reading(s, async |c| {
        lock(c, &b.schema, &b.table, false).await?;
        let live = catalog::inspect(c, &b.schema, &b.table).await?.base;
        if !b.same_target(&live) || b.fingerprint != live.fingerprint {
            return Err(stale());
        }
        catalog::admission(c, &live, d).await?;
        Ok(Plan {
            baseline: live,
            draft: d.clone(),
            sql,
            writer: writer(c).await?,
        })
    })
    .await
}

async fn reviewed_shape(c: &Client, seen: &catalog::Observed, plan: &Plan) -> Result<bool> {
    if seen.fingerprint(Some(&plan.draft)) != plan.baseline.fingerprint
        || !seen
            .base
            .columns
            .iter()
            .any(|v| v.name == plan.draft.column)
    {
        return Ok(false);
    }
    catalog::check_additions(c, &seen.base, &plan.draft).await
}
async fn rollback(c: &Client, failure: MigrationError) -> Outcome {
    if matches!(
        timeout(Duration::from_secs(5), c.batch_execute("ROLLBACK")).await,
        Ok(Ok(()))
    ) {
        Outcome::RolledBack(failure)
    } else {
        Outcome::Aborted(failure)
    }
}

/// The host checks the durable intent and current profile before each statement. It
/// must persist the actual post-DDL fingerprint in the Some callback before COMMIT.
pub async fn apply<F, Fut>(s: &mut Session, plan: &Plan, mut guard: F) -> Outcome
where
    F: FnMut(Option<String>) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let dedicated = match Dedicated::open(s) {
        Ok(g) => g,
        Err(e) => return Outcome::Rejected(e),
    };
    let client = match dedicated.client() {
        Ok(c) => c,
        Err(e) => return Outcome::Rejected(e),
    };
    let b = &plan.baseline;
    let checked = async {
        if preview(b, &plan.draft)? != plan.sql {
            return Err(stale());
        }
        begin(client, true).await?;
        // LOCK must precede the first snapshot-taking SELECT in this transaction.
        lock(client, &b.schema, &b.table, true).await?;
        let live = catalog::inspect(client, &b.schema, &b.table).await?.base;
        if !b.same_target(&live)
            || b.fingerprint != live.fingerprint
            || writer(client).await? != plan.writer
        {
            return Err(stale());
        }
        catalog::admission(client, &live, &plan.draft).await?;
        for stmt in &plan.sql {
            if !guard(None).await {
                return Err(error(
                    Failure::Cancelled,
                    "The designer approval is no longer current.",
                    None,
                ));
            }
            client.execute(stmt.as_str(), &[]).await?;
        }
        let after = catalog::inspect(client, &b.schema, &b.table).await?;
        if !b.same_target(&after.base) || !reviewed_shape(client, &after, plan).await? {
            return Err(error(
                Failure::Stale,
                "PostgreSQL did not produce the exact reviewed table shape.",
                None,
            ));
        }
        Ok(after.base.fingerprint)
    };
    let hash = match timeout(Duration::from_secs(75), checked)
        .await
        .unwrap_or_else(|_| Err(interrupted()))
    {
        Ok(hash) => hash,
        Err(e) => {
            let e = diagnostic(e);
            return if dedicated.s.transaction_status() == TransactionStatus::Idle {
                Outcome::Rejected(e)
            } else {
                rollback(client, e).await
            };
        }
    };
    if dedicated.s.transaction_status() != TransactionStatus::Active
        || !timeout(Duration::from_secs(15), guard(Some(hash)))
            .await
            .unwrap_or(false)
    {
        return rollback(
            client,
            error(
                Failure::Cancelled,
                "The designer commit intent could not be confirmed.",
                None,
            ),
        )
        .await;
    }
    let commit = async {
        dedicated
            .s
            .operation()?
            .run("COMMIT", &[], PageLimits::default(), |_| {
                std::future::ready(Ok(()))
            })
            .await
    };
    match timeout(Duration::from_secs(15), commit).await {
        Ok(Ok(done))
            if done.command_tag.as_deref() == Some("COMMIT")
                && done.transaction == TransactionStatus::Idle =>
        {
            Outcome::Committed
        }
        Ok(Err(e))
            if matches!(
                e,
                crate::Error::Database { .. } | crate::Error::TransactionRolledBack { .. }
            ) && dedicated.s.transaction_status() == TransactionStatus::Idle =>
        {
            let code = if let crate::Error::Database { sqlstate, .. } = &e {
                Some(sqlstate.as_str())
            } else {
                None
            };
            Outcome::RolledBack(error(
                Failure::Database,
                "PostgreSQL rolled back the designer transaction at commit.",
                code,
            ))
        }
        _ => Outcome::CommitUnknown(error(
            Failure::Interrupted,
            "PostgreSQL did not acknowledge the commit. Verify from a fresh connection.",
            None,
        )),
    }
}
pub async fn verify(s: &mut Session, p: &Plan, after_hash: Option<&str>) -> Result<Proof> {
    let b = &p.baseline;
    // Use a new snapshot after the original writer is known to have ended.
    let active=reading(s,async |c|{
        // Inspect authority without waiting on the original writer’s ACCESS EXCLUSIVE lock.
        let live = catalog::authority(c,&b.schema,&b.table).await?;
        if !b.same_verification_target(&live) {return Err(stale());}
        if b.server_start != live.server_start { return Ok(false); }
        let r=c.query_one("SELECT EXISTS(SELECT FROM pg_stat_activity WHERE pid=$1 AND (backend_start IS NULL OR extract(epoch FROM backend_start)::numeric(30,6)::text=$2))",&[&p.writer.pid,&p.writer.backend_start]).await?;
        Ok(r.try_get::<_,bool>(0)?)
    }).await?;
    if active {
        return Ok(Proof {
            verification: MigrationVerification::WriterActive,
            baseline: None,
        });
    }
    let observed = reading(s, async |c| {
        lock(c, &b.schema, &b.table, false).await?;
        let live = catalog::inspect(c, &b.schema, &b.table).await?;
        if !b.same_verification_target(&live.base) {
            return Err(stale());
        }
        let status = if live.base.fingerprint == b.fingerprint {
            MigrationVerification::Baseline
        } else if after_hash.is_some_and(|hash| hash == live.base.fingerprint)
            && reviewed_shape(c, &live, p).await?
        {
            MigrationVerification::Expected
        } else {
            MigrationVerification::Different
        };
        Ok(Proof {
            verification: status,
            baseline: Some(live.base),
        })
    })
    .await?;
    Ok(observed)
}
