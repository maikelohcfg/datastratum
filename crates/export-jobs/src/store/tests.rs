use super::*;
use datastratum_core::{ExportFormat, ExportTransaction};
use std::fs::FileTimes;
use std::io::Write;

// Stop immediately before or after the OS publication call with the journal
// state a newly launched desktop will find after process termination.
fn crash_at_publication(root: &Path, existing: bool, install: bool) -> (Uuid, PathBuf) {
    let path = root.join("orders.csv");
    if existing {
        fs::write(&path, b"original").unwrap();
    }
    let id = Uuid::new_v4();
    let store = Store::open(&root.join("state")).unwrap();
    let dest = Destination::capture(&path, ExportFormat::Csv).unwrap();
    let job = ExportJob {
        id: id.to_string(),
        format: ExportFormat::Csv,
        phase: Phase::Queued,
        connection_id: Uuid::new_v4().to_string(),
        connection_revision: 1,
        database: "fixture".into(),
        schema: "public".into(),
        table: "orders".into(),
        role: "reader".into(),
        source_tab_id: Uuid::new_v4().to_string(),
        session_id: None,
        scope: "Entire table".into(),
        destination: dest.path().display().to_string(),
        rows: "0".into(),
        bytes: None,
        started_at_ms: now_ms(),
        elapsed_ms: 0,
        message: None,
        statement_completed: false,
        transaction: None,
    };
    let Admission::New(run) = store.admit(id, &[0; 32], job, dest.clone()).unwrap() else {
        panic!()
    };
    let mut file = run.start_file(Uuid::new_v4()).unwrap();
    file.write_all(b"exported").unwrap();
    file.sync_all().unwrap();
    drop(file);
    let prepared = run.prepare(1, 8).unwrap();
    store
        .edit(id, |r| {
            r.proof = Some(prepared.proof.clone());
            r.job.rows = "1".into();
            r.job.bytes = Some("8".into());
            r.phase(Phase::Publishing, None);
            Ok(())
        })
        .unwrap();
    if install {
        dest.install(id, &prepared.proof).unwrap();
    }
    (id, path)
}

#[test]
fn restart_before_or_after_file_publication_has_distinct_recoverable_outcomes() {
    for existing in [false, true] {
        for installed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (id, path) = crash_at_publication(root.path(), existing, installed);
            let recovered = Store::open(&root.path().join("state")).unwrap();
            assert_eq!(
                recovered.get(id).unwrap().unwrap().phase,
                Phase::PublicationUnconfirmed
            );
            if installed {
                assert_eq!(recovered.check(id).unwrap().phase, Phase::Published);
                assert_eq!(fs::read(&path).unwrap(), b"exported");
            } else {
                assert_eq!(recovered.check(id).unwrap().phase, Phase::PartialIdentified);
                assert_eq!(recovered.cleanup(id).unwrap().phase, Phase::Cleaned);
                if existing {
                    assert_eq!(fs::read(&path).unwrap(), b"original");
                } else {
                    assert!(!path.exists());
                }
            }
            assert!(fs::read_dir(root.path()).unwrap().all(|e| {
                !e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".datastratum-")
            }));
        }
    }
}

#[test]
fn matching_identity_size_and_timestamp_require_matching_content_after_a_crash() {
    let root = tempfile::tempdir().unwrap();
    let (id, path) = crash_at_publication(root.path(), false, true);
    let mut file = File::options().write(true).open(&path).unwrap();
    let time = file.metadata().unwrap().modified().unwrap();
    file.write_all(b"modified").unwrap();
    file.set_times(FileTimes::new().set_modified(time)).unwrap();
    file.sync_all().unwrap();
    drop(file);
    let recovered = Store::open(&root.path().join("state")).unwrap();
    assert_eq!(
        recovered.check(id).unwrap().phase,
        Phase::PublicationUnconfirmed
    );
    assert!(recovered.cleanup(id).is_err());
    assert_eq!(fs::read(path).unwrap(), b"modified");
}

fn run_export_job(store: &Store, root: &Path, name: &str) -> (Uuid, Run) {
    let path = root.join(name);
    let id = Uuid::new_v4();
    let dest = Destination::capture(&path, ExportFormat::Csv).unwrap();
    let job = ExportJob {
        id: id.to_string(),
        format: ExportFormat::Csv,
        phase: Phase::Queued,
        connection_id: Uuid::new_v4().to_string(),
        connection_revision: 1,
        database: "fixture".into(),
        schema: String::new(),
        table: "Query result".into(),
        role: "owner".into(),
        source_tab_id: Uuid::new_v4().to_string(),
        session_id: None,
        scope: "Run and export first result set".into(),
        destination: dest.path().display().to_string(),
        rows: "0".into(),
        bytes: None,
        started_at_ms: now_ms(),
        elapsed_ms: 0,
        message: None,
        statement_completed: false,
        transaction: Some(ExportTransaction::Unknown),
    };
    let Admission::New(run) = store.admit(id, &[0; 32], job, dest).unwrap() else {
        panic!()
    };
    (id, run)
}

