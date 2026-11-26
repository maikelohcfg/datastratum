use crate::{
    MongoBrowser, Workbench, desktop_context,
    editor_commands::test_invoke as invoke,
    key_browser::{self, editing},
    native_entry::EntryChoice,
    profile_commands,
    profiles::{Profiles, id},
};
use datastratum_core::{ProfileFields, ProfileStorage};
use datastratum_credentials::SecretValue;
use datastratum_profiles::SelectedCa;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use tauri::{
    App, WebviewWindow, WebviewWindowBuilder,
    test::{MockRuntime, mock_builder},
};

const KEY: &[u8] = b"ds:edit:proof:\x00\xff";
const ORIGINAL: &[u8] = b"old\x00\xff";
const RIVAL: &[u8] = b"rival\xfe\x00";
const PROPOSED: &[u8] = b"new\x80\x00";
const UNCERTAIN: &[u8] = b"ack?\x00\xff\x7f";

struct SavedWindow {
    app: App<MockRuntime>,
    view: WebviewWindow<MockRuntime>,
    state: tempfile::TempDir,
    target: Value,
}

impl SavedWindow {
    fn new() -> Self {
        assert_eq!(env::var("DS_KEY_HOST").unwrap(), "127.0.0.1");
        let state = tempfile::tempdir().unwrap();
        let profiles = Profiles::new(state.path().into());
        let app = mock_builder()
            .manage(profiles.clone())
            .manage(Workbench::new(None))
            .manage(MongoBrowser::new(None))
            .invoke_handler(tauri::generate_handler![
                crate::workbench_context,
                profile_commands::profile_open,
                profile_commands::profile_save,
                profile_commands::profile_connect,
                key_browser::key_scan_start,
                key_browser::key_inspect,
                key_browser::key_reopen,
                editing::key_edit_stage,
                editing::key_edit_apply,
                editing::key_edit_discard,
                editing::key_edit_status,
                editing::key_edit_verify,
                editing::key_edit_refresh
            ])
            .build(desktop_context())
            .unwrap();
        let view = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let engine = env::var("DS_KEY_TEST_ENGINE").unwrap();
        let draft = invoke(&view, "profile_open", json!({"engine":engine})).unwrap();
        let handle = id(draft["draftId"].as_str().unwrap()).unwrap();
        let mut fields: ProfileFields = serde_json::from_value(draft["fields"].clone()).unwrap();
        fields.name = "Guarded key fixture".into();
        fields.host = "127.0.0.1".into();
        fields.port = env::var("DS_KEY_PORT").unwrap().parse().unwrap();
        fields.username = env::var("DS_KEY_USERNAME").unwrap();
        fields.database = "1".into();
        fields.storage = ProfileStorage::Session;
        let ca = SelectedCa::read(&PathBuf::from(env::var_os("DS_KEY_CA_FILE").unwrap())).unwrap();
        let file = fs::read(env::var_os("DS_KEY_PASSWORD_FILE").unwrap()).unwrap();
        let secret = SecretValue::new(file.strip_suffix(b"\n").unwrap().to_vec());
        let ready = tauri::async_runtime::block_on(profiles.run(move |registry| {
            let selected = registry.select_ca(handle, fields, ca)?.fields;
            registry.accept_entry(
                handle,
                selected,
                Some(EntryChoice {
                    secret,
                    storage: ProfileStorage::Session,
                }),
            )
        }))
        .unwrap();
        let request = json!({"draftId":ready.draft_id,"fields":ready.fields});
        let saved = invoke(&view, "profile_save", request.clone()).unwrap();
        let target = invoke(&view, "profile_connect", request).unwrap()["target"].clone();
        assert_eq!(target["connectionId"], saved["profileId"]);
        assert_eq!(target["connectionRevision"], 1);
        assert_eq!(target["environmentLaunched"], false);
        assert_eq!(target["database"], "1");
        Self {
            app,
            view,
            state,
            target,
        }
    }

    fn call(&self, command: &str, mut args: Value) -> Result<Value, Value> {
        args["sessionId"] = self.target["sessionId"].clone();
        invoke(&self.view, command, args)
    }

