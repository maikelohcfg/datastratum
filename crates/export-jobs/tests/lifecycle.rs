use datastratum_core::{ExportFormat, ExportJob, ExportPhase as Phase};
use datastratum_export_jobs::{Admission, Destination, Run, Store, now_ms};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Barrier;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::{TempDir, tempdir};
use uuid::Uuid;

const REQUEST: [u8; 32] = [34; 32];
const OTHER_REQUEST: [u8; 32] = [53; 32];
const CSV: &[u8] = b"id\r\n11\r\n12\r\n";
const OLD_FILE: &[u8] = b"previous export\n";

struct Fixture {
    temp: TempDir,
    journal: PathBuf,
    output: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempdir().unwrap();
        let journal = temp.path().join("journal");
        let output = temp.path().join("output");
        fs::create_dir(&output).unwrap();
        Self {
            temp,
            journal,
            output,
        }
    }

    fn store(&self) -> Store {
        Store::open(&self.journal).unwrap()
    }

    fn destination(&self, name: &str) -> Destination {
        Destination::capture(&self.output.join(name), ExportFormat::Csv).unwrap()
    }

    fn partial(&self, id: Uuid) -> PathBuf {
        self.output.join(format!(".datastratum-{id}.partial"))
    }
}

fn record(id: Uuid, destination: &Destination) -> ExportJob {
    ExportJob {
        id: id.to_string(),
        format: ExportFormat::Csv,
        phase: Phase::Queued,
        connection_id: Uuid::new_v4().to_string(),
        connection_revision: 4,
        database: "fixture_db".into(),
        schema: "sample".into(),
        table: "orders".into(),
        role: "fixture_reader".into(),
        source_tab_id: Uuid::new_v4().to_string(),
        session_id: None,
        scope: "All rows".into(),
        destination: destination.path().to_str().unwrap().into(),
        rows: "0".into(),
        bytes: None,
        started_at_ms: now_ms(),
        elapsed_ms: 0,
        message: None,
        statement_completed: false,
        transaction: None,
    }
}

fn admit(store: &Store, id: Uuid, destination: Destination) -> Run {
    match store
        .admit(id, &REQUEST, record(id, &destination), destination)
        .unwrap()
    {
        Admission::New(run) => run,
        Admission::Existing(_) => panic!("expected a newly admitted fixture job"),
    }
}

fn write_fixture(run: &Run, session: Uuid) {
    let mut output = run.start_file(session).unwrap();
    output.write_all(CSV).unwrap();
    output.sync_all().unwrap();
    drop(output);
    run.progress(2, CSV.len() as u64).unwrap();
}

fn current(store: &Store, id: Uuid) -> ExportJob {
    store
        .get(id)
        .unwrap()
        .expect("the job must stay in the journal")
}

#[test]
fn competing_admissions_share_one_worker_and_three_slots_across_stores() {
    let fixture = Fixture::new();
    let first = fixture.store();
    let second = fixture.store();
    let id = Uuid::new_v4();
    let destination = fixture.destination("orders.csv");
    let job = record(id, &destination);
    let start = Barrier::new(2);
    let attempt = |store: &Store| {
        start.wait();
        store
            .admit(id, &REQUEST, job.clone(), destination.clone())
            .unwrap()
    };
    let attempts = thread::scope(|scope| {
        let competitor = scope.spawn(|| attempt(&second));
        [attempt(&first), competitor.join().unwrap()]
    });

    let mut workers = Vec::new();
    for attempt in attempts {
        match attempt {
            Admission::New(worker) => workers.push(worker),
            Admission::Existing(prior) => assert_eq!(prior.source_tab_id, job.source_tab_id),
        }
    }
    assert_eq!(workers.len(), 1);
    assert!(second.replay(id, &OTHER_REQUEST).is_err());
    assert!(
        second
            .admit(id, &OTHER_REQUEST, job.clone(), destination.clone())
            .is_err()
    );
    let new_id = Uuid::new_v4();
    assert!(
        second
            .admit(new_id, &REQUEST, record(new_id, &destination), destination)
            .is_err()
    );

    workers.push(admit(
        &first,
        Uuid::new_v4(),
        fixture.destination("customers.csv"),
    ));
    workers.push(admit(
        &second,
        Uuid::new_v4(),
        fixture.destination("products.csv"),
    ));
    let waiting_id = Uuid::new_v4();
    let waiting = fixture.destination("invoices.csv");
    assert!(
        first
            .admit(
                waiting_id,
                &REQUEST,
                record(waiting_id, &waiting),
                waiting.clone()
            )
            .is_err()
    );
    assert_eq!(second.list().unwrap().len(), 3);
    assert_eq!(first.cancel(id).unwrap().phase, Phase::Cancelling);
    assert!(workers[0].stop_requested().unwrap());
    workers[0].abort("fixture stopped".into()).unwrap();
    assert_eq!(current(&second, id).phase, Phase::Cancelled);
    let replacement = admit(&second, waiting_id, waiting);
    assert_eq!(first.list().unwrap().len(), 4);
    replacement.abort("fixture finished".into()).unwrap();
}

