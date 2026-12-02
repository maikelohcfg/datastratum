//! One typed PostgreSQL index proposal for a bounded, estimated top-N query. The
//! desktop owns the expiring single-use approval. Only its claimed writer calls execute.
mod catalog;
#[cfg(test)]
mod tests;

use crate::{
    Session, TransactionStatus,
    administration::{self, Identity},
    estimate::tree,
    table::quote,
};
use datastratum_core::EditorPlanNode;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::time::timeout;
use tokio_postgres::{Client, types::Type};

type Result<T> = std::result::Result<T, String>;
const STALE: &str =
    "The PostgreSQL table, column definitions, or restricted role authority changed.";
pub const READER: &str = "ds_plan_reader";
pub const WRITER: &str = "ds_index_writer";
const READ: &str = "BEGIN READ ONLY; SET LOCAL search_path TO pg_catalog,pg_temp;
 SET LOCAL statement_timeout='5s'; SET LOCAL lock_timeout='2s'; SET LOCAL max_parallel_workers_per_gather=0; SET LOCAL constraint_exclusion=off";
const WRITE: &str = "BEGIN READ WRITE; SET LOCAL search_path TO pg_catalog,pg_temp;
 SET LOCAL statement_timeout='30s'; SET LOCAL lock_timeout='2s'; SET LOCAL idle_in_transaction_session_timeout='30s'";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub schema: String,
    pub table: String,
    pub projection: String,
    pub equality: String,
    pub ordering: String,
    pub index: String,
    pub value: i64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanNode {
    pub depth: u32,
    pub node: String,
    pub rows: u64,
    pub cost: f64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Review {
    pub spec: Spec,
    pub query: String,
    pub sql: String,
    pub plan: Vec<PlanNode>,
    origin: Identity,
    binding: catalog::Binding,
    prior_indexes: Vec<(u32, String)>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Acknowledged,
    RolledBack(String),
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verification {
    Matches,
    Absent,
    Different,
    WriterActive,
}

fn native(e: tokio_postgres::Error) -> String {
    match e.code() {
        Some(code) => format!(
            "PostgreSQL rejected the index operation [SQLSTATE {}].",
            code.code()
        ),
        None => "The dedicated PostgreSQL connection is unavailable.".into(),
    }
}
fn visible_identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name.chars().all(|c| {
            !c.is_control()
                && !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

impl Spec {
    fn validate(&self) -> Result<()> {
        let names = [
            &self.schema,
            &self.table,
            &self.projection,
            &self.equality,
            &self.ordering,
            &self.index,
        ];
        if self.equality == self.ordering || !names.iter().all(|name| visible_identifier(name)) {
            return Err("The index proposal requires distinct keys and visible PostgreSQL identifiers of at most 63 bytes.".into());
        }
        Ok(())
    }
    fn relation(&self) -> String {
        format!("{}.{}", quote(&self.schema), quote(&self.table))
    }
    fn query(&self) -> String {
        format!(
            "SELECT {} FROM {}\nWHERE {} = $1\nORDER BY {} DESC LIMIT 5;",
            quote(&self.projection),
            self.relation(),
            quote(&self.equality),
            quote(&self.ordering)
        )
    }
    fn ddl(&self) -> String {
        format!(
            "CREATE INDEX {}\nON {} USING btree\n({}, {} DESC);",
            quote(&self.index),
            self.relation(),
            quote(&self.equality),
            quote(&self.ordering)
        )
    }
}

struct Transaction<'a> {
    session: &'a mut Session,
    settled: bool,
}
impl<'a> Transaction<'a> {
    async fn begin(session: &'a mut Session, expected: &Identity, settings: &str) -> Result<Self> {
        if session.transaction_status() != TransactionStatus::Idle {
            return Err("This operation requires a fresh idle PostgreSQL session.".into());
        }
        let tx = Self {
            session,
            settled: false,
        };
        let c = tx.client()?;
        c.batch_execute(settings).await.map_err(native)?;
        let origin = administration::current(c).await.map_err(|e| {
            e.sqlstate.map_or_else(
                || STALE.to_owned(),
                |s| format!("Could not verify the PostgreSQL target [SQLSTATE {s}]."),
            )
        })?;
        if origin != *expected {
            return Err(STALE.into());
        }
        Ok(tx)
    }
    fn client(&self) -> Result<&Client> {
        self.session
            .client
            .as_ref()
            .ok_or_else(|| "The dedicated PostgreSQL connection is unavailable.".into())
    }
    async fn rollback(&mut self) -> Result<()> {
        self.client()?
            .batch_execute("ROLLBACK")
            .await
            .map_err(native)?;
        self.settled = self.session.transaction_status() == TransactionStatus::Idle;
        if self.settled {
            Ok(())
        } else {
            Err("PostgreSQL did not acknowledge rollback.".into())
        }
    }
}
impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.session.retire();
        }
    }
}

