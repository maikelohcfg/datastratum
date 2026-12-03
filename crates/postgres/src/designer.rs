//! Apply one immutable, typed table creation or additive change and compare it from another
//! PostgreSQL session.
mod catalog;
mod create;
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
                "PostgreSQL reported that this table, constraint or backing index name is already in use."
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
/// The fingerprint of a table that does not exist yet.
pub const ABSENT: &str = "absent";
/// What a creation records before COMMIT: the new relation's OID with its fingerprint. A
/// later rename or drop then cannot be mistaken for a creation that never committed.
fn created_receipt(oid: u32, fingerprint: &str) -> String {
    format!("{oid}/{fingerprint}")
}
fn read_created(receipt: &str) -> Option<(u32, &str)> {
    let (oid, fingerprint) = receipt.split_once('/')?;
    Some((oid.parse().ok().filter(|oid| *oid != 0)?, fingerprint))
}
fn occupied_name() -> MigrationError {
    error(
        Failure::Database,
        "A table, view, index, sequence or type in this schema already has that name.",
        Some("42P07"),
    )
}
fn qualified(schema: &str, table: &str) -> String {
    format!("{}.{}", quote(schema), quote(table))
}
impl Baseline {
    /// A reviewed place for a new table: the schema and role, with no table yet.
    pub fn is_absent(&self) -> bool {
        self.table_oid == 0
    }

