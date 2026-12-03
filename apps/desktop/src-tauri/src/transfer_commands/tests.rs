use super::*;
#[cfg(feature = "fixtures")]
pub(super) mod comparison_flow;
use crate::{editor_commands::test_invoke, native_entry::EntryChoice};
use datastratum_core::{ProfileStorage, WorkbenchContext};
use datastratum_credentials::SecretValue;
use datastratum_profiles::SelectedCa;
use serde_json::{Value, json};
use std::{
    env, fs,
    sync::atomic::{AtomicU32, Ordering},
};
use tauri::{
    Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use tokio::sync::Notify;

#[derive(Default)]
pub(super) struct Hooks {
    pub lost: AtomicU32,
    hold: AtomicU32,
    waiting: AtomicU32,
    release: Notify,
    kill: AtomicU32,
    before_insert_loss: AtomicU32,
}
impl Hooks {
    pub async fn before_stage(&self, ordinal: u32) {
        if self.hold.load(Ordering::SeqCst) == ordinal + 1 {
            self.waiting.store(ordinal + 1, Ordering::SeqCst);
            self.release.notified().await;
        }
    }
    pub fn lose_before_insert(&self, ordinal: u32) -> bool {
        self.before_insert_loss.load(Ordering::SeqCst) == ordinal + 1
    }
    pub fn lose_terminal(&self, ordinal: u32) -> bool {
        self.lost.load(Ordering::SeqCst) == ordinal + 1
    }
    pub async fn before_commit(&self, ordinal: u32, writer: u32) {
        if self.kill.load(Ordering::SeqCst) == ordinal + 1 {
            let root = std::path::PathBuf::from(env::var("DS_TRANSFER_TEST_DIR").unwrap());
            fs::write(root.join("writer"), writer.to_string()).unwrap();
            tokio::time::timeout(Duration::from_secs(40), async {
                while !root.join("killed").exists() {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            })
            .await
            .expect("fixture did not terminate the bound writer");
        }
    }
}
struct Desktop {
    app: tauri::App<MockRuntime>,
    window: WebviewWindow<MockRuntime>,
}
fn envs(name: &str) -> String {
    env::var(name).unwrap()
}
impl Desktop {
    fn new(dir: &Path) -> Self {
        let ca = fs::read(envs("DS_TLS_FIXTURE_CA")).unwrap();
        let app = mock_builder()
            .manage(Profiles::with_fixture_ca(dir.into(), ca))
            .manage(crate::workspaces::Workspaces::single_with_mongo(
                Workbench::new(None),
                crate::mongo_browser::MongoBrowser::new(None),
            ))
            .manage(Transfers::open(dir))
            .manage(comparison::Comparisons::default())
            .invoke_handler(tauri::generate_handler![
                comparison::customer_compare_open,
                comparison::customer_compare_start,
                comparison::customer_compare_status,
                comparison::customer_compare_cancel,
                comparison::customer_compare_close,
                transfer_open,
                transfer_tables,
                transfer_prepare,
                transfer_start,
                transfer_stop,
                transfer_resume,
                transfer_status,
                transfer_verify,
                transfer_close
            ])
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self { app, window }
    }
    fn call(&self, cmd: &str, args: Value) -> Value {
        test_invoke(&self.window, cmd, args).unwrap_or_else(|e| panic!("{cmd}: {e}"))
    }
    fn profile(&self, engine: ProfileEngine, existing: Option<Uuid>) -> (Uuid, u32) {
        self.profile_as(engine, existing, "ds_transfer")
    }
    fn profile_as(
        &self,
        engine: ProfileEngine,
        existing: Option<Uuid>,
        mysql_user: &'static str,
    ) -> (Uuid, u32) {
        block_on(self.app.state::<Profiles>().run(move |r| {
            let view = r.open_engine(existing, Some(engine))?;
            let draft = uuid(&view.draft_id)?;
            let mut fields = view.fields;
            if existing.is_none() {
                let pg = engine == ProfileEngine::Postgresql;
                fields.name = if pg {
                    "Transfer source"
                } else {
                    "Transfer destination"
                }
                .into();
                fields.host = "localhost".into();
                fields.storage = ProfileStorage::Session;
                fields.environment = ProfileEnvironment::Staging;
                fields.port = envs(if pg {
                    "DS_TLS_FIXTURE_PORT"
                } else {
                    "DS_MYSQL_FIXTURE_PORT"
                })
                .parse()
                .unwrap();
                fields.database = if pg {
                    "postgres"
                } else {
                    "datastratum_fixture"
                }
                .into();
                fields.username = if pg { "ds_reader" } else { mysql_user }.into();
                if !pg {
                    fields = r
                        .select_ca(
                            draft,
                            fields,
                            SelectedCa::read(Path::new(&envs("DS_TLS_FIXTURE_CA"))).unwrap(),
                        )?
                        .fields;
                }
            }
            let entry = r.accept_entry(
                draft,
                fields.clone(),
                Some(EntryChoice {
                    secret: SecretValue::new(envs("DS_TRANSFER_FIXTURE_PASSWORD").into_bytes()),
                    storage: ProfileStorage::Session,
                }),
            )?;
            let saved = if existing.is_some() {
                entry
            } else {
                r.save(draft, fields)?
            };
            Ok((uuid(saved.profile_id.as_deref().unwrap())?, saved.revision))
        }))
        .unwrap()
    }
    fn table(&self, owner: (Uuid, u32)) -> (String, String) {
        block_on(async {
            let profiles = self.app.state::<Profiles>();
            let w = self.app.state::<crate::workspaces::Workspaces>().sole();
            let m = profiles
                .run(move |r| r.saved_material(owner))
                .await
                .unwrap();
            let fields = m.fields.clone();
            let live = m.connect(profiles.fixture_ca()).await.unwrap();
            let WorkbenchContext::Connected { target } = w
                .connect_saved(live, owner, fields, &profiles)
                .await
                .unwrap()
            else {
                panic!()
            };
            let id = w
                .open_table(
                    uuid(&target.session_id).unwrap(),
                    Uuid::new_v4(),
                    "public",
                    "customers",
                )
                .await
                .unwrap()
                .tab_id;
            (target.session_id, id)
        })
    }
    fn poll(&self, id: &Value) -> Value {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let s = self.call("transfer_status", json!({"id":id}));
            if !matches!(s["phase"].as_str(), Some("running" | "stopping")) {
                return s;
            }
            assert!(Instant::now() < deadline, "worker remained active");
            std::thread::sleep(Duration::from_millis(45));
        }
    }
}
#[test]
#[ignore = "Run apps/desktop/src-tauri/tests/customer_transfer_recovery.py"]
fn live_transfer_resume_reconciles_only_verified_chunks() {
    let state = tempfile::tempdir().unwrap();
    let d = Desktop::new(state.path());
    let pg = d.profile(ProfileEngine::Postgresql, None);
    let my = d.profile(ProfileEngine::Mysql, None);
    let (session, tab) = d.table(pg);
    let entry = d.call("transfer_open", json!({"sessionId":session,"tabId":tab}));
    assert_eq!(entry["destinations"][0]["profileId"], my.0.to_string());
    let opts = json!({"sessionId":session,"tabId":tab,"destinationId":my.0.to_string(),"destinationRevision":my.1,"after":null});
    assert!(
        d.call("transfer_tables", opts.clone())["tables"]
            .as_array()
            .unwrap()
            .contains(&json!("customers"))
    );
    let mut prep = opts;
    prep["table"] = json!("customers");
    prep["storeUtc"] = json!(false);
    let mapping = d.call("transfer_prepare", prep.clone());
    assert_eq!(mapping["phase"], "mapping", "{}", mapping["message"]);
    assert!(mapping["approvalId"].is_null());
    prep["storeUtc"] = json!(true);
    let checked = d.call("transfer_prepare", prep.clone());
    assert_eq!(checked["phase"], "ready", "{}", checked["message"]);
    assert_eq!(checked["rows"], 2007);
    assert_eq!(checked["chunks"], 3);
    assert_eq!(checked["existingRows"], 1);
    let id = checked["id"].clone();
    let hooks = d.app.state::<Transfers>().hooks.clone();
    hooks.hold.store(1, Ordering::SeqCst);
    d.call(
        "transfer_start",
        json!({"id":id,"approvalId":checked["approvalId"]}),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while hooks.waiting.load(Ordering::SeqCst) != 1 {
        assert!(
            Instant::now() < deadline,
            "{}",
            d.call("transfer_status", json!({"id":id}))["message"]
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    d.call("transfer_stop", json!({"id":id}));
    hooks.release.notify_one();
    let paused = d.poll(&id);
    assert_eq!(paused["phase"], "paused", "{}", paused["message"]);
    assert_eq!(paused["acknowledgedRows"], 1000);
    let ready = d.call("transfer_verify", json!({"id":id}));
    assert_eq!(ready["phase"], "resumable", "{}", ready["message"]);
    d.call("transfer_close", json!({"id":id}));
    let expired = d.call(
        "transfer_resume",
        json!({"id":id,"approvalId":ready["approvalId"]}),
    );
    assert_eq!(expired["phase"], "paused");
    assert!(expired["approvalId"].is_null());
    let ready = d.call("transfer_verify", json!({"id":id}));
    assert_eq!(ready["phase"], "resumable");
    hooks.lost.store(2, Ordering::SeqCst);
    d.call(
        "transfer_resume",
        json!({"id":id,"approvalId":ready["approvalId"]}),
    );
    let unknown = d.poll(&id);
    assert_eq!(unknown["phase"], "unknown", "{}", unknown["message"]);
    assert_eq!(unknown["acknowledgedRows"], 1000);
    drop(d);
    let d = Desktop::new(state.path());
    assert_eq!(d.profile(ProfileEngine::Postgresql, Some(pg.0)), pg);
    assert_eq!(d.profile(ProfileEngine::Mysql, Some(my.0)), my);
    let (session, tab) = d.table(pg);
    let entry = d.call("transfer_open", json!({"sessionId":session,"tabId":tab}));
    assert_eq!(entry["receipts"][0]["id"], id);
    let mut observed = d.call("transfer_verify", json!({"id":id}));
    let deadline = Instant::now() + Duration::from_secs(15);
    while observed["phase"] == "writer_active" && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        observed = d.call("transfer_verify", json!({"id":id}));
    }
    assert_eq!(observed["phase"], "resumable", "{}", observed["message"]);
    assert_eq!(observed["observedRows"], 1000);
    assert_eq!(observed["unknownAttempts"], 1);
    assert_eq!(observed["recovery"]["chunk"], 2);
    assert_eq!(observed["recovery"]["matched"], 1000);
    assert_eq!(observed["recovery"]["missing"], 0);
    assert_eq!(observed["recovery"]["different"], 0);
    assert_eq!(observed["acknowledgedRows"], 1000);
    let hooks = d.app.state::<Transfers>().hooks.clone();
    hooks.kill.store(3, Ordering::SeqCst);
    d.call(
        "transfer_resume",
        json!({"id":id,"approvalId":observed["approvalId"]}),
    );
    let dead = d.poll(&id);
    assert_eq!(dead["phase"], "unknown", "{}", dead["message"]);
    hooks.kill.store(0, Ordering::SeqCst);
    let absent = d.call("transfer_verify", json!({"id":id}));
    assert_eq!(absent["phase"], "retryable", "{}", absent["message"]);
    assert_eq!(absent["unknownAttempts"], 2);
    assert_eq!(absent["recovery"]["chunk"], 3);
    assert_eq!(absent["recovery"]["matched"], 0);
    assert_eq!(absent["recovery"]["missing"], 7);
    d.call(
        "transfer_resume",
        json!({"id":id,"approvalId":absent["approvalId"]}),
    );
    let done = d.poll(&id);
    assert_eq!(done["phase"], "transferred", "{}", done["message"]);
    let proof = d.call("transfer_verify", json!({"id":id}));
    assert_eq!(proof["phase"], "verified", "{}", proof["message"]);
    assert_eq!(proof["proof"]["matched"], 2007);
    assert_eq!(proof["proof"]["destinationOnly"], 1);
    assert_eq!(proof["proof"]["destinationOnlyUnchanged"], true);
    assert_eq!(proof["observedRows"], 1000);
    assert_eq!(proof["unknownAttempts"], 2);
    assert_eq!(proof["recovery"]["missing"], 7);
    assert_eq!(proof["acknowledgedRows"], 1007);
    prep["tabId"] = json!(tab);
    prep["sessionId"] = json!(session);
    let duplicate = d.call("transfer_prepare", prep.clone());
    assert_eq!(duplicate["phase"], "ready", "{}", duplicate["message"]);
    d.call(
        "transfer_start",
        json!({"id":duplicate["id"],"approvalId":duplicate["approvalId"]}),
    );
    let conflict = d.poll(&duplicate["id"]);
    assert_eq!(conflict["phase"], "conflict", "{}", conflict["message"]);
    assert_eq!(conflict["nativeCode"], 1062);
    assert_eq!(conflict["sqlstate"], "23000");
    assert!(!conflict["conflict"].is_null());
    // All source keys already exist with identical content. If the host exits before
    // even sending the INSERT, those rows cannot be credited to its interrupted run.
    hooks.before_insert_loss.store(1, Ordering::SeqCst);
    let early = d.call("transfer_prepare", prep.clone());
    d.call(
        "transfer_start",
        json!({"id":early["id"],"approvalId":early["approvalId"]}),
    );
    assert_eq!(d.poll(&early["id"])["phase"], "unknown");
    let precommit = d.call("transfer_verify", json!({"id":early["id"]}));
    assert_eq!(precommit["phase"], "conflict", "{}", precommit["message"]);
    assert_eq!(precommit["unknownAttempts"], 0);
    assert_eq!(precommit["observedRows"], 0);
    hooks.before_insert_loss.store(0, Ordering::SeqCst);
    // Another transaction changes an acknowledged range while a different chunk
    // has a missing terminal receipt. Its exact effects can still be settled.
    prep["table"] = json!("earlier_drift");
    let original = d.call("transfer_prepare", prep.clone());
    assert_eq!(original["phase"], "ready", "{}", original["message"]);
    hooks.lost.store(2, Ordering::SeqCst);
    d.call(
        "transfer_start",
        json!({"id":original["id"],"approvalId":original["approvalId"]}),
    );
    assert_eq!(d.poll(&original["id"])["phase"], "unknown");
    barrier("earlier");
    let changed = d.call("transfer_verify", json!({"id":original["id"]}));
    assert_eq!(changed["phase"], "different", "{}", changed["message"]);
    assert!(changed["approvalId"].is_null());
    assert_eq!(changed["observedRows"], 1000);
    assert_eq!(changed["proof"]["different"], 1);
    assert_eq!(changed["recovery"]["matched"], 1000);
    assert_eq!(changed["unknownAttempts"], 1);
    assert!(
        d.app
            .state::<Transfers>()
            .ledger()
            .unwrap()
            .read(uuid(original["id"].as_str().unwrap()).unwrap())
            .unwrap()
            .pending
            .is_none()
    );
    prep["table"] = json!("source_drift");
    let original = d.call("transfer_prepare", prep);
    assert_eq!(original["phase"], "ready", "{}", original["message"]);
    d.call(
        "transfer_start",
        json!({"id":original["id"],"approvalId":original["approvalId"]}),
    );
    assert_eq!(d.poll(&original["id"])["phase"], "unknown");
    barrier("source");
    let changed = d.call("transfer_verify", json!({"id":original["id"]}));
    assert_eq!(changed["phase"], "different", "{}", changed["message"]);
    assert!(changed["approvalId"].is_null());
    assert!(changed["proof"].is_null());
    assert_eq!(changed["recovery"]["different"], 1000);
    assert_eq!(changed["recovery"]["missing"], 0);
    assert_eq!(changed["unknownAttempts"], 1);
}

fn barrier(label: &str) {
    let root = std::path::PathBuf::from(envs("DS_TRANSFER_TEST_DIR"));
    fs::write(root.join(format!("{label}-ready")), b"fixture").unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    while !root.join(format!("{label}-done")).exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(40));
    }
}
