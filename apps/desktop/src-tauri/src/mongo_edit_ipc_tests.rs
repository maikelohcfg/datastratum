use crate::{
    MongoBrowser, Workbench, desktop_context,
    editor_commands::test_invoke as invoke,
    mongo_browser::{self, editing},
    native_entry::EntryChoice,
    profile_commands,
    profiles::Profiles,
};
use datastratum_application::connection::ConnectionMode;
use rusqlite::Connection;
use serde_json::{Value, json};
use tauri::{
    App, Manager, WebviewWindow, WebviewWindowBuilder,
    test::{MockRuntime, mock_builder},
};
use tempfile::TempDir;

struct Window {
    _app: App<MockRuntime>,
    view: WebviewWindow<MockRuntime>,
    state: TempDir,
    target: Value,
}

impl Window {
    fn host(launcher: bool) -> Self {
        assert_eq!(std::env::var("DS_MONGO_HOST").unwrap(), "127.0.0.1");
        let state = tempfile::tempdir().unwrap();
        let app = mock_builder()
            .manage(Profiles::new(state.path().into()))
            .manage(crate::workspaces::Workspaces::single_with_mongo(
                Workbench::new(None),
                MongoBrowser::new(
                    launcher.then(|| (ConnectionMode::VerifiedTls, state.path().into())),
                ),
            ))
            .invoke_handler(tauri::generate_handler![
                crate::workbench_context,
                profile_commands::profile_open,
                profile_commands::profile_save,
                profile_commands::profile_connect,
                profile_commands::profile_disconnect,
                mongo_browser::mongo_open,
                editing::mongo_edit_field,
                editing::mongo_edit_stage,
                editing::mongo_edit_apply,
                editing::mongo_edit_receipt,
                editing::mongo_edit_discard,
                editing::mongo_edit_rebase,
                editing::mongo_edit_verify,
            ])
            .build(desktop_context())
            .unwrap();
        let view = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let target = invoke(&view, "workbench_context", json!({})).unwrap()["target"].clone();
        Self {
            _app: app,
            view,
            state,
            target,
        }
    }

    fn saved() -> Self {
        use datastratum_core::{ProfileEngine, ProfileStorage};
        use datastratum_credentials::SecretValue;
        use datastratum_profiles::SelectedCa;
        use std::{env, fs, path::PathBuf};
        let mut host = Self::host(false);
        let drafts = host._app.state::<Profiles>();
        let saved = tauri::async_runtime::block_on(drafts.run(|registry| {
            let draft = registry.open_engine(None, Some(ProfileEngine::Mongodb))?;
            let id = crate::profiles::id(&draft.draft_id)?;
            let mut f = draft.fields;
            f.name = "Guarded edit fixture".into();
            f.host = env::var("DS_MONGO_HOST").unwrap();
            f.port = env::var("DS_MONGO_PORT").unwrap().parse().unwrap();
            f.database = env::var("DS_MONGO_DATABASE").unwrap();
            f.username = env::var("DS_MONGO_USERNAME").unwrap();
            f.mongo.as_mut().unwrap().auth_database =
                Some(env::var("DS_MONGO_AUTH_DATABASE").unwrap());
            f.storage = ProfileStorage::Session;
            let ca =
                SelectedCa::read(&PathBuf::from(env::var_os("DS_MONGO_CA_FILE").unwrap())).unwrap();
            let f = registry.select_ca(id, f, ca)?.fields;
            let pw = fs::read_to_string(env::var_os("DS_MONGO_PASSWORD_FILE").unwrap()).unwrap();
            let secret = SecretValue::new(pw.trim_end_matches(['\r', '\n']).as_bytes().to_vec());
            registry.accept_entry(
                id,
                f.clone(),
                Some(EntryChoice {
                    secret,
                    storage: ProfileStorage::Session,
                }),
            )?;
            registry.save(id, f)
        }))
        .unwrap();
        host.target = invoke(
            &host.view,
            "profile_connect",
            json!({"draftId":saved.draft_id,"fields":saved.fields}),
        )
        .unwrap()["target"]
            .clone();
        assert_eq!(host.target["environmentLaunched"], false);
        host
    }

    fn reconnect(&mut self, change_revision: bool) {
        let previous = self.target.clone();
        invoke(
            &self.view,
            "profile_disconnect",
            json!({"profileId":previous["connectionId"],"sessionId":previous["sessionId"]}),
        )
        .unwrap();
        let draft = invoke(
            &self.view,
            "profile_open",
            json!({"profileId":previous["connectionId"]}),
        )
        .unwrap();
        let mut args = json!({"draftId":draft["draftId"],"fields":draft["fields"]});
        if change_revision {
            args["fields"]["name"] = json!("A new revision");
            let changed = invoke(&self.view, "profile_save", args).unwrap();
            args = json!({"draftId":changed["draftId"],"fields":changed["fields"]});
        }
        self.target = invoke(&self.view, "profile_connect", args).unwrap()["target"].clone();
        assert_ne!(self.target["sessionId"], previous["sessionId"]);
        assert_eq!(self.target["connectionId"], previous["connectionId"]);
    }
    fn call(&self, command: &str, mut args: Value) -> Result<Value, Value> {
        args["sessionId"] = self.target["sessionId"].clone();
        invoke(&self.view, command, args)
    }

