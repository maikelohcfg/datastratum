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
