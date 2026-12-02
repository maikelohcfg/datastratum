use crate::{
    editor_commands::test_invoke,
    native_entry::EntryChoice,
    private_fixture::*,
    profile_fixture,
    profiles::{Profiles, id},
    workbench::Workbench,
};
use datastratum_core::{ProfileStorage, WorkbenchContext};
use datastratum_credentials::SecretValue;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tauri::{
    Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use uuid::Uuid;

struct Desktop {
    window: WebviewWindow<MockRuntime>,
    app: tauri::App<MockRuntime>,
}
impl Desktop {
    fn new(path: &Path) -> Self {
        let profiles = Profiles::with_fixture_ca(
            path.into(),
            fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
        );
        let app = mock_builder()
            .manage(Workbench::new(None))
            .manage(profiles)
            .manage(PrivateFixtures::for_test(path.into()))
            .invoke_handler(tauri::generate_handler![
                private_fixture_open,
                private_fixture_key,
                private_fixture_keys,
                private_fixture_history,
                private_fixture_preview,
                private_fixture_create,
                private_fixture_status,
                private_fixture_cancel,
                private_fixture_verify,
                private_fixture_discard,
                private_fixture_release
            ])
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self { window, app }
    }
    fn connect(&self, prior: Option<Uuid>) -> (Uuid, String) {
        block_on(async {
            let profiles = self.app.state::<Profiles>();
            let owner = profiles
                .run(move |r| {
                    let v = r.open(prior)?;
                    let draft = id(&v.draft_id)?;
                    let fields = prior
                        .map(|_| v.fields)
                        .unwrap_or_else(|| profile_fixture::fields(false));
                    let entry = r.accept_entry(
                        draft,
                        fields.clone(),
                        Some(EntryChoice {
                            storage: ProfileStorage::Session,
                            secret: SecretValue::new(
                                env::var("DS_PROFILE_READER_PASSWORD").unwrap().into_bytes(),
                            ),
                        }),
                    )?;
                    let saved = if prior.is_some() {
                        entry
                    } else {
                        r.save(draft, fields)?
                    };
                    Ok((id(saved.profile_id.as_deref().unwrap())?, saved.revision))
                })
                .await
                .unwrap();
            let material = profiles
                .run(move |r| r.saved_material(owner))
                .await
                .unwrap();
            let fields = material.fields.clone();
            let live = material.connect(profiles.fixture_ca()).await.unwrap();
            let WorkbenchContext::Connected { target } = self
                .app
                .state::<Workbench>()
                .connect_saved(live, owner, fields, &profiles)
                .await
                .unwrap()
            else {
                panic!("missing saved PostgreSQL session")
            };
            (owner.0, target.session_id)
        })
    }
    fn call(&self, cmd: &str, args: Value) -> Value {
        test_invoke(&self.window, cmd, args).unwrap_or_else(|error| panic!("{cmd} failed: {error}"))
    }
    fn select(&self, session: &str, path: &Path) -> String {
        block_on(select(
            &self.app.state::<PrivateFixtures>(),
            &self.app.state::<Workbench>(),
            &self.app.state::<Profiles>(),
            session,
            path.into(),
        ))
        .unwrap()
        .id
    }
    fn preview(&self, session: &str, key: &str, path: &Path, preset: &str) -> Value {
        let destination = self.select(session, path);
        self.call(
            "private_fixture_preview",
            json!({"sessionId":session,"destinationId":destination,"keyId":key,"preset":preset}),
        )
    }
    fn wait(&self, session: &str, run: &str) -> Value {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let state = self.call(
                "private_fixture_status",
                json!({"runId":run,"sessionId":session}),
            );
            if state["phase"] != "writing" {
                return state;
            }
            assert!(Instant::now() < end, "fixture publication did not settle");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
#[ignore = "Run scripts/private_fixture_acceptance.py against its disposable TLS PostgreSQL database"]
fn saved_profile_private_fixture_workflow() {
    let root = PathBuf::from(env::var("DS_PRIVATE_FIXTURE_ROOT").unwrap());
    let state = root.join("state");
    let output = root.join("output");
    fs::create_dir(&output).unwrap();
    let d = Desktop::new(&state);
    let (profile, session) = d.connect(None);
    let open = || d.call("private_fixture_open", json!({"sessionId":session}));
    let entry = open();
    assert_eq!(entry["sourceRole"], "ds_shell_reader");
    assert_eq!(entry["deviceKeysAvailable"], true);
    let key = d.call(
        "private_fixture_key",
        json!({"sessionId":session,"label":"Development key"}),
    );
    let key = key["id"].as_str().unwrap();
    let keys = d.call(
        "private_fixture_keys",
        json!({"sessionId":session,"before":null}),
    );
    assert_eq!(keys["keys"][0]["id"], key);
    assert!(keys["next"].is_null());
    let path = output.join("accepted.sqlite");
    let p = d.preview(&session, key, &path, "standard");
    let rows = &p["rows"];
    assert_eq!(rows["customers"].as_array().unwrap().len(), 6);
    assert_eq!(rows["orders"].as_array().unwrap().len(), 12);
    assert_eq!(
        (
            rows["moreCustomers"].as_bool(),
            rows["moreOrders"].as_bool()
        ),
        (Some(true), Some(true))
    );
    assert!(!path.exists());
    let repeat = d.preview(&session, key, &output.join("repeat.sqlite"), "standard");
    assert_eq!(repeat["rows"], *rows);
    let rotated = d.call(
        "private_fixture_key",
        json!({"sessionId":session,"label":"A second key"}),
    );
    let small = d.preview(
        &session,
        rotated["id"].as_str().unwrap(),
        &output.join("rotated.sqlite"),
        "small",
    );
    assert_eq!(small["rows"]["orders"].as_array().unwrap().len(), 6);
    let original: Vec<&Value> = rows["customers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["reference"])
        .collect();
    assert!(
        small["rows"]["customers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| !original.contains(&&r["reference"]))
    );
    d.call(
        "private_fixture_discard",
        json!({"sessionId":session,"previewId":small["id"]}),
    );
    assert!(
        test_invoke(
            &d.window,
            "private_fixture_create",
            json!({"sessionId":session,"previewId":small["id"]})
        )
        .is_err()
    );
    let receipt = |run: &Value| json!({"sessionId":session,"runId":run});
    let create = |preview: &Value| {
        d.call(
            "private_fixture_create",
            json!({"sessionId":session,"previewId":preview["id"]}),
        )
    };

    let stop = output.join("cancelled.sqlite");
    let stopped = d.preview(&session, key, &stop, "small");
    let run = Uuid::parse_str(stopped["id"].as_str().unwrap()).unwrap();
    let fixtures = d.app.state::<PrivateFixtures>();
    fixtures.pause_publication(run);
    create(&stopped);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !fixtures.publication_paused(run) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    d.call("private_fixture_cancel", receipt(&stopped["id"]));
    fixtures.resume_publication(run);
    assert_eq!(
        d.wait(&session, stopped["id"].as_str().unwrap())["phase"],
        "cancelled"
    );
    assert!(!stop.exists());

    let occupied = output.join("occupied.sqlite");
    let collision = d.preview(&session, key, &occupied, "small");
    fs::write(&occupied, b"keep existing destination").unwrap();
    // Admission may see the collision before dispatch, or publication may report it.
    if test_invoke(
        &d.window,
        "private_fixture_create",
        json!({"sessionId":session,"previewId":collision["id"]}),
    )
    .is_ok()
    {
        assert_eq!(
            d.wait(&session, collision["id"].as_str().unwrap())["phase"],
            "occupied"
        );
    }
    assert_eq!(fs::read(&occupied).unwrap(), b"keep existing destination");

    let run = p["id"].as_str().unwrap();
    fixtures.lose_publication_ack(Uuid::parse_str(run).unwrap());
    create(&p);
    assert_eq!(d.wait(&session, run)["phase"], "unverified");
    let original_bytes = fs::read(&path).unwrap();
    assert!(!original_bytes.is_empty());
    assert!(
        test_invoke(
            &d.window,
            "private_fixture_verify",
            json!({"sessionId":Uuid::new_v4(),"runId":run})
        )
        .is_err()
    );
    // Repeating Create can return the existing receipt or reject stale authority.
    let _ = test_invoke(
        &d.window,
        "private_fixture_create",
        json!({"sessionId":session,"previewId":run}),
    );
    assert_eq!(fs::read(&path).unwrap(), original_bytes);
    block_on(d.app.state::<Workbench>().close());
    drop(d);
    let restarted = Desktop::new(&state);
    let (_, fresh) = restarted.connect(Some(profile));
    let entry = restarted.call("private_fixture_open", json!({"sessionId":fresh}));
    assert_eq!(entry["recovery"]["id"], run);
    let history = restarted.call(
        "private_fixture_history",
        json!({"sessionId":fresh,"before":null}),
    );
    assert_eq!(history["receipts"][0]["id"], run);
    let args = json!({"sessionId":fresh,"runId":run});
    let moved = output.join("original.sqlite");
    fs::rename(&path, &moved).unwrap();
    assert_eq!(
        restarted.call("private_fixture_verify", args.clone())["phase"],
        "unverified"
    );
    fs::write(&path, b"another file").unwrap();
    assert_eq!(
        restarted.call("private_fixture_verify", args.clone())["phase"],
        "unverified"
    );
    assert_eq!(fs::read(&path).unwrap(), b"another file");
    fs::remove_file(&path).unwrap();
    fs::rename(moved, &path).unwrap();
    assert_eq!(
        restarted.call("private_fixture_verify", args)["phase"],
        "verified"
    );
    assert_eq!(fs::read(&path).unwrap(), original_bytes);
}
