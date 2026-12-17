use super::*;
use datastratum_core::ExportFormat;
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