    fn page(&self, generation: u32) -> Value {
        self.call("mongo_open", json!({"slot":"collection","generation":generation,"collection":"activity","filter":null,"limit":6})).unwrap()
    }
    fn field(&self, page: &Value, field: &str) -> Value {
        self.call("mongo_edit_field",json!({"generation":page["generation"],"pageId":page["pageId"],"index":0,"field":field})).unwrap()
    }
    fn stage(&self, capture: &Value, value: &str) -> Value {
        self.call(
            "mongo_edit_stage",
            json!({"captureId":capture["captureId"],"value":value}),
        )
        .unwrap()
    }
    fn audit(&self) -> Connection {
        Connection::open(self.state.path().join("activity.sqlite")).unwrap()
    }
}

#[test]
#[ignore = "requires the isolated guarded writer fixture"]
fn live_review_ownership() {
    let first = Window::host(true);
    let other = Window::host(true);
    let page = first.page(1);
    assert!(first.field(&page, "_id")["captureId"].is_null());
    assert!(first.field(&page, "literal")["captureId"].is_null());
    let captured = first.field(&page, "wide");
    assert_eq!(captured["original"], "9007199254740993");
    assert_eq!(captured["databaseUser"], "ds_edit_one");
    assert_eq!(captured["readOnly"], false);
    for invalid in [
        "9007199254740993",
        "9223372036854775808",
        "-9223372036854775809",
        "9e15",
    ] {
        assert!(
            first
                .call(
                    "mongo_edit_stage",
                    json!({"captureId":captured["captureId"],"value":invalid})
                )
                .is_err()
        );
    }
    let old = first.stage(&captured, "9007199254740995");
    let current = first.stage(&captured, "9007199254740995");
    assert_eq!(current["target"], first.target);
    let action = json!({"reviewId":current["reviewId"]});
    assert!(
        first
            .call("mongo_edit_apply", json!({"reviewId":old["reviewId"]}))
            .is_err()
    );
    assert!(other.call("mongo_edit_apply", action.clone()).is_err());
    let other_capture = other.field(&other.page(1), "wide");
    let rival = other.stage(&other_capture, "9007199254740994");
    assert_eq!(
        other
            .call("mongo_edit_apply", json!({"reviewId":rival["reviewId"]}))
            .unwrap()["status"],
        "applied"
    );
    let conflict = first.call("mongo_edit_apply", action.clone()).unwrap();
    assert_eq!(conflict["status"], "conflict");
    assert_eq!(conflict["observation"]["value"], "9007199254740994");
    assert!(first.field(&page, "wide")["captureId"].is_null());
    let rebased = first.call("mongo_edit_rebase", action.clone()).unwrap();
    assert_eq!(rebased["original"], "9007199254740994");
    let last = first.stage(&rebased, "9007199254740995");
    let approved = json!({"reviewId":last["reviewId"],"sessionId":first.target["sessionId"]});
    let a = first.view.clone();
    let b = first.view.clone();
    let (one, two) = std::thread::scope(|threads| {
        let primary = threads.spawn(|| invoke(&a, "mongo_edit_apply", approved.clone()));
        let duplicate = threads.spawn(|| invoke(&b, "mongo_edit_apply", approved.clone()));
        (
            primary.join().unwrap().unwrap(),
            duplicate.join().unwrap().unwrap(),
        )
    });
    assert_eq!(one, two);
    assert_eq!(one["status"], "applied");
    assert_eq!(
        first.call("mongo_edit_receipt", approved.clone()).unwrap(),
        one
    );
    let fresh = first.page(2);
    let original = first.field(&fresh, "wide");
    assert_eq!(original["original"], "9007199254740995");
    let stale = first.stage(&original, "9007199254740996");
    first.page(3);
    assert!(
        first
            .call("mongo_edit_apply", json!({"reviewId":stale["reviewId"]}))
            .is_err()
    );
    assert_eq!(first.call("mongo_edit_receipt", action).unwrap(), conflict);
    let log = first.audit();
    let mut rows = log.prepare("SELECT e.affected_rows, o.session_id FROM event e JOIN operation o ON o.id=e.operation_id WHERE o.action='document_edit' AND e.state='completed' ORDER BY e.seq").unwrap();
    let results: Vec<(String, String)> = rows
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!((&*results[0].0, &*results[1].0), ("0", "1"));
    assert_eq!(results[0].1, results[1].1);
    let browse: String = log.query_row("SELECT session_id FROM operation WHERE action='document_browse' ORDER BY rowid LIMIT 1",[],|r|r.get(0)).unwrap();
    assert_eq!(results[0].1, browse);
    assert_eq!(last["collectionSessionId"], browse);
    assert_eq!(current["collectionSessionId"], browse);
    assert_ne!(conflict["observation"]["sessionId"], browse);
}

