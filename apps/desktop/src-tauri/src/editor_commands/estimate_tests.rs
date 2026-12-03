use super::parameter_tests::{host, invoke};
use crate::workbench::Workbench;
use serde_json::json;
use tauri::test::MockRuntime;
use tauri::{App, WebviewWindow, WebviewWindowBuilder};

fn window(app: &App<MockRuntime>, label: &str) -> WebviewWindow<MockRuntime> {
    WebviewWindowBuilder::new(app, label, Default::default())
        .build()
        .unwrap()
}

#[test]
fn estimate_preview_is_an_offline_main_window_capability_for_one_plannable_statement() {
    let app = host(Workbench::new(None));
    let main = window(&app, "main");
    let secondary = window(&app, "secondary");
    let source = "SELECT '🌊';\r\nSELECT :comparison::int + $9::int + :comparison::int;";
    let caret = source.encode_utf16().count();
    let args = json!({"source":source,"start":caret,"end":caret,"scope":"statement"});
    let description = invoke(&main, "editor_describe_estimate", args.clone()).unwrap();
    assert_eq!(description["keys"], json!([":comparison", "$9"]));
    assert_eq!(description["range"]["startLine"], 2);
    assert_eq!(description["range"]["to"], caret);
    let offsets: Vec<_> = source.encode_utf16().collect();
    let occurrences = description["occurrences"].as_array().unwrap();
    assert_eq!(occurrences.len(), 3);
    for (site, expected) in occurrences.iter().zip([":comparison", "$9", ":comparison"]) {
        let from = site["from"].as_u64().unwrap() as usize;
        let to = site["to"].as_u64().unwrap() as usize;
        assert_eq!(String::from_utf16(&offsets[from..to]).unwrap(), expected);
    }
    assert!(invoke(&secondary, "editor_describe_estimate", args).is_err());
    for invalid in [
        json!({"source":"SELECT 1", "start":0, "end":0, "scope":"all"}),
        json!({"source":"SELECT 1;SELECT 2;", "start":0, "end":18, "scope":"selection"}),
        json!({"source":"UPDATE t SET n=9 WHERE n=3;", "start":0, "end":16, "scope":"selection"}),
        json!({"source":"EXPLAIN (ANALYZE TRUE) SELECT 1", "start":0, "end":0, "scope":"statement"}),
        json!({"source":"EXPLAIN (ANALYZE FALSE) SELECT 1", "start":0, "end":0, "scope":"statement"}),
        json!({"source":"ANALYZE", "start":0, "end":0, "scope":"statement"}),
        json!({"source":"SELECT 1 INTO TEMP TABLE ds_qa_estimate_rejected", "start":0, "end":0, "scope":"statement"}),
        json!({"source":"PREPARE ds_qa_estimate AS SELECT 1", "start":0, "end":0, "scope":"statement"}),
        json!({"source":"BEGIN", "start":0, "end":0, "scope":"statement"}),
    ] {
        assert!(
            invoke(&main, "editor_describe_estimate", invalid.clone()).is_err(),
            "{invalid}"
        );
    }
}

#[cfg(feature = "fixtures")]
mod live {
    use super::*;
    use rusqlite::{Connection, OpenFlags};
    use serde_json::Value;
    use std::time::{Duration, Instant};
    use tauri::Manager;
    use uuid::Uuid;

    struct Fixture {
        app: App<MockRuntime>,
        main: WebviewWindow<MockRuntime>,
        directory: tempfile::TempDir,
        session: String,
        connection: String,
        revision: Value,
    }

    impl Fixture {
        fn new() -> Self {
            use datastratum_application::connection::ConnectionMode;
            // These tests may create session-local objects as the disposable fixture owner.
            for (name, expected) in [
                ("DATASTRATUM_FIXTURE_TARGET", "development"),
                ("PGDATABASE", "datastratum_fixture"),
                ("PGUSER", "ds_fixture"),
                ("PGHOST", "127.0.0.1"),
            ] {
                assert_eq!(std::env::var(name).as_deref(), Ok(expected));
            }
            let directory = tempfile::tempdir().unwrap();
            let app = host(Workbench::new(Some((
                ConnectionMode::LoopbackFixture,
                directory.path().into(),
            ))));
            let main = window(&app, "main");
            let context = invoke(&main, "workbench_context", json!({})).unwrap();
            let owner = &context["target"];
            Self {
                session: owner["sessionId"].as_str().unwrap().into(),
                connection: owner["connectionId"].as_str().unwrap().into(),
                revision: owner["connectionRevision"].clone(),
                app,
                main,
                directory,
            }
        }