async fn reader(c: &Client) -> Result<()> {
    c.batch_execute("SET LOCAL ROLE ds_plan_reader")
        .await
        .map_err(native)
}
async fn advisory(c: &Client, key: i64) -> Result<bool> {
    Ok(
        c.query_one("SELECT pg_catalog.pg_try_advisory_xact_lock($1)", &[&key])
            .await
            .map_err(native)?
            .get(0),
    )
}

fn project(n: &EditorPlanNode, depth: u32, into: &mut Vec<PlanNode>) -> Result<()> {
    if into.len() >= 64 || depth >= 16 {
        return Err("The estimate exceeds the bounded index proposal plan.".into());
    }
    into.push(PlanNode {
        depth,
        node: n.node_type.clone(),
        rows: n.rows.parse().map_err(|_| STALE)?,
        cost: n.total_cost.parse().map_err(|_| STALE)?,
    });
    for child in &n.children {
        project(child, depth + 1, into)?;
    }
    Ok(())
}

pub async fn review(s: &mut Session, expected: &Identity, spec: &Spec) -> Result<Review> {
    spec.validate()?;
    timeout(Duration::from_secs(12), async {
        let mut tx = Transaction::begin(s, expected, READ).await?;
        let c = tx.client()?;
        reader(c).await?;
        let binding = locked_binding(c, spec).await?;
        catalog::check_ddl_scope(c).await?;
        let prior_indexes = catalog::inputs(c, &binding, &spec.index).await?;
        let query = spec.query();
        let prepared = c
            .prepare_typed(&query, &[Type::INT8])
            .await
            .map_err(native)?;
        if prepared.columns().len() != 1 || prepared.params() != [Type::INT8] {
            return Err(STALE.into());
        }
        if catalog::index(c, spec, &binding).await? != Verification::Absent {
            return Err("A relation already uses the proposed index name.".into());
        }
        let explain = format!("EXPLAIN (FORMAT JSON) {query}");
        let stmt = c
            .prepare_typed(&explain, &[Type::INT8])
            .await
            .map_err(native)?;
        let row = c.query_one(&stmt, &[&spec.value]).await.map_err(native)?;
        let estimate = tree::decode(&row)
            .map_err(|_| "The PostgreSQL estimate exceeded the supported structure.")?;
        let mut plan = Vec::new();
        project(&estimate.root, 0, &mut plan)?;
        if catalog::binding(c, spec).await? != binding
            || catalog::inputs(c, &binding, &spec.index).await? != prior_indexes
        {
            return Err(STALE.into());
        }
        tx.rollback().await?;
        Ok(Review {
            spec: spec.clone(),
            query,
            sql: spec.ddl(),
            plan,
            binding,
            prior_indexes,
            origin: expected.clone(),
        })
    })
    .await
    .map_err(|_| "The PostgreSQL estimated plan timed out.")?
}

async fn locked_binding(c: &Client, spec: &Spec) -> Result<catalog::Binding> {
    let before = catalog::binding(c, spec).await?;
    // Parse a constant projection to acquire the table's AccessShare lock. Only resolve
    // the typed operators after checking the relation and column identities under that lock.
    c.prepare(&format!("SELECT 1 FROM ONLY {}", spec.relation()))
        .await
        .map_err(native)?;
    if catalog::binding(c, spec).await? != before {
        return Err(STALE.into());
    }
    Ok(before)
}

pub struct Writer<'a> {
    tx: Transaction<'a>,
    review: Review,
}

