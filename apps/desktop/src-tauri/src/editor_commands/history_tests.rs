use super::parameter_tests::{host, invoke};
use crate::workbench::Workbench;
use serde_json::{Value, json};
use tauri::test::MockRuntime;
use tauri::{App, WebviewWindow, WebviewWindowBuilder};
use uuid::Uuid;

fn window(app: &App<MockRuntime>, label: &str) -> WebviewWindow<MockRuntime> {
    WebviewWindowBuilder::new(app, label, Default::default())
        .build()
        .unwrap()
}

fn commands(session: &str, entry: &str) -> [(&'static str, Value); 9] {
    [
        (
            "editor_draft_ticket",
            json!({"sessionId":session,"kind":"history"}),
        ),
        ("query_history_policy", json!({"sessionId":session})),
        (
            "query_history_set_policy",
            json!({"sessionId":session,"policy":{"enabled":true,"retentionDays":7}}),
        ),
        (
            "query_history_list",
            json!({"sessionId":session,"limit":20}),
        ),
        (
            "query_history_detail",
            json!({"sessionId":session,"entryId":entry}),
        ),
        (
            "query_history_delete",
            json!({"sessionId":session,"entryId":entry}),
        ),
        ("query_history_clear", json!({"sessionId":session})),
        (
            "query_history_open_draft",
            json!({"sessionId":session, "entryId":entry, "requestId":Uuid::new_v4()}),
        ),
        (
            "query_history_adopt_draft",
            json!({"sessionId":session, "editorId":Uuid::new_v4(), "requestId":Uuid::new_v4()}),
        ),
    ]
}

#[test]
fn history_commands_require_a_connected_owner_and_the_main_window() {
    let app = host(Workbench::new(None));
    let main = window(&app, "main");
    let secondary = window(&app, "secondary");
    for (name, args) in commands(&Uuid::new_v4().to_string(), &Uuid::new_v4().to_string()) {
        assert!(
            invoke(&main, name, args.clone()).is_err(),
            "{name} had no connected target"
        );
        assert!(
            invoke(&secondary, name, args).is_err(),
            "{name} admitted a secondary window"
        );
    }
    let release = json!({"sessionId":Uuid::new_v4(),"requestId":Uuid::new_v4()});
    assert!(invoke(&secondary, "query_history_release_draft", release.clone()).is_err());
    // Cleanup can precede a late open, even after disconnect.
    assert!(
        invoke(&main, "query_history_release_draft", release)
            .unwrap()
            .is_null()
    );
}

#[cfg(feature = "fixtures")]
mod live {
    use super::*;
    use datastratum_application::connection::ConnectionMode;
    use datastratum_core::DraftTicketKind;
    use rusqlite::{Connection, OpenFlags};
    use std::fs;
    use std::time::{Duration, Instant};
    use tauri::Manager;

    struct Fixture {
        app: App<MockRuntime>,
        main: WebviewWindow<MockRuntime>,
        session: String,
        directory: tempfile::TempDir,
    }

    impl Fixture {
        fn new(broken_history: bool) -> Self {
            for (key, expected) in [
                ("DATASTRATUM_FIXTURE_TARGET", "development"),
                ("PGDATABASE", "datastratum_fixture"),
                ("PGHOST", "127.0.0.1"),
                ("PGUSER", "ds_reader"),
            ] {
                assert_eq!(std::env::var(key).as_deref(), Ok(expected));
            }
            let directory = tempfile::tempdir().unwrap();
            if broken_history {
                fs::create_dir(directory.path().join("query-history.sqlite")).unwrap();
            }
            let app = host(Workbench::new(Some((
                ConnectionMode::LoopbackFixture,
                directory.path().into(),
            ))));
            let main = window(&app, "main");
            let context = invoke(&main, "workbench_context", json!({})).unwrap();
            let session = context["target"]["sessionId"].as_str().unwrap().to_owned();
            Self {
                app,
                main,
                session,
                directory,
            }
        }
        fn call(&self, name: &str, mut args: Value) -> Result<Value, Value> {
            args["sessionId"] = json!(self.session);
            invoke(&self.main, name, args)
        }
        fn open(&self) -> String {
            let value = self.call("editor_open", json!({})).unwrap();
            assert!(value["batch"].is_null());
            value["editorId"].as_str().unwrap().to_owned()
        }
        fn ticket(&self, kind: &str) -> Uuid {
            let value = self
                .call("editor_draft_ticket", json!({"kind":kind}))
                .unwrap();
            Uuid::parse_str(value.as_str().unwrap()).unwrap()
        }
        fn set(&self, enabled: bool) -> Value {
            self.call(
                "query_history_set_policy",
                json!({"policy":{"enabled":enabled,"retentionDays":7}}),
            )
            .unwrap()
        }
        fn entries(&self) -> Vec<Value> {
            self.call("query_history_list", json!({"limit":100}))
                .unwrap()["entries"]
                .as_array()
                .unwrap()
                .clone()
        }
        fn run_args(&self, editor: &str, source: &str, bindings: Value) -> Value {
            let snapshot = self
                .call("editor_peek", json!({"editorId":editor}))
                .unwrap();
            json!({"editorId":editor,"previousRunId":snapshot["batch"]["id"],"requestId":Uuid::new_v4().to_string(),
                "source":source,"scope":"all","start":0,"end":0,"bindings":bindings})
        }
        fn finished(&self, args: &Value) -> Value {
            let deadline = Instant::now() + Duration::from_secs(12);
            loop {
                let value = self
                    .call("editor_peek", json!({"editorId":args["editorId"]}))
                    .unwrap();
                if value["batch"]["id"] == args["requestId"] && value["batch"]["active"] == false {
                    return value;
                }
                assert!(
                    Instant::now() < deadline,
                    "native editor did not finish the fixture run"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        fn page(&self, args: &Value) -> Value {
            self.call("editor_page",json!({"editorId":args["editorId"],"runId":args["requestId"],"statement":0,"index":0})).unwrap()["page"]["rows"].clone()
        }
        fn audit(&self, id: &Value) -> String {
            let db = Connection::open_with_flags(
                self.directory.path().join("activity.sqlite"),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            db.query_row(
                "SELECT state FROM operation WHERE id=?1 AND actor='desktop' AND action='sql'",
                [id.as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = tauri::async_runtime::block_on(
                self.app
                    .state::<crate::workspaces::Workspaces>()
                    .sole()
                    .close(),
            );
        }
    }

    #[test]
    #[ignore = "uses the local disposable PostgreSQL reader"]
    fn accepted_sql_history_has_exact_outcomes_private_templates_and_no_automatic_rerun() {
        let f = Fixture::new(false);
        let editor = f.open();
        assert_eq!(
            f.call("query_history_policy", json!({})).unwrap(),
            json!({"enabled":false,"retentionDays":7})
        );
        let old = f.run_args(&editor, "SELECT current_user::text;", json!([]));
        f.call("editor_start", old.clone()).unwrap();
        f.finished(&old);
        assert_eq!(f.page(&old)[0][0]["value"], "ds_reader");
        assert!(f.entries().is_empty());
        assert!(!f.directory.path().join("query-history.sqlite").exists());
        assert_eq!(f.set(true)["enabled"], true);

        let literal = "opaque-literal-47";
        let input = "bound-value-86";
        let derived = input.to_ascii_uppercase();
        let comment = "fixture-comment-65";
        let sql=format!("SELECT '{literal}'::text AS label, :sample::text AS supplied, upper(:sample::text) AS derived /* {comment} */;\n
            SELECT 1 / 0; SELECT 29;");
        let args = f.run_args(&editor, &sql, json!([{"key":":sample","value":input}]));
        f.call("editor_start", args.clone()).unwrap();
        let final_run = f.finished(&args);
        assert!(final_run["batch"]["historyWarning"].is_null());
        let states = final_run["batch"]["statements"].as_array().unwrap();
        assert_eq!(
            [
                &states[0]["state"],
                &states[1]["state"],
                &states[2]["state"]
            ],
            ["completed", "failed", "not_run"]
        );
        assert_eq!(states[1]["sqlstate"], "22012");
        let row = f.page(&args);
        assert_eq!(row[0][0]["value"], literal);
        assert_eq!(row[0][1]["value"], input);
        assert_eq!(row[0][2]["value"], derived);

        f.call("editor_start", args.clone()).unwrap();
        let entries = f.entries();
        assert_eq!(entries.len(), 3);
        let first = entries.iter().find(|e| e["ordinal"] == 1).unwrap();
        assert_eq!(first["id"], args["requestId"]);
        for entry in &entries {
            let index = entry["ordinal"].as_u64().unwrap() as usize - 1;
            assert_eq!(entry["state"], states[index]["state"]);
            assert_eq!(entry["kind"], "select");
            assert_eq!(entry["sessionId"], editor);
            assert_eq!(entry["scope"], "all");
            assert_eq!(entry["statementCount"], 3);
            assert!(!entry.as_object().unwrap().contains_key("template"));
        }
        let entry = json!({"entryId":first["id"]});
        let detail = f.call("query_history_detail", entry.clone()).unwrap();
        let template = detail["template"].as_str().unwrap();
        assert!(template.contains(":sample") && template.contains(":history_value_"));
        for secret in [literal, input, &derived, comment] {
            assert!(!template.contains(secret));
            assert!(!serde_json::to_string(&entries).unwrap().contains(secret));
            for filename in ["activity.sqlite", "query-history.sqlite"] {
                let bytes = fs::read(f.directory.path().join(filename)).unwrap();
                assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
            }
        }

        let draft_request = f.ticket("history");
        let opened = f
            .call(
                "query_history_open_draft",
                json!({"entryId":first["id"],"requestId":draft_request}),
            )
            .unwrap();
        assert_eq!(opened["sql"], template);
        let fresh = &opened["editor"]["editorId"];
        f.call(
            "query_history_adopt_draft",
            json!({"requestId":draft_request,"editorId":fresh}),
        )
        .unwrap();
        let described = invoke(
            &f.main,
            "editor_describe_parameters",
            json!({"source":template,"start":0,"end":0,"scope":"all"}),
        )
        .unwrap();
        assert!(
            described[0]["keys"]
                .as_array()
                .unwrap()
                .contains(&json!(":sample"))
        );
        assert!(f.call("editor_peek", json!({"editorId":fresh})).unwrap()["batch"].is_null());
        assert_eq!(f.entries().len(), 3);
        let secondary = window(&f.app, "secondary");
        for (name, valid) in commands(&f.session, first["id"].as_str().unwrap()) {
            assert!(invoke(&secondary, name, valid.clone()).is_err());
            let mut stale = valid;
            stale["sessionId"] = json!(Uuid::new_v4().to_string());
            assert!(invoke(&f.main, name, stale).is_err());
        }
        assert_eq!(f.entries().len(), 3);
        assert_eq!(f.call("query_history_delete", entry.clone()).unwrap(), true);
        assert!(f.call("query_history_detail", entry).unwrap().is_null());
        assert_eq!(f.audit(&args["requestId"]), "completed");
        f.call("editor_start", args.clone()).unwrap();
        assert_eq!(f.entries().len(), 2);
        assert_eq!(f.call("query_history_clear", json!({})).unwrap(), "2");
        assert_eq!(f.audit(&args["requestId"]), "completed");
        assert!(f.entries().is_empty());
    }

    #[test]
    #[ignore = "uses the local disposable PostgreSQL reader"]
    fn history_draft_recovers_one_handle_and_never_reopens_deleted_sql() {
        let f = Fixture::new(false);
        f.set(true);
        let source = f.open();
        let run = f.run_args(
            &source,
            "SELECT :sample::text, 'fixture-private-input'::text;",
            json!([{"key":":sample","value":"fixture-private-bind"}]),
        );
        f.call("editor_start", run.clone()).unwrap();
        f.finished(&run);
        let entry = Uuid::parse_str(run["requestId"].as_str().unwrap()).unwrap();
        let catalog = Uuid::parse_str(&f.session).unwrap();
        let host = f.app.state::<crate::workspaces::Workspaces>().sole();
        let suppressed = f.ticket("history");
        tauri::async_runtime::block_on(async {
            host.release_history_draft(catalog, suppressed)
                .await
                .unwrap();
            for _ in 1..256 {
                let issued = host
                    .draft_ticket(catalog, DraftTicketKind::History)
                    .await
                    .unwrap();
                host.release_history_draft(catalog, issued).await.unwrap();
            }
            let invalid_entry = host
                .draft_ticket(catalog, DraftTicketKind::History)
                .await
                .unwrap();
            assert!(
                host.open_history_draft(catalog, Uuid::new_v4(), invalid_entry)
                    .await
                    .is_err()
            );
            assert!(
                host.open_history_draft(catalog, entry, suppressed)
                    .await
                    .is_err()
            );
        });
        let request = f.ticket("history");
        let (first, concurrent) = tauri::async_runtime::block_on(async {
            tokio::join!(
                host.open_history_draft(catalog, entry, request),
                host.open_history_draft(catalog, entry, request),
            )
        });
        let first = first.unwrap();
        assert_eq!(first.editor.editor_id, concurrent.unwrap().editor.editor_id);
        let opened = f
            .call(
                "query_history_open_draft",
                json!({"requestId":request,"entryId":entry}),
            )
            .unwrap();
        assert_eq!(opened["editor"]["editorId"], first.editor.editor_id);
        assert!(opened["editor"]["batch"].is_null());
        assert_eq!(opened["sql"], first.sql);
        assert!(first.sql.contains(":sample") && first.sql.contains(":history_value_1"));
        assert!(!first.sql.contains("fixture-private"));

        let editor = Uuid::parse_str(&first.editor.editor_id).unwrap();
        let adopt = json!({"requestId":request,"editorId":editor});
        let release = json!({"requestId":request});
        let probe = json!({"editorId":editor});
        assert!(
            f.call(
                "query_history_open_draft",
                json!({"requestId":request,"entryId":Uuid::new_v4()})
            )
            .is_err()
        );
        assert!(
            f.call(
                "query_history_adopt_draft",
                json!({"requestId":request,"editorId":Uuid::new_v4()})
            )
            .is_err()
        );
        let premature = f.run_args(&first.editor.editor_id, "SELECT current_user;", json!([]));
        assert!(f.call("editor_start", premature).is_err());
        assert_eq!(f.entries().len(), 1);
        let wrong_kind = f.ticket("builder");
        tauri::async_runtime::block_on(async {
            assert!(
                host.adopt_builder_editor(catalog, request, editor)
                    .await
                    .is_err()
            );
            assert!(host.release_builder_editor(catalog, request).await.is_err());
        });
        assert!(
            f.call(
                "query_history_open_draft",
                json!({"requestId":wrong_kind,"entryId":entry})
            )
            .is_err()
        );
        assert!(
            f.call(
                "query_history_release_draft",
                json!({"requestId":wrong_kind})
            )
            .is_err()
        );
        assert!(
            tauri::async_runtime::block_on(host.release_builder_editor(catalog, wrong_kind))
                .unwrap()
                .is_none()
        );
        assert!(
            f.call("query_history_adopt_draft", adopt.clone())
                .unwrap()
                .is_null()
        );
        assert!(
            f.call("query_history_adopt_draft", adopt.clone())
                .unwrap()
                .is_null()
        );
        assert!(
            f.call("query_history_release_draft", release)
                .unwrap()
                .is_null()
        );
        assert_eq!(f.call("editor_attached", probe.clone()).unwrap(), true);

        let abandoned = f.ticket("history");
        let abandoned_args = json!({"requestId":abandoned,"entryId":entry});
        let undelivered = f
            .call("query_history_open_draft", abandoned_args.clone())
            .unwrap();
        let undelivered_id = undelivered["editor"]["editorId"].as_str().unwrap();
        assert_ne!(undelivered_id, first.editor.editor_id);
        let doomed = f.ticket("history");
        f.call("query_history_release_draft", json!({"requestId":doomed}))
            .unwrap();
        assert!(
            f.call(
                "query_history_open_draft",
                json!({"requestId":doomed,"entryId":entry})
            )
            .is_err()
        );

        assert_eq!(
            f.call("query_history_delete", json!({"entryId":entry}))
                .unwrap(),
            true
        );
        assert!(f.call("query_history_open_draft", abandoned_args).is_err());
        assert!(
            f.call(
                "query_history_adopt_draft",
                json!({"requestId":abandoned,"editorId":undelivered_id})
            )
            .is_err()
        );
        assert!(f.call("query_history_adopt_draft", adopt).is_err());
        for _ in 0..2 {
            assert!(
                f.call(
                    "query_history_release_draft",
                    json!({"requestId":abandoned})
                )
                .unwrap()
                .is_null()
            );
        }
        assert_eq!(
            f.call("editor_attached", json!({"editorId":undelivered_id}))
                .unwrap(),
            false
        );
        assert!(f.call("editor_peek", probe).unwrap()["batch"].is_null());
        assert_eq!(f.audit(&run["requestId"]), "completed");
        let db = Connection::open_with_flags(
            f.directory.path().join("activity.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let sql_operations: u32 = db
            .query_row(
                "SELECT count(*) FROM operation WHERE action='sql'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sql_operations, 1, "draft handoffs must not submit SQL");
    }

    #[test]
    #[ignore = "uses the local disposable PostgreSQL reader"]
    fn deleting_an_admitted_running_query_preserves_its_result_and_durable_receipt() {
        let f = Fixture::new(false);
        let editor = f.open();
        f.set(true);
        let args = f.run_args(
            &editor,
            "SELECT pg_sleep(1.5), current_user::text;",
            json!([]),
        );
        f.call("editor_start", args.clone()).unwrap();
        let entry = json!({"entryId":args["requestId"]});
        let detail = f.call("query_history_detail", entry.clone()).unwrap();
        assert!(matches!(
            detail["entry"]["state"].as_str(),
            Some("queued" | "running" | "streaming")
        ));
        assert_eq!(f.call("query_history_delete", entry).unwrap(), true);
        assert_eq!(
            f.finished(&args)["batch"]["statements"][0]["state"],
            "completed"
        );
        assert_eq!(f.page(&args)[0][1]["value"], "ds_reader");
        assert!(f.entries().is_empty());
        assert_eq!(f.audit(&args["requestId"]), "completed");
    }

    #[test]
    #[ignore = "uses the local disposable PostgreSQL reader"]
    fn unavailable_history_warns_on_the_successful_editor_receipt() {
        let f = Fixture::new(true);
        let editor = f.open();
        assert!(f.call("query_history_policy", json!({})).is_err());
        let args = f.run_args(&editor, "SELECT current_user::text;", json!([]));
        let accepted = f.call("editor_start", args.clone()).unwrap();
        assert_eq!(
            accepted["batch"]["historyWarning"],
            "Local query history could not record this run."
        );
        let observed = f.finished(&args);
        assert_eq!(observed["batch"]["statements"][0]["state"], "completed");
        assert_eq!(
            observed["batch"]["historyWarning"],
            accepted["batch"]["historyWarning"]
        );
        assert_eq!(f.page(&args)[0][0]["value"], "ds_reader");
        assert_eq!(f.audit(&args["requestId"]), "completed");
        assert!(f.directory.path().join("query-history.sqlite").is_dir());
    }
}
