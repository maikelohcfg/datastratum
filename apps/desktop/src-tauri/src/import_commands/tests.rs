use super::*;
use datastratum_postgres::table::import::Original;
use store::Admission;

fn record(scope: &str) -> Record {
    Record {
        review: Uuid::new_v4().to_string(),
        scope: scope.into(),
        target: "target-fingerprint".into(),
        file: "chosen-file-digest".into(),
        mapping: vec![Some(1)],
        original: None,
        job: Job {
            id: Uuid::new_v4().to_string(),
            file_name: "source.csv".into(),
            format: ExportFormat::Csv,
            schema: "public".into(),
            table: "items".into(),
            connection_id: Uuid::new_v4().to_string(),
            connection_revision: 1,
            sent: 0,
            rows: 2,
            phase: ImportPhase::Queued,
            problem: None,
            requires_source: false,
            matched: 0,
            absent: 0,
            different: 0,
            observations: vec![],
        },
    }
}
#[test]
fn independent_journals_recover_only_abandoned_workers_and_never_repeat_a_commit() {
    let dir = tempfile::tempdir().unwrap();
    let first = Ledger::open(dir.path()).unwrap();
    let other = Ledger::open(dir.path()).unwrap();
    let scope = "bound table";
    let abandoned = record(scope);
    let id = super::id(&abandoned.job.id).unwrap();
    let Admission::New(lease, _) = first.admit(abandoned.clone(), 0).unwrap() else {
        panic!()
    };
    assert_eq!(
        other.record(scope, id).unwrap().job.phase,
        ImportPhase::Queued
    );
    assert!(other.record("another target", id).is_err());
    assert!(other.before_review(scope).is_err());
    assert!(matches!(
        other.admit(abandoned.clone(), 0),
        Ok(Admission::Existing(_))
    ));
    assert!(
        first
            .preparing(
                id,
                Original {
                    pid: 13,
                    backend_start: "1000.000".into()
                }
            )
            .unwrap()
    );
    assert!(first.checkpoint(id, 2, true).unwrap());
    assert_eq!(
        other.cancel(scope, id).unwrap().phase,
        ImportPhase::Committing
    );
    drop(lease);
    assert_eq!(
        other.record(scope, id).unwrap().job.phase,
        ImportPhase::CommitUnknown
    );
    let (_, verify) = other.verify_lease(scope, id).unwrap();
    assert!(first.verify_lease(scope, id).is_err());
    other
        .verified(id, ImportPhase::VerifiedMixed, None, (1, 0, 1))
        .unwrap();
    drop(verify);
    assert!(other.before_review(scope).is_err());
    let (_, verify) = first.verify_lease(scope, id).unwrap();
    first
        .verified(id, ImportPhase::VerifiedAbsent, None, (0, 2, 0))
        .unwrap();
    drop(verify);
    let next = record(scope);
    assert!(other.admit(next.clone(), 0).is_err());
    let generation = first.before_review(scope).unwrap();
    let next_id = super::id(&next.job.id).unwrap();
    let Admission::New(lease, _) = first.admit(next, generation).unwrap() else {
        panic!()
    };
    assert_eq!(
        other.cancel(scope, next_id).unwrap().phase,
        ImportPhase::Cancelling
    );
    assert!(
        !first
            .preparing(
                next_id,
                Original {
                    pid: 12,
                    backend_start: String::new()
                }
            )
            .unwrap()
    );
    drop(lease);
    assert_eq!(
        other.record(scope, next_id).unwrap().job.phase,
        ImportPhase::Rejected
    );
    let phase = other
        .replay(scope, id, super::id(&abandoned.review).unwrap())
        .unwrap()
        .unwrap()
        .phase;
    assert_eq!(phase, ImportPhase::VerifiedAbsent);
}
#[cfg(feature = "fixtures")]
mod fixture;

/// The wait for a file's header ends once a queued job is cancelled, or once
/// its state cannot be read, and not before.
#[tokio::test]
async fn a_queued_job_stops_waiting_for_its_file_when_cancelled() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(dir.path()).unwrap();
    let scope = "bound table";
    let queued = record(scope);
    let id = super::id(&queued.job.id).unwrap();
    let Admission::New(lease, _) = ledger.admit(queued, 0).unwrap() else {
        panic!()
    };
    let waiting = worker::cancelled_while_queued(&ledger, id);
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(Duration::from_millis(500), &mut waiting)
            .await
            .is_err(),
        "a queued job kept waiting"
    );
    assert_eq!(
        ledger.cancel(scope, id).unwrap().phase,
        ImportPhase::Cancelling
    );
    tokio::time::timeout(Duration::from_secs(1), &mut waiting)
        .await
        .expect("Cancel ends the wait");
    // A job the ledger cannot read ends the wait too.
    tokio::time::timeout(
        Duration::from_secs(1),
        worker::cancelled_while_queued(&ledger, Uuid::new_v4()),
    )
    .await
    .expect("an unreadable state ends the wait");
    drop(lease);
}

