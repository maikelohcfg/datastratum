use super::*;
use migration::{Outcome, Phase as DriverPhase};

/// Everything the renderer submits with Apply. Each part must match the
/// prepared review or the run is refused before it is claimed.
pub(super) struct Approval {
    pub(super) id: String,
    pub(super) plan: String,
    pub(super) sql: String,
    /// Exactly the plan's destructive step numbers, confirmed by the operator.
    pub(super) destructive: Vec<u32>,
    /// The statement bound shown and chosen in the approval dialog.
    pub(super) statement_bound: Bound,
}

pub(super) async fn start(
    jobs: &crate::background_jobs::Jobs,
    snaps: &Snapshots,
    profiles: &Profiles,
    key: Pair,
    approval: Approval,
    owner: &str,
) -> Result<Status> {
    let Approval {
        id: approval,
        plan: hash,
        sql: sql_hash,
        destructive,
        statement_bound,
    } = approval;
    if let Some(status) = journal::recover(snaps, key.clone()).await? {
        return if status.plan_fingerprint == hash && status.sql_hash == sql_hash {
            Ok(status)
        } else {
            Err(stale())
        };
    }
    let item = snaps.apply.get(&key).await?;
    let mut prep = item.lock().await;
    if prep.status.phase != Phase::Ready
        || prep.status.approval_id.as_deref() != Some(&approval)
        || prep.status.plan_fingerprint != hash
        || prep.status.sql_hash != sql_hash
    {
        return Err(stale());
    }
    // Removing a target object needs its own decision: the renderer must name
    // exactly the destructive steps of this reviewed plan.
    if destructive != prep.status.destructive_steps {
        return Err(error(
            Kind::Invalid,
            "Confirm each step that removes a target object before applying this plan.",
        ));
    }
    let permit = jobs.admit().map_err(|s| error(Kind::Limit, s))?;
    // The receipt binds the chosen bound, so the writer and any later
    // recovery use exactly what the operator approved.
    let mut plan = prep.plan.clone();
    Arc::make_mut(&mut plan).statement_bound = statement_bound;
    if let Err(e) = plan.policy(profiles, true).await {
        issue(&mut prep.status, e);
        prep.live = None;
        prep.writer = None;
        return Ok(prep.status.clone());
    }
    if let Err(e) = current(snaps, &plan).await {
        issue(&mut prep.status, e);
        prep.live = None;
        prep.writer = None;
        prep.status.fresh_target = drift_capture(snaps, profiles, &plan).await;
        return Ok(prep.status.clone());
    }
    let writer = prep.writer.as_ref().ok_or_else(stale)?.clone();
    let id = Uuid::new_v4();
    let lock = journal::WorkerLock::create(&snaps.apply.directory, "migration", id)?;
    // Listed before the journal says Running and before its first statement, until the
    // worker ends: quitting asks about it.
    let listed = snaps.migrations.list(id, owner);
    let mut initial = prep.status.clone();
    initial.approval_id = None;
    initial.run_id = Some(id.to_string());
    initial.statement_bound = statement_bound;
    initial.phase = Phase::Running;
    initial.message = "The approved transaction is starting on its bound writer.".into();
    let (status, claimed) = journal::claim(snaps, plan.clone(), writer.clone(), initial).await?;
    prep.status = status.clone();
    prep.writer = None;
    let live = prep.live.take().ok_or_else(stale)?;
    drop(prep);
    snaps.apply.prepared.lock().await.remove(&key);
    if !claimed {
        return Ok(status);
    }
    let (cancel, receiver) = watch::channel(false);
    snaps
        .apply
        .cancels
        .lock()
        .await
        .insert(id.to_string(), cancel.clone());
    let snaps = snaps.clone();
    let profiles = profiles.clone();
    tauri::async_runtime::spawn(async move {
        let _permit = permit;
        let _listed = listed;
        // A Cancel from a second desktop is journaled there. Wake the original
        // writer even when it is currently waiting on a PostgreSQL table lock.
        let monitor = tokio::spawn(watch_cancel(snaps.clone(), key.clone(), id, cancel));
        execute(
            &snaps,
            &profiles,
            &key,
            id,
            AdmittedWriter {
                live,
                plan,
                writer,
                cancel: receiver,
            },
        )
        .await;
        monitor.abort();
        snaps.apply.cancels.lock().await.remove(&id.to_string());
        drop(lock);
    });
    Ok(status)
}