#[test]
fn equivalent_destination_spellings_share_one_active_reservation() {
    let fixture = Fixture::new();
    let first = fixture.store();
    let second = fixture.store();
    for (original, equivalent) in [
        ("Orders.csv", "orders.csv"),
        ("Résumé.csv", "Re\u{301}sume\u{301}.csv"),
        ("Straße.csv", "STRASSE.CSV"),
    ] {
        let worker = admit(&first, Uuid::new_v4(), fixture.destination(original));
        let id = Uuid::new_v4();
        let spelling = fixture.destination(equivalent);
        let competing = second.admit(id, &REQUEST, record(id, &spelling), spelling);
        assert!(
            competing.is_err(),
            "{original} and {equivalent} can name the same destination"
        );
        worker.abort("fixture finished".into()).unwrap();
    }
}

#[test]
fn uncommitted_worker_lease_can_only_be_reclaimed_after_its_owner_exits() {
    if let Some(root) = std::env::var_os("DATASTRATUM_EXPORT_TEST_ROOT") {
        // Stop the worker between locking a new file and committing its admission.
        let root = Path::new(&root);
        let job = Uuid::parse_str(&std::env::var("DATASTRATUM_EXPORT_TEST_JOB").unwrap()).unwrap();
        let path = root.join("journal/export-workers").join(job.to_string());
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lease = options.open(path).unwrap();
        lease.try_lock().unwrap();
        ready_until_stopped(root);
    }
    let fixture = Fixture::new();
    let store = fixture.store();
    let id = Uuid::new_v4();
    let lease_path = fixture.journal.join("export-workers").join(id.to_string());
    let child = ChildWorker::start(
        fixture.temp.path(),
        id,
        "uncommitted_worker_lease_can_only_be_reclaimed_after_its_owner_exits",
    );
    let chosen = fixture.destination("orders.csv");
    assert!(
        store
            .admit(id, &REQUEST, record(id, &chosen), chosen.clone())
            .is_err()
    );
    assert!(lease_path.is_file());
    assert!(store.get(id).unwrap().is_none());
    drop(child);
    let restarted = fixture.store();
    let worker = admit(&restarted, id, chosen);
    write_fixture(&worker, Uuid::new_v4());
    assert_eq!(current(&store, id).phase, Phase::Streaming);
    worker.abort("fixture finished".into()).unwrap();
    assert!(!fixture.partial(id).exists());
}

#[test]
fn cancellation_after_sealing_keeps_the_previous_file() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let observer = fixture.store();
    let id = Uuid::new_v4();
    let final_path = fixture.output.join("orders.csv");
    fs::write(&final_path, OLD_FILE).unwrap();
    let worker = admit(&store, id, fixture.destination("orders.csv"));
    write_fixture(&worker, Uuid::new_v4());
    let prepared = worker.prepare(2, CSV.len() as u64).unwrap();
    assert_eq!(observer.cancel(id).unwrap().phase, Phase::Cancelling);
    let error = worker.publish(prepared).expect_err("cancellation has won");
    worker.abort(error).unwrap();
    assert_eq!(current(&observer, id).phase, Phase::Cancelled);
    assert!(!current(&observer, id).statement_completed);
    assert_eq!(fs::read(&final_path).unwrap(), OLD_FILE);
    assert!(!fixture.partial(id).exists());
}

