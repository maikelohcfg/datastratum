use super::*;
use crate::{editor_commands::test_invoke, native_entry::EntryChoice};
use datastratum_core::{ProfileEngine, ProfileEnvironment, ProfileStorage, WorkbenchContext};
use datastratum_credentials::SecretValue;
use serde_json::{Value, json};
use std::{env, fs, thread, time::Instant};
use tauri::{
    Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};

struct Desktop {
    app: tauri::App<MockRuntime>,
    window: WebviewWindow<MockRuntime>,
}
impl Desktop {
    fn new(dir: &Path) -> Self {
        let app = mock_builder()
            .manage(Profiles::with_fixture_ca(
                dir.to_owned(),
                fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
            ))
            .manage(Backups::open(dir))
            .manage(crate::workbench_windows::WorkbenchWindows::default())
            .manage(crate::schedules::Schedules::new(dir.join("schedules")))
            .manage(crate::workspaces::Workspaces::single_with_mongo(
                Workbench::new(None),
                crate::mongo_browser::MongoBrowser::new(None),
            ))
            .invoke_handler(tauri::generate_handler![
                backup_open,
                backup_start,
                backup_prepare,
                backup_restore,
                backup_status,
                backup_stop,
                backup_verify,
                backup_verify_through
            ])
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self { app, window }
    }
    fn call(&self, command: &str, args: Value) -> Value {
        test_invoke(&self.window, command, args).unwrap_or_else(|e| panic!("{command}: {e}"))
    }
    fn profile(&self, db: &'static str, user: &'static str, existing: Option<Uuid>) -> (Uuid, u32) {
        let port = env::var("DS_TLS_FIXTURE_PORT").unwrap().parse().unwrap();
        self.profile_at(db, user, existing, port)
    }
    fn profile_at(
        &self,
        db: &'static str,
        user: &'static str,
        existing: Option<Uuid>,
        port: u16,
    ) -> (Uuid, u32) {
        block_on(self.app.state::<Profiles>().run(move |r| {
            let v = r.open_engine(existing, Some(ProfileEngine::Postgresql))?;
            let id = uuid(&v.draft_id)?;
            let mut f = v.fields;
            if existing.is_none() {
                f.name = db.into();
                f.host = "localhost".into();
                f.database = db.into();
                f.username = user.into();
                f.storage = ProfileStorage::Session;
                f.environment = ProfileEnvironment::Staging;
                f.port = port;
            }
            let v = r.accept_entry(
                id,
                f.clone(),
                Some(EntryChoice {
                    secret: SecretValue::new(env::var("DS_BACKUP_PASSWORD").unwrap().into_bytes()),
                    storage: ProfileStorage::Session,
                }),
            )?;
            let v = if existing.is_none() {
                r.save(id, f)?
            } else {
                v
            };
            Ok((uuid(v.profile_id.as_deref().unwrap())?, v.revision))
        }))
        .unwrap()
    }
    /// Change a saved field other than the name, which changes the profile's
    /// connection identity and its revision.
    fn develop(&self, id: Uuid) -> (Uuid, u32) {
        block_on(self.app.state::<Profiles>().run(move |r| {
            let v = r.open_engine(Some(id), Some(ProfileEngine::Postgresql))?;
            let draft = uuid(&v.draft_id)?;
            let mut f = v.fields;
            f.environment = ProfileEnvironment::Development;
            r.accept_entry(
                draft,
                f.clone(),
                Some(EntryChoice {
                    secret: SecretValue::new(env::var("DS_BACKUP_PASSWORD").unwrap().into_bytes()),
                    storage: ProfileStorage::Session,
                }),
            )?;
            let v = r.save(draft, f)?;
            Ok((uuid(v.profile_id.as_deref().unwrap())?, v.revision))
        }))
        .unwrap()
    }
    fn connect(&self, owner: (Uuid, u32)) -> String {
        block_on(async {
            let p = self.app.state::<Profiles>();
            let m = p.run(move |r| r.saved_material(owner)).await.unwrap();
            let f = m.fields.clone();
            let live = m.connect(p.fixture_ca()).await.unwrap();
            let WorkbenchContext::Connected { target } = self
                .app
                .state::<crate::workspaces::Workspaces>()
                .sole()
                .connect_saved(live, owner, f, &p)
                .await
                .unwrap()
            else {
                panic!()
            };
            target.session_id
        })
    }
    fn choose(&self, session: &str, path: PathBuf) -> BackupStatus {
        block_on(select(
            &self.app.state::<Backups>(),
            &self.app.state::<crate::workspaces::Workspaces>().sole(),
            &self.app.state::<Profiles>(),
            session,
            path,
        ))
        .unwrap()
    }
    fn done(&self, id: &str) -> Value {
        let until = Instant::now() + Duration::from_secs(90);
        loop {
            let s = self.call("backup_status", json!({"id":id}));
            if !["dumping", "restoring", "stopping"].contains(&s["phase"].as_str().unwrap()) {
                return s;
            }
            assert!(Instant::now() < until, "job timed out");
            thread::sleep(Duration::from_millis(60));
        }
    }
    fn prepare(&self, archive: &str, target: (Uuid, u32)) -> Value {
        self.call(
            "backup_prepare",
            json!({"id":archive,"profileId":target.0.to_string(),"revision":target.1}),
        )
    }
}
fn barrier(root: &Path, name: &str) {
    fs::write(root.join(name), []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !root.join(format!("{name}-checked")).exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(80));
    }
}