        fn open(&self) -> String {
            invoke(&self.main, "editor_open", json!({"sessionId":self.session})).unwrap()["editorId"]
                .as_str().unwrap().into()
        }

        fn key(&self, editor: &str) -> Value {
            json!({"sessionId":self.session,"editorId":editor})
        }

        fn peek(&self, editor: &str) -> Value {
            invoke(&self.main, "editor_peek", self.key(editor)).unwrap()
        }

        fn run(&self, editor: &str, source: &str) -> Value {
            let previous = self.peek(editor)["batch"]["id"].clone();
            let id = Uuid::new_v4().to_string();
            invoke(&self.main, "editor_start", json!({
                "sessionId":self.session,"editorId":editor,"previousRunId":previous,"requestId":id,
                "source":source,"start":0,"end":0,"scope":"all",
            })).unwrap();
            wait_for(
                || self.peek(editor),
                |s| s["batch"]["id"] == id && s["batch"]["active"] == false,
            )
        }

        fn page(&self, editor: &str, run: &Value, statement: u32) -> Value {
            invoke(
                &self.main,
                "editor_page",
                json!({
                    "sessionId":self.session,"editorId":editor,"runId":run["batch"]["id"],
                    "statement":statement,"index":0,
                }),
            )
            .unwrap()
        }

        fn status(&self, editor: &str) -> Value {
            invoke(&self.main, "editor_estimate_status", self.key(editor)).unwrap()
        }

        fn request(&self, editor: &str, source: &str) -> Value {
            json!({
                "sessionId":self.session,"editorId":editor,"previousEstimateId":self.status(editor)["id"],
                "requestId":Uuid::new_v4().to_string(),"source":source,"start":0,"end":0,
                "scope":"statement", "bindings":[],
            })
        }

        fn estimate(&self, args: &Value) -> Value {
            let editor = args["editorId"].as_str().unwrap();
            invoke(&self.main, "editor_estimate", args.clone()).unwrap();
            wait_for(
                || self.status(editor),
                |s| {
                    s["id"] == args["requestId"]
                        && !matches!(s["state"].as_str(), None | Some("planning" | "cancelling"))
                },
            )
        }

