//! A dedicated PostgreSQL writer for the desktop's regenerated, immutable plan.
//! SQL is supplied only by the trusted planner. Renderer-provided SQL has no entry point.
mod checks;

use crate::{
    Session, TransactionStatus, cancel_backend,
    snapshot::{self, CapturedSchema, SnapshotError},
};
use datastratum_core::{MigrationStep, SnapshotCoverage};
use serde::{Deserialize, Serialize};
use std::{future::Future, time::Duration};
use tokio::{
    sync::watch,
    time::{Instant, timeout, timeout_at},
};
use tokio_postgres::Client;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Target {
    pub database: String,
    pub schema: String,
    pub role: String,
    pub server: String,
    pub database_oid: u32,
    pub schema_oid: Option<u32>,
    pub fingerprint: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Writer {
    pub pid: i32,
    pub backend_start: String,
    pub schema_oid: u32,
    pub object_fingerprint: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Stale,
    Denied,
    Limit,
    Interrupted,
    Cancelled,
    Database,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationError {
    pub kind: Failure,
    pub message: String,
    pub sqlstate: Option<String>,
}
impl MigrationError {
    fn new(kind: Failure, message: &str) -> Self {
        Self {
            kind,
            message: message.to_owned(),
            sqlstate: None,
        }
    }
    fn stale() -> Self {
        Self::new(
            Failure::Stale,
            "The live target or its schema no longer matches the reviewed plan.",
        )
    }
    fn timeout() -> Self {
        Self::new(
            Failure::Interrupted,
            "The PostgreSQL migration operation timed out.",
        )
    }
    fn cancelled() -> Self {
        Self::new(
            Failure::Cancelled,
            "The migration was cancelled before commit.",
        )
    }
}
impl From<tokio_postgres::Error> for MigrationError {
    fn from(error: tokio_postgres::Error) -> Self {
        let code = error.code().map(|c| c.code());
        let kind = match code {
            Some("42501" | "25006") => Failure::Denied,
            Some("57014") => Failure::Cancelled,
            Some("42P01" | "42701" | "42P07" | "42703" | "3F000" | "40001") => Failure::Stale,
            Some(_) => Failure::Database,
            None => Failure::Interrupted,
        };
        Self {
            kind,
            message: "PostgreSQL could not complete the migration operation.".into(),
            sqlstate: code.map(str::to_owned),
        }
    }
}
impl From<SnapshotError> for MigrationError {
    fn from(error: SnapshotError) -> Self {
        let kind = match &error {
            SnapshotError::Changed | SnapshotError::Unavailable => Failure::Stale,
            SnapshotError::Limit => Failure::Limit,
            SnapshotError::Database(crate::Error::Database { sqlstate, .. })
                if sqlstate == "42501" =>
            {
                Failure::Denied
            }
            _ => Failure::Interrupted,
        };
        Self {
            kind,
            message: "The complete target schema could not be captured for migration review."
                .into(),
            sqlstate: error.sqlstate().map(str::to_owned),
        }
    }
}

type Result<T> = std::result::Result<T, MigrationError>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Step(u32),
    Committing,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Rejected(MigrationError),
    RolledBack(MigrationError),
    Aborted(MigrationError),
    Committed,
    CommitUnknown(MigrationError),
}

// Dropping a future mid-request must close its physical connection. Preflight
// alone can release an idle connection back to the host for this same approval.
struct Dedicated<'a> {
    session: &'a mut Session,
    retain: bool,
}
impl Drop for Dedicated<'_> {
    fn drop(&mut self) {
        if !self.retain {
            self.session.retire();
        }
    }
}
impl Dedicated<'_> {
    fn client(&self) -> Result<&Client> {
        self.session
            .client
            .as_ref()
            .filter(|c| !c.is_closed())
            .ok_or_else(|| {
                MigrationError::new(Failure::Interrupted, "The migration connection closed.")
            })
    }
}
fn idle(session: &Session) -> Result<()> {
    if session.transaction_status() == TransactionStatus::Idle {
        Ok(())
    } else {
        Err(MigrationError::new(
            Failure::Interrupted,
            "Open a dedicated idle migration connection.",
        ))
    }
}
fn matches(target: &Target, live: &CapturedSchema, schema_oid: Option<u32>) -> bool {
    target.database == live.database
        && target.role == live.role
        && target.server == live.server
        && target.database_oid == live.database_oid
        && target.schema == live.content.schema
        && target.schema_oid.is_none_or(|oid| oid == live.schema_oid)
        && schema_oid.is_none_or(|oid| oid == live.schema_oid)
}
async fn inspect(
    client: &Client,
    target: &Target,
    steps: &[MigrationStep],
    approved_schema_oid: Option<u32>,
) -> Result<Writer> {
    if steps.is_empty() || steps.len() > snapshot::ENTRY_LIMIT {
        return Err(MigrationError::new(
            Failure::Limit,
            "Choose a bounded migration plan with at least one step.",
        ));
    }
    if target.schema.starts_with("pg_") || target.schema == "information_schema" {
        return Err(MigrationError::new(
            Failure::Denied,
            "The selected schema is reserved by PostgreSQL.",
        ));
    }
    let scope = snapshot::discover(client, &target.schema).await?;
    if !scope.origin_matches(
        &target.database,
        &target.role,
        &target.server,
        target.database_oid,
        target.schema_oid,
    ) {
        return Err(MigrationError::stale());
    }
    // BEGIN preserves the saved role's default read-only restriction.
    client
        .batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    client.batch_execute(snapshot::SETTINGS).await?;
    if let Some(oid) = approved_schema_oid {
        checks::lock(client, target, oid, steps).await?;
    }
    let live = snapshot::locked_content(client, &target.schema, scope).await?;
    if !matches(target, &live, None)
        || live.content.coverage != SnapshotCoverage::CapturedScope
        || live.fingerprint != target.fingerprint
    {
        return Err(MigrationError::stale());
    }
    let object_fingerprint = checks::admit(client, &live, steps).await?;
    let row = client.query_one("SELECT pid, extract(epoch FROM backend_start)::numeric(30,6)::text FROM pg_stat_activity WHERE pid=pg_backend_pid()", &[]).await?;
    Ok(Writer {
        pid: row.try_get(0)?,
        backend_start: row.try_get(1)?,
        schema_oid: live.schema_oid,
        object_fingerprint,
    })
}