pub async fn stage<'a>(
    s: &'a mut Session,
    expected: &Identity,
    review: &Review,
    lock_key: i64,
) -> Result<Writer<'a>> {
    review.spec.validate()?;
    if expected != &review.origin
        || review.sql != review.spec.ddl()
        || review.query != review.spec.query()
    {
        return Err(STALE.into());
    }
    timeout(Duration::from_secs(10), async {
        let tx = Transaction::begin(s, expected, WRITE).await?;
        let c = tx.client()?;
        reader(c).await?;
        if catalog::binding(c, &review.spec).await? != review.binding {
            return Err(STALE.into());
        }
        c.batch_execute("RESET ROLE; SET LOCAL ROLE ds_index_writer")
            .await
            .map_err(native)?;
        if !advisory(c, lock_key).await? {
            return Err("The original proposal writer is still active.".into());
        }
        c.batch_execute(&format!(
            "LOCK TABLE ONLY {} IN SHARE MODE",
            review.spec.relation()
        ))
        .await
        .map_err(native)?;
        if catalog::binding(c, &review.spec).await? != review.binding {
            return Err(STALE.into());
        }
        if catalog::inputs(c, &review.binding, &review.spec.index).await? != review.prior_indexes {
            return Err("Index definitions changed after the estimate was reviewed.".into());
        }
        if catalog::index(c, &review.spec, &review.binding).await? != Verification::Absent {
            return Err("A relation now uses the reviewed index name.".into());
        }
        catalog::check_ddl_scope(c).await?;
        Ok(Writer {
            tx,
            review: review.clone(),
        })
    })
    .await
    .map_err(|_| "The writer could not validate its staging preconditions in time.")?
}

impl Writer<'_> {
    /// The desktop must durably consume the human approval before calling this method.
    pub async fn execute(mut self) -> Outcome {
        let result = timeout(Duration::from_secs(36), async {
            let c = self.tx.client()?;
            if catalog::binding(c, &self.review.spec).await? != self.review.binding {
                return Err(STALE.into());
            }
            catalog::check_ddl_scope(c).await?;
            c.batch_execute(&self.review.spec.ddl())
                .await
                .map_err(native)?;
            catalog::check_ddl_scope(c).await?;
            if catalog::binding(c, &self.review.spec).await? != self.review.binding
                || catalog::index(c, &self.review.spec, &self.review.binding).await?
                    != Verification::Matches
            {
                return Err("The new index failed native verification before commit.".into());
            }
            Ok::<_, String>(())
        })
        .await
        .unwrap_or_else(|_| Err("The index operation timed out.".into()));
        if let Err(reason) = result {
            return if matches!(
                timeout(Duration::from_secs(3), self.tx.rollback()).await,
                Ok(Ok(()))
            ) {
                Outcome::RolledBack(reason)
            } else {
                Outcome::Unknown
            };
        }
        let commit = async {
            self.tx
                .session
                .operation()?
                .run("COMMIT", &[], crate::PageLimits::default(), |_| {
                    std::future::ready(Ok(()))
                })
                .await
        };
        match timeout(Duration::from_secs(8), commit).await {
            Ok(Ok(done))
                if done.command_tag.as_deref() == Some("COMMIT")
                    && done.transaction == TransactionStatus::Idle =>
            {
                self.tx.settled = true;
                Outcome::Acknowledged
            }
            Ok(Err(crate::Error::Database { sqlstate, .. }))
                if self.tx.session.transaction_status() == TransactionStatus::Idle
                    && !sqlstate.starts_with("08")
                    && !matches!(sqlstate.as_str(), "40003" | "57P01" | "57P02" | "57P04") =>
            {
                self.tx.settled = true;
                Outcome::RolledBack(format!(
                    "PostgreSQL rolled back the index at commit [SQLSTATE {sqlstate}]."
                ))
            }
            Ok(Err(crate::Error::TransactionRolledBack { .. }))
                if self.tx.session.transaction_status() == TransactionStatus::Idle =>
            {
                self.tx.settled = true;
                Outcome::RolledBack("PostgreSQL rolled back the index at commit.".into())
            }
            _ => Outcome::Unknown,
        }
    }
}

pub async fn verify(
    s: &mut Session,
    expected: &Identity,
    review: &Review,
    lock_key: i64,
) -> Result<Verification> {
    if expected != &review.origin {
        return Err(STALE.into());
    }
    timeout(Duration::from_secs(10), async {
        let mut tx = Transaction::begin(s, expected, READ).await?;
        let c = tx.client()?;
        reader(c).await?;
        let observed = if !advisory(c, lock_key).await? {
            Verification::WriterActive
        } else {
            if locked_binding(c, &review.spec).await? != review.binding {
                return Err(STALE.into());
            }
            catalog::index(c, &review.spec, &review.binding).await?
        };
        tx.rollback().await?;
        Ok(observed)
    })
    .await
    .map_err(|_| "Fresh PostgreSQL verification timed out.")?
}
