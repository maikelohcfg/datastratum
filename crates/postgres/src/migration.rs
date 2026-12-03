//! A dedicated PostgreSQL writer for the desktop's regenerated, immutable plan.
//! SQL is supplied only by the trusted planner. Renderer-provided SQL has no entry point.
mod checks;

use crate::{
    Session, TransactionStatus, cancel_backend,
    snapshot::{self, CapturedSchema, SnapshotError},
};
use datastratum_core::{MigrationStep, MigrationStepKind, SnapshotCoverage};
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
            Some("42P01" | "42701" | "42P07" | "42703" | "42704" | "3F000" | "40001") => {
                Failure::Stale
            }
            Some(_) => Failure::Database,
            None => Failure::Interrupted,
        };
        Self {
            kind,
            message: native_message(&error)
                .unwrap_or_else(|| "PostgreSQL could not complete the migration operation.".into()),
            sqlstate: code.map(str::to_owned),
        }
    }
}

/// PostgreSQL's primary message for an integrity violation found in existing
/// rows, such as a failed validation or duplicate keys for a unique index.
/// These messages name only objects. DETAIL, which can quote row values, is
/// never included.
fn native_message(error: &tokio_postgres::Error) -> Option<String> {
    let db = error.as_db_error()?;
    if !db.code().code().starts_with("23") {
        return None;
    }
    let mut text: String = db.message().chars().filter(|c| !c.is_control()).collect();
    if text.len() > 512 {
        let mut end = 512;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    Some(format!("PostgreSQL reported: {text}."))
}

/// The temporary name under which a changed index is rebuilt before the old
/// index is dropped. It always fits PostgreSQL's 63-byte identifier limit.
pub fn replacement_index_name(name: &str) -> String {
    const SUFFIX: &str = "_ds_replacement";
    let mut end = name.len().min(63 - SUFFIX.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{SUFFIX}", &name[..end])
}

/// Split a planner-generated plan into its main transaction and the optional
/// validation transaction that runs after the main one commits.
fn transactions(steps: &[MigrationStep]) -> Result<(&[MigrationStep], &[MigrationStep])> {
    let split = steps
        .iter()
        .position(|s| s.transaction != 1)
        .unwrap_or(steps.len());
    let (first, second) = steps.split_at(split);
    let numbered = steps
        .iter()
        .enumerate()
        .all(|(i, s)| s.number as usize == i + 1);
    if first.is_empty()
        || !numbered
        || second
            .iter()
            .any(|s| s.transaction != 2 || s.kind != MigrationStepKind::ValidateCheck)
    {
        return Err(MigrationError::new(
            Failure::Limit,
            "The plan's transaction boundaries are not in the reviewed form.",
        ));
    }
    Ok((first, second))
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

/// What the operator approved besides the reviewed statements.
#[derive(Clone, Copy, Debug)]
pub struct Execution {
    /// `statement_timeout` for every reviewed statement in both transactions.
    /// Whole seconds from 1 to 3600. Catalog checks keep their 15 second bound
    /// and every lock wait keeps its 2 second bound.
    pub statement_timeout: Duration,
    /// Whether a live NOT VALID CHECK definition is a `ValidateCheck` step's
    /// reviewed definition. The host supplies the planner's grammar so the
    /// writer never interprets catalog expressions itself.
    pub same_check: fn(reviewed: &str, live: &str) -> bool,
}
impl Execution {
    fn bound(&self) -> Result<String> {
        let seconds = self.statement_timeout.as_secs();
        if self.statement_timeout.subsec_nanos() != 0 || !(1..=3600).contains(&seconds) {
            return Err(MigrationError::new(
                Failure::Limit,
                "Choose one of the offered statement time limits.",
            ));
        }
        Ok(format!("SET LOCAL statement_timeout TO '{seconds}s'"))
    }
    /// The whole transaction may take its base two minutes plus, for each step
    /// that reads table data, the time its longer statement bound allows.
    fn deadline(&self, steps: &[MigrationStep]) -> Instant {
        let reads = steps
            .iter()
            .filter(|s| s.risk.data != datastratum_core::MigrationDataAccess::None)
            .count() as u32;
        let extra = self
            .statement_timeout
            .saturating_sub(Duration::from_secs(15))
            * reads;
        Instant::now() + Duration::from_secs(120) + extra
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Step(u32),
    Committing,
    /// The main transaction committed. The validation transaction starts only
    /// after the caller records that durable outcome and returns true.
    Validating,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Rejected(MigrationError),
    RolledBack(MigrationError),
    Aborted(MigrationError),
    Committed,
    CommitUnknown(MigrationError),
    /// The main transaction committed and the validation transaction definitely
    /// did not: no COMMIT was sent for it, or PostgreSQL refused it.
    Partial(MigrationError),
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
    let (first, _) = transactions(steps)?;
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
        checks::lock(client, target, oid, first).await?;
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
    execution: &Execution,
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
    let mut dedicated = Dedicated {
        session,
        retain: false,
    };
    let client = match dedicated.client() {
        Ok(c) => c,
        Err(e) => return Outcome::Rejected(e),
    };
    let (first, second) = match transactions(steps) {
        Ok(split) => split,
        Err(e) => return Outcome::Rejected(e),
    };
    let bound = match execution.bound() {
        Ok(sql) => sql,
        Err(e) => return Outcome::Rejected(e),
    };
    let token = client.cancel_token();
    let transport = &dedicated.session.transport;
    let deadline = execution.deadline(first);
    let work_result = {
        let work = async {
            if stopped(&cancelled) {
                return Err(MigrationError::cancelled());
            }
            if &inspect(client, target, steps, Some(writer.schema_oid)).await? != writer {
                return Err(MigrationError::stale());
            }
            // The reviewed statements run under the approved bound. Lock waits
            // keep the 2 second lock_timeout from the catalog settings.
            client.batch_execute(&bound).await?;
            execute(client, first, &cancelled, &mut guard).await
        };
        cancellable(work, &cancelled, &token, transport, deadline).await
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
    match commit(&mut dedicated).await {
        Committed::Yes if second.is_empty() => return Outcome::Committed,
        Committed::Yes => (),
        Committed::No(e) => return Outcome::RolledBack(e),
        Committed::Unknown(e) => return Outcome::CommitUnknown(e),
    }
    // The main transaction is durable. Validation starts only after the host
    // records that outcome, and its own failure can never undo the first commit.
    let partial = |reason: &str| Outcome::Partial(MigrationError::new(Failure::Cancelled, reason));
    if stopped(&cancelled) || !guard(Phase::Validating).await {
        return partial("Validation did not start.");
    }
    let client = match dedicated.client() {
        Ok(c) => c,
        Err(e) => return Outcome::Partial(e),
    };
    let transport = &dedicated.session.transport;
    let deadline = execution.deadline(second);
    let work_result = {
        let work = async {
            client.batch_execute("BEGIN").await?;
            client.batch_execute(snapshot::SETTINGS).await?;
            checks::validation(
                client,
                target,
                writer.schema_oid,
                second,
                execution.same_check,
            )
            .await?;
            client.batch_execute(&bound).await?;
            execute(client, second, &cancelled, &mut guard).await
        };
        cancellable(work, &cancelled, &token, transport, deadline).await
    };
    if let Err(e) = work_result {
        // PostgreSQL never received COMMIT for this transaction. A lost ROLLBACK
        // reply cannot commit it, so the outcome is definite either way.
        let _ = timeout(Duration::from_secs(5), client.batch_execute("ROLLBACK")).await;
        return Outcome::Partial(e);
    }
    if stopped(&cancelled)
        || dedicated.session.transaction_status() != TransactionStatus::Active
        || !timeout_at(deadline, guard(Phase::Committing))
            .await
            .unwrap_or(false)
    {
        let _ = timeout(Duration::from_secs(5), client.batch_execute("ROLLBACK")).await;
        return partial("Validation was cancelled before commit.");
    }
    match commit(&mut dedicated).await {
        Committed::Yes => Outcome::Committed,
        Committed::No(e) => Outcome::Partial(e),
        Committed::Unknown(mut e) => {
            e.message = "The first transaction committed. PostgreSQL did not acknowledge the validation commit. Verify from a fresh connection.".into();
            Outcome::CommitUnknown(e)
        }
    }
}

/// Run one transaction's planner-generated statements in order.
async fn execute<F, Fut>(
    client: &Client,
    steps: &[MigrationStep],
    cancelled: &watch::Receiver<bool>,
    guard: &mut F,
) -> Result<()>
where
    F: FnMut(Phase) -> Fut,
    Fut: Future<Output = bool>,
{
    for step in steps {
        if stopped(cancelled) || !guard(Phase::Step(step.number)).await || stopped(cancelled) {
            return Err(MigrationError::cancelled());
        }
        // Extended protocol admits a single, planner-generated DDL statement.
        client.execute(&*step.sql, &[]).await?;
    }
    Ok(())
}

// A cancellation packet is scoped to this backend. It is always retired at
// return, including on a cancellation that crossed a statement response.
async fn cancellable(
    work: impl Future<Output = Result<()>>,
    cancelled: &watch::Receiver<bool>,
    token: &tokio_postgres::CancelToken,
    transport: &crate::Transport,
    deadline: Instant,
) -> Result<()> {
    let mut stop = cancelled.clone();
    tokio::pin!(work);
    tokio::select! {
        biased;
        _ = async { let _ = stop.wait_for(|value| *value).await; } => {
            let _ = timeout(Duration::from_secs(2), cancel_backend(token, transport)).await;
            // Dropping the pending command cannot erase server work. ROLLBACK
            // follows pending protocol messages and must be acknowledged.
            match timeout(Duration::from_secs(3), &mut work).await {
                Ok(Err(e)) if e.sqlstate.as_deref()==Some("57014") => Err(e),
                _ => Err(MigrationError::cancelled()),
            }
        },
        result = timeout_at(deadline, &mut work) => result.unwrap_or_else(|_|Err(MigrationError::timeout())),
    }
}

enum Committed {
    Yes,
    No(MigrationError),
    Unknown(MigrationError),
}

/// The host has durably recorded commit intent at this boundary. Never issue
/// another write (including rollback) after a possibly dispatched COMMIT.
async fn commit(dedicated: &mut Dedicated<'_>) -> Committed {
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
            Committed::Yes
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
            Committed::No(error)
        }
        _ => Committed::Unknown(MigrationError::new(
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