#[test]
fn sealed_publication_and_cancellation_have_one_winner_across_stores() {
    let fixture = Fixture::new();
    let writer = fixture.store();
    let observer = fixture.store();
    let id = Uuid::new_v4();
    let path = fixture.output.join("orders.csv");
    fs::write(&path, OLD_FILE).unwrap();
    let worker = admit(&writer, id, fixture.destination("orders.csv"));
    write_fixture(&worker, Uuid::new_v4());
    let prepared = worker.prepare(2, CSV.len() as u64).unwrap();
    let start = Barrier::new(2);
    let (published, cancelled) = thread::scope(|scope| {
        let cancel = scope.spawn(|| {
            start.wait();
            observer.cancel(id).unwrap()
        });
        start.wait();
        let published = match worker.publish(prepared) {
            Ok(()) => true,
            Err(error) => {
                worker.abort(error).unwrap();
                false
            }
        };
        (published, cancel.join().unwrap())
    });

    let phase = if published {
        assert!(matches!(
            cancelled.phase,
            Phase::Publishing | Phase::Published
        ));
        assert_eq!(fs::read(&path).unwrap(), CSV);
        Phase::Published
    } else {
        assert!(matches!(
            cancelled.phase,
            Phase::Cancelling | Phase::Cancelled
        ));
        assert_eq!(fs::read(&path).unwrap(), OLD_FILE);
        Phase::Cancelled
    };
    assert_eq!(observer.cancel(id).unwrap().phase, phase);
    assert!(!fixture.partial(id).exists());
    drop(worker);
    let restarted = fixture.store();
    let receipt = restarted.replay(id, &REQUEST).unwrap().unwrap();
    assert_eq!(receipt.phase, phase);
    assert_eq!(receipt.rows, "2");
    assert_eq!(receipt.bytes, Some(CSV.len().to_string()));
    assert_eq!(restarted.check(id).unwrap().phase, phase);
}

#[test]
fn completed_replacement_replays_receipt_without_republishing_after_restart() {
    let fixture = Fixture::new();
    let id = Uuid::new_v4();
    let session = Uuid::new_v4();
    let path = fixture.output.join("orders.csv");
    fs::write(&path, OLD_FILE).unwrap();
    let destination = fixture.destination("orders.csv");
    let job = record(id, &destination);
    {
        let store = fixture.store();
        let worker = admit(&store, id, destination.clone());
        write_fixture(&worker, session);
        let prepared = worker.prepare(2, CSV.len() as u64).unwrap();
        assert_eq!(fs::read(&path).unwrap(), OLD_FILE);
        worker.publish(prepared).unwrap();
        assert_eq!(fs::read(&path).unwrap(), CSV);
        assert!(!fixture.partial(id).exists());
    }

    fs::write(&path, b"later user save").unwrap();
    let store = fixture.store();
    let Admission::Existing(receipt) = store.admit(id, &REQUEST, job, destination).unwrap() else {
        panic!("a completed request must not launch another writer");
    };
    assert_eq!(receipt.phase, Phase::Published);
    assert_eq!(receipt.session_id, Some(session.to_string()));
    assert_eq!(receipt.rows, "2");
    assert_eq!(receipt.bytes, Some(CSV.len().to_string()));
    assert_eq!(store.cancel(id).unwrap().phase, Phase::Published);
    assert_eq!(fs::read(&path).unwrap(), b"later user save");
}

#[test]
fn new_or_substituted_destination_after_sealing_is_preserved() {
    for previously_existed in [false, true] {
        let fixture = Fixture::new();
        let store = fixture.store();
        let id = Uuid::new_v4();
        let path = fixture.output.join("orders.csv");
        let previous = fixture.output.join("previous.csv");
        if previously_existed {
            fs::write(&path, OLD_FILE).unwrap();
        }
        let worker = admit(&store, id, fixture.destination("orders.csv"));
        write_fixture(&worker, Uuid::new_v4());
        let prepared = worker.prepare(2, CSV.len() as u64).unwrap();
        if previously_existed {
            fs::rename(&path, &previous).unwrap();
        }
        fs::write(&path, b"a different file").unwrap();
        let error = worker
            .publish(prepared)
            .expect_err("picker decision is stale");
        worker.abort(error).unwrap();
        assert_eq!(current(&store, id).phase, Phase::Failed);
        assert_eq!(fs::read(&path).unwrap(), b"a different file");
        if previously_existed {
            assert_eq!(fs::read(previous).unwrap(), OLD_FILE);
        }
        assert!(!fixture.partial(id).exists());
    }
}