    fn capture(&self, generation: u32) -> Value {
        let page = self
            .call("key_scan_start", json!({"generation":generation}))
            .unwrap();
        assert_eq!(page["end"], "complete");
        let index = page["keys"]
            .as_array()
            .unwrap()
            .iter()
            .position(|key| key == &json!(KEY))
            .unwrap();
        self.call(
            "key_inspect",
            json!({"generation":generation,"pageId":page["pageId"],"index":index}),
        )
        .unwrap()
    }

    fn stage(&self, capture: &Value, value: &[u8]) -> Value {
        let result = self
            .call(
                "key_edit_stage",
                json!({"captureId":capture["captureId"],"proposed":value}),
            )
            .unwrap();
        assert_eq!(result["target"], self.target);
        assert_eq!(result["sessionId"], self.target["sessionId"]);
        assert_eq!(result["key"], json!(KEY));
        assert_eq!(result["proposed"], json!(value));
        assert!(result["reviewId"].is_string());
        result
    }

    fn change_revision(&self) {
        let other = Profiles::new(self.state.path().into());
        let owner = id(self.target["connectionId"].as_str().unwrap()).unwrap();
        tauri::async_runtime::block_on(other.run(move |r| {
            let profile = r.open(Some(owner))?;
            let mut fields = profile.fields;
            fields.name = "Edited in the other window".into();
            r.save(id(&profile.draft_id)?, fields)
        }))
        .unwrap();
    }

    fn journal(&self) -> Connection {
        Connection::open(self.state.path().join("activity.sqlite")).unwrap()
    }

    fn assert_private(&self) {
        let password = fs::read(env::var_os("DS_KEY_PASSWORD_FILE").unwrap()).unwrap();
        let markers: &[&[u8]] = &[
            KEY,
            ORIGINAL,
            RIVAL,
            PROPOSED,
            UNCERTAIN,
            b"ds_reader",
            b"ds_noinfo",
            b"Guarded key fixture",
            b"127.0.0.1",
            password.strip_suffix(b"\n").unwrap(),
        ];
        for file in fs::read_dir(self.state.path()).unwrap().map(Result::unwrap) {
            if file.file_type().unwrap().is_file()
                && file
                    .file_name()
                    .to_string_lossy()
                    .starts_with("activity.sqlite")
            {
                let contents = fs::read(file.path()).unwrap();
                assert!(
                    markers
                        .iter()
                        .all(|m| !contents.windows(m.len()).any(|b| b == *m)),
                    "The journal retained private key, value or target material"
                );
            }
        }
    }
}