        fn audit(&self, editor: &str, plan: &Value, terminal: &str) {
            let db = Connection::open_with_flags(
                self.directory.path().join("activity.sqlite"),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let record: (String, String, String, String, String) = db
                .query_row(
                    "SELECT action,actor,state,session_id,connection_id FROM operation WHERE id=?1",
                    [plan["id"].as_str().unwrap()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .unwrap();
            assert_eq!(
                record,
                (
                    "estimate".into(),
                    "desktop".into(),
                    terminal.into(),
                    editor.into(),
                    self.connection.clone()
                )
            );
            let affected: i64 = db.query_row("SELECT count(*) FROM event WHERE operation_id=?1 AND affected_rows IS NOT NULL",
                [plan["id"].as_str().unwrap()], |r| r.get(0)).unwrap();
            assert_eq!(affected, 0);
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

    fn wait_for(mut read: impl FnMut() -> Value, done: impl Fn(&Value) -> bool) -> Value {
        let stop = Instant::now() + Duration::from_secs(12);
        loop {
            let observation = read();
            if done(&observation) {
                return observation;
            }
            assert!(
                Instant::now() < stop,
                "The expected native state was not observed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn check_node(node: &Value) -> usize {
        let object = node.as_object().expect("estimate node");
        assert!(object.keys().all(|key| matches!(
            key.as_str(),
            "nodeType"
                | "operation"
                | "relation"
                | "index"
                | "startupCost"
                | "totalCost"
                | "rows"
                | "width"
                | "children"
        )));
        assert!(!node["nodeType"].as_str().unwrap().is_empty());
        for field in ["startupCost", "totalCost", "rows", "width"] {
            let text = node[field].as_str().unwrap();
            assert!(text.parse::<f64>().is_ok_and(|n| n.is_finite() && n >= 0.0));
        }
        1 + node["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(check_node)
            .sum::<usize>()
    }

    fn wait_for_relation_lock(fixture: &Fixture, observer: &str, pid: u32) {
        let stop = Instant::now() + Duration::from_secs(5);
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE pid={pid} AND wait_event_type='Lock');"
        );
        loop {
            let result = fixture.run(observer, &sql);
            if fixture.page(observer, &result, 0)["page"]["rows"][0][0]["value"] == true {
                return;
            }
            assert!(
                Instant::now() < stop,
                "PostgreSQL did not observe the estimate waiting on its private relation"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Hold a relation lock that belongs exclusively to this test's two connections.
    fn lock_editor_relation(fixture: &Fixture, editor: &str, locker: &str) -> (u32, String) {
        let tag = format!("ds_estimate_qa_{}", Uuid::new_v4().simple());
        let setup = fixture.run(editor, &format!(
            "SET application_name='{tag}'; CREATE TEMP TABLE ds_qa_estimate_lock(n integer); \
             SELECT nspname::text, pg_backend_pid() FROM pg_namespace WHERE oid=pg_my_temp_schema();"
        ));
        let identity = fixture.page(editor, &setup, 2);
        let row = identity["page"]["rows"][0].as_array().unwrap();
        let schema = row[0]["value"].as_str().unwrap();
        assert!(
            schema
                .strip_prefix("pg_temp_")
                .unwrap()
                .parse::<u32>()
                .is_ok()
        );
        let pid = row[1]["value"].as_str().unwrap().parse::<u32>().unwrap();
        let lock = fixture.run(
            locker,
            &format!("BEGIN; LOCK TABLE {schema}.ds_qa_estimate_lock IN ACCESS EXCLUSIVE MODE;"),
        );
        assert_eq!(lock["batch"]["statements"][1]["state"], "completed");
        (pid, tag)
    }

    fn end_only_this_test_backend(fixture: &Fixture, observer: &str, pid: u32, application: &str) {
        // Match the tag set by this editor, its native PID and its confirmed lock wait.
        // A reused PID or an unrelated connection cannot match these conditions.
        let ended = fixture.run(observer, &format!(
            "SELECT pg_catalog.pg_terminate_backend(pid) FROM pg_catalog.pg_stat_activity \
             WHERE pid={pid} AND pid<>pg_catalog.pg_backend_pid() AND datname=current_database() \
             AND usename=current_user AND application_name='{application}' AND backend_type='client backend' \
             AND wait_event_type='Lock';"
        ));
        assert_eq!(
            fixture.page(observer, &ended, 0)["page"]["rows"],
            json!([[{"kind":"bool","value":true}]])
        );
    }

    #[test]
    #[ignore = "requires the disposable development PostgreSQL owner"]
    fn cancel_and_close_address_only_the_lock_waiting_estimate_in_its_pinned_editor() {
        let fixture = Fixture::new();
        let editor = fixture.open();
        let locker = fixture.open();
        let observer = fixture.open();
        let (pid, _) = lock_editor_relation(&fixture, &editor, &locker);
        let ordinary = fixture.run(&editor, "BEGIN; SELECT 719;");
        let ordinary_page = fixture.page(&editor, &ordinary, 1);
        let args = fixture.request(&editor, "SELECT count(*) FROM ds_qa_estimate_lock;");
        invoke(&fixture.main, "editor_estimate", args.clone()).unwrap();
        wait_for_relation_lock(&fixture, &observer, pid);
        let cancel =
            json!({"sessionId":fixture.session,"editorId":editor,"estimateId":args["requestId"]});
        let mut other = cancel.clone();
        other["editorId"] = json!(locker);
        assert!(invoke(&fixture.main, "editor_cancel_estimate", other).is_err());
        assert!(
            invoke(
                &fixture.main,
                "editor_cancel",
                json!({"sessionId":fixture.session,"editorId":editor,"runId":args["requestId"]})
            )
            .is_err()
        );
        invoke(&fixture.main, "editor_cancel_estimate", cancel).unwrap();
        let stopped = wait_for(
            || fixture.status(&editor),
            |state| {
                !matches!(
                    state["state"].as_str(),
                    None | Some("planning" | "cancelling")
                )
            },
        );
        assert_eq!(stopped["state"], "cancelled", "{stopped}");
        assert_eq!(stopped["transaction"], "active");
        assert!(stopped["root"].is_null());
        fixture.audit(&editor, &stopped, "cancelled");
        assert_eq!(fixture.peek(&editor), ordinary);
        assert_eq!(fixture.page(&editor, &ordinary, 1), ordinary_page);
        let live = fixture.run(&editor, "SELECT 720;");
        assert_eq!(
            fixture.page(&editor, &live, 0)["page"]["rows"][0][0]["value"],
            "720"
        );
        let next = fixture.request(&editor, "SELECT count(*) FROM ds_qa_estimate_lock;");
        invoke(&fixture.main, "editor_estimate", next.clone()).unwrap();
        wait_for_relation_lock(&fixture, &observer, pid);
        // The other connection can prevent PostgreSQL from dropping the temporary table
        // at backend exit. Release just that lock after close has cancelled this plan.
        std::thread::scope(|scope| {
            let close_window = fixture.main.clone();
            let key = fixture.key(&editor);
            let closing = scope.spawn(move || invoke(&close_window, "editor_close", key));
            wait_for(
                || {
                    invoke(
                        &fixture.main,
                        "editor_estimate_status",
                        fixture.key(&editor),
                    )
                    .unwrap_or(Value::Null)
                },
                |s| {
                    s.is_null()
                        || matches!(
                            s["state"].as_str(),
                            Some("cancelling" | "cancelled" | "unavailable")
                        )
                },
            );
            assert_eq!(fixture.peek(&locker)["transaction"], "active");
            fixture.run(&locker, "ROLLBACK;");
            closing.join().unwrap().unwrap();
        });
        assert_eq!(
            invoke(&fixture.main, "editor_attached", fixture.key(&editor)).unwrap(),
            false
        );
        assert!(
            invoke(
                &fixture.main,
                "editor_estimate_status",
                fixture.key(&editor)
            )
            .is_err()
        );
        fixture.audit(&editor, &json!({"id":next["requestId"]}), "cancelled");
    }

    #[test]
    #[ignore = "requires the disposable development PostgreSQL owner"]
    fn loss_of_its_own_backend_retires_the_estimate_and_preserves_the_last_user_result() {
        let fixture = Fixture::new();
        let editor = fixture.open();
        let locker = fixture.open();
        let observer = fixture.open();
        let (pid, application) = lock_editor_relation(&fixture, &editor, &locker);
        let ordinary = fixture.run(&editor, "BEGIN; SELECT 729;");
        let page = fixture.page(&editor, &ordinary, 1);
        let previous = fixture.estimate(&fixture.request(&editor, "SELECT 730;"));
        assert_eq!(previous["state"], "completed");
        let args = fixture.request(&editor, "SELECT count(*) FROM ds_qa_estimate_lock;");
        invoke(&fixture.main, "editor_estimate", args.clone()).unwrap();
        wait_for_relation_lock(&fixture, &observer, pid);
        let expert =
            |id: &Value| json!({"sessionId":fixture.session,"editorId":editor,"estimateId":id});
        for id in [&previous["id"], &args["requestId"]] {
            assert!(invoke(&fixture.main, "editor_estimate_json", expert(id)).is_err());
        }

        end_only_this_test_backend(&fixture, &observer, pid, &application);
        fixture.run(&locker, "ROLLBACK;");
        let lost = wait_for(
            || fixture.status(&editor),
            |s| s["state"] != "planning" && s["state"] != "cancelling",
        );
        assert_eq!(lost["id"], args["requestId"]);
        assert_eq!(lost["state"], "unavailable", "{lost}");
        assert_eq!(lost["transaction"], "unknown");
        assert!(lost["root"].is_null());
        fixture.audit(&editor, &lost, "outcome_unknown");
        assert_eq!(fixture.peek(&editor)["transaction"], "unknown");
        assert_eq!(fixture.peek(&editor)["batch"], ordinary["batch"]);
        assert_eq!(fixture.page(&editor, &ordinary, 1), page);
        assert!(invoke(&fixture.main, "editor_estimate_json", expert(&lost["id"])).is_err());
        assert_eq!(fixture.estimate(&args), lost);
        assert!(
            invoke(
                &fixture.main,
                "editor_estimate",
                fixture.request(&editor, "SELECT 731;")
            )
            .is_err()
        );
        assert!(invoke(&fixture.main, "editor_start", json!({
            "sessionId":fixture.session,"editorId":editor,"previousRunId":ordinary["batch"]["id"],
            "requestId":Uuid::new_v4().to_string(),"source":"SELECT 732;","start":0,"end":0,"scope":"statement"
        })).is_err());
        assert_eq!(fixture.status(&editor), lost);
        assert_eq!(fixture.peek(&locker)["transaction"], "idle");
    }

    #[test]
    #[ignore = "requires the disposable development PostgreSQL owner"]
    fn backend_loss_during_an_ordinary_run_retires_expert_access_to_its_prior_estimate() {
        let fixture = Fixture::new();
        let editor = fixture.open();
        let locker = fixture.open();
        let observer = fixture.open();
        let (pid, application) = lock_editor_relation(&fixture, &editor, &locker);
        let plan = fixture.estimate(&fixture.request(&editor, "SELECT 733;"));
        assert_eq!(plan["state"], "completed");
        let expert = json!({"sessionId":fixture.session,"editorId":editor,"estimateId":plan["id"]});
        assert!(
            invoke(&fixture.main, "editor_estimate_json", expert.clone())
                .unwrap()
                .is_string()
        );
        let previous = fixture.peek(&editor)["batch"]["id"].clone();
        let run_id = Uuid::new_v4().to_string();
        invoke(
            &fixture.main,
            "editor_start",
            json!({
                "sessionId":fixture.session, "editorId":editor, "previousRunId":previous,
                "requestId":run_id, "source":"SELECT count(*) FROM ds_qa_estimate_lock;",
                "start":0, "end":0, "scope":"statement"
            }),
        )
        .unwrap();
        wait_for_relation_lock(&fixture, &observer, pid);
        end_only_this_test_backend(&fixture, &observer, pid, &application);
        fixture.run(&locker, "ROLLBACK;");
        let ordinary = wait_for(
            || fixture.peek(&editor),
            |s| s["batch"]["id"] == run_id && s["batch"]["active"] == false,
        );
        assert_eq!(ordinary["transaction"], "unknown");
        assert_eq!(fixture.status(&editor), plan);
        assert!(invoke(&fixture.main, "editor_estimate_json", expert).is_err());
    }

    #[test]
    #[ignore = "requires the disposable development PostgreSQL owner"]
    fn selected_estimate_is_bound_to_its_editor_and_keeps_sql_output_and_private_values_separate() {
        let fixture = Fixture::new();
        let editor = fixture.open();
        let other = fixture.open();
        let original = fixture.run(&editor, "CREATE TEMP TABLE ds_qa_estimate_scope(n int PRIMARY KEY,note text); \
            INSERT INTO ds_qa_estimate_scope VALUES(1,'fixture'); BEGIN; \
            INSERT INTO ds_qa_estimate_scope VALUES(2,'pending'); SELECT count(*)::bigint FROM ds_qa_estimate_scope;");
        assert_eq!(original["transaction"], "active");
        let page = fixture.page(&editor, &original, 4);
        assert_eq!(page["page"]["rows"][0][0]["value"], "2");
        assert!(fixture.status(&editor).is_null());
        let prefix = "SELECT '📦';\r\n";
        let selected = "SELECT count(*) FROM ds_qa_estimate_scope AS qa_plan_authored_alias \
            WHERE n >= :minimum::int AND :minimum::int > 0 AND note <> $9::text \
            AND note <> 'qa_plan_private_source_literal';";
        let source = format!("{prefix}{selected}\r\nSELECT :unselected;");
        let mut args = fixture.request(&editor, &source);
        args["scope"] = json!("selection");
        args["start"] = json!(prefix.encode_utf16().count());
        args["end"] = json!((prefix.to_owned() + selected).encode_utf16().count());
        args["bindings"] = json!([{"key":"$9","value":"qa_plan_private_binding_411"},{"key":":minimum","value":"1"}]);
        let plan = fixture.estimate(&args);
        assert_eq!(plan["id"], args["requestId"]);
        assert_eq!(plan["editorId"], editor);
        assert_eq!(plan["connectionId"], fixture.connection);
        assert_eq!(plan["connectionRevision"], fixture.revision);
        assert_eq!(plan["scope"], "selection");
        assert_eq!(plan["range"]["from"], args["start"]);
        assert_eq!(plan["range"]["to"], args["end"]);
        assert_eq!(plan["transaction"], "active");
        assert_eq!(plan["state"], "completed", "{plan}");
        assert!(check_node(&plan["root"]) >= 2);
        assert_eq!(fixture.peek(&editor), original);
        assert_eq!(fixture.page(&editor, &original, 4), page);
        assert!(fixture.status(&other).is_null());
        assert!(
            invoke(
                &fixture.main,
                "editor_estimate_status",
                json!({"sessionId":Uuid::new_v4().to_string(),"editorId":editor})
            )
            .is_err()
        );
        let secondary = window(&fixture.app, "secondary");
        let expert_args = json!({
            "sessionId":fixture.session,"editorId":editor,"estimateId":plan["id"]
        });
        for (command, body) in [
            ("editor_estimate", args.clone()),
            ("editor_estimate_status", fixture.key(&editor)),
            ("editor_estimate_json", expert_args.clone()),
            (
                "editor_cancel_estimate",
                json!({"sessionId":fixture.session,"editorId":editor,"estimateId":plan["id"]}),
            ),
        ] {
            assert!(invoke(&secondary, command, body).is_err());
        }
        assert_eq!(fixture.estimate(&args), plan);
        let mut altered = args.clone();
        altered["bindings"][0]["value"] = json!("qa_plan_altered_private_value");
        assert!(invoke(&fixture.main, "editor_estimate", altered).is_err());
        let mut stale = fixture.request(&editor, "SELECT 41;");
        stale["previousEstimateId"] = Value::Null;
        assert!(invoke(&fixture.main, "editor_estimate", stale).is_err());
        let mut reused_run = fixture.request(&editor, "SELECT 42;");
        reused_run["requestId"] = original["batch"]["id"].clone();
        assert!(invoke(&fixture.main, "editor_estimate", reused_run).is_err());
        assert!(invoke(&fixture.main, "editor_start", json!({
            "sessionId":fixture.session, "editorId":editor, "previousRunId":original["batch"]["id"],
            "requestId":plan["id"], "source":"SELECT 43;", "start":0, "end":0, "scope":"statement"
        })).is_err());
        assert_eq!(fixture.status(&editor), plan);
        assert_eq!(fixture.peek(&editor), original);
        fixture.audit(&editor, &plan, "completed");

        let serialized = plan.to_string();
        let private = [
            "qa_plan_private_source_literal",
            "qa_plan_private_binding_411",
            "qa_plan_authored_alias",
            ":minimum",
            ":unselected",
        ];
        for marker in private {
            assert!(!serialized.contains(marker));
        }
        let expert = invoke(&fixture.main, "editor_estimate_json", expert_args.clone()).unwrap();
        let exact = expert.as_str().unwrap();
        let raw: Value = serde_json::from_str(exact).unwrap();
        assert_eq!(raw[0]["Plan"]["Node Type"], "Aggregate");
        assert!(exact.contains("qa_plan_authored_alias"));
        assert!(exact.contains("qa_plan_private_binding_411"));
        for (field, wrong) in [
            ("sessionId", Uuid::new_v4().to_string()),
            ("editorId", other.clone()),
            ("estimateId", Uuid::new_v4().to_string()),
        ] {
            let mut wrong_owner = expert_args.clone();
            wrong_owner[field] = json!(wrong);
            assert!(invoke(&fixture.main, "editor_estimate_json", wrong_owner).is_err());
        }
        assert_eq!(fixture.peek(&editor), original);
        assert_eq!(fixture.page(&editor, &original, 4), page);
        for entry in std::fs::read_dir(fixture.directory.path()).unwrap() {
            let entry = entry.unwrap();
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("activity.sqlite")
                && entry.path().is_file()
            {
                let bytes = std::fs::read(entry.path()).unwrap();
                for marker in private {
                    assert!(!bytes.windows(marker.len()).any(|b| b == marker.as_bytes()));
                }
            }
        }
        let reference = fixture.run(&editor,
            "EXPLAIN (ANALYZE FALSE, FORMAT JSON) SELECT count(*) FROM ds_qa_estimate_scope AS qa_plan_authored_alias \
             WHERE n >= 1::int AND 1::int > 0 AND note <> 'qa_plan_private_binding_411'::text \
             AND note <> 'qa_plan_private_source_literal';");
        let reference_page = fixture.page(&editor, &reference, 0);
        assert_eq!(reference_page["page"]["rows"][0][0]["kind"], "json");
        assert_eq!(
            reference_page["page"]["rows"][0][0]["value"].as_str(),
            Some(exact)
        );
        let replaced = fixture.estimate(&fixture.request(&editor, "VALUES (44);"));
        assert_eq!(replaced["state"], "completed");
        assert!(invoke(&fixture.main, "editor_estimate_json", expert_args).is_err());
        let latest =
            json!({"sessionId":fixture.session,"editorId":editor,"estimateId":replaced["id"]});
        let rolled_back = fixture.run(
            &editor,
            "ROLLBACK; SELECT count(*)::bigint FROM ds_qa_estimate_scope;",
        );
        assert_eq!(
            fixture.page(&editor, &rolled_back, 1)["page"]["rows"][0][0]["value"],
            "1"
        );
        invoke(&fixture.main, "editor_close", fixture.key(&editor)).unwrap();
        assert!(invoke(&fixture.main, "editor_estimate_json", latest).is_err());
    }

    #[test]
    #[ignore = "requires the disposable development PostgreSQL owner"]
    fn dml_estimates_never_modify_target_rows_and_a_planning_error_restores_the_transaction() {
        let fixture = Fixture::new();
        let editor = fixture.open();
        let ordinary = fixture.run(
            &editor,
            "CREATE TEMP TABLE ds_qa_estimate_dml(id int PRIMARY KEY,n int); \
            INSERT INTO ds_qa_estimate_dml VALUES(1,17); SELECT n FROM ds_qa_estimate_dml;",
        );
        let initial_page = fixture.page(&editor, &ordinary, 2);
        let selected_pair = "SELECT 31; SELECT 32;";
        let mut multi = fixture.request(&editor, selected_pair);
        multi["scope"] = json!("selection");
        multi["end"] = json!(selected_pair.encode_utf16().count());
        let mut all = fixture.request(&editor, "SELECT 33;");
        all["scope"] = json!("all");
        let mut extra = fixture.request(&editor, "SELECT 34;");
        extra["bindings"] = json!([{"key":":unused","value":"unused_fixture_text"}]);
        let mut wrong_owner = fixture.request(&editor, "SELECT 35;");
        wrong_owner["sessionId"] = json!(Uuid::new_v4().to_string());
        for rejected in [
            multi,
            all,
            extra,
            wrong_owner,
            fixture.request(&editor, "EXPLAIN (ANALYZE TRUE) SELECT 36;"),
            fixture.request(
                &editor,
                "SELECT 37 INTO TEMP TABLE ds_qa_no_estimate_utility;",
            ),
            fixture.request(&editor, "SELECT :missing::text;"),
        ] {
            let error = invoke(&fixture.main, "editor_estimate", rejected).unwrap_err();
            assert_eq!(error["kind"], "rejected");
        }
        assert!(fixture.status(&editor).is_null());
        for (verb, sql) in [
            ("Insert", "INSERT INTO ds_qa_estimate_dml VALUES(:id,99);"),
            ("Update", "UPDATE ds_qa_estimate_dml SET n=99 WHERE id=:id;"),
            ("Delete", "DELETE FROM ds_qa_estimate_dml WHERE id=:id;"),
            (
                "Merge",
                "MERGE INTO ds_qa_estimate_dml AS dest USING (VALUES (:id::int)) AS incoming(id) ON dest.id=incoming.id \
                WHEN MATCHED THEN UPDATE SET n=99 WHEN NOT MATCHED THEN INSERT VALUES(incoming.id,99);",
            ),
        ] {
            let mut args = fixture.request(&editor, sql);
            args["bindings"] = json!([{"key":":id","value":if verb=="Insert" {"2"} else {"1"}}]);
            let plan = fixture.estimate(&args);
            assert_eq!(plan["state"], "completed", "{plan}");
            assert_eq!(plan["transaction"], "idle");
            assert_eq!(plan["root"]["operation"], verb);
            check_node(&plan["root"]);
            fixture.audit(&editor, &plan, "completed");
        }
        let cte = fixture.request(&editor,
            "WITH proposal AS (UPDATE ds_qa_estimate_dml SET n=98 RETURNING id) SELECT count(*) FROM proposal;");
        let cte_plan = fixture.estimate(&cte);
        assert_eq!(cte_plan["state"], "completed", "{cte_plan}");
        assert_eq!(cte_plan["root"]["nodeType"], "Aggregate");
        fixture.audit(&editor, &cte_plan, "completed");
        assert_eq!(fixture.peek(&editor), ordinary);
        assert_eq!(fixture.page(&editor, &ordinary, 2), initial_page);
        let in_transaction = fixture.run(
            &editor,
            "BEGIN; SAVEPOINT datastratum_private_estimate; SELECT id,n FROM ds_qa_estimate_dml ORDER BY id;",
        );
        assert_eq!(
            fixture.page(&editor, &in_transaction, 2)["page"]["rows"],
            json!([[
            {"kind":"int64","value":"1"},{"kind":"int64","value":"17"}]])
        );
        let failed = fixture.estimate(&fixture.request(&editor, "SELECT 1/0;"));
        assert_eq!(failed["state"], "failed");
        assert_eq!(failed["sqlstate"], "22012");
        assert_eq!(failed["transaction"], "active");
        assert!(failed["root"].is_null());
        fixture.audit(&editor, &failed, "failed");
        let mut invalid_integer = fixture.request(&editor, "SELECT :integer::int;");
        let private_value = "qa_plan_private_bad_integer";
        invalid_integer["bindings"] = json!([{"key":":integer", "value":private_value}]);
        let conversion = fixture.estimate(&invalid_integer);
        assert_eq!(conversion["state"], "failed");
        assert_eq!(conversion["sqlstate"], "22P02");
        assert_eq!(conversion["transaction"], "active");
        assert!(!conversion.to_string().contains(private_value));
        assert_eq!(fixture.peek(&editor), in_transaction);
        let after = fixture.run(
            &editor,
            "ROLLBACK TO SAVEPOINT datastratum_private_estimate; SELECT 23; ROLLBACK;",
        );
        assert_eq!(
            fixture.page(&editor, &after, 1)["page"]["rows"][0][0]["value"],
            "23"
        );
        assert_eq!(after["transaction"], "idle");
        let aborted = fixture.run(&editor, "BEGIN; SELECT 1/0;");
        assert_eq!(aborted["transaction"], "failed");
        assert!(
            invoke(
                &fixture.main,
                "editor_estimate",
                fixture.request(&editor, "SELECT 23;")
            )
            .is_err()
        );
        assert_eq!(fixture.peek(&editor), aborted);
        fixture.run(&editor, "ROLLBACK;");
        invoke(&fixture.main, "editor_close", fixture.key(&editor)).unwrap();
        assert!(
            invoke(
                &fixture.main,
                "editor_estimate_status",
                fixture.key(&editor)
            )
            .is_err()
        );
    }
}
