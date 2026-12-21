use super::{LOCK_WAIT_SETTING, Plan, Prepared, Target, bounded, table_problem};
use crate::table::{
    ReadTransaction, TableError, catalog_rows,
    changes::{ActiveBatch, ApplyOutcome, MutationError},
    command,
};
use crate::{BackendCancel, PageLimits, Session, TransactionStatus};
use bytes::{BufMut, BytesMut};
use datastratum_core::Value;
use datastratum_import::{Problem, Result};
use futures_util::SinkExt;
use serde::{Deserialize, Serialize};
use std::{future::Future, time::Duration};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout, timeout_at};

/// One message from the reader of a reviewed source. The reader sends `End`
/// only after the bytes it read hash to the reviewed digest.
pub enum SourceRow {
    Row(Vec<Option<String>>),
    End,
    Failed(Problem),
}

/// How long a cancelled COPY may take to answer before the rollback is sent.
const CANCEL_ANSWER: Duration = Duration::from_secs(5);
/// How long a ROLLBACK may take to answer, as for other table changes.
const ROLLBACK_WAIT: Duration = Duration::from_secs(3);

/// Bytes of COPY data sent to PostgreSQL at a time.
const COPY_CHUNK: usize = 256 * 1024;

/// How long each statement the append sends before its COPY may go unanswered: the
/// search-path read that runs before the job's own timeouts are set, the settings, each
/// statement of the recheck, and the COPY's start. It bounds each statement, not their
/// total. On a server that answers, the job's 3-second lock timeout and 15-second
/// statement timeout end a statement first. A statement unanswered at this bound is
/// cancelled on the server and its session retired, so the append is recorded as aborted:
/// no COMMIT was sent, and the rollback is not claimed.
pub const PREPARE_WAIT: Duration = Duration::from_secs(30);
/// How long a Cancel before the COPY waits for the server cancel request to be sent, and
/// then for the stopped statement's own answer, before the ROLLBACK goes out.
const CANCEL_REQUEST: Duration = Duration::from_secs(1);
const UNANSWERED: &str =
    "PostgreSQL did not answer while the append was being prepared (30 seconds).";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Original {
    pub pid: i32,
    pub backend_start: String,
}
impl Original {
    /// Identify the job's session before its transaction. Its statement is bounded by
    /// [`PREPARE_WAIT`]; unanswered, the session is retired and nothing was sent.
    pub async fn capture(s: &mut Session) -> Result<Self> {
        let q = "SELECT pg_catalog.pg_backend_pid(), EXTRACT(epoch FROM backend_start)::pg_catalog.numeric(30,6)::pg_catalog.text FROM pg_catalog.pg_stat_activity WHERE pid OPERATOR(pg_catalog.=) pg_catalog.pg_backend_pid()";
        let previous = s.bound_statements(PREPARE_WAIT);
        let rows = catalog_rows(s, q, &[], 1).await;
        s.bound_statements(previous);
        let rows = rows.map_err(|e| {
            if unanswered(&e) {
                Problem::new(
                    "PostgreSQL did not identify the import session within 30 seconds. No rows were sent.",
                )
            } else {
                table_problem(e)
            }
        })?;
        let Some([Value::Int64(pid), Value::Text(start)]) = rows.first().map(Vec::as_slice) else {
            return Err(Problem::new(
                "The PostgreSQL session identity could not be established.",
            ));
        };
        Ok(Self {
            pid: pid
                .parse()
                .map_err(|_| Problem::new("The PostgreSQL session identifier was invalid."))?,
            backend_start: start.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Inserting { done: usize },
    Committing,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Rejected(Problem),
    RolledBack(Problem),
    Aborted(Problem),
    Committed,
    CommitUnknown(Problem),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowState {
    Matched,
    Absent,
    Different,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub key: String,
    pub state: RowState,
}
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Verification {
    pub matched: usize,
    pub absent: usize,
    pub different: usize,
    pub original_active: bool,
    pub observations: Vec<Observation>,
}

fn rejected() -> Problem {
    Problem::new("The append was cancelled or its authorization changed.")
}
/// Whether a statement went unanswered at its bound: the session's operation cancelled it,
/// before or after it was dispatched, and retired the session.
fn unanswered(e: &TableError) -> bool {
    matches!(
        e,
        TableError::Native(crate::Error::Deadline | crate::Error::CancelledBeforeDispatch)
    )
}
fn prepare_problem(e: TableError) -> Problem {
    if unanswered(&e) {
        Problem::new(UNANSWERED)
    } else {
        table_problem(e)
    }
}
fn backend(error: crate::Error) -> Problem {
    let mut p = Problem::new("PostgreSQL did not complete the append.");
    if let crate::Error::Database { sqlstate, .. } = error {
        if sqlstate == "23505" {
            // Any unique constraint or index, not only the primary key.
            p.message =
                "A value that must be unique is already in the table or earlier in the file."
                    .into();
        }
        p.sqlstate = Some(sqlstate);
    }
    p
}
fn receipt(e: MutationError) -> Problem {
    let mut p = Problem::new("PostgreSQL did not acknowledge the reviewed commit.");
    p.sqlstate = e.sqlstate;
    p
}

/// Append rows held in memory. See [`append_rows`].
pub async fn append<F, Fut>(
    session: &mut Session,
    target: &Target,
    prepared: &Prepared,
    guard: F,
) -> Outcome
where
    F: FnMut(Phase) -> Fut,
    Fut: Future<Output = bool>,
{
    let rows = feed(prepared);
    append_rows(session, target, &prepared.plan, rows, guard).await
}

fn feed(prepared: &Prepared) -> mpsc::Receiver<SourceRow> {
    let (send, receive) = mpsc::channel(64);
    let rows = prepared.rows.clone();
    tokio::spawn(async move {
        for row in rows.iter() {
            if send.send(SourceRow::Row(row.clone())).await.is_err() {
                return;
            }
        }
        let _ = send.send(SourceRow::End).await;
    });
    receive
}

/// Append every row the reader sends in one transaction with COPY. The
/// transaction commits only after the reader has confirmed the source and
/// PostgreSQL has stored every row; on any failure or a refused guard it rolls
/// back and the target is unchanged.
pub async fn append_rows<F, Fut>(
    session: &mut Session,
    target: &Target,
    plan: &Plan,
    rows: mpsc::Receiver<SourceRow>,
    mut guard: F,
) -> Outcome
where
    F: FnMut(Phase) -> Fut,
    Fut: Future<Output = bool>,
{
    if plan.fingerprint != target.fingerprint
        || session.transaction_status() != TransactionStatus::Idle
    {
        return Outcome::Rejected(Problem::new(
            "The reviewed import no longer matches this idle target.",
        ));
    }
    if !guard(Phase::Inserting { done: 0 }).await {
        return Outcome::Rejected(rejected());
    }
    let batch = ActiveBatch {
        session,
        settled: false,
    };
    // Cancel is watched while BEGIN waits. Only BEGIN was sent then, so no row was; the
    // unsettled batch retires the session.
    let begun = guarded(
        timeout(
            Duration::from_secs(30),
            command(batch.session, "BEGIN ISOLATION LEVEL READ COMMITTED"),
        ),
        &mut guard,
        0,
    )
    .await;
    match begun {
        None => return Outcome::Rejected(rejected()),
        Some(Ok(Ok(()))) if batch.session.transaction_status() == TransactionStatus::Active => {}
        Some(_) => {
            return Outcome::Aborted(Problem::new(
                "PostgreSQL did not acknowledge the start of the append.",
            ));
        }
    }
    let problem = match load(batch.session, target, plan, rows, &mut guard).await {
        Ok(()) => {
            // Nothing can send COMMIT before this caller-owned durable phase transition.
            let deadline = Instant::now() + Duration::from_secs(300);
            if matches!(
                timeout_at(deadline, guard(Phase::Committing)).await,
                Ok(true)
            ) {
                return match batch.commit(vec![], deadline).await {
                    ApplyOutcome::Committed { .. } => Outcome::Committed,
                    ApplyOutcome::RolledBack(e) => Outcome::RolledBack(receipt(e)),
                    ApplyOutcome::CommitUnknown(e) => Outcome::CommitUnknown(receipt(e)),
                    ApplyOutcome::Aborted(e) | ApplyOutcome::Rejected(e) => {
                        Outcome::Aborted(receipt(e))
                    }
                };
            }
            rejected()
        }
        Err(e) => e,
    };
    if roll_back(batch).await {
        Outcome::RolledBack(problem)
    } else {
        Outcome::Aborted(problem)
    }
}

/// Roll back a load that did not commit. Our server cancel of a statement travels
/// on a connection of its own, and on a direct connection the client does not
/// wait for the server to act on it, so it can land on this ROLLBACK instead of
/// the COPY. The ROLLBACK then fails with 57014 and the transaction stays open,
/// so it is sent once more. Any cancel ends with that ROLLBACK, so the retry is
/// not limited to our own. A session whose ROLLBACK is not acknowledged is
/// retired.
async fn roll_back(mut batch: ActiveBatch<'_>) -> bool {
    for last in [false, true] {
        let answer = timeout(ROLLBACK_WAIT, async {
            batch
                .session
                .operation()?
                .run("ROLLBACK", &[], PageLimits::default(), |_| {
                    std::future::ready(Ok(()))
                })
                .await
        })
        .await;
        match answer {
            Ok(Ok(c))
                if c.command_tag.as_deref() == Some("ROLLBACK")
                    && c.transaction == TransactionStatus::Idle =>
            {
                batch.settled = true;
                return true;
            }
            Ok(Err(crate::Error::Database { sqlstate, .. }))
                if !last
                    && sqlstate == "57014"
                    && matches!(
                        batch.session.transaction_status(),
                        TransactionStatus::Active | TransactionStatus::Failed
                    ) => {}
            _ => return false,
        }
    }
    false
}

/// Settings of the job transaction while it reads the catalog.
async fn private_settings(s: &mut Session) -> Result<()> {
    command(s, "SET LOCAL search_path TO pg_catalog,pg_temp")
        .await
        .map_err(prepare_problem)?;
    command(s, "SET LOCAL lock_timeout TO '3s'")
        .await
        .map_err(prepare_problem)?;
    command(s, "SET LOCAL statement_timeout TO '15s'")
        .await
        .map_err(prepare_problem)
}

/// Wait for a step of the append before or after its COPY while watching Cancel, with
/// `done` rows sent so far. On Cancel the server is asked to cancel what the step is
/// running, and the step's own answer is awaited, each for at most [`CANCEL_REQUEST`], so
/// the cancel is spent on that statement and not on the ROLLBACK that follows. A cancel
/// that lands on the ROLLBACK anyway is answered there with 57014, and [`roll_back`] sends
/// ROLLBACK once more. A step not answered by then is dropped. Whatever the step did, this
/// returns an error, so the append never reaches its COMMIT. After a Cancel the session is
/// sent only what the step sends while it is awaited (on a server that answers, its next
/// statements within the transaction) and then a ROLLBACK, by [`roll_back`] or by the
/// settle of an operation dropped while it waited; never a COMMIT.
async fn stoppable<T, F, Fut>(
    work: impl Future<Output = Result<T>>,
    guard: &mut F,
    cancel: Option<&BackendCancel>,
    done: usize,
) -> Result<T>
where
    F: FnMut(Phase) -> Fut,
    Fut: Future<Output = bool>,
{
    tokio::pin!(work);
    match guarded(&mut work, guard, done).await {
        Some(result) => result,
        None => {
            if let Some(cancel) = cancel {
                let _ = timeout(CANCEL_REQUEST, cancel.request()).await;
            }
            let _ = timeout(CANCEL_REQUEST, &mut work).await;
            Err(rejected())
        }
    }
}

/// The statements of the append before its COPY: the job's settings and the recheck of
/// the reviewed target under its insert lock. Returns the COPY's column list.
async fn before_copy(s: &mut Session, target: &Target, plan: &Plan) -> Result<String> {
    let paths = catalog_rows(
        s,
        "SELECT pg_catalog.current_setting('search_path')",
        &[],
        1,
    )
    .await
    .map_err(prepare_problem)?;
    let Some([Value::Text(path)]) = paths.first().map(Vec::as_slice) else {
        return Err(Problem::new(
            "The job session settings could not be confirmed.",
        ));
    };
    private_settings(s).await?;
    target.recheck(s, true).await.map_err(prepare_problem)?;
    let names = plan
        .attnums
        .iter()
        .map(|n| {
            target
                .table
                .column(*n)
                .expect("reviewed column")
                .quoted_name()
        })
        .collect::<Vec<_>>()
        .join(", ");
    // Defaults and constraint functions run under the connection's ordinary
    // search path. COPY parses each value with its column type's input
    // function, as the reviewed `$n::text::type` cast did, and fires no rules.
    catalog_rows(
        s,
        "SELECT pg_catalog.set_config('search_path',$1,true)",
        &[&super::BoundText(path)],
        1,
    )
    .await
    .map_err(prepare_problem)?;
    command(s, "SET LOCAL statement_timeout TO 0")
        .await
        .map_err(prepare_problem)?;
    Ok(names)
}

fn escape_copy(out: &mut BytesMut, value: &str) {
    for b in value.bytes() {
        match b {
            b'\\' => out.put_slice(b"\\\\"),
            b'\n' => out.put_slice(b"\\n"),
            b'\r' => out.put_slice(b"\\r"),
            b'\t' => out.put_slice(b"\\t"),
            _ => out.put_u8(b),
        }
    }
}

/// The data row PostgreSQL names in a COPY error context, which begins
/// `COPY <relation>, line <n>`. The prefix is matched with the target's own
/// name, so a name or a value that contains ", line " cannot move it. Each COPY
/// line carries one reviewed row, so `n` is the row number of the source, not a
/// line of the file: a CSV record can span several lines. Nothing after the
/// number, which can quote row contents, is read.
fn copy_row(context: &str, relation: &str) -> Option<usize> {
    let rest = context
        .strip_prefix("COPY ")?
        .strip_prefix(relation)?
        .strip_prefix(", line ")?;
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    rest[..digits].parse().ok().filter(|n| *n > 0)
}

/// The failure of a COPY, with the source row PostgreSQL names in its context.
fn copy_failure(s: &Session, relation: &str, error: tokio_postgres::Error) -> Problem {
    let row = error
        .as_db_error()
        .and_then(|db| db.where_())
        .and_then(|context| copy_row(context, relation));
    let problem = backend(s.error(error, true));
    match row {
        Some(n) => problem.at(n, None),
        None => problem,
    }
}

/// How often a wait inside the load asks the guard whether to go on.
const GUARD_TICK: Duration = Duration::from_millis(120);

/// Wait for `work`, asking the guard every [`GUARD_TICK`] whether to go on.
/// `None` means the guard refused: the person cancelled or authorization changed.
async fn guarded<T, F, Fut>(work: impl Future<Output = T>, guard: &mut F, done: usize) -> Option<T>
where
    F: FnMut(Phase) -> Fut,
    Fut: Future<Output = bool>,
{
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            value = &mut work => return Some(value),
            _ = tokio::time::sleep(GUARD_TICK) => {
                if !guard(Phase::Inserting { done }).await {
                    return None;
                }
            }
        }
    }
}

/// Ask PostgreSQL to cancel the COPY it is working on, so that it stops before
/// the ROLLBACK queued behind it. On a direct connection the request returns
/// once it is written, not once the server has acted on it (only the SSH route
/// reads its answer), so the cancel can still land on the ROLLBACK that follows;
/// [`roll_back`] sends that ROLLBACK again. It never reaches a later statement:
/// none is sent after a stopped load.
async fn cancel_copy(cancel: Option<&BackendCancel>) {
    if let Some(cancel) = cancel {
        let _ = cancel.request().await;
    }
}

/// The load stops before the end of data because Cancel was seen. Once any
/// data was sent, PostgreSQL may still be storing it, for example through slow
/// row triggers, and CopyFail and ROLLBACK would wait behind it, so the COPY is
/// cancelled on the server first. Before that, dropping the sink ends the COPY.
async fn stop_copy(sent: bool, cancel: Option<&BackendCancel>) -> Problem {
    if sent {
        cancel_copy(cancel).await;
    }
    rejected()
}

async fn load<F, Fut>(
    s: &mut Session,
    target: &Target,
    plan: &Plan,
    mut rows: mpsc::Receiver<SourceRow>,
    guard: &mut F,
) -> Result<()>
where
    F: FnMut(Phase) -> Fut,
    Fut: Future<Output = bool>,
{
    let cancel = s.backend_cancel();
    // Each statement before the COPY is bounded by PREPARE_WAIT, and Cancel is watched
    // throughout.
    let previous = s.bound_statements(PREPARE_WAIT);
    let before = stoppable(before_copy(s, target, plan), guard, cancel.as_ref(), 0).await;
    s.bound_statements(previous);
    let names = before?;
    let relation = target.table.name.as_str();
    let statement = format!(
        "COPY {} ({names}) FROM STDIN",
        target.table.qualified_name()
    );
    // The COPY's start is sent outside the session's operations, so it has its own bound.
    let started = {
        let client = s
            .client
            .as_ref()
            .ok_or(crate::Error::SessionClosed)
            .map_err(backend)?;
        let start = client.copy_in::<_, bytes::Bytes>(&statement);
        tokio::pin!(start);
        match guarded(timeout(PREPARE_WAIT, &mut start), guard, 0).await {
            Some(Ok(answer)) => Ok(answer),
            Some(Err(_)) => Err(None),
            None => {
                if let Some(cancel) = &cancel {
                    let _ = timeout(CANCEL_REQUEST, cancel.request()).await;
                }
                // A COPY that starts now is dropped with its sink, which ends it.
                let _ = timeout(CANCEL_REQUEST, &mut start).await;
                Err(Some(rejected()))
            }
        }
    };
    let sink = match started {
        Ok(answer) => answer.map_err(|e| copy_failure(s, relation, e))?,
        Err(Some(cancelled)) => return Err(cancelled),
        Err(None) => {
            // Unanswered: retire the session with a cancel request, as an operation does
            // at its bound.
            s.settle(true);
            return Err(Problem::new(UNANSWERED));
        }
    };
    futures_util::pin_mut!(sink);
    let mut chunk = BytesMut::with_capacity(COPY_CHUNK + 64 * 1024);
    let mut count = 0usize;
    let mut sent = false;
    let width = plan.attnums.len();
    loop {
        // A source read can stall, for example on a network share, so the wait
        // for the next row still observes Cancel.
        let row = match guarded(rows.recv(), guard, count).await {
            None => return Err(stop_copy(sent, cancel.as_ref()).await),
            Some(Some(SourceRow::Row(row))) => row,
            Some(Some(SourceRow::End)) => break,
            Some(Some(SourceRow::Failed(problem))) => return Err(problem),
            Some(None) => return Err(Problem::new("The import source reader stopped.")),
        };
        if !guard(Phase::Inserting { done: count }).await {
            return Err(stop_copy(sent, cancel.as_ref()).await);
        }
        if row.len() != width {
            return Err(Problem::new(
                "The source no longer matches the reviewed field mapping.",
            ));
        }
        for (i, value) in row.iter().enumerate() {
            if i > 0 {
                chunk.put_u8(b'\t');
            }
            match value {
                Some(v) => escape_copy(&mut chunk, v),
                None => chunk.put_slice(b"\\N"),
            }
        }
        chunk.put_u8(b'\n');
        count += 1;
        if chunk.len() >= COPY_CHUNK {
            let data = chunk.split().freeze();
            // A send waits while PostgreSQL is still storing earlier rows.
            match guarded(sink.send(data), guard, count).await {
                Some(done) => done.map_err(|e| copy_failure(s, relation, e))?,
                None => return Err(stop_copy(true, cancel.as_ref()).await),
            }
            sent = true;
        }
    }
    if count == 0 {
        return Err(Problem::new(
            "The selected file contains no rows to append.",
        ));
    }
    if !chunk.is_empty() {
        match guarded(sink.send(chunk.split().freeze()), guard, count).await {
            Some(done) => done.map_err(|e| copy_failure(s, relation, e))?,
            None => return Err(stop_copy(true, cancel.as_ref()).await),
        }
    }
    let finish = sink.as_mut().finish();
    tokio::pin!(finish);
    // After the end of data PostgreSQL still checks the last rows and runs the
    // statement's end work, such as foreign-key checks, which can take long.
    // Cancel stays available until it answers. A Cancel then asks the server to
    // stop that work and waits briefly for its answer, so the ROLLBACK that
    // follows is not queued behind it.
    let copied = match guarded(&mut finish, guard, count).await {
        Some(result) => result.map_err(|e| copy_failure(s, relation, e))?,
        None => {
            cancel_copy(cancel.as_ref()).await;
            let _ = tokio::time::timeout(CANCEL_ANSWER, &mut finish).await;
            return Err(rejected());
        }
    };
    if copied != count as u64 {
        return Err(Problem::new(
            "The target did not accept exactly the reviewed rows.",
        ));
    }
    // The settings and the recheck before COMMIT watch Cancel too, as those before the
    // COPY do. Each statement keeps the session's own bound.
    stoppable(after_copy(s, target), guard, cancel.as_ref(), count).await
}

/// The statements of the append after its COPY and before COMMIT: the job's settings and
/// the recheck of the target.
async fn after_copy(s: &mut Session, target: &Target) -> Result<()> {
    command(s, "SET LOCAL search_path TO pg_catalog, pg_temp")
        .await
        .map_err(table_problem)?;
    command(s, "SET LOCAL statement_timeout TO '15s'")
        .await
        .map_err(table_problem)?;
    target.recheck(s, true).await.map_err(table_problem)
}

/// Compare rows held in memory. See [`verify_rows`].
pub async fn verify(
    fresh: &mut Session,
    target: &Target,
    data: &Prepared,
    original: &Original,
) -> Result<Verification> {
    let rows = feed(data);
    verify_rows(fresh, target, &data.plan, original, rows).await
}

/// After a lost commit acknowledgement, prove the original writer ended, then
/// stage the reader's rows again and compare every key and mapped value with
/// the table in one snapshot.
pub async fn verify_rows(
    fresh: &mut Session,
    target: &Target,
    data: &Plan,
    original: &Original,
    rows: mpsc::Receiver<SourceRow>,
) -> Result<Verification> {
    if target.fingerprint != data.fingerprint {
        return Err(Problem::new(
            "The saved target and reviewed input no longer match.",
        ));
    }
    // PostgreSQL chooses a repeatable-read snapshot on the first query. Prove
    // the writer ended before opening the snapshot that will compare its rows.
    {
        let cancel = fresh.backend_cancel();
        let mut probe = ReadTransaction::begin_for_import(fresh)
            .await
            .map_err(table_problem)?;
        let active = async {
            command(
                probe.session,
                "SET LOCAL search_path TO pg_catalog, pg_temp",
            )
            .await?;
            command(probe.session, LOCK_WAIT_SETTING).await?;
            target.recheck(probe.session, false).await?;
            let sql = "SELECT EXISTS (SELECT FROM pg_catalog.pg_stat_activity WHERE pid=$1 AND
                (backend_start IS NULL OR EXTRACT(epoch FROM backend_start)::pg_catalog.numeric(30,6)::pg_catalog.text=$2))";
            let live = catalog_rows(
                probe.session,
                sql,
                &[&original.pid, &super::BoundText(&original.backend_start)],
                1,
            )
            .await?;
            match live.first().map(Vec::as_slice) {
                Some([Value::Bool(active)]) => Ok(*active),
                _ => Err(TableError::Catalog),
            }
        };
        let status = bounded(cancel, active).await;
        if probe.finish(status).await.map_err(table_problem)? {
            return Ok(Verification {
                original_active: true,
                ..Default::default()
            });
        }
    }
    let mut read = ReadTransaction::snapshot(fresh)
        .await
        .map_err(table_problem)?;
    let verified = compare(read.session, target, data, rows).await;
    let observations = match verified {
        Ok(v) => read.finish(Ok(v)).await.map_err(table_problem)?,
        Err(p) => {
            let _ = read.finish(Ok(())).await;
            return Err(p);
        }
    };
    drop(read);
    // Recheck current catalog identity outside the earlier MVCC snapshot. This
    // detects replacement while a read was waiting for its relation lock.
    let checked = Target::inspect(fresh, &target.table)
        .await
        .map_err(table_problem)?;
    if checked.fingerprint != target.fingerprint {
        return Err(table_problem(TableError::Changed));
    }
    Ok(observations)
}
/// Rows and input bytes compared per query. The bytes bound the JSON input
/// even when most fields contain escapes.
const COMPARE_ROWS: usize = 2_000;
const COMPARE_BYTES: usize = 1024 * 1024;

async fn compare(
    s: &mut Session,
    target: &Target,
    plan: &Plan,
    mut rows: mpsc::Receiver<SourceRow>,
) -> Result<Verification> {
    command(s, "SET LOCAL search_path TO pg_catalog,pg_temp")
        .await
        .map_err(table_problem)?;
    target.recheck(s, false).await.map_err(table_problem)?;
    let cols = plan
        .attnums
        .iter()
        .map(|a| target.table.column(*a).expect("reviewed column"))
        .collect::<Vec<_>>();
    let on = plan
        .keys
        .iter()
        .map(|&i| {
            format!(
                "r.{} = (v.cells->>{i})::pg_catalog.{}",
                cols[i].quoted_name(),
                cols[i].type_name
            )
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    let same = cols.iter().enumerate().map(|(i, col)| {
        let name = col.quoted_name();
        format!(r#"r.{name}::pg_catalog.text COLLATE pg_catalog."C" IS NOT DISTINCT FROM (v.cells->>{i}) COLLATE pg_catalog."C""#)
    }).collect::<Vec<_>>().join(" AND ");
    let q = format!(
        "SELECT r.tableoid, CASE WHEN false THEN r.* END, CASE WHEN r.tableoid IS NULL THEN 'absent' WHEN {same} THEN 'matched' ELSE 'different' END::pg_catalog.text FROM pg_catalog.jsonb_array_elements($1::pg_catalog.text::pg_catalog.jsonb) WITH ORDINALITY v(cells,n) LEFT JOIN ONLY {} r ON {on} ORDER BY v.n",
        target.table.qualified_name()
    );
    let target_oid = target.table.oid.to_string();
    let mut outcome = Verification::default();
    let mut ended = false;
    while !ended {
        let mut batch: Vec<Vec<Option<String>>> = Vec::new();
        let mut bytes = 0;
        while batch.len() < COMPARE_ROWS && bytes < COMPARE_BYTES {
            match rows.recv().await {
                Some(SourceRow::Row(row)) => {
                    if row.len() != cols.len() {
                        return Err(Problem::new(
                            "The source no longer matches the reviewed field mapping.",
                        ));
                    }
                    bytes += row
                        .iter()
                        .map(|s| s.as_ref().map_or(4, |v| v.len() * 6 + 3))
                        .sum::<usize>();
                    batch.push(row);
                }
                Some(SourceRow::End) => {
                    ended = true;
                    break;
                }
                Some(SourceRow::Failed(problem)) => return Err(problem),
                None => return Err(Problem::new("The import source reader stopped.")),
            }
        }
        if batch.is_empty() {
            continue;
        }
        let input =
            serde_json::to_string(&batch).map_err(|_| table_problem(TableError::InvalidInput))?;
        let op = s.operation().map_err(backend)?.expect_relation(
            target.table.oid,
            1,
            target.table.row_type_oid,
        );
        let found = crate::table::bounded_rows(op, &q, &[&super::BoundText(&input)], batch.len())
            .await
            .map_err(table_problem)?;
        if found.len() != batch.len() {
            return Err(table_problem(TableError::Catalog));
        }
        for (row, values) in found.into_iter().zip(&batch) {
            let state = match row.as_slice() {
                [Value::Null, Value::Null, Value::Text(v)] if v == "absent" => {
                    outcome.absent += 1;
                    RowState::Absent
                }
                [Value::UInt64(oid), Value::Null, Value::Text(v)]
                    if oid == &target_oid && v == "matched" =>
                {
                    outcome.matched += 1;
                    RowState::Matched
                }
                [Value::UInt64(oid), Value::Null, Value::Text(v)]
                    if oid == &target_oid && v == "different" =>
                {
                    outcome.different += 1;
                    RowState::Different
                }
                _ => return Err(table_problem(TableError::Catalog)),
            };
            if outcome.observations.len() < 20 {
                outcome.observations.push(Observation {
                    key: plan.key_label(values),
                    state,
                });
            }
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::copy_row;

    #[test]
    fn the_row_number_comes_only_from_the_copy_prefix() {
        assert_eq!(copy_row("COPY t, line 7, column id: \"x\"", "t"), Some(7));
        assert_eq!(copy_row("COPY t, line 12", "t"), Some(12));
        // A table name that contains ", line ".
        assert_eq!(
            copy_row("COPY a, line 3, line 9, column n: \"1\"", "a, line 3"),
            Some(9)
        );
        // A value that contains ", line " is never read.
        assert_eq!(
            copy_row("COPY t, line 4, column n: \", line 8\"", "t"),
            Some(4)
        );
        assert_eq!(copy_row("COPY other, line 4", "t"), None);
        assert_eq!(copy_row("COPY t, line ", "t"), None);
        assert_eq!(copy_row("SQL statement \"…\"", "t"), None);
    }
}