pub async fn preflight(
    session: &mut Session,
    target: &Target,
    steps: &[MigrationStep],
) -> Result<Writer> {
    idle(session)?;
    let mut dedicated = Dedicated {
        session,
        retain: false,
    };
    let client = dedicated.client()?;
    let writer = timeout(
        Duration::from_secs(40),
        inspect(client, target, steps, None),
    )
    .await
    .map_err(|_| MigrationError::timeout())??;
    timeout(Duration::from_secs(5), client.batch_execute("ROLLBACK"))
        .await
        .map_err(|_| MigrationError::timeout())??;
    dedicated.retain = true;
    Ok(writer)
}

async fn rolled_back(client: &Client, error: MigrationError) -> Outcome {
    match timeout(Duration::from_secs(5), client.batch_execute("ROLLBACK")).await {
        Ok(Ok(())) => Outcome::RolledBack(error),
        _ => Outcome::Aborted(error),
    }
}

fn stopped(cancelled: &watch::Receiver<bool>) -> bool {
    *cancelled.borrow()
}

pub async fn apply<F, Fut>(
    session: &mut Session,
    target: &Target,
    steps: &[MigrationStep],
    writer: &Writer,
    cancelled: watch::Receiver<bool>,
    mut guard: F,
) -> Outcome
where
    F: FnMut(Phase) -> Fut,
    Fut: Future<Output = bool>,
{
    if let Err(e) = idle(session) {
        return Outcome::Rejected(e);
    }
    let dedicated = Dedicated {
        session,
        retain: false,
    };
    let client = match dedicated.client() {
        Ok(c) => c,
        Err(e) => return Outcome::Rejected(e),
    };
    let token = client.cancel_token();
    let deadline = Instant::now() + Duration::from_secs(120);
    let work = async {
        if stopped(&cancelled) {
            return Err(MigrationError::cancelled());
        }
        if &inspect(client, target, steps, Some(writer.schema_oid)).await? != writer {
            return Err(MigrationError::stale());
        }
        for step in steps {
            if stopped(&cancelled) || !guard(Phase::Step(step.number)).await || stopped(&cancelled)
            {
                return Err(MigrationError::cancelled());
            }
            // Extended protocol admits a single, planner-generated DDL statement.
            client.execute(&*step.sql, &[]).await?;
        }
        Ok(())
    };
    // A cancellation packet is scoped to this backend. It is always retired at
    // return, including on a cancellation that crossed a statement response.
    let work_result = {
        let mut stop = cancelled.clone();
        tokio::pin!(work);
        tokio::select! {
            biased;
            _ = async { let _ = stop.wait_for(|value| *value).await; } => {
                let _ = timeout(Duration::from_secs(2), cancel_backend(&token, &dedicated.session.transport)).await;
                // Dropping the pending command cannot erase server work. ROLLBACK
                // follows pending protocol messages and must be acknowledged.
                match timeout(Duration::from_secs(3), &mut work).await {
                    Ok(Err(e)) if e.sqlstate.as_deref()==Some("57014") => Err(e),
                    _ => Err(MigrationError::cancelled()),
                }
            },
            result = timeout_at(deadline, &mut work) => result.unwrap_or_else(|_|Err(MigrationError::timeout())),
        }
    };
    if let Err(e) = work_result {
        if dedicated.session.transaction_status() == TransactionStatus::Idle {
            return Outcome::Rejected(e);
        }
        return rolled_back(client, e).await;
    }
    if stopped(&cancelled)
        || dedicated.session.transaction_status() != TransactionStatus::Active
        || !timeout_at(deadline, guard(Phase::Committing))
            .await
            .unwrap_or(false)
    {
        return rolled_back(client, MigrationError::cancelled()).await;
    }
    // The host has durably recorded commit intent at this boundary. Never issue
    // another write (including rollback) after a possibly dispatched COMMIT.
    let commit = async {
        dedicated
            .session
            .operation()?
            .run("COMMIT", &[], crate::PageLimits::default(), |_| {
                std::future::ready(Ok(()))
            })
            .await
    };
    match timeout(Duration::from_secs(15), commit).await {
        Ok(Ok(c))
            if c.command_tag.as_deref() == Some("COMMIT")
                && c.transaction == TransactionStatus::Idle =>
        {
            Outcome::Committed
        }
        Ok(Err(e))
            if matches!(
                e,
                crate::Error::Database { .. } | crate::Error::TransactionRolledBack { .. }
            ) && dedicated.session.transaction_status() == TransactionStatus::Idle =>
        {
            let mut error = MigrationError::new(
                Failure::Database,
                "PostgreSQL rolled back the transaction at commit.",
            );
            if let crate::Error::Database { sqlstate, .. } = e {
                error.sqlstate = Some(sqlstate);
            }
            Outcome::RolledBack(error)
        }
        _ => Outcome::CommitUnknown(MigrationError::new(
            Failure::Interrupted,
            "PostgreSQL did not acknowledge the commit. Verify from a fresh connection.",
        )),
    }
}

