use super::*;
use crate::profile_network::LiveDatabase;
use datastratum_postgres::BackendCancel;
use datastratum_postgres::table::import::{
    self as driver, Original, Outcome, Phase, Plan, RowState, SourceRow,
};
use store::Lease;

type Checked<T> = std::result::Result<T, Problem>;

/// The connection, target, plan and row reader of a job, or `None` when
/// `stopped` completed while the target was inspected or the reader waited for the
/// file's header.
async fn prepare(
    service: &Imports,
    source: &TableExportSource,
    file: Arc<FileGrant>,
    record: &Record,
    stopped: impl std::future::Future<Output = ()>,
    connected: Option<&std::sync::OnceLock<BackendCancel>>,
) -> Checked<
    Option<(
        LiveDatabase,
        Target,
        Plan,
        tokio::sync::mpsc::Receiver<SourceRow>,
    )>,
> {
    if file.fingerprint() != record.file {
        return Err(problem(
            "Choose the original reviewed file with the same identity and contents.",
        ));
    }
    let mut live = source.connect().await.map_err(|e| problem(&e))?;
    let cancel = live.session.backend_cancel();
    if let (Some(slot), Some(cancel)) = (connected, cancel.clone()) {
        let _ = slot.set(cancel);
    }
    tokio::pin!(stopped);
    // Cancel is watched while the target is inspected. The inspection is bounded on its
    // own. A stopped one is dropped, which retires its session, and the server is asked
    // to cancel its statement: a statement waiting for a lock would otherwise wait on
    // until PostgreSQL saw the closed connection, which a lock wait does not.
    let target = tokio::select! {
        biased;
        () = &mut stopped => {
            if let Some(cancel) = &cancel {
                let _ = cancel.request().await;
            }
            return Ok(None);
        }
        inspected = Target::inspect(&mut live.session, &source.table) => {
            inspected.map_err(target_problem)?
        }
    };
    if target.fingerprint() != record.target {
        return Err(problem(
            "The reviewed PostgreSQL table, role or endpoint changed.",
        ));
    }
    let Some((plan, rows)) = source::rows(
        file,
        record.job.format,
        service.directory.clone(),
        target.clone(),
        record.mapping.clone(),
        record.job.rows,
        stopped,
    )
    .await?
    else {
        return Ok(None);
    };
    Ok(Some((live, target, plan, rows)))
}

/// Completes once a queued job is cancelled, or its state cannot be read.
pub(super) async fn cancelled_while_queued(ledger: &Ledger, id: Uuid) {
    loop {
        tokio::time::sleep(Duration::from_millis(120)).await;
        if !matches!(ledger.call(move |s| s.queued(id)).await, Ok(true)) {
            return;
        }
    }
}

struct Guard<'a> {
    ledger: &'a Ledger,
    id: Uuid,
    source: &'a TableExportSource,
    file: Arc<FileGrant>,
    rows: u32,
    checked: Mutex<Option<Instant>>,
    failure: Mutex<Option<Problem>>,
}
impl Guard<'_> {
    async fn allowed(&self, phase: Phase) -> bool {
        // A blocked statement invokes this guard periodically. A tiny fast row
        // must not synchronously flush a journal update for every INSERT.
        let commit = phase == Phase::Committing;
        let mut admission = false;
        if !commit {
            let mut checked = self.checked.lock().expect("worker-owned clock");
            if checked.is_some_and(|t| t.elapsed() < Duration::from_millis(80)) {
                return true;
            }
            admission = checked.is_none();
            *checked = Some(Instant::now());
        }
        let result = self.check(phase, admission).await;
        match result {
            Ok(allowed) => allowed,
            Err(msg) => {
                *self.failure.lock().expect("worker-owned error") = Some(problem(&msg));
                false
            }
        }
    }
    async fn check(&self, phase: Phase, admission: bool) -> Result<bool> {
        self.source.check_revision().await?;
        let commit = phase == Phase::Committing;
        let sent = match phase {
            Phase::Inserting { done } => done as u32,
            Phase::Committing => self.rows,
        };
        if commit || admission {
            check_file(self.file.clone()).await?;
            self.source.check_revision().await?;
        }
        let id = self.id;
        self.ledger
            .call(move |s| s.checkpoint(id, sent, commit))
            .await
    }
}