async fn watch_cancel(snaps: Snapshots, key: Pair, id: Uuid, sender: watch::Sender<bool>) {
    let id = id.to_string();
    loop {
        tokio::time::sleep(Duration::from_millis(350)).await;
        let k = key.clone();
        let state = match snaps.local() {
            Ok(store) => store.call(move |db| journal::status(db, &k)).await,
            _ => return,
        };
        if let Ok(Some(s)) = state {
            if s.run_id.as_ref() != Some(&id)
                || !matches!(s.phase, Phase::Running | Phase::Cancelling)
            {
                return;
            }
            if s.phase == Phase::Cancelling {
                sender.send_replace(true);
                return;
            }
        }
    }
}

pub(super) async fn cancel(snaps: &Snapshots, key: Pair, run: String) -> Result<Status> {
    uuid(&run)?;
    let s = journal::update(snaps, key, run.clone(), |_, s| {
        if s.phase == Phase::Running {
            s.phase = Phase::Cancelling;
            s.message = "Cancellation requested. Waiting for the writer’s outcome.".into();
        }
        Ok(())
    })
    .await?;
    if s.phase == Phase::Cancelling
        && let Some(c) = snaps.apply.cancels.lock().await.get(&run)
    {
        c.send_replace(true);
    }
    Ok(s)
}

struct AdmittedWriter {
    live: LiveDatabase,
    plan: Arc<Reviewed>,
    writer: Writer,
    cancel: watch::Receiver<bool>,
}

async fn execute(
    snaps: &Snapshots,
    profiles: &Profiles,
    key: &Pair,
    id: Uuid,
    admitted: AdmittedWriter,
) {
    let AdmittedWriter {
        mut live,
        plan,
        writer,
        cancel,
    } = admitted;
    let run = id.to_string();
    let guard_cause = std::sync::Mutex::new(None::<Error>);
    let execution = migration::Execution {
        statement_timeout: Duration::from_secs(plan.statement_bound.seconds()),
        same_check: datastratum_application::comparison::migration::pending_validation_matches,
    };
    let outcome = migration::apply(
        &mut live.session,
        &plan.native,
        &plan.steps,
        &writer,
        &execution,
        cancel,
        |phase| {
            let key = key.clone();
            let run = run.clone();
            let p = plan.clone();
            let cause = &guard_cause;
            async move {
                let decision = authorize_step(snaps, profiles, &key, &run, p, phase).await;
                match decision {
                    Ok(admitted) => admitted,
                    Err(e) => {
                        *cause.lock().expect("native guard cause lock") = Some(e);
                        false
                    }
                }
            }
        },
    )
    .await;
    let _ = live.session.close().await;
    let declined = guard_cause.into_inner().expect("native guard cause lock");
    let stale = matches!(&outcome, Outcome::Rejected(e) | Outcome::RolledBack(e) if e.kind == Failure::Stale)
        || declined.as_ref().is_some_and(|e| e.kind == Kind::Stale);
    let fresh = if stale {
        drift_capture(snaps, profiles, &plan).await
    } else {
        None
    };
    let _ = journal::update(snaps, key.clone(), run, move |_, s| {
        s.approval_id = None;
        s.fresh_target = fresh;
        record(s, outcome, declined);
        Ok(())
    })
    .await;
}

/// The first transaction is durable and validation definitely did not commit.
fn mark_partial(s: &mut Status, e: MigrationError) {
    s.phase = Phase::Partial;
    s.message = format!(
        "The first transaction committed and its steps are in place. Validation did not commit. {} {PARTIAL_RECOVERY}",
        e.message
    );
    s.sqlstate = e.sqlstate;
}
pub(super) const PARTIAL_RECOVERY: &str = "The added CHECK constraints remain NOT VALID and still check new and updated rows. Correct the existing rows, capture the target again and review the new comparison, which then proposes only the validation.";

fn mark_rollback(s: &mut Status, cause: Error) {
    s.phase = match cause.kind {
        Kind::Stale => Phase::Stale,
        Kind::Denied => Phase::Denied,
        _ => Phase::RolledBack,
    };
    s.message = format!("{} PostgreSQL acknowledged ROLLBACK.", cause.message);
    s.sqlstate = cause.sqlstate;
}