fn point(name: &str) {
    let bridge = PathBuf::from(env::var_os("DS_KEY_EDIT_CONTROL").unwrap());
    fs::write(bridge.join(format!("{name}.request")), []).unwrap();
    let timeout = Instant::now() + Duration::from_secs(25);
    while !bridge.join(format!("{name}.ok")).is_file() {
        assert!(Instant::now() < timeout, "Server did not confirm {name}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn review_args(review: &Value) -> Value {
    json!({"reviewId":review["reviewId"]})
}

#[test]
#[ignore = "requires scripts/check-key-edit-desktop.py and a private guarded string fixture"]
fn live_guarded_write_and_ownership() {
    let window = SavedWindow::new();
    let capture = window.capture(1);
    assert_eq!(capture["value"]["bytes"], json!(ORIGINAL));
    assert!(capture["captureId"].is_string());
    for value in [ORIGINAL.to_vec(), vec![1; 4097]] {
        assert!(
            window
                .call(
                    "key_edit_stage",
                    json!({"captureId":capture["captureId"],"proposed":value})
                )
                .is_err()
        );
    }
    let discarded = window.stage(&capture, &[]);
    window
        .call("key_edit_discard", review_args(&discarded))
        .unwrap();
    assert!(
        window
            .call("key_edit_apply", review_args(&discarded))
            .is_err()
    );
    let fresh = window.capture(2);
    let review = window.stage(&fresh, PROPOSED);
    assert_eq!(review["original"], json!(ORIGINAL));
    let args = review_args(&review);
    let mut wrong = args.clone();
    wrong["sessionId"] = json!(uuid::Uuid::new_v4().to_string());
    assert!(invoke(&window.view, "key_edit_apply", wrong).is_err());
    let other = WebviewWindowBuilder::new(&window.app, "other", Default::default())
        .build()
        .unwrap();
    assert!(
        invoke(
            &other,
            "key_edit_apply",
            json!({"sessionId":window.target["sessionId"],"reviewId":review["reviewId"]})
        )
        .is_err()
    );
    // An independently saved profile can reach the same DB and principal but
    // cannot use this owner's review or keep its own review after a revision change.
    let separate = SavedWindow::new();
    assert_ne!(
        window.target["connectionId"],
        separate.target["connectionId"]
    );
    assert!(separate.call("key_edit_apply", args.clone()).is_err());
    let earlier = separate.stage(&separate.capture(1), UNCERTAIN);
    assert!(
        window
            .call("key_edit_apply", review_args(&earlier))
            .is_err()
    );
    separate.change_revision();
    if let Ok(refused) = separate.call("key_edit_apply", review_args(&earlier)) {
        assert_eq!(refused["status"], "rejected");
    }
    assert_eq!(
        invoke(&separate.view, "workbench_context", json!({})).unwrap()["state"],
        "profile_closed"
    );
    point("original-reviewed");
    let conflict = window.call("key_edit_apply", args.clone()).unwrap();
    assert_eq!(conflict["status"], "conflict");
    assert_eq!(
        window.call("key_edit_status", args.clone()).unwrap(),
        conflict
    );
    assert_eq!(
        window.call("key_edit_apply", args.clone()).unwrap(),
        conflict
    );
    let current = window.call("key_edit_refresh", args).unwrap();
    assert_eq!(current["value"]["bytes"], json!(RIVAL));
    let staged = window.stage(&current, PROPOSED);
    assert_eq!(staged["original"], json!(RIVAL));
    point("rebased-reviewed");
    let approved = json!({"sessionId":window.target["sessionId"],"reviewId":staged["reviewId"]});
    let (a, b) = (window.view.clone(), window.view.clone());
    let (one, two) = std::thread::scope(|s| {
        let first = s.spawn(|| invoke(&a, "key_edit_apply", approved.clone()));
        let duplicate = s.spawn(|| invoke(&b, "key_edit_apply", approved.clone()));
        (
            first.join().unwrap().unwrap(),
            duplicate.join().unwrap().unwrap(),
        )
    });
    assert_eq!(one, two);
    assert_eq!(one["status"], "applied");
    assert_eq!(
        window
            .call("key_edit_status", review_args(&staged))
            .unwrap(),
        one
    );
    point("applied");
    let read = window.capture(3);
    assert_eq!(read["value"]["bytes"], json!(PROPOSED));
    let denied_review = window.stage(&read, ORIGINAL);
    point("deny-watch");
    let denied = window
        .call("key_edit_apply", review_args(&denied_review))
        .unwrap();
    assert_eq!(denied["status"], "denied");
    assert_eq!(denied["code"], "NOPERM");
    assert_eq!(denied["command"], "WATCH");
    assert_eq!(
        window
            .call("key_edit_status", review_args(&denied_review))
            .unwrap(),
        denied
    );
    let log = window.journal();
    let mut statement = log.prepare("SELECT connection_id,revision,session_id,state FROM operation WHERE actor='desktop' AND action='key_edit_apply' ORDER BY rowid").unwrap();
    let rows: Vec<(String, u32, String, String)> = statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows.iter().map(|r| r.3.as_str()).collect::<Vec<_>>(),
        ["completed", "completed", "failed"]
    );
    assert!(rows.iter().all(|r| r.0 == window.target["connectionId"]
        && r.1 == 1
        && r.2 == window.target["sessionId"]));
    let mut terminal = log.prepare("SELECT o.id,e.affected_rows FROM operation o JOIN event e ON e.operation_id=o.id AND e.state=o.state WHERE o.action='key_edit_apply' ORDER BY o.rowid").unwrap();
    let measured: Vec<(String, Option<String>)> = terminal
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        measured,
        vec![
            (
                review["reviewId"].as_str().unwrap().into(),
                Some("0".into())
            ),
            (
                staged["reviewId"].as_str().unwrap().into(),
                Some("1".into())
            ),
            (
                denied_review["reviewId"].as_str().unwrap().into(),
                Some("0".into())
            ),
        ]
    );
    window.assert_private();
    point("denied");
}