#[test]
#[ignore = "Run apps/desktop/src-tauri/tests/postgres_backup_restore.py"]
fn live_backup_commands_verify_archived_baseline() {
    let root = PathBuf::from(env::var("DS_BACKUP_TEST_DIR").unwrap());
    let dir = root.join("app");
    let app = Desktop::new(&dir);
    let source = app.profile("orders_dev", "ds_backup", None);
    let target = app.profile("orders_recovery", "ds_restore", None);
    let occupied = app.profile("occupied", "ds_restore", None);
    let session = app.connect(source);
    barrier(&root, "lock-source");
    let start = Instant::now();
    let blocked = app.call("backup_open", json!({"sessionId":session}));
    assert!(blocked["utilities"].is_null(), "{blocked}");
    assert!(
        blocked["message"].as_str().unwrap().contains("55P03"),
        "{blocked}"
    );
    assert!(start.elapsed() < Duration::from_secs(12));
    barrier(&root, "unlock-source");
    // The lock timeout rolled back only the probe. The original Explorer session is reusable.
    let entry = app.call("backup_open", json!({"sessionId":session}));
    assert!(entry["utilities"].is_object(), "{entry}");
    let path = root.join("orders.dump");
    fs::write(&path, b"Existing fixture").unwrap();
    assert_eq!(app.choose(&session, path.clone()).phase, Phase::Blocked);
    assert_eq!(fs::read(&path).unwrap(), b"Existing fixture");
    let path = root.join("archived.dump");
    let choice = app.choose(&session, path.clone());
    assert_eq!(choice.phase, Phase::Selected);
    app.call("backup_start", json!({"id":choice.id}));
    let saved = app.done(&choice.id);
    assert_eq!(saved["phase"], "saved", "{saved}");
    assert_eq!(saved["exitCode"], 0);
    assert_eq!(saved["baselineHash"].as_str().unwrap().len(), 64);
    barrier(&root, "saved");
    assert_eq!(app.prepare(&choice.id, source)["phase"], "blocked");
    assert_eq!(app.prepare(&choice.id, occupied)["phase"], "blocked");
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
    assert_eq!(app.prepare(&choice.id, target)["phase"], "blocked");
    fs::write(&path, bytes).unwrap();
    let review = app.prepare(&choice.id, target);
    assert_eq!(review["phase"], "ready", "{review}");
    let id = review["id"].as_str().unwrap();
    journal_recovery_cases(
        &app.app
            .state::<Backups>()
            .ledger()
            .unwrap()
            .read(uuid(id).unwrap())
            .unwrap(),
    );
    assert!(
        test_invoke(
            &app.window,
            "backup_restore",
            json!({"id":id,"approvalId":Uuid::new_v4().to_string(),"trustedArchiveHash":review["archiveHash"]})
        )
        .is_err()
    );
    let decision = json!({"id":id,"approvalId":review["approvalId"]});
    assert!(test_invoke(&app.window, "backup_restore", decision.clone()).is_err());
    let mut approve = decision;
    approve["trustedArchiveHash"] = json!("unreviewed archive");
    assert!(test_invoke(&app.window, "backup_restore", approve.clone()).is_err());
    approve["trustedArchiveHash"] = review["archiveHash"].clone();
    app.call("backup_restore", approve.clone());
    let restored = app.done(id);
    assert_eq!(restored["phase"], "restored", "{restored}");
    assert!(test_invoke(&app.window, "backup_restore", approve).is_err());
    let verified = app.call("backup_verify", json!({"id":id}));
    assert_eq!(verified["phase"], "verified", "{verified}");
    assert_eq!(verified["unknownOutcome"], false);
    let sampled = verified["baselineSamples"].as_array().unwrap();
    assert_eq!(sampled.len(), 2);
    assert_eq!(verified["targetSamples"], verified["baselineSamples"]);
    assert!(
        sampled
            .iter()
            .any(|t| t["keys"].as_array().unwrap().contains(&json!("[\"102\"]")))
    );
    barrier(&root, "verified");
    drop(app);
    let app = Desktop::new(&dir);
    let recovery = app.profile("orders_recovery", "ds_restore", Some(target.0));
    let target_session = app.connect(recovery);
    let list = app.call("backup_open", json!({"sessionId":target_session}));
    for receipt in [&choice.id[..], id] {
        assert!(
            list["receipts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == receipt && v["source"]["profileId"] == source.0.to_string())
        );
    }
    let mismatch = app.call("backup_verify", json!({"id":id}));
    assert_eq!(mismatch["phase"], "different", "{mismatch}");
    assert!(!mismatch["differences"].as_array().unwrap().is_empty());
    assert!(
        mismatch["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["label"] == "Rows" && c["matched"] == true)
    );
    assert_eq!(mismatch["exitCode"], 0);
}

fn journal_recovery_cases(template: &Record) {
    let temp = tempfile::tempdir().unwrap();
    let a = Backups::open(temp.path());
    let b = Backups::open(temp.path());
    let store = a.ledger().unwrap();
    let mut r = template.clone();
    // Two local instances cannot both consume an approved job or overlap its target.
    r.owner = a.instance.to_string();
    let id = uuid(&r.status.id).unwrap();
    store.save(&mut r).unwrap();
    assert_eq!(b.status(id).unwrap().phase, Phase::Blocked);
    assert_eq!(a.status(id).unwrap().phase, Phase::Ready);
    let lease = store.lease(id).unwrap();
    r.status.phase = Phase::Restoring;
    r.status.approval_id = None;
    r.held = true;
    store.save(&mut r).unwrap();
    assert!(b.ledger().unwrap().lease(id).is_err());
    let mut conflicting = r.clone();
    conflicting.status.id = Uuid::new_v4().to_string();
    assert!(matches!(store.save(&mut conflicting),Err(e) if e.contains("unverified restore")));
    drop(lease);
    assert_eq!(b.status(id).unwrap().phase, Phase::Failed);
    assert!(!b.status(id).unwrap().unknown_outcome);
    r.commit_possible = true;
    r.status.exit_code = Some(0);
    store.save(&mut r).unwrap();
    let unknown = b.status(id).unwrap();
    assert_eq!(unknown.phase, Phase::Unknown);
    assert!(unknown.unknown_outcome);
    assert!(unknown.holds_target);
    // A receipt held by an earlier version was stored without holdsTarget.
    let file = temp.path().join("postgres-backups/receipts.sqlite");
    let raw = rusqlite::Connection::open(&file).unwrap();
    let stripped = raw
        .execute(
            "UPDATE receipt SET body=json_remove(body,'$.status.holdsTarget') WHERE id=?1",
            [id.to_string()],
        )
        .unwrap();
    assert_eq!(stripped, 1);
    let body: String = raw
        .query_row(
            "SELECT body FROM receipt WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!body.contains("holdsTarget"));
    drop(raw);
    assert!(b.status(id).unwrap().holds_target);
    assert_eq!(unknown.exit_code, Some(0));
    // Page past a full set of local receipts without reusing a cursor across profiles.
    r.held = false;
    for _ in 0..55 {
        r.status.id = Uuid::new_v4().to_string();
        r.status.phase = Phase::Blocked;
        store.save(&mut r).unwrap();
    }
    assert!(!b.status(uuid(&r.status.id).unwrap()).unwrap().holds_target);
    let profile = &r.status.source.profile_id;
    let (page, cursor) = store.list(profile, None).unwrap();
    assert_eq!(page.len(), 50);
    let cursor = cursor.unwrap();
    let (last, end) = store.list(profile, Some(&cursor)).unwrap();
    assert_eq!(last.len(), 6);
    assert!(end.is_none());
    assert!(last.iter().all(|s| page.iter().all(|p| s.id != p.id)));
    assert!(
        store
            .list(&Uuid::new_v4().to_string(), Some(&cursor))
            .is_err()
    );
}

/// A failed or unknown restore holds its target until a fresh session observes
/// it. When the saved target profile changes, the operator names a current
/// profile instead; that never releases a target with its writer still active.
#[test]
#[ignore = "Run apps/desktop/src-tauri/tests/postgres_restore_hold.py"]
fn edited_target_profile_releases_a_held_restore_only_after_a_fresh_observation() {
    let root = PathBuf::from(env::var("DS_BACKUP_TEST_DIR").unwrap());
    let app = Desktop::new(&root.join("app"));
    let target = app.profile("orders_recovery", "ds_restore", None);
    let reader = app.profile("orders_recovery", "ds_backup", None);
    assert_ne!(reader.0, target.0);
    let profiles = app.app.state::<Profiles>();
    let backups = app.app.state::<Backups>();
    let store = backups.ledger().unwrap();
    let (endpoint, auth, database, baseline) = block_on(async {
        let (_, endpoint, auth, _) = profile(&profiles, target.0, Some(target.1)).await.unwrap();
        let mut db = open_connection(&profiles, &endpoint, &auth, false, false)
            .await
            .unwrap();
        let database = pg::probe(&mut db.live.session).await.unwrap();
        let blank = pg::Archive {
            path: root.join("absent.dump"),
            bytes: 0,
            sha256: String::new(),
            origin: database.clone(),
            baseline: pg::Manifest::default(),
        };
        let seen = pg::verify(&mut db.live.session, &database, &blank)
            .await
            .unwrap();
        (endpoint, auth, database, seen.actual)
    });
    let status = |id: Uuid, operation, phase| BackupStatus {
        id: id.to_string(),
        operation,
        archive_id: None,
        phase,
        stage: String::new(),
        source: endpoint.clone(),
        target: None,
        archive_path: String::new(),
        archive_bytes: None,
        archive_hash: None,
        baseline_hash: None,
        utilities: None,
        estimated_bytes: None,
        approval_id: None,
        message: String::new(),
        exit_code: None,
        sqlstate: None,
        unknown_outcome: false,
        holds_target: false,
        updated_ms: now().to_string(),
        checks: vec![],
        differences: vec![],
        baseline_samples: vec![],
        target_samples: vec![],
    };
    let archive_id = Uuid::new_v4();
    let mut archived = Record {
        status: status(archive_id, Op::Backup, Phase::Saved),
        source_session: String::new(),
        source_auth: auth.clone(),
        origin: database.clone(),
        tools: pg::Utilities {
            dump: "/absent/pg_dump".into(),
            restore: "/absent/pg_restore".into(),
            version: "fixture".into(),
            major: database.major,
        },
        path: root.join("absent.dump"),
        archive: Some(pg::Archive {
            path: root.join("absent.dump"),
            bytes: 0,
            sha256: String::new(),
            origin: database.clone(),
            baseline,
        }),
        target_auth: None,
        target: None,
        owner: String::new(),
        held: false,
        commit_possible: false,
    };
    store.save(&mut archived).unwrap();
    let id = Uuid::new_v4();
    let mut held = archived.clone();
    held.archive = None;
    held.status = status(id, Op::Restore, Phase::Unknown);
    held.status.archive_id = Some(archive_id.to_string());
    held.status.target = Some(endpoint.clone());
    held.status.unknown_outcome = true;
    held.target_auth = Some(auth);
    held.target = Some(database);
    held.held = true;
    held.commit_possible = true;
    store.save(&mut held).unwrap();
    let overlapping = || {
        let mut next = held.clone();
        next.status.id = Uuid::new_v4().to_string();
        store.save(&mut next)
    };
    assert!(matches!(overlapping(), Err(e) if e.contains("unverified restore")));

    let unrelated = test_invoke(
        &app.window,
        "backup_verify_through",
        json!({"id":archive_id,"profileId":target.0.to_string(),"revision":target.1}),
    )
    .unwrap_err();
    assert!(
        unrelated.as_str().unwrap().contains("no restore outcome"),
        "{unrelated}"
    );
    let edited = app.develop(target.0);
    assert_ne!(edited.1, target.1);
    // The receipt's own profile no longer matches, so ordinary verification
    // cannot observe the target and the hold remains.
    let stale = app.call("backup_verify", json!({"id":id}));
    assert_eq!(stale["phase"], "unavailable", "{stale}");
    assert_eq!(stale["message"], STALE);
    assert!(store.read(id).unwrap().held);
    let through = |owner: (Uuid, u32)| {
        test_invoke(
            &app.window,
            "backup_verify_through",
            json!({"id":id,"profileId":owner.0.to_string(),"revision":owner.1}),
        )
    };
    assert_eq!(through(target).unwrap_err(), json!(STALE));
    // Another role on the same database does not identify the restore target.
    let other_role = through(reader).unwrap();
    assert_eq!(other_role["phase"], "unavailable", "{other_role}");
    assert!(store.read(id).unwrap().held);
    assert_eq!(store.read(id).unwrap().target_auth, held.target_auth);

    fs::write(root.join("writer-id"), id.to_string()).unwrap();
    barrier(&root, "writer-active");
    let active = through(edited).unwrap();
    assert_eq!(active["phase"], "writer_active", "{active}");
    assert!(store.read(id).unwrap().held);
    assert!(matches!(overlapping(), Err(e) if e.contains("unverified restore")));
    barrier(&root, "writer-ended");

    let released = through(edited).unwrap();
    assert_eq!(released["phase"], "verified", "{released}");
    assert_eq!(released["unknownOutcome"], true);
    let receipt = store.read(id).unwrap();
    assert!(!receipt.held);
    assert_eq!(
        receipt.status.target.as_ref().unwrap().revision,
        edited.1,
        "later checks use the profile that observed the target"
    );
    assert_eq!(
        app.call("backup_verify", json!({"id":id}))["phase"],
        "verified"
    );
    overlapping().unwrap();
}

/// This process's `pg_dump` child, once it has started.
fn dump_child() -> Option<u32> {
    let out = std::process::Command::new("pgrep")
        .args(["-P", &std::process::id().to_string(), "-x", "pg_dump"])
        .output()
        .ok()?;
    String::from_utf8(out.stdout)
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}
/// Whether a process runs: a zombie waiting to be reaped has ended.
fn running(pid: u32) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|out| {
            let stat = String::from_utf8_lossy(&out.stdout);
            let stat = stat.trim();
            !stat.is_empty() && !stat.starts_with('Z')
        })
}

#[test]
#[ignore = "Run apps/desktop/src-tauri/tests/postgres_backup_exit.py"]
fn live_exit_stops_a_dump_held_behind_a_lock() {
    let root = PathBuf::from(env::var("DS_BACKUP_TEST_DIR").unwrap());
    let app = Desktop::new(&root.join("app"));
    let source = app.profile("orders_dev", "ds_backup", None);
    let session = app.connect(source);
    let entry = app.call("backup_open", json!({"sessionId":session}));
    assert!(entry["utilities"].is_object(), "{entry}");
    let choice = app.choose(&session, root.join("held.dump"));
    assert_eq!(choice.phase, Phase::Selected);
    app.call("backup_start", json!({"id":choice.id}));
    // The harness's pg_dump gate marks its start, after the backup snapshot has taken
    // its share locks, and waits before it runs the real pg_dump.
    let until = Instant::now() + Duration::from_secs(60);
    while !root.join("dump-started").exists() {
        assert!(Instant::now() < until, "pg_dump never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    // The fixture queues an ACCESS EXCLUSIVE lock behind the snapshot's share lock and
    // opens the gate. pg_dump's own lock request then waits behind it and writes nothing.
    barrier(&root, "queue-lock");
    barrier(&root, "dump-waiting");
    let pid = dump_child().expect("pg_dump runs as this process's child");
    assert!(running(pid));
    // Quitting asks first: the running backup is counted natively.
    assert!(crate::workbench_windows::exit_held(app.app.handle()));
    crate::workbench_windows::changes::confirm_shown(app.app.handle());
    println!("quitting with pg_dump {pid} waiting asks first");
    let started = Instant::now();
    crate::workbench_windows::exiting(app.app.handle());
    let exited = started.elapsed();
    // The app would end here. Nothing of the backup may outlive it.
    assert!(!running(pid), "pg_dump {pid} outlived the exit");
    assert!(exited < Duration::from_millis(2500), "{exited:?}");
    let status = app.call("backup_status", json!({"id":choice.id}));
    assert_eq!(status["phase"], "incomplete", "{status}");
    println!(
        "exit returned after {exited:?}; pg_dump {pid} ended; receipt {}: {}",
        status["stage"], status["message"]
    );
    barrier(&root, "exited");
}

/// Stop a desktop backup after its connection went silent, while the harness's gate holds
/// pg_dump. Either of the dump step's two stop watchers may see the Stop first. The job
/// ends incomplete within its bounds and no longer counts as running.
#[cfg(feature = "fixtures")]
#[test]
#[ignore = "Run apps/desktop/src-tauri/tests/postgres_backup_silent.py"]
fn live_stop_ends_a_backup_whose_connection_went_silent() {
    use crate::silent_proxy::SilentProxy;
    use std::net::SocketAddr;
    let root = PathBuf::from(env::var("DS_BACKUP_TEST_DIR").unwrap());
    let port = env::var("DS_TLS_FIXTURE_PORT").unwrap().parse().unwrap();
    let proxy = SilentProxy::start(SocketAddr::from(([127, 0, 0, 1], port)));
    let app = Desktop::new(&root.join("app"));
    let source = app.profile_at("orders_dev", "ds_backup", None, proxy.port);
    let session = app.connect(source);
    let entry = app.call("backup_open", json!({"sessionId":session}));
    assert!(entry["utilities"].is_object(), "{entry}");
    let choice = app.choose(&session, root.join("silent.dump"));
    assert_eq!(choice.phase, Phase::Selected);
    app.call("backup_start", json!({"id":choice.id}));
    // The gate marks pg_dump's start, after the backup's snapshot and its session's share
    // locks, and holds it there.
    let until = Instant::now() + Duration::from_secs(60);
    while !root.join("dump-started").exists() {
        assert!(Instant::now() < until, "pg_dump never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    proxy.silence();
    let started = Instant::now();
    let stopping = app.call("backup_stop", json!({"id":choice.id}));
    println!("Stop with the connection silent: {}", stopping["phase"]);
    let running = || {
        !app.app
            .state::<Backups>()
            .running
            .lock()
            .unwrap()
            .is_empty()
    };
    let status = loop {
        let status = app.call("backup_status", json!({"id":choice.id}));
        if !["dumping", "stopping"].contains(&status["phase"].as_str().unwrap()) && !running() {
            break status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the stopped backup did not end: {status}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    println!(
        "the backup ended {:?} after Stop: {}: {}",
        started.elapsed(),
        status["stage"],
        status["message"]
    );
    assert_eq!(status["phase"], "incomplete", "{status}");
    assert!(!crate::workbench_windows::exit_held(app.app.handle()));
    barrier(&root, "stopped");
}

/// Verification of a restore target whose connection went silent while `pg::verify`'s
/// comparison waited for a table lock the harness holds (through a view's definition; the
/// probe before it, with its own 8-second bound, does not touch that table). `pg::verify`
/// has no bound of its own: the desktop's `INSPECTION_DEADLINE` ends it, drops its
/// read-only transaction with its dedicated session, and records the target as
/// unavailable.
#[cfg(feature = "fixtures")]
#[test]
#[ignore = "Run apps/desktop/src-tauri/tests/postgres_verify_silent.py"]
fn verification_on_a_silent_connection_ends_at_the_inspection_deadline() {
    use crate::silent_proxy::SilentProxy;
    use std::net::SocketAddr;
    let root = PathBuf::from(env::var("DS_BACKUP_TEST_DIR").unwrap());
    let port = env::var("DS_TLS_FIXTURE_PORT").unwrap().parse().unwrap();
    let proxy = SilentProxy::start(SocketAddr::from(([127, 0, 0, 1], port)));
    let app = Desktop::new(&root.join("app"));
    let target = app.profile_at("orders_dev", "ds_restore", None, proxy.port);
    let profiles = app.app.state::<Profiles>();
    let backups = app.app.state::<Backups>();
    let store = backups.ledger().unwrap();
    let (endpoint, auth, database, baseline) = block_on(async {
        let (_, endpoint, auth, _) = profile(&profiles, target.0, Some(target.1)).await.unwrap();
        let mut db = open_connection(&profiles, &endpoint, &auth, false, false)
            .await
            .unwrap();
        let database = pg::probe(&mut db.live.session).await.unwrap();
        let blank = pg::Archive {
            path: root.join("absent.dump"),
            bytes: 0,
            sha256: String::new(),
            origin: database.clone(),
            baseline: pg::Manifest::default(),
        };
        let seen = pg::verify(&mut db.live.session, &database, &blank)
            .await
            .unwrap();
        (endpoint, auth, database, seen.actual)
    });
    let archive_id = Uuid::new_v4();
    let status = |id: Uuid, operation, phase| BackupStatus {
        id: id.to_string(),
        operation,
        archive_id: None,
        phase,
        stage: String::new(),
        source: endpoint.clone(),
        target: None,
        archive_path: String::new(),
        archive_bytes: None,
        archive_hash: None,
        baseline_hash: None,
        utilities: None,
        estimated_bytes: None,
        approval_id: None,
        message: String::new(),
        exit_code: None,
        sqlstate: None,
        unknown_outcome: false,
        holds_target: false,
        updated_ms: now().to_string(),
        checks: vec![],
        differences: vec![],
        baseline_samples: vec![],
        target_samples: vec![],
    };
    let mut archived = Record {
        status: status(archive_id, Op::Backup, Phase::Saved),
        source_session: String::new(),
        source_auth: auth.clone(),
        origin: database.clone(),
        tools: pg::Utilities {
            dump: "/absent/pg_dump".into(),
            restore: "/absent/pg_restore".into(),
            version: "fixture".into(),
            major: database.major,
        },
        path: root.join("absent.dump"),
        archive: Some(pg::Archive {
            path: root.join("absent.dump"),
            bytes: 0,
            sha256: String::new(),
            origin: database.clone(),
            baseline,
        }),
        target_auth: None,
        target: None,
        owner: String::new(),
        held: false,
        commit_possible: false,
    };
    store.save(&mut archived).unwrap();
    let id = Uuid::new_v4();
    let mut restored = archived.clone();
    restored.archive = None;
    restored.status = status(id, Op::Restore, Phase::Unknown);
    restored.status.archive_id = Some(archive_id.to_string());
    restored.status.target = Some(endpoint.clone());
    restored.status.unknown_outcome = true;
    restored.target_auth = Some(auth);
    restored.target = Some(database);
    restored.held = true;
    restored.commit_possible = true;
    store.save(&mut restored).unwrap();

    // The harness takes an ACCESS EXCLUSIVE lock on the table behind a seeded view, and
    // says when a statement of the verification waits for it. The proxy then goes silent: the
    // statement's 4-second lock timeout is never heard.
    barrier(&root, "lock");
    let silencer = {
        let root = root.clone();
        let proxy = std::sync::Arc::new(proxy);
        let silence = std::sync::Arc::clone(&proxy);
        thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(60);
            while !root.join("verify-waiting").exists() {
                assert!(Instant::now() < until, "verification never waited");
                thread::sleep(Duration::from_millis(10));
            }
            silence.silence();
            println!("the verification waits on the harness's lock; the proxy is silent");
            proxy
        })
    };
    let started = Instant::now();
    let verified = app.call("backup_verify", json!({"id":id}));
    let took = started.elapsed();
    let _proxy = silencer.join().unwrap();
    println!(
        "verification ended after {took:?}: {}: {}",
        verified["phase"], verified["message"]
    );
    assert_eq!(verified["phase"], "unavailable", "{verified}");
    assert_eq!(
        verified["message"],
        "Fresh verification timed out. Check the target again."
    );
    assert!(
        took >= INSPECTION_DEADLINE && took < INSPECTION_DEADLINE + Duration::from_secs(5),
        "{took:?}"
    );
    assert!(store.read(id).unwrap().held);
    barrier(&root, "verified");
}

/// The exit's gate on backups and restores. A job listed before the exit's snapshot is
/// stopped by it, and the exit waits for it to end. Once the snapshot is taken, a backup or
/// restore reaching its listing is refused, which `launch` does before it records the
/// start or runs `pg_dump` or `pg_restore`, so nothing has been sent to the database.
#[test]
fn a_backup_or_restore_reaching_its_start_after_the_exits_snapshot_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let backups = Backups::open(dir.path());
    let early = Uuid::new_v4();
    let (stop, entries) = backups.list(early, "main", true).unwrap();
    assert_eq!(backups.running_jobs(), vec![(early, "main".to_owned())]);
    let ended = backups.stop_for_exit();
    assert!(
        stop.load(Ordering::Acquire),
        "the exit did not stop the restore listed before it"
    );
    drop(entries);
    block_on(ended);
    for (restore, refusal) in [
        (false, worker::NOT_STARTED_BACKUP),
        (true, worker::NOT_STARTED_RESTORE),
    ] {
        let refused = backups.list(Uuid::new_v4(), "main", restore).err();
        assert_eq!(refused.as_deref(), Some(refusal));
    }
    assert!(backups.running_jobs().is_empty());
}