#[test]
fn cleanup_rechecks_the_identified_partial_and_preserves_a_different_file() {
    let fixture = Fixture::new();
    let id = Uuid::new_v4();
    {
        let store = fixture.store();
        let worker = admit(&store, id, fixture.destination("orders.csv"));
        write_fixture(&worker, Uuid::new_v4());
    }
    let store = fixture.store();
    assert_eq!(current(&store, id).phase, Phase::Interrupted);
    assert!(store.cleanup(id).is_err());
    assert_eq!(store.check(id).unwrap().phase, Phase::PartialIdentified);
    let partial = fixture.partial(id);
    let kept = fixture.output.join("retained-file.csv");
    fs::rename(&partial, &kept).unwrap();
    fs::write(&partial, b"unrelated file at that name").unwrap();
    assert_eq!(store.cleanup(id).unwrap().phase, Phase::Interrupted);
    assert_eq!(store.check(id).unwrap().phase, Phase::Interrupted);
    assert_eq!(fs::read(&partial).unwrap(), b"unrelated file at that name");
    assert_eq!(fs::read(&kept).unwrap(), CSV);
    fs::remove_file(&partial).unwrap();
    assert_eq!(store.check(id).unwrap().phase, Phase::Cleaned);
    assert_eq!(store.cleanup(id).unwrap().phase, Phase::Cleaned);
    assert!(!fixture.output.join("orders.csv").exists());
}

#[test]
fn changed_folder_at_the_same_path_cannot_receive_output_or_cleanup() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let id = Uuid::new_v4();
    let worker = admit(&store, id, fixture.destination("orders.csv"));
    write_fixture(&worker, Uuid::new_v4());
    let prepared = worker.prepare(2, CSV.len() as u64).unwrap();

    let original_folder = fixture.temp.path().join("original-output");
    let partial = fixture.partial(id);
    fs::rename(&fixture.output, &original_folder).unwrap();
    fs::create_dir(&fixture.output).unwrap();
    fs::write(&partial, b"different file in the new folder").unwrap();
    let error = worker
        .publish(prepared)
        .expect_err("the folder has changed");
    worker.abort(error).unwrap();
    assert_eq!(store.check(id).unwrap().phase, Phase::Interrupted);
    assert!(store.cleanup(id).is_err());
    assert_eq!(
        fs::read(&partial).unwrap(),
        b"different file in the new folder"
    );
    assert_eq!(
        fs::read(original_folder.join(partial.file_name().unwrap())).unwrap(),
        CSV
    );
    assert!(!fixture.output.join("orders.csv").exists());
    assert!(!original_folder.join("orders.csv").exists());
}

#[test]
fn unconfirmed_publication_requires_a_matching_final_file_and_cannot_replay() {
    let fixture = Fixture::new();
    let id = Uuid::new_v4();
    let chosen = fixture.destination("orders.csv");
    let partial = fixture.partial(id);
    let retained = fixture.output.join("retained-private-copy");
    {
        let store = fixture.store();
        let worker = admit(&store, id, chosen.clone());
        write_fixture(&worker, Uuid::new_v4());
        let prepared = worker.prepare(2, CSV.len() as u64).unwrap();
        fs::rename(&partial, &retained).unwrap();
        fs::write(&partial, b"different private file").unwrap();
        let error = worker
            .publish(prepared)
            .expect_err("the sealed file was moved");
        worker.abort(error).unwrap();
        assert_eq!(current(&store, id).phase, Phase::PublicationUnconfirmed);
    }
    // Even identical content from another file is insufficient for publication.
    fs::write(chosen.path(), CSV).unwrap();
    let restarted = fixture.store();
    assert_eq!(
        restarted.check(id).unwrap().phase,
        Phase::PublicationUnconfirmed
    );
    assert!(restarted.cleanup(id).is_err());
    let Admission::Existing(receipt) = restarted
        .admit(id, &REQUEST, record(id, &chosen), chosen)
        .unwrap()
    else {
        panic!("an unconfirmed publication cannot be reissued");
    };
    assert_eq!(receipt.phase, Phase::PublicationUnconfirmed);
    assert_eq!(fs::read(&retained).unwrap(), CSV);
    assert_eq!(fs::read(&partial).unwrap(), b"different private file");
}