    /// The same server, database, schema and role, whatever table the name refers to.
    fn same_schema_and_role(&self, b: &Self) -> bool {
        let mut here = self.clone();
        here.table_oid = b.table_oid;
        here.same_target(b)
    }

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
    if let Some(table) = &d.create {
        if !base.is_absent() {
            return Err(stale());
        }
        return Ok(create::statements(base, &create::layout(base, table)?));
    }
    if base.is_absent() {
        return Err(stale());
    }
    let max = base.max_identifier_bytes;
    for name in [&base.schema, &base.table, &d.column] {
        validate(name, max)?;
    }
    // Negative attribute numbers have stable PostgreSQL system column names.
    if base.columns.iter().any(|c| c.name == d.column)
        || create::SYSTEM_COLUMNS.contains(&d.column.as_str())
    {
        return Err(duplicate());
    }
    // The additive review describes a new column that is NULL in every existing row. A
    // stored default would rewrite or backfill the table, which that review does not show.
    if create::stores_default(d.default.as_ref()) {
        return Err(error(
            Failure::Limit,
            "Adding a column with a default is not available. Existing rows would receive a value this review does not describe.",
            None,
        ));
    }
    let table = qualified(&base.schema, &base.table);
    let col = quote(&d.column);
    let native = added_type(d)?;
    let mut sql = vec![format!(
        "ALTER TABLE ONLY {table}\n  ADD COLUMN {col} {native};"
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

/// The canonical type of the one column an additive draft adds.
fn added_type(d: &DesignerDraft) -> Result<String> {
    create::type_sql(d.data_type, d.length, d.precision, d.scale)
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

/// Read the schema and role a new table would be created under. The table itself may or
/// may not exist; use [`vacancy`] to require that the name is free.
pub async fn schema_authority(s: &mut Session, schema: &str, table: &str) -> Result<Baseline> {
    reading(s, async |c| {
        catalog::schema_authority(c, schema, table).await
    })
    .await
}

/// The identity a stored receipt is checked against: the table for an additive change,
/// the schema for a table creation.
pub async fn authority_for(s: &mut Session, reviewed: &Baseline) -> Result<Baseline> {
    if reviewed.is_absent() {
        schema_authority(s, &reviewed.schema, &reviewed.table).await
    } else {
        authority(s, &reviewed.schema, &reviewed.table).await
    }
}

pub async fn capture(s: &mut Session, schema: &str, table: &str) -> Result<Baseline> {
    reading(s, async |c| {
        lock(c, schema, table, false).await?;
        Ok(catalog::inspect(c, schema, table).await?.base)
    })
    .await
}

/// The baseline for creating a table: the schema and role, and proof the name is free.
pub async fn vacancy(s: &mut Session, schema: &str, table: &str) -> Result<Baseline> {
    reading(s, async |c| catalog::vacancy(c, schema, table).await).await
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
    if let Some(table) = &d.create {
        return reading(s, async |c| {
            let live = catalog::vacancy(c, &b.schema, &b.table).await?;
            // The default privileges shown at review are part of what is being approved.
            if !b.same_target(&live) || b.definitions != live.definitions {
                return Err(stale());
            }
            catalog::admission_create(c, &live, &create::layout(&live, table)?).await?;
            Ok(Plan {
                baseline: live,
                draft: d.clone(),
                sql,
                writer: writer(c).await?,
            })
        })
        .await;
    }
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
    catalog::check_additions(c, &seen.base, &plan.draft, &added_type(&plan.draft)?).await
}

/// Run a reviewed `CREATE TABLE` inside the open transaction and return the receipt for
/// the table PostgreSQL produced (its OID and fingerprint), after proving it has exactly
/// the reviewed shape.
async fn create_reviewed<F, Fut>(
    client: &Client,
    plan: &Plan,
    table: &datastratum_core::DesignerTableDraft,
    guard: &mut F,
) -> Result<String>
where
    F: FnMut(Option<String>) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let b = &plan.baseline;
    let live = catalog::vacancy(client, &b.schema, &b.table).await?;
    if !b.is_absent()
        || !b.same_target(&live)
        || b.definitions != live.definitions
        || writer(client).await? != plan.writer
    {
        return Err(stale());
    }
    let layout = create::layout(&live, table)?;
    catalog::admission_create(client, &live, &layout).await?;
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
    // The creating transaction holds ACCESS EXCLUSIVE on the new relation.
    let after = catalog::inspect(client, &b.schema, &b.table).await?;
    if !b.same_schema_and_role(&after.base)
        || !catalog::created_shape(client, &after, &layout, b).await?
    {
        return Err(error(
            Failure::Stale,
            "PostgreSQL did not produce the exact reviewed table shape.",
            None,
        ));
    }
    Ok(created_receipt(
        after.base.table_oid,
        &after.base.fingerprint,
    ))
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
        if let Some(table) = &plan.draft.create {
            return create_reviewed(client, plan, table, &mut guard).await;
        }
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
/// Verify a table creation from a fresh session. `receipt` is what [`apply`] handed the
/// host before COMMIT, or `None` when COMMIT was never sent.
///
/// The created relation is followed by its OID, so the answer does not depend on the name
/// alone: `Expected` when it is still here with the recorded fingerprint and reviewed
/// shape; `Different` when it changed, moved to another name or schema (the returned
/// baseline carries where it is now), or something else holds the name; `Baseline` when
/// no table has the name and the created relation does not exist. `Baseline` proves that
/// nothing committed only when COMMIT was never sent: a table that was created and
/// dropped afterwards looks the same.
async fn verify_created(
    s: &mut Session,
    p: &Plan,
    table: &datastratum_core::DesignerTableDraft,
    receipt: Option<&str>,
) -> Result<Proof> {
    let b = &p.baseline;
    let active = reading(s, async |c| {
        let live = catalog::schema_authority(c, &b.schema, &b.table).await?;
        if !b.same_verification_target(&live) {
            return Err(stale());
        }
        if b.server_start != live.server_start {
            return Ok(false);
        }
        let r = c
            .query_one(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE pid=$1 AND (backend_start IS NULL OR extract(epoch FROM backend_start)::numeric(30,6)::text=$2))",
                &[&p.writer.pid, &p.writer.backend_start],
            )
            .await?;
        Ok(r.try_get::<_, bool>(0)?)
    })
    .await?;
    if active {
        return Ok(Proof {
            verification: MigrationVerification::WriterActive,
            baseline: None,
        });
    }
    let created = receipt.and_then(read_created);
    reading(s, async |c| {
        let mut live = catalog::schema_authority(c, &b.schema, &b.table).await?;
        if !b.same_verification_target(&live) {
            return Err(stale());
        }
        let holder = catalog::holder(c, live.schema_oid, &b.table).await?;
        if let Some((oid, fingerprint)) = created
            && holder == Some(oid)
        {
            lock(c, &b.schema, &b.table, false).await?;
            let seen = catalog::inspect(c, &b.schema, &b.table).await?;
            let layout = create::layout(b, table)?;
            let verification = if seen.base.table_oid == oid
                && seen.base.fingerprint == fingerprint
                && catalog::created_shape(c, &seen, &layout, b).await?
            {
                MigrationVerification::Expected
            } else {
                MigrationVerification::Different
            };
            return Ok(Proof {
                verification,
                baseline: Some(seen.base),
            });
        }
        // Whatever holds the name now is not the relation this review created, so it is
        // neither locked nor read.
        let moved = match created {
            Some((oid, _)) => catalog::location(c, oid).await?,
            None => None,
        };
        if let Some((schema, name)) = moved {
            live.schema = schema;
            live.table = name;
            return Ok(Proof {
                verification: MigrationVerification::Different,
                baseline: Some(live),
            });
        }
        if holder.is_some() || catalog::occupied(c, live.schema_oid, &b.table).await? {
            return Ok(Proof {
                verification: MigrationVerification::Different,
                baseline: None,
            });
        }
        live.fingerprint = ABSENT.into();
        Ok(Proof {
            verification: MigrationVerification::Baseline,
            baseline: Some(live),
        })
    })
    .await
}

pub async fn verify(s: &mut Session, p: &Plan, after_hash: Option<&str>) -> Result<Proof> {
    if let Some(table) = &p.draft.create {
        return verify_created(s, p, table, after_hash).await;
    }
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
