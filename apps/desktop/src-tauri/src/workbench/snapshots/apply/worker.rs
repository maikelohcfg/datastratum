use super::*;
use migration::{Outcome, Phase as DriverPhase};

#[allow(clippy::too_many_arguments)]
pub(super) async fn start(
    jobs: &crate::background_jobs::Jobs,
    snaps: &Snapshots,
    profiles: &Profiles,
    key: Pair,
    approval: String,
    hash: String,
    sql_hash: String,
    destructive: Vec<u32>,
) -> Result<Status> {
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
    let plan = prep.plan.clone();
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
    let mut initial = prep.status.clone();
    initial.approval_id = None;
    initial.run_id = Some(id.to_string());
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
    let outcome = migration::apply(
        &mut live.session,
        &plan.native,
        &plan.steps,
        &writer,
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
        match outcome {
            Outcome::Committed => {
                s.phase = Phase::Committed;
                s.message = "PostgreSQL acknowledged COMMIT. Verify the resulting schema using a fresh connection.".into();
            }
            Outcome::CommitUnknown(e) => {
                s.phase = Phase::Unknown;
                s.message = e.message;
                s.sqlstate = e.sqlstate;
            }
            Outcome::Partial(e) => mark_partial(s, e),
            Outcome::RolledBack(e) => {
                let cause = declined.unwrap_or_else(||failure(e));
                mark_rollback(s, cause);
            }
            Outcome::Rejected(e) => issue(s, failure(e)),
            Outcome::Aborted(e) => {
                s.phase = Phase::Failed;
                s.message = e.message;
                s.sqlstate = e.sqlstate;
            }
        }
        Ok(())
    }).await;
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
        match phase {
            DriverPhase::Step(n) => {
                s.completed_steps = n.saturating_sub(1);
                s.message = format!("Executing step {n} of {}.", s.step_count);
            }
            DriverPhase::Committing => {
                s.completed_steps = s.step_count;
                s.phase = Phase::Committing;
                s.message = if validating {
                    "The first transaction committed and validation completed. Awaiting PostgreSQL’s reply to the validation commit.".into()
                } else {
                    "All statements completed. Awaiting PostgreSQL’s commit reply.".into()
                };
            }
            DriverPhase::Validating => {
                s.phase = Phase::Validating;
                s.message = "PostgreSQL acknowledged the first COMMIT. Its steps are in place. Validating the added CHECK constraints in a second transaction.".into();
            }
        }
        Ok(())
    })
    .await?;
    Ok(status.phase != Phase::Cancelling)
}