#[test]
fn publication_verifies_contents_before_retiring_the_approved_previous_file() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let id = Uuid::new_v4();
    let path = fixture.output.join("orders.csv");
    fs::write(&path, OLD_FILE).unwrap();
    let worker = admit(&store, id, fixture.destination("orders.csv"));
    write_fixture(&worker, Uuid::new_v4());
    let prepared = worker.prepare(2, CSV.len() as u64).unwrap();

    // A synchronized local edit can preserve both the file length and timestamp.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .open(fixture.partial(id))
        .unwrap();
    let original_modified = file.metadata().unwrap().modified().unwrap();
    let mut changed = CSV.to_vec();
    changed[4] = b'9';
    file.write_all(&changed).unwrap();
    file.set_modified(original_modified).unwrap();
    file.sync_all().unwrap();
    drop(file);
    let error = worker
        .publish(prepared)
        .expect_err("the bytes differ from the sealed digest");
    worker.abort(error).unwrap();
    assert_ne!(store.check(id).unwrap().phase, Phase::Published);
    assert!(
        fs::read_dir(&fixture.output)
            .unwrap()
            .any(|entry| { fs::read(entry.unwrap().path()).unwrap() == OLD_FILE }),
        "the previously approved file must remain available"
    );
}

// The subprocess remains alive until the parent ends it. Its SQLite connection,
// worker lease and output have the same lifetime as in a running desktop process.
fn fixture_worker_process(root: &Path) -> ! {
    let id = Uuid::parse_str(&std::env::var("DATASTRATUM_EXPORT_TEST_JOB").unwrap()).unwrap();
    let store = Store::open(&root.join("journal")).unwrap();
    let destination =
        Destination::capture(&root.join("output/orders.csv"), ExportFormat::Csv).unwrap();
    let worker = admit(&store, id, destination);
    write_fixture(&worker, Uuid::new_v4());
    ready_until_stopped(root);
}

fn ready_until_stopped(root: &Path) -> ! {
    fs::write(root.join("ready"), b"ready").unwrap();
    thread::sleep(Duration::from_secs(60));
    panic!("the fixture parent did not terminate its worker");
}

struct ChildWorker(Child);

impl ChildWorker {
    fn start(root: &Path, job: Uuid, test: &str) -> Self {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env("DATASTRATUM_EXPORT_TEST_ROOT", root)
            .env("DATASTRATUM_EXPORT_TEST_JOB", job.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut worker = Self(child);
        let deadline = Instant::now() + Duration::from_secs(15);
        while !root.join("ready").is_file() {
            assert!(
                worker.0.try_wait().unwrap().is_none(),
                "fixture process exited before writing"
            );
            assert!(Instant::now() < deadline, "fixture process timed out");
            thread::sleep(Duration::from_millis(10));
        }
        worker
    }
}

impl Drop for ChildWorker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn live_owner_survives_observers_until_process_exit() {
    if let Some(root) = std::env::var_os("DATASTRATUM_EXPORT_TEST_ROOT") {
        fixture_worker_process(Path::new(&root));
    }
    let fixture = Fixture::new();
    let id = Uuid::new_v4();
    let observer = fixture.store();
    let child = ChildWorker::start(
        fixture.temp.path(),
        id,
        "live_owner_survives_observers_until_process_exit",
    );
    let other_process_view = fixture.store();
    let live = current(&other_process_view, id);
    assert_eq!(live.phase, Phase::Streaming);
    assert_eq!(live.rows, "2");
    let destination = fixture.destination("orders.csv");
    let Admission::Existing(duplicate) = observer
        .admit(id, &REQUEST, live.clone(), destination.clone())
        .unwrap()
    else {
        panic!("live process already owns this request");
    };
    assert_eq!(duplicate.session_id, live.session_id);
    let competitor = Uuid::new_v4();
    assert!(
        observer
            .admit(
                competitor,
                &OTHER_REQUEST,
                record(competitor, &destination),
                destination
            )
            .is_err()
    );
    assert_eq!(fs::read(fixture.partial(id)).unwrap(), CSV);
    drop(child);

    assert_eq!(
        observer.replay(id, &REQUEST).unwrap().unwrap().phase,
        Phase::Interrupted,
        "the running observer must reconcile the other process before returning a replay receipt"
    );
    let restarted = fixture.store();
    assert_eq!(current(&restarted, id).phase, Phase::Interrupted);
    assert!(restarted.cleanup(id).is_err());
    assert_eq!(observer.check(id).unwrap().phase, Phase::PartialIdentified);
    assert!(fixture.partial(id).is_file());
    assert_eq!(restarted.cleanup(id).unwrap().phase, Phase::Cleaned);
    assert!(!fixture.partial(id).exists());
    assert!(!fixture.output.join("orders.csv").exists());
    assert_eq!(
        restarted.replay(id, &REQUEST).unwrap().unwrap().phase,
        Phase::Cleaned
    );
    assert_eq!(observer.list().unwrap().len(), 1);
}