/// Stop reaches the reads of its kind in one tab, and no other tab's or kind's,
/// and a scan or review stops at the next row once it is stopped.
#[tokio::test]
async fn stop_ends_the_reads_of_its_own_tab_and_kind_only() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let imports = Imports::open(dir.path());
    let (tab, other) = (
        (Uuid::new_v4(), Uuid::new_v4()),
        (Uuid::new_v4(), Uuid::new_v4()),
    );
    let (first, second, elsewhere) = (
        imports.reading(tab, Reading::File).unwrap(),
        imports.reading(tab, Reading::File).unwrap(),
        imports.reading(other, Reading::File).unwrap(),
    );
    let verifying = imports.reading(tab, Reading::Verification).unwrap();
    let waiting = tokio::spawn({
        let first = first.clone();
        async move { first.wait().await }
    });
    tokio::task::yield_now().await;
    imports.stop_reads(tab, Reading::File).unwrap();
    tokio::time::timeout(Duration::from_secs(1), waiting)
        .await
        .expect("Stop ends the wait")
        .unwrap();
    assert!(first.stopped() && second.stopped() && !elsewhere.stopped());
    // Stopping a file read leaves the tab's verification running.
    assert!(!verifying.stopped());
    imports.stop_reads(tab, Reading::Verification).unwrap();
    assert!(verifying.stopped());
    // A read registered after the stop is not stopped by it.
    assert!(!imports.reading(tab, Reading::File).unwrap().stopped());
    // Reads that ended are forgotten when the next one starts: what remains is
    // the running read of the other tab and the new one.
    drop((first, second, verifying));
    let _next = imports.reading(other, Reading::File).unwrap();
    assert_eq!(imports.stops.lock().unwrap().len(), 2);

    let path = dir.path().join("rows.csv");
    let mut text = String::from("id,note\n");
    for i in 0..1_000 {
        text.push_str(&format!("{i},row\n"));
    }
    std::fs::write(&path, text).unwrap();
    let file = FileGrant::capture(&path, &dir.path().join("private")).unwrap();
    let read = std::cell::Cell::new(0);
    let stopped = || {
        read.set(read.get() + 1);
        read.get() > 10
    };
    let scanned = source::scan(&file, ExportFormat::Csv, dir.path(), &stopped);
    assert_eq!(
        scanned.err().map(|p| p.message).as_deref(),
        Some(crate::import_file::STOPPED)
    );
    assert_eq!(read.get(), 11, "the scan stopped at the next row");
    let whole = source::scan(&file, ExportFormat::Csv, dir.path(), &|| false).unwrap();
    assert_eq!(whole.rows, 1_000);
}
#[cfg(feature = "fixtures")]
mod exit_bound;
#[cfg(feature = "fixtures")]
mod exit_fixture;

/// The exit's gate on imports. An append listed before the exit's snapshot is asked about
/// and cancelled by it. Once the snapshot is taken, an append reaching its admission is
/// refused, which `start` does inside the ledger call before it records the append, and so
/// before its worker connects or sends a batch.
#[test]
fn an_import_reaching_its_admission_after_the_exits_snapshot_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let imports = Imports::open(dir.path());
    let early = Uuid::new_v4();
    let running = imports.list(early, "main", "scope").unwrap();
    assert_eq!(imports.running_jobs(), vec![(early, "main".to_owned())]);
    // A replayed admission of an append still running lists nothing of its own, so it
    // cannot unlist that append when it ends.
    drop(imports.list(early, "main", "scope").unwrap());
    assert_eq!(imports.running_jobs(), vec![(early, "main".to_owned())]);
    assert!(!imports.closed_meanwhile());
    let ended = imports.stop_for_exit();
    let refused = imports.list(Uuid::new_v4(), "main", "scope").err();
    assert_eq!(refused.as_deref(), Some(NOT_STARTED));
    assert!(imports.closed_meanwhile());
    drop(running);
    tauri::async_runtime::block_on(ended);
    assert!(imports.running_jobs().is_empty());
}

/// An append that the exit overtook during its admission is recorded as cancelled with the
/// refusal as its problem; a person's Cancel import records no problem.
#[test]
fn an_import_refused_during_its_admission_reads_differently_from_a_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(dir.path()).unwrap();
    let scope = "bound table";
    let refused = record(scope);
    let refused_id = super::id(&refused.job.id).unwrap();
    let Admission::New(_lease, _) = ledger.admit(refused, 0).unwrap() else {
        panic!()
    };
    assert_eq!(not_started(&ledger, refused_id), NOT_STARTED);
    let job = ledger.record(scope, refused_id).unwrap().job;
    assert_eq!(job.phase, ImportPhase::Cancelled);
    assert_eq!(job.problem.map(|p| p.message).as_deref(), Some(NOT_STARTED));

    // One import per target at a time: the Cancel is of another table's import.
    let other = "another table";
    let cancelled = record(other);
    let cancelled_id = super::id(&cancelled.job.id).unwrap();
    let Admission::New(_other, _) = ledger.admit(cancelled, 0).unwrap() else {
        panic!()
    };
    ledger.cancel(other, cancelled_id).unwrap();
    let job = ledger
        .finish(cancelled_id, ImportPhase::Cancelled, None)
        .unwrap();
    assert_eq!(
        (job.phase, job.problem.is_none()),
        (ImportPhase::Cancelled, true)
    );
}