#[test]
#[ignore = "requires scripts/check-key-edit-desktop.py and a real dropped EXEC reply"]
fn live_unknown_and_fresh_verification() {
    let mut window = SavedWindow::new();
    let first = window.capture(1);
    let reviewed = window.stage(&first, UNCERTAIN);
    let args = review_args(&reviewed);
    point("drop-exec-reply");
    let receipt = window.call("key_edit_apply", args.clone()).unwrap();
    assert_eq!(receipt["status"], "unknown");
    if let Ok(replayed) = window.call("key_edit_apply", args.clone()) {
        assert_eq!(replayed, receipt);
    }
    assert_eq!(
        window.call("key_edit_status", args.clone()).unwrap(),
        receipt
    );
    point("unknown");
    let writer = window.target["sessionId"].clone();
    window.target = window.call("key_reopen", json!({})).unwrap();
    assert_ne!(writer, window.target["sessionId"]);
    let blocked = window.capture(1);
    assert_eq!(blocked["value"]["bytes"], json!(UNCERTAIN));
    let previous = json!({"captureId":blocked["captureId"],"proposed":ORIGINAL});
    assert!(
        window.call("key_edit_stage", previous.clone()).is_err(),
        "New session bypassed an unverified attempt on the same key"
    );
    let fresh = window.call("key_edit_verify", args.clone()).unwrap();
    assert_eq!(fresh["value"]["bytes"], json!(UNCERTAIN));
    assert_ne!(fresh["sessionId"], window.target["sessionId"]);
    assert_ne!(fresh["sessionId"], writer);
    assert!(fresh["captureId"].is_null());
    assert!(
        window.call("key_edit_stage", previous).is_err(),
        "Verification left a pre-observation capture usable"
    );
    let later = window.stage(&window.capture(2), ORIGINAL);
    window
        .call("key_edit_discard", review_args(&later))
        .unwrap();
    assert_eq!(
        fresh["identity"],
        if window.target["keyUsername"] == "ds_noinfo" {
            "configured_only"
        } else {
            "matched"
        }
    );
    assert_eq!(
        window.call("key_edit_status", args.clone()).unwrap(),
        receipt
    );
    let log = window.journal();
    let writes: (u32, String) = log
        .query_row(
            "SELECT count(*),state FROM operation WHERE action='key_edit_apply'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(writes, (1, "outcome_unknown".into()));
    let verify: (u32, String, String) = log
        .query_row(
            "SELECT count(*),session_id,state FROM operation WHERE action='key_edit_verify'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        verify,
        (
            1,
            fresh["sessionId"].as_str().unwrap().to_owned(),
            "completed".into()
        )
    );
    window.change_revision();
    assert!(window.call("key_edit_verify", args.clone()).is_err());
    assert!(window.call("key_edit_apply", args).is_err());
    window.assert_private();
    point("verified");
}

#[test]
#[ignore = "requires a real saved fixture and a one-shot remove between TYPE and GETRANGE"]
fn live_empty_capture_distinguishes_missing() {
    let window = SavedWindow::new();
    let vanished = window.capture(1);
    assert!(
        vanished["captureId"].is_null(),
        "A missing key was mistaken for an observed empty string"
    );
    point("recreate-empty");
    let empty = window.capture(2);
    assert_eq!(empty["value"]["bytes"], json!([]));
    assert!(empty["captureId"].is_string());
    let staged = window.stage(&empty, PROPOSED);
    window
        .call("key_edit_discard", review_args(&staged))
        .unwrap();
    point("deny-empty-enrichment");
    let limited = window.capture(3);
    assert_eq!(limited["value"]["bytes"], json!([]));
    assert!(
        limited["captureId"].is_null(),
        "An inconclusive empty preview became an editable source"
    );
    point("empty-finished");
}

#[test]
#[ignore = "requires a saved TLS fixture and a disposable local journal"]
fn live_private_journal_admission_and_settlement() {
    let window = SavedWindow::new();
    let journal = window.journal();
    let review = window.stage(&window.capture(1), PROPOSED);
    let args = review_args(&review);
    journal.execute_batch("CREATE TRIGGER stop_key_start BEFORE INSERT ON operation WHEN NEW.action='key_edit_apply' BEGIN SELECT RAISE(ABORT,'test admission'); END").unwrap();
    let rejected = window.call("key_edit_apply", args.clone()).unwrap();
    assert_eq!(rejected["status"], "rejected");
    assert_eq!(rejected["code"], "ACTIVITY_UNAVAILABLE");
    assert_eq!(
        window.call("key_edit_status", args.clone()).unwrap(),
        rejected
    );
    assert!(window.call("key_edit_verify", args.clone()).is_err());
    journal
        .execute_batch("DROP TRIGGER stop_key_start")
        .unwrap();
    assert_eq!(window.call("key_edit_apply", args).unwrap(), rejected);
    let rows: u32 = journal
        .query_row(
            "SELECT count(*) FROM operation WHERE action='key_edit_apply'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
    point("journal-refused");
    let durable = window.stage(&window.capture(2), PROPOSED);
    let attempted = review_args(&durable);
    journal.execute_batch("CREATE TRIGGER stop_key_terminal BEFORE INSERT ON event WHEN NEW.state='completed' AND (SELECT action FROM operation WHERE id=NEW.operation_id)='key_edit_apply' BEGIN SELECT RAISE(ABORT,'test settlement'); END").unwrap();
    let applied = window.call("key_edit_apply", attempted.clone()).unwrap();
    assert_eq!(applied["status"], "applied");
    assert_eq!(
        window.call("key_edit_status", attempted.clone()).unwrap(),
        applied
    );
    let state: String = journal
        .query_row(
            "SELECT state FROM operation WHERE id=?1",
            [durable["reviewId"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "running");
    point("terminal-deferred");
    journal
        .execute_batch("DROP TRIGGER stop_key_terminal")
        .unwrap();
    assert_eq!(
        window.call("key_edit_status", attempted.clone()).unwrap(),
        applied
    );
    assert_eq!(window.call("key_edit_apply", attempted).unwrap(), applied);
    let final_count: (u32,String) = journal.query_row("SELECT count(*),e.affected_rows FROM operation o JOIN event e ON e.operation_id=o.id AND e.state='completed' WHERE o.action='key_edit_apply' AND o.state='completed'",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(final_count, (1, "1".into()));
    window.assert_private();
    point("terminal-recovered");
}

#[test]
#[ignore = "requires a real queued guarded SET and an independent private profile registry"]
fn live_saved_revision_changes_before_exec() {
    let window = SavedWindow::new();
    let staged = window.stage(&window.capture(1), PROPOSED);
    let view = window.view.clone();
    let args = json!({"sessionId":window.target["sessionId"],"reviewId":staged["reviewId"]});
    let bridge = PathBuf::from(env::var_os("DS_KEY_EDIT_CONTROL").unwrap());
    let result = std::thread::scope(|s| {
        let op = s.spawn(|| invoke(&view, "key_edit_apply", args));
        let deadline = Instant::now() + Duration::from_secs(8);
        while !bridge.join("set-queued").is_file() {
            assert!(
                Instant::now() < deadline,
                "No guarded SET was actually queued"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        window.change_revision();
        fs::write(bridge.join("changed-revision"), []).unwrap();
        op.join().unwrap().unwrap()
    });
    assert_eq!(result["status"], "rejected");
    let journal = window.journal();
    let terminal: (String,String) = journal.query_row("SELECT o.state,e.affected_rows FROM operation o JOIN event e ON e.operation_id=o.id AND e.state=o.state WHERE o.id=?1",[staged["reviewId"].as_str().unwrap()],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(terminal, ("failed".into(), "0".into()));
    assert!(window.call("key_edit_apply", review_args(&staged)).is_err());
    point("revision-refused");
}