/// The state the engine reported as it sent the statement reaches the record with
/// progress, and stays through publication and through a failure.
#[test]
fn a_reported_transaction_is_kept_through_published_and_failed() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(&root.path().join("state")).unwrap();
    let transaction = |id| store.get(id).unwrap().unwrap().transaction;

    let (published, run) = run_export_job(&store, root.path(), "preview.csv");
    assert_eq!(transaction(published), Some(ExportTransaction::Unknown));
    let mut file = run.start_file(Uuid::new_v4()).unwrap();
    run.record_transaction(ExportTransaction::Open);
    run.progress(0, 0).unwrap();
    assert_eq!(transaction(published), Some(ExportTransaction::Open));
    file.write_all(b"id\n1\n").unwrap();
    file.sync_all().unwrap();
    drop(file);
    let prepared = run.prepare(1, 5).unwrap();
    run.publish(prepared).unwrap();
    let job = store.get(published).unwrap().unwrap();
    assert_eq!(job.phase, Phase::Published);
    assert_eq!(job.transaction, Some(ExportTransaction::Open));

    let (failed, run) = run_export_job(&store, root.path(), "failed.csv");
    drop(run.start_file(Uuid::new_v4()).unwrap());
    run.record_transaction(ExportTransaction::Idle);
    run.abort("The statement failed.".into()).unwrap();
    let job = store.get(failed).unwrap().unwrap();
    assert_eq!(job.phase, Phase::Failed);
    assert_eq!(job.transaction, Some(ExportTransaction::Idle));

    // A job whose statement was never sent keeps the unknown state of its admission.
    let (unsent, run) = run_export_job(&store, root.path(), "unsent.csv");
    run.abort("Cancellation requested.".into()).unwrap();
    assert_eq!(transaction(unsent), Some(ExportTransaction::Unknown));
}

/// A reading after the statement reaches the record before publication: idle
/// before and open after is published as open; idle before and no reading after
/// as unknown.
#[test]
fn the_reading_after_the_statement_is_the_one_published() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(&root.path().join("state")).unwrap();
    for (name, after) in [
        ("left-open.csv", ExportTransaction::Open),
        ("unread.csv", ExportTransaction::Unknown),
    ] {
        let (id, run) = run_export_job(&store, root.path(), name);
        let mut file = run.start_file(Uuid::new_v4()).unwrap();
        run.record_transaction(ExportTransaction::Idle);
        run.progress(0, 0).unwrap();
        assert_eq!(
            store.get(id).unwrap().unwrap().transaction,
            Some(ExportTransaction::Idle)
        );
        file.write_all(b"id\n1\n").unwrap();
        file.sync_all().unwrap();
        drop(file);
        run.record_transaction(after);
        let prepared = run.prepare(1, 5).unwrap();
        run.publish(prepared).unwrap();
        let job = store.get(id).unwrap().unwrap();
        assert_eq!(job.phase, Phase::Published);
        assert_eq!(job.transaction, Some(after), "{name}");
    }
}

/// A process that stopped while its exported statement ran leaves the reading
/// taken before the statement, which a procedure could have changed since. The
/// restart records such a job as interrupted with an idle reading turned unknown;
/// open stays open. A job stopped while publishing was read after its statement,
/// and keeps its reading.
#[test]
fn an_interrupted_jobs_idle_reading_is_recovered_as_unknown() {
    use ExportTransaction::{Idle, Open, Unknown};
    for (before, publishing, recovered, phase) in [
        (Idle, false, Unknown, Phase::Interrupted),
        (Open, false, Open, Phase::Interrupted),
        (Unknown, false, Unknown, Phase::Interrupted),
        (Idle, true, Idle, Phase::PublicationUnconfirmed),
    ] {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let id = {
            let store = Store::open(&state).unwrap();
            let (id, run) = run_export_job(&store, root.path(), "stopped.csv");
            let _file = run.start_file(Uuid::new_v4()).unwrap();
            run.record_transaction(before);
            run.progress(0, 0).unwrap();
            if publishing {
                store
                    .edit(id, |r| {
                        r.phase(Phase::Publishing, None);
                        Ok(())
                    })
                    .unwrap();
            }
            assert_eq!(store.get(id).unwrap().unwrap().transaction, Some(before));
            id
        };
        let job = Store::open(&state).unwrap().get(id).unwrap().unwrap();
        assert_eq!(job.phase, phase, "{before:?}");
        assert_eq!(job.transaction, Some(recovered), "{before:?}, {phase:?}");
    }
}