/// What a job that stopped while still queued records: cancelled when Cancel was asked
/// for, and otherwise rejected, because its state could not be read.
async fn stopped_while_queued(
    ledger: &Ledger,
    record: &Record,
    id: Uuid,
    during: &str,
) -> (ImportPhase, Option<Problem>) {
    let scope = record.scope.clone();
    let cancelled = ledger
        .call(move |s| Ok(s.record(&scope, id)?.job.phase == ImportPhase::Cancelling))
        .await
        .unwrap_or(false);
    if cancelled {
        (ImportPhase::Cancelled, None)
    } else {
        (
            ImportPhase::Rejected,
            Some(problem(&format!(
                "The import state could not be read while {during}. No rows were sent."
            ))),
        )
    }
}

async fn execute(
    service: &Imports,
    id: Uuid,
    source: &TableExportSource,
    file: Arc<FileGrant>,
    record: &Record,
) -> Checked<(ImportPhase, Option<Problem>)> {
    let ledger = service.ledger().map_err(|e| problem(&e))?;
    let Some((mut live, target, plan, rows)) = prepare(
        service,
        source,
        file.clone(),
        record,
        cancelled_while_queued(ledger, id),
        None,
    )
    .await?
    else {
        return Ok(stopped_while_queued(ledger, record, id, "the file was opening").await);
    };
    // Identifying the session is bounded on its own, and Cancel is watched while it waits.
    let original = tokio::select! {
        biased;
        () = cancelled_while_queued(ledger, id) => {
            return Ok(stopped_while_queued(ledger, record, id, "the session was identified").await);
        }
        identified = Original::capture(&mut live.session) => identified.map_err(decode_problem)?,
    };
    if !ledger
        .call(move |s| s.preparing(id, original))
        .await
        .map_err(|e| problem(&e))?
    {
        return Ok((ImportPhase::Cancelled, None));
    }
    let guard = Guard {
        ledger,
        id,
        source,
        file,
        rows: record.job.rows,
        checked: Mutex::new(None),
        failure: Mutex::new(None),
    };
    let outcome = driver::append_rows(&mut live.session, &target, &plan, rows, |phase| {
        guard.allowed(phase)
    })
    .await;
    let failure = guard.failure.into_inner().expect("worker-owned error");
    let scope = record.scope.clone();
    // A later cancel does not overwrite a definitive PostgreSQL constraint error.
    let cancelled = matches!(outcome,Outcome::RolledBack(ref e)|Outcome::Rejected(ref e) if e.row.is_none() && e.sqlstate.is_none())
        && failure.is_none()
        && ledger
            .call(move |s| Ok(s.record(&scope, id)?.job.phase == ImportPhase::Cancelling))
            .await
            .unwrap_or(false);
    let terminal = match outcome {
        Outcome::Committed => (ImportPhase::Committed, None),
        Outcome::CommitUnknown(p) => (ImportPhase::CommitUnknown, Some(decode_problem(p))),
        Outcome::Rejected(_) | Outcome::RolledBack(_) if cancelled => {
            (ImportPhase::Cancelled, None)
        }
        Outcome::Rejected(p) => (
            ImportPhase::Rejected,
            Some(failure.unwrap_or_else(|| decode_problem(p))),
        ),
        Outcome::RolledBack(p) => (
            ImportPhase::RolledBack,
            Some(failure.unwrap_or_else(|| decode_problem(p))),
        ),
        Outcome::Aborted(p) => {
            let mut issue = failure.unwrap_or_else(|| decode_problem(p));
            issue.message="The PostgreSQL session ended without a rollback acknowledgment. No COMMIT was sent.".into();
            (ImportPhase::Rejected, Some(issue))
        }
    };
    Ok(terminal)
}

pub(super) async fn run(
    service: Imports,
    id: Uuid,
    source: TableExportSource,
    file: Arc<FileGrant>,
    record: Record,
    _lease: Lease,
) {
    let started = std::time::Instant::now();
    let (phase, issue) = match execute(&service, id, &source, file, &record).await {
        Ok(result) => result,
        Err(p) => (ImportPhase::Rejected, Some(p)),
    };
    crate::usage_statistics::finished(
        datastratum_core::UsageOperationKind::Import,
        datastratum_core::UsageEngine::Postgresql,
        match phase {
            ImportPhase::Committed => datastratum_core::UsageOutcome::Completed,
            ImportPhase::Cancelled => datastratum_core::UsageOutcome::Cancelled,
            ImportPhase::Rejected | ImportPhase::RolledBack => {
                datastratum_core::UsageOutcome::Failed
            }
            _ => datastratum_core::UsageOutcome::Unknown,
        },
        Some(u64::from(record.job.rows)),
        started.elapsed(),
    );
    // If storage fails here, recovery uses the last durable checkpoint after the
    // worker lease drops. A lost terminal save can never authorize another append.
    if let Ok(ledger) = service.ledger()
        && ledger
            .call(move |s| s.finish(id, phase, issue))
            .await
            .is_ok()
        && !store::unresolved(phase)
        && let Ok(mut r) = service.registry()
    {
        r.recovery.retain(|(k, _)| *k != id);
    }
}

