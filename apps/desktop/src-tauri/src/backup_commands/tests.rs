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
                backup_verify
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
                f.port = env::var("DS_TLS_FIXTURE_PORT").unwrap().parse().unwrap();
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
    store.save(&r).unwrap();
    assert_eq!(b.status(id).unwrap().phase, Phase::Blocked);
    assert_eq!(a.status(id).unwrap().phase, Phase::Ready);
    let lease = store.lease(id).unwrap();
    r.status.phase = Phase::Restoring;
    r.status.approval_id = None;
    r.held = true;
    store.save(&r).unwrap();
    assert!(b.ledger().unwrap().lease(id).is_err());
    let mut conflicting = r.clone();
    conflicting.status.id = Uuid::new_v4().to_string();
    assert!(matches!(store.save(&conflicting),Err(e) if e.contains("unverified restore")));
    drop(lease);
    assert_eq!(b.status(id).unwrap().phase, Phase::Failed);
    assert!(!b.status(id).unwrap().unknown_outcome);
    r.commit_possible = true;
    r.status.exit_code = Some(0);
    store.save(&r).unwrap();
    let unknown = b.status(id).unwrap();
    assert_eq!(unknown.phase, Phase::Unknown);
    assert!(unknown.unknown_outcome);
    assert_eq!(unknown.exit_code, Some(0));
    // Page past a full set of local receipts without reusing a cursor across profiles.
    r.held = false;
    for _ in 0..55 {
        r.status.id = Uuid::new_v4().to_string();
        r.status.phase = Phase::Blocked;
        store.save(&r).unwrap();
    }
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