#[test]
#[ignore = "requires the isolated one-shot write concern fixture"]
fn live_unknown_is_read_only_to_verify() {
    let mut app = Window::saved();
    let page = app.page(1);
    let capture = app.field(&page, "wide");
    assert_eq!(capture["original"], "9007199254740995");
    let review = app.stage(&capture, "9007199254740996");
    let attempt = json!({"reviewId":review["reviewId"]});
    let receipt = app.call("mongo_edit_apply", attempt.clone()).unwrap();
    assert_eq!(receipt["status"], "unknown");
    assert_eq!(receipt["code"], 64);
    assert!(app.field(&page, "wide")["captureId"].is_null());
    app.page(2);
    assert_eq!(
        app.call("mongo_edit_apply", attempt.clone()).unwrap(),
        receipt
    );
    app.reconnect(false);
    assert!(app.call("mongo_edit_apply", attempt.clone()).is_err());
    let observed = app.call("mongo_edit_verify", attempt.clone()).unwrap();
    assert_eq!(observed["kind"], "value");
    assert_eq!(observed["nativeType"], "Int64");
    assert_eq!(observed["value"], "9007199254740996");
    assert_eq!(
        app.call("mongo_edit_receipt", attempt.clone()).unwrap(),
        receipt
    );
    let audit = app.audit();
    let (state, write_session): (String, String) = audit
        .query_row(
            "SELECT state,session_id FROM operation WHERE action='document_edit'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "outcome_unknown");
    assert_ne!(observed["sessionId"], write_session);
    let verification: String = audit
        .query_row(
            "SELECT session_id FROM operation WHERE action='document_verify' AND state='completed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(observed["sessionId"], verification);
    app.reconnect(true);
    assert!(
        app.call("mongo_edit_receipt", attempt.clone())
            .unwrap()
            .is_null()
    );
    assert!(app.call("mongo_edit_verify", attempt).is_err());
}

#[test]
#[ignore = "requires the isolated writer and an injectable local activity store"]
fn live_journal_refusal_and_close_recovery() {
    let mut app = Window::saved();
    let page = app.page(1);
    let field = app.field(&page, "wide");
    assert_eq!(field["original"], "9007199254740996");
    let first = app.stage(&field, "9007199254740997");
    let attempted = json!({"reviewId":first["reviewId"]});
    let log = app.audit();
    log.execute_batch("CREATE TRIGGER unavailable_start BEFORE INSERT ON operation WHEN NEW.action='document_edit' BEGIN SELECT RAISE(ABORT,'fixture'); END").unwrap();
    assert_eq!(
        app.call("mongo_edit_apply", attempted.clone()).unwrap_err()["kind"],
        "not_dispatched"
    );
    assert_eq!(
        app.call("mongo_edit_receipt", attempted.clone())
            .unwrap_err()["kind"],
        "not_dispatched"
    );
    assert!(app.call("mongo_edit_verify", attempted).is_err());
    log.execute_batch("DROP TRIGGER unavailable_start; CREATE TRIGGER unavailable_finish BEFORE INSERT ON event WHEN NEW.state='completed' AND (SELECT action FROM operation WHERE id=NEW.operation_id)='document_edit' BEGIN SELECT RAISE(ABORT,'fixture'); END").unwrap();
    let next = app.stage(&field, "9007199254740997");
    let attempted = json!({"reviewId":next["reviewId"]});
    let receipt = app.call("mongo_edit_apply", attempted.clone()).unwrap();
    assert_eq!(receipt["status"], "applied");
    assert!(
        invoke(
            &app.view,
            "profile_disconnect",
            json!({"profileId":app.target["connectionId"],"sessionId":app.target["sessionId"]})
        )
        .is_err()
    );
    let stored = || {
        log.query_row(
            "SELECT state FROM operation WHERE action='document_edit'",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    assert_eq!(stored(), "running");
    log.execute_batch("DROP TRIGGER unavailable_finish")
        .unwrap();
    assert_eq!(
        invoke(&app.view, "workbench_context", json!({})).unwrap()["state"],
        "disconnected"
    );
    assert_eq!(stored(), "completed");
    let draft = invoke(
        &app.view,
        "profile_open",
        json!({"profileId":app.target["connectionId"]}),
    )
    .unwrap();
    app.target = invoke(
        &app.view,
        "profile_connect",
        json!({"draftId":draft["draftId"],"fields":draft["fields"]}),
    )
    .unwrap()["target"]
        .clone();
    assert_eq!(
        app.call("mongo_edit_receipt", attempted.clone()).unwrap(),
        receipt
    );
    assert!(app.call("mongo_edit_verify", attempted.clone()).is_err());
    assert!(app.call("mongo_edit_apply", attempted).is_err());
}