pub(super) async fn verify(
    service: &Imports,
    owner: Owner,
    source: TableExportSource,
    id: Uuid,
    selected: Option<Selection>,
) -> Result<Job> {
    let _permit = service
        .reads
        .try_acquire()
        .map_err(|_| "Three import reads are active. Verify again when one finishes.")?;
    let scope = scope(&source)?;
    let ledger = service.ledger()?;
    let (record, _lease) = ledger.call(move |s| s.verify_lease(&scope, id)).await?;
    let file = if let Some(selected) = selected {
        if selected.format != record.job.format || selected.file.fingerprint() != record.file {
            return Err(
                "Choose the original reviewed file with the same identity and contents.".into(),
            );
        }
        service.registry()?.retain_file(id, selected.file.clone());
        Some(selected.file)
    } else {
        service.registry()?.remembered(id)
    };
    let stop = service.reading(owner, Reading::Verification)?;
    let observations = async {
        let file = file
            .ok_or_else(|| problem("Choose the original reviewed file to verify this import."))?;
        let original = record
            .original
            .as_ref()
            .ok_or_else(|| problem("The original PostgreSQL session cannot be identified."))?;
        // If a retained descriptor or its pinned contents changed, explicitly
        // enable a new picker. No bytes from the replacement are compared.
        if check_file(file.clone()).await.is_err() {
            if let Ok(mut r) = service.registry() {
                r.recovery.retain(|(k, _)| *k != id);
            }
            return Err(problem(
                "The reviewed source is unavailable. Choose the original file again.",
            ));
        }
        // The person can stop a verification from the import view: it has no
        // time limit, since it compares every reviewed row.
        let stopped = || problem("The verification was stopped. Verify again to finish it.");
        let connected = std::sync::OnceLock::new();
        let work = async {
            let (mut live, target, plan, rows) = match prepare(
                service,
                &source,
                file,
                &record,
                stop.wait(),
                Some(&connected),
            )
            .await?
            {
                Some(prepared) => prepared,
                None if stop.stopped() => return Err(stopped()),
                None => return Err(problem("The import source reader stopped.")),
            };
            driver::verify_rows(&mut live.session, &target, &plan, original, rows)
                .await
                .map_err(decode_problem)
        };
        tokio::pin!(work);
        let v = tokio::select! {
            v = &mut work => v?,
            () = stop.wait() => {
                // Cancel the statement on the server while its session is still
                // open: dropped, it would wait on until PostgreSQL saw the
                // closed connection, which a lock wait does not.
                if let Some(cancel) = connected.get() {
                    let _ = cancel.request().await;
                }
                return Err(stopped());
            }
        };
        source.check_revision().await.map_err(|e| problem(&e))?;
        if v.original_active {
            return Err(problem(
                "The original PostgreSQL session is still active. Verify again after it ends.",
            ));
        }
        if v.matched + v.absent + v.different != record.job.rows as usize {
            return Err(problem(
                "The verification did not cover every reviewed key.",
            ));
        }
        Ok(v)
    }
    .await;
    let mut detail = Vec::new();
    let (phase, issue, counts) = match observations {
        Err(p) => (ImportPhase::VerificationPending, Some(p), (0, 0, 0)),
        Ok(v) => {
            let phase = if v.matched == record.job.rows as usize {
                ImportPhase::VerifiedMatch
            } else if v.absent == record.job.rows as usize {
                ImportPhase::VerifiedAbsent
            } else {
                ImportPhase::VerifiedMixed
            };
            detail = v
                .observations
                .into_iter()
                .take(20)
                .map(|o| ImportObservation {
                    key: o.key,
                    outcome: match o.state {
                        RowState::Matched => ImportObserved::Matched,
                        RowState::Absent => ImportObserved::Absent,
                        RowState::Different => ImportObserved::Different,
                    },
                })
                .collect();
            (
                phase,
                None,
                (v.matched as u32, v.absent as u32, v.different as u32),
            )
        }
    };
    let mut job = ledger
        .call(move |s| s.verified(id, phase, issue, counts))
        .await?;
    if !store::unresolved(phase) {
        service.registry()?.recovery.retain(|(k, _)| *k != id);
    }
    job.observations = detail;
    Ok(service.decorate(job))
}