pub async fn verify(
    session: &mut Session,
    target: &Target,
    writer: &Writer,
) -> Result<Option<CapturedSchema>> {
    idle(session)?;
    let dedicated = Dedicated {
        session,
        retain: false,
    };
    let client = dedicated.client()?;
    timeout(Duration::from_secs(40), async {
        let scope=snapshot::discover(client, &target.schema).await?;
        if !scope.origin_matches(&target.database,&target.role,&target.server,target.database_oid,Some(writer.schema_oid)) {
            return Err(MigrationError::stale());
        }
        client.batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
        client.batch_execute(snapshot::SETTINGS).await?;
        // A fresh snapshot is captured AFTER establishing that the original
        // backend ended. An invisible start time must conservatively count as active.
        let active:bool=client.query_one("SELECT EXISTS(SELECT FROM pg_stat_activity WHERE pid=$1 AND (backend_start IS NULL OR extract(epoch FROM backend_start)::numeric(30,6)::text=$2))",
            &[&writer.pid,&writer.backend_start]).await?.try_get(0)?;
        client.batch_execute("ROLLBACK").await?;
        if active { return Ok(None); }
        client.batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
        client.batch_execute(snapshot::SETTINGS).await?;
        let live=snapshot::locked_content(client,&target.schema,scope).await?;
        if !matches(target,&live,Some(writer.schema_oid)) || live.content.coverage!=SnapshotCoverage::CapturedScope ||
           live.content.tables.iter().flat_map(|t| &t.keys).any(|k| k.definition.is_none()) {
            return Err(MigrationError::stale());
        }
        Ok(Some(live))
    }).await.map_err(|_|MigrationError::timeout())?
}
