use super::*;
use crate::profile_network::LiveDatabase;
use datastratum_postgres::table::import::{
    self as driver, Original, Outcome, Phase, Prepared, RowState,
};
use store::Lease;

type Checked<T> = std::result::Result<T, Problem>;

async fn prepare(
    service: &Imports,
    source: &TableExportSource,
    file: Arc<FileGrant>,
    record: &Record,
) -> Checked<(LiveDatabase, Target, Prepared)> {
    if file.fingerprint() != record.file {
        return Err(problem(
            "Choose the original reviewed file with the same identity and contents.",
        ));
    }
    let input = service.decode(file, record.job.format).await?;
    let mut live = source.connect().await.map_err(|e| problem(&e))?;
    let target = Target::inspect(&mut live.session, &source.table)
        .await
        .map_err(target_problem)?;
    if target.fingerprint() != record.target {
        return Err(problem(
            "The reviewed PostgreSQL table, role or endpoint changed.",
        ));
    }
    let mapping = record.mapping.clone();
    let (target, prepared) = tokio::task::spawn_blocking(move || {
        let prepared = target.prepare(&input, &mapping);
        (target, prepared)
    })
    .await
    .map_err(|_| problem("The import validator stopped."))?;
    let prepared = prepared.map_err(decode_problem)?;
    if prepared.row_count != record.job.rows as usize {
        return Err(problem("The source row count changed after review."));
    }
    Ok((live, target, prepared))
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

async fn execute(
    service: &Imports,
    id: Uuid,
    source: &TableExportSource,
    file: Arc<FileGrant>,
    record: &Record,
) -> Checked<(ImportPhase, Option<Problem>)> {
    let (mut live, target, data) = prepare(service, source, file.clone(), record).await?;
    let original = Original::capture(&mut live.session)
        .await
        .map_err(decode_problem)?;
    let ledger = service.ledger().map_err(|e| problem(&e))?;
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
    let outcome = driver::append(&mut live.session, &target, &data, |phase| {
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
    let (phase, issue) = match execute(&service, id, &source, file, &record).await {
        Ok(result) => result,
        Err(p) => (ImportPhase::Rejected, Some(p)),
    };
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
        let (mut live, target, data) = prepare(service, &source, file, &record).await?;
        let v = driver::verify(&mut live.session, &target, &data, original)
            .await
            .map_err(decode_problem)?;
        source.check_revision().await.map_err(|e| problem(&e))?;
        if v.original_active {
            return Err(problem(
                "The original PostgreSQL session is still active. Verify again after it ends.",
            ));
        }
        if v.matched + v.absent + v.different != data.row_count {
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