async fn authorize_step(
    snaps: &Snapshots,
    profiles: &Profiles,
    key: &Pair,
    run: &str,
    p: Arc<Reviewed>,
    phase: DriverPhase,
) -> Result<bool> {
    p.policy(profiles, true).await?;
    let status = journal::update(snaps, key.clone(), run.to_owned(), move |db, s| {
        if s.phase == Phase::Cancelling {
            return Ok(());
        }
        let validating = s.phase == Phase::Validating;
        let admitted = match phase {
            DriverPhase::Validating => s.phase == Phase::Committing,
            _ => s.phase == Phase::Running || validating,
        };
        if !admitted {
            return Err(error(
                Kind::Interrupted,
                "The run is no longer admitted to execute.",
            ));
        }
        // The reviewed target capture binds the first transaction. Validation
        // runs after it committed, so a newer capture is expected there.
        if !validating && matches!(phase, DriverPhase::Committing | DriverPhase::Step(1)) {
            comparison::migration::still_current(db, &p.target)?;
        }
        progress(s, &p.steps, phase);
        Ok(())
    })
    .await?;
    Ok(status.phase != Phase::Cancelling)
}

/// Statements count as executed when they ran and as completed only once
/// PostgreSQL acknowledged their transaction's COMMIT.
pub(super) fn progress(s: &mut Status, steps: &[MigrationStep], phase: DriverPhase) {
    let validating = s.phase == Phase::Validating;
    let current = if validating { 2 } else { 1 };
    let open = |s: &mut Status, to: Tx| {
        if let Some(t) = s.transactions.get_mut(current as usize - 1) {
            *t = to;
        }
    };
    match phase {
        DriverPhase::Step(n) => {
            s.executed_steps = n.saturating_sub(1);
            open(s, Tx::Open);
            s.message = format!(
                "Executing step {n} of {}. Nothing in this transaction is committed until PostgreSQL acknowledges its COMMIT.",
                s.step_count
            );
        }
        DriverPhase::Committing => {
            s.executed_steps = steps_through(steps, current);
            open(s, Tx::Committing);
            s.phase = Phase::Committing;
            s.message = if validating {
                "The main transaction committed and its steps are in place. Validation ran and is not committed until PostgreSQL replies to its COMMIT.".into()
            } else {
                "All statements ran and are not committed until PostgreSQL replies to the COMMIT."
                    .into()
            };
        }
        // Recorded before the validation transaction starts, so a later
        // stop can still report that the main transaction committed.
        DriverPhase::Validating => {
            s.phase = Phase::Validating;
            if let Some(main) = s.transactions.first_mut() {
                *main = Tx::Committed;
            }
            s.completed_steps = steps_through(steps, 1);
            s.executed_steps = s.completed_steps;
            s.message = "PostgreSQL acknowledged the first COMMIT. Its steps are in place. Validating the added CHECK constraints in a second transaction.".into();
        }
    }
}

/// The writer's outcome. Acknowledged COMMITs are final. Only a COMMIT that may
/// have been dispatched becomes unknown.
pub(super) fn record(s: &mut Status, outcome: Outcome, declined: Option<Error>) {
    match outcome {
        Outcome::Committed => {
            s.phase = Phase::Committed;
            s.message = "PostgreSQL acknowledged COMMIT. Verify the resulting schema using a fresh connection.".into();
            settle(
                s,
                &[Tx::NotStarted, Tx::Open, Tx::Committing],
                Tx::Committed,
            );
            s.executed_steps = s.step_count;
            s.completed_steps = s.step_count;
        }
        Outcome::CommitUnknown(e) => {
            s.phase = Phase::Unknown;
            s.message = e.message;
            s.sqlstate = e.sqlstate;
            settle(s, &[Tx::Committing], Tx::Unknown);
        }
        // completed_steps already counts the main transaction, recorded
        // when PostgreSQL acknowledged its COMMIT.
        Outcome::Partial(e) => {
            mark_partial(s, e);
            settle(
                s,
                &[Tx::NotStarted, Tx::Open, Tx::Committing],
                Tx::NotCommitted,
            );
        }
        Outcome::RolledBack(e) => {
            let cause = declined.unwrap_or_else(|| failure(e));
            mark_rollback(s, cause);
            settle(s, &[Tx::Open, Tx::Committing], Tx::NotCommitted);
        }
        Outcome::Rejected(e) => {
            issue(s, failure(e));
            settle(s, &[Tx::Open, Tx::Committing], Tx::NotCommitted);
        }
        // ROLLBACK went unacknowledged. COMMIT was never sent, so the
        // server aborts the transaction when the connection ends.
        Outcome::Aborted(e) => {
            s.phase = Phase::Failed;
            s.message = e.message;
            s.sqlstate = e.sqlstate;
            settle(s, &[Tx::Open, Tx::Committing], Tx::NotCommitted);
        }
    }
}
