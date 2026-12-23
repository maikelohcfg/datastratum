use crate::{
    editor_commands::test_invoke as invoke,
    sqlite_file_ipc_tests::{Desktop, request},
};
use datastratum_core::{
    QueryExportEngine, QueryExportRequest, QueryResultPage, QueryResultSource,
    SqliteFileIntent as Intent,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindowBuilder};
use uuid::Uuid;

struct Workspace {
    desktop: Desktop,
    _data: tempfile::TempDir,
    path: PathBuf,
    session: Value,
}
impl Workspace {
    fn new(access: &str) -> Self {
        Self::on(Desktop::new(), access)
    }
    fn on(desktop: Desktop, access: &str) -> Self {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join("fixture.sqlite");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE edits(n INTEGER);INSERT INTO edits VALUES(1)")
            .unwrap();
        let picked = desktop.capture(&path, Intent::Open);
        let opened = invoke(&desktop.main, "sqlite_file_admit", request(&picked, access)).unwrap();
        Self {
            desktop,
            _data: data,
            path,
            session: opened["receipt"]["sessionId"].clone(),
        }
    }
    fn open(&self) -> Value {
        let args = json!({"sessionId":self.session,"requestId":uid()});
        let first = invoke(&self.desktop.main, "sqlite_editor_open", args.clone()).unwrap();
        assert_eq!(
            invoke(&self.desktop.main, "sqlite_editor_open", args).unwrap(),
            first
        );
        first["editorId"].clone()
    }
    fn args(&self, editor: &Value, mut args: Value) -> Value {
        args["sessionId"] = self.session.clone();
        args["editorId"] = editor.clone();
        args
    }
    fn call(&self, command: &str, editor: &Value, args: Value) -> Result<Value, Value> {
        invoke(&self.desktop.main, command, self.args(editor, args))
    }
    fn status(&self, editor: &Value) -> Value {
        self.call("sqlite_editor_status", editor, json!({}))
            .unwrap()
    }
    fn run_args(&self, editor: &Value, sql: &str) -> Value {
        json!({"sql":sql,"start":0,"end":0,"scope":"all","requestId":uid(),"previousRunId":self.status(editor)["batch"]["id"]})
    }
    fn observe(&self, editor: &Value, test: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let seen = self.status(editor);
            if test(&seen) {
                return seen;
            }
            assert!(
                start.elapsed() < Duration::from_secs(12),
                "timed out observing editor: {seen}"
            );
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    fn run_with(&self, editor: &Value, args: Value) -> Value {
        self.call("sqlite_editor_run", editor, args).unwrap();
        self.observe(editor, |s| s["batch"]["active"] == false)
    }
    fn run(&self, editor: &Value, sql: &str) -> Value {
        self.run_with(editor, self.run_args(editor, sql))
    }
    fn page(&self, editor: &Value, receipt: &Value, index: usize, page: usize) -> Value {
        self.call(
            "sqlite_editor_page",
            editor,
            json!({"runId":receipt["batch"]["id"],"statement":index,"page":page}),
        )
        .unwrap()["page"]["rows"]
            .clone()
    }
    fn fresh_value(&self) -> i64 {
        Connection::open(&self.path)
            .unwrap()
            .query_row("SELECT n FROM edits", [], |r| r.get(0))
            .unwrap()
    }
}
fn uid() -> String {
    Uuid::new_v4().to_string()
}
fn entry(s: &Value, n: usize) -> &Value {
    &s["batch"]["statements"][n]
}

#[test]
fn exports_large_original_result_after_source_changes() {
    use datastratum_core::{ExportPhase, QueryExportEngine, QueryResultPage, QueryResultSource};
    use std::{
        fs,
        io::{BufRead, BufReader},
    };

    let workspace = Workspace::new("read_write");
    let editor = workspace.open();
    let receipt = workspace.run(
        &editor,
        "WITH RECURSIVE seq(i) AS (
        VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<101025
    ) SELECT i,n+9007199254740992 AS value FROM seq CROSS JOIN edits ORDER BY i;",
    );
    assert_eq!(
        entry(&receipt, 0)["result"],
        json!({"limited":false,"pages":2021,"rows":"101025"})
    );
    let run = receipt["batch"]["id"].as_str().unwrap();
    Connection::open(&workspace.path)
        .unwrap()
        .execute("UPDATE edits SET n=2", [])
        .unwrap();
    assert_eq!(workspace.fresh_value(), 2);
    let late = workspace
        .call(
            "sqlite_editor_page",
            &editor,
            json!({
                "runId":run,"statement":0,"page":100,"pageSize":1000
            }),
        )
        .unwrap();
    assert_eq!(late["firstRow"], "100001");
    assert_eq!(late["pageCount"], 102);
    assert_eq!(late["page"]["rows"][999][1]["value"], "9007199254740993");

    let workbench = workspace
        .desktop
        .app
        .state::<crate::workspaces::Workspaces>()
        .sole();
    let source = QueryResultSource {
        engine: QueryExportEngine::Sqlite,
        session_id: workspace.session.as_str().unwrap().to_owned(),
        editor_id: editor.as_str().unwrap().to_owned(),
        run_id: run.to_owned(),
        statement: 0,
        result: 0,
        page: QueryResultPage {
            index: 100,
            size: Some(1000),
        },
    };
    let destination = tempfile::tempdir().unwrap();
    tauri::async_runtime::block_on(async {
        for (page_only, expected_rows, first) in [(false, 101_025, 1), (true, 1000, 100_001)] {
            let captured = workbench.capture_sqlite_result(&source).await.unwrap();
            assert!(captured.entire_unavailable.is_none());
            let page = if page_only {
                Some((captured.read)(source.page).await.unwrap())
            } else {
                None
            };
            let path = destination.path().join(format!("{first}.csv"));
            let job = crate::query_export::export_fixture_result(captured, page, &path).await;
            assert_eq!(job.phase, ExportPhase::Published);
            assert_eq!(job.rows, expected_rows.to_string());
            let mut lines = BufReader::new(fs::File::open(path).unwrap()).lines();
            assert_eq!(lines.next().unwrap().unwrap(), "i,value");
            for index in 0..expected_rows {
                assert_eq!(
                    lines.next().unwrap().unwrap(),
                    format!("{},9007199254740993", index + first)
                );
            }
            assert!(lines.next().is_none());
        }
        let mut foreign = source.clone();
        foreign.editor_id = Uuid::new_v4().to_string();
        assert!(workbench.capture_sqlite_result(&foreign).await.is_err());
    });
    assert_eq!(workspace.status(&editor)["batch"]["id"], run);
    workspace
        .call("sqlite_editor_close", &editor, json!({}))
        .unwrap();
    assert!(tauri::async_runtime::block_on(workbench.capture_sqlite_result(&source)).is_err());
}

#[test]
fn query_export_pins_retained_scope_and_streams_on_the_transaction_owner() {
    use datastratum_core::{
        QueryExportChunk, QueryExportEngine, QueryExportSink, QueryResultPage, QueryResultSource,
        QueryRunSource, Value as Cell,
    };
    use std::sync::{Arc, Mutex};

    let workspace = Workspace::new("read_write");
    let tab = workspace.open();
    let receipt = workspace.run(&tab, "BEGIN; UPDATE edits SET n=42; SELECT n FROM edits");
    let editor_id = tab.as_str().unwrap().to_owned();
    let session_id = workspace.session.as_str().unwrap().to_owned();
    let run_id = receipt["batch"]["id"].as_str().unwrap().to_owned();
    let workbench = workspace
        .desktop
        .app
        .state::<crate::workspaces::Workspaces>()
        .sole();
    let captured =
        tauri::async_runtime::block_on(workbench.capture_sqlite_result(&QueryResultSource {
            engine: QueryExportEngine::Sqlite,
            session_id: session_id.clone(),
            editor_id: editor_id.clone(),
            run_id: run_id.clone(),
            statement: 2,
            result: 0,
            page: QueryResultPage {
                index: 0,
                size: Some(1000),
            },
        }))
        .unwrap();
    assert!(captured.entire_unavailable.is_none());
    assert_eq!(captured.rows, 1);
    let page = tauri::async_runtime::block_on((captured.read)(QueryResultPage {
        index: 0,
        size: Some(1000),
    }))
    .unwrap();
    assert_eq!(page.page.rows, vec![vec![Cell::Int64("42".into())]]);
    assert_eq!(workspace.fresh_value(), 1);

    let sql = "UPDATE edits SET n=n+1 RETURNING n";
    let export = tauri::async_runtime::block_on(workbench.capture_sqlite_run(&QueryRunSource {
        engine: QueryExportEngine::Sqlite,
        session_id,
        editor_id,
        previous_run_id: Some(run_id),
        sql: sql.into(),
        start: 0,
        end: 0,
        bindings: Vec::new(),
        sequence: None,
    }))
    .unwrap();
    assert_eq!(export.review_sql, sql);
    let rows = Arc::new(Mutex::new(Vec::new()));
    let collected = rows.clone();
    let next = uid();
    let marks = Arc::new(Mutex::new(Vec::new()));
    let marked = marks.clone();
    let sink = QueryExportSink::new(
        next.clone(),
        |_| Box::pin(async { panic!("expected blocking stream") }),
        move |chunk| {
            match chunk {
                QueryExportChunk::Columns(columns) => assert_eq!(columns[0].name, "n"),
                QueryExportChunk::Rows(rows) => collected.lock().unwrap().extend(rows),
            }
            Ok(())
        },
        || false,
        || false,
        || Box::pin(std::future::pending()),
    )
    .on_transaction(move |state| marked.lock().unwrap().push(state));
    tauri::async_runtime::block_on((export.execute)(sink)).unwrap();
    assert_eq!(*rows.lock().unwrap(), vec![vec![Cell::Int64("43".into())]]);
    // The UPDATE ran inside the tab's open transaction, as the record says.
    assert_eq!(
        *marks.lock().unwrap(),
        [datastratum_core::ExportTransaction::Open]
    );
    assert_eq!(workspace.status(&tab)["batch"]["id"], next);
    assert!(tauri::async_runtime::block_on((captured.guard)()).is_err());
    assert_eq!(workspace.fresh_value(), 1);
    let committed = workspace.run(&tab, "COMMIT");
    assert_eq!(workspace.fresh_value(), 43);
    // In autocommit the same export records no open transaction.
    let export = tauri::async_runtime::block_on(workbench.capture_sqlite_run(&QueryRunSource {
        engine: QueryExportEngine::Sqlite,
        session_id: workspace.session.as_str().unwrap().to_owned(),
        editor_id: tab.as_str().unwrap().to_owned(),
        previous_run_id: Some(committed["batch"]["id"].as_str().unwrap().to_owned()),
        sql: "SELECT n FROM edits".into(),
        start: 0,
        end: 0,
        bindings: Vec::new(),
        sequence: None,
    }))
    .unwrap();
    let marks = Arc::new(Mutex::new(Vec::new()));
    let marked = marks.clone();
    let sink = QueryExportSink::new(
        uid(),
        |_| Box::pin(async { panic!("expected blocking stream") }),
        |_| Ok(()),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    )
    .on_transaction(move |state| marked.lock().unwrap().push(state));
    tauri::async_runtime::block_on((export.execute)(sink)).unwrap();
    println!("SQLite export marks: inside BEGIN Open, in autocommit {marks:?}");
    assert_eq!(
        *marks.lock().unwrap(),
        [datastratum_core::ExportTransaction::Idle]
    );
}

#[test]
fn native_editor_scopes_format_results_and_ownership() {
    let w = Workspace::new("read_write");
    let tab = w.open();
    let other = WebviewWindowBuilder::new(&w.desktop.app, "other", Default::default())
        .build()
        .unwrap();
    assert!(invoke(&other, "sqlite_editor_status", w.args(&tab, json!({}))).is_err());
    let sql = "SELECT '😀';\nCREATE TRIGGER bump AFTER INSERT ON edits BEGIN UPDATE edits SET n=n+1; SELECT CASE WHEN 1 THEN ';' END; END;\nSELECT 9;";
    let cursor = sql[..sql.find("CASE").unwrap()].encode_utf16().count();
    let preview = w
        .call(
            "sqlite_editor_preview",
            &tab,
            json!({"sql":sql,"start":cursor,"end":cursor,"scope":"statement"}),
        )
        .unwrap();
    assert_eq!(preview.as_array().unwrap().len(), 1);
    assert_eq!(
        (
            preview[0]["startLine"].as_u64(),
            preview[0]["endLine"].as_u64()
        ),
        (Some(2), Some(2))
    );
    let mut partial = w.run_args(&tab, sql);
    partial["scope"] = json!("selection");
    partial["end"] = json!(2);
    assert_eq!(
        w.call("sqlite_editor_run", &tab, partial).unwrap_err()["kind"],
        "rejected"
    );
    assert!(w.status(&tab)["batch"].is_null());
    let draft = "DELETE FROM edits;\nselect n,n from edits;";
    let start = draft.find("select").unwrap();
    let formatted = w
        .call(
            "sqlite_editor_format",
            &tab,
            json!({"sql":draft,"start":start,"end":draft.len()}),
        )
        .unwrap();
    assert!(formatted.as_str().unwrap().starts_with("SELECT"));
    assert!(formatted.as_str().unwrap().contains("\nFROM"));
    let mut selection = w.run_args(&tab, draft);
    selection["scope"] = json!("selection");
    selection["start"] = json!(start);
    selection["end"] = json!(draft.len());
    let result = w.run_with(&tab, selection);
    assert_eq!(w.page(&tab, &result, 0, 0)[0][0]["value"], "1");
    let mut current = w.run_args(&tab, sql);
    current["scope"] = json!("statement");
    current["start"] = json!(cursor);
    current["end"] = json!(cursor);
    assert_eq!(entry(&w.run_with(&tab, current), 0)["state"], "completed");
    let result=w.run(&tab,"CREATE TABLE mix(v); INSERT INTO mix VALUES(9007199254740993),(''),(X''),(NULL),(1.5),(CAST(X'FF' AS TEXT)); SELECT v FROM mix; SELECT unknown_column FROM edits; DELETE FROM edits;");
    assert_eq!(entry(&result, 1)["affectedRows"], "6");
    assert_eq!(entry(&result, 3)["code"], 1);
    assert_eq!(entry(&result, 4)["state"], "not_run");
    assert_eq!(
        w.page(&tab, &result, 2, 0),
        json!([[{"kind":"int64","value":"9007199254740993"}],[{"kind":"text","value":""}],[{"kind":"bytes","value":[]}],[{"kind":"null"}],[{"kind":"float","value":"1.5"}],[{"kind":"native_binary","value":[255]}]])
    );
    let pages=w.run(&tab,"WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM c WHERE n<1260) SELECT n FROM c;");
    assert_eq!(
        entry(&pages, 0)["result"],
        json!({"limited":false,"pages":26,"rows":"1260"})
    );
    assert_eq!(w.page(&tab, &pages, 0, 25)[9][0]["value"], "1260");
    let late = w
        .call(
            "sqlite_editor_page",
            &tab,
            json!({"runId":pages["batch"]["id"],"statement":0,"page":1,"pageSize":1000}),
        )
        .unwrap();
    assert_eq!(late["firstRow"], "1001");
    assert_eq!(late["pageCount"], 2);
    assert_eq!(late["page"]["rows"][259][0]["value"], "1260");
    assert!(
        w.call(
            "sqlite_editor_page",
            &tab,
            json!({"runId":result["batch"]["id"],"statement":2,"page":0})
        )
        .is_err()
    );
    w.desktop.close(&w.session).unwrap();
    assert!(w.call("sqlite_editor_status", &tab, json!({})).is_err());
}

#[test]
fn isolated_transactions_busy_commit_and_lost_native_reply() {
    let w = Workspace::new("read_write");
    let writer = w.open();
    let reader = w.open();
    let open = w.run(&reader, "BEGIN; SELECT n FROM edits;");
    assert_eq!(open["transaction"], "active");
    let update = w.run(
        &writer,
        "BEGIN IMMEDIATE; UPDATE edits SET n=n+1 RETURNING n;",
    );
    assert_eq!(w.page(&writer, &update, 1, 0)[0][0]["value"], "2");
    assert_eq!(entry(&update, 1)["affectedRows"], "1");
    let busy = w.run(&writer, "COMMIT; UPDATE edits SET n=88;");
    assert_eq!(entry(&busy, 0)["code"], 5);
    assert_eq!(entry(&busy, 1)["state"], "not_run");
    assert_eq!(busy["autocommit"], false);
    let seen = w.run(&reader, "SELECT n FROM edits; ROLLBACK;");
    assert_eq!(w.page(&reader, &seen, 0, 0)[0][0]["value"], "1");
    tauri::async_runtime::block_on(
        w.desktop
            .app
            .state::<crate::workspaces::Workspaces>()
            .sole()
            .lose_sqlite_reply(w.session.as_str().unwrap(), writer.as_str().unwrap()),
    );
    let commit = w.run_args(&writer, "COMMIT; UPDATE edits SET n=77;");
    let lost = w.run_with(&writer, commit.clone());
    assert_eq!(entry(&lost, 0)["state"], "outcome_unknown");
    assert_eq!(entry(&lost, 1)["state"], "not_run");
    assert_eq!(lost["available"], false);
    assert_eq!(lost["transaction"], "unknown");
    assert!(lost["autocommit"].is_null());
    assert_eq!(w.call("sqlite_editor_run", &writer, commit).unwrap(), lost);
    let verifier = w.open();
    let checked = w.run(&verifier, "SELECT n FROM edits;");
    assert_eq!(w.page(&verifier, &checked, 0, 0)[0][0]["value"], "2");
    assert_eq!(w.fresh_value(), 2);
    let journal = Connection::open(w.desktop.private.path().join("activity.sqlite")).unwrap();
    let unknown: i64 = journal
        .query_row(
            "SELECT count(*) FROM event WHERE state='outcome_unknown'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unknown, 1);
    let pending = w.run(&verifier, "BEGIN; UPDATE edits SET n=99;");
    assert_eq!(pending["autocommit"], false);
    w.call("sqlite_editor_close", &verifier, json!({})).unwrap();
    w.call("sqlite_editor_close", &verifier, json!({})).unwrap();
    assert_eq!(w.fresh_value(), 2);
    w.desktop.close(&w.session).unwrap();
}

#[test]
fn read_only_scope_and_cancellation_remain_on_the_owning_tab() {
    let w = Workspace::new("read_only");
    let tab = w.open();
    let other = w.open();
    assert_eq!(w.status(&tab)["access"], "read_only");
    let write = w.run(&tab, "UPDATE edits SET n=7; SELECT 1;");
    assert_eq!(entry(&write, 0)["code"], 8);
    assert_eq!(entry(&write, 1)["state"], "not_run");
    let outside = w.path.with_file_name("unselected.sqlite");
    let attach = w.run(
        &tab,
        &format!("ATTACH DATABASE '{}' AS outside", outside.display()),
    );
    assert_eq!(entry(&attach, 0)["code"], 23);
    assert!(!outside.exists());
    let args=w.run_args(&tab,"BEGIN; WITH RECURSIVE c(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM c) SELECT sum(n) FROM c; SELECT 78;");
    let started = w.call("sqlite_editor_run", &tab, args).unwrap();
    w.observe(&tab, |s| entry(s, 1)["state"] == "running");
    let run = &started["batch"]["id"];
    assert!(
        w.call("sqlite_editor_cancel", &other, json!({"runId":run}))
            .is_err()
    );
    assert_eq!(w.run(&other, "SELECT 1;")["transaction"], "idle");
    w.call("sqlite_editor_cancel", &tab, json!({"runId":run}))
        .unwrap();
    let cancelled = w.observe(&tab, |s| s["batch"]["active"] == false);
    assert_eq!(entry(&cancelled, 1)["state"], "cancelled");
    assert_eq!(entry(&cancelled, 2)["state"], "not_run");
    assert_eq!(cancelled["transaction"], "active");
    assert_eq!(w.run(&tab, "ROLLBACK;")["transaction"], "idle");
    w.desktop.close(&w.session).unwrap();
}

#[test]
fn replayed_requests_never_apply_a_write_twice() {
    let w = Workspace::new("read_write");
    let tab = w.open();
    let args = w.run_args(&tab, "UPDATE edits SET n=n+1;");
    let final_view = w.run_with(&tab, args.clone());
    assert_eq!(
        w.call("sqlite_editor_run", &tab, args.clone()).unwrap(),
        final_view
    );
    let mut changed = args.clone();
    changed["sql"] = json!("DELETE FROM edits;");
    assert_eq!(
        w.call("sqlite_editor_run", &tab, changed).unwrap_err()["kind"],
        "rejected"
    );
    w.run(&tab, "SELECT 1;");
    assert_eq!(
        w.call("sqlite_editor_run", &tab, args).unwrap_err()["kind"],
        "rejected"
    );
    assert_eq!(w.fresh_value(), 2);
    w.desktop.close(&w.session).unwrap();
}

#[cfg(unix)]
#[test]
fn file_replacement_withdraws_cached_results_and_retires_child_handles() {
    let w = Workspace::new("read_write");
    let tab = w.open();
    let result = w.run(&tab, "SELECT n FROM edits;");
    std::fs::rename(&w.path, w.path.with_extension("old")).unwrap();
    Connection::open(&w.path)
        .unwrap()
        .execute_batch("CREATE TABLE replacement(n)")
        .unwrap();
    assert!(
        w.call(
            "sqlite_editor_page",
            &tab,
            json!({"runId":result["batch"]["id"],"statement":0,"page":0})
        )
        .is_err()
    );
    assert!(w.call("sqlite_editor_run",&tab,json!({"sql":"DROP TABLE replacement","scope":"all","start":0,"end":0,"previousRunId":result["batch"]["id"],"requestId":uid()})).is_err());
    assert_eq!(w.desktop.context()["state"], "sqlite_closed");
    w.desktop.close(&w.session).unwrap();
}

#[test]
fn closing_a_running_tab_prevents_pending_writes_and_open_replay() {
    let w = Workspace::new("read_write");
    let open = json!({"sessionId":w.session,"requestId":uid()});
    let tab =
        invoke(&w.desktop.main, "sqlite_editor_open", open.clone()).unwrap()["editorId"].clone();
    let peer = w.open();
    let args=w.run_args(&tab,"BEGIN; UPDATE edits SET n=9; WITH RECURSIVE c(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM c) SELECT sum(n) FROM c; COMMIT;");
    w.call("sqlite_editor_run", &tab, args).unwrap();
    w.observe(&tab, |s| entry(s, 2)["state"] == "running");
    w.call("sqlite_editor_close", &tab, json!({})).unwrap();
    assert!(invoke(&w.desktop.main, "sqlite_editor_open", open).is_err());
    assert!(w.call("sqlite_editor_status", &tab, json!({})).is_err());
    let visible = w.run(&peer, "SELECT n FROM edits;");
    assert_eq!(w.page(&peer, &visible, 0, 0)[0][0]["value"], "1");
    assert_eq!(w.fresh_value(), 1);
    w.desktop.close(&w.session).unwrap();
}

#[test]
fn partial_constraint_failure_shows_the_native_count_and_stops_the_batch() {
    let workspace = Workspace::new("read_write");
    let tab = workspace.open();
    let result=workspace.run(&tab,"CREATE TABLE constrained(n INTEGER UNIQUE); INSERT INTO constrained VALUES(10),(20),(21); UPDATE OR FAIL constrained SET n=n+1; DELETE FROM constrained;");
    let failed = entry(&result, 2);
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["code"], 2067);
    assert_eq!(failed["affectedRows"], "1");
    assert!(failed["message"].as_str().unwrap().contains("Verify"));
    assert_eq!(entry(&result, 3)["state"], "not_run");
    let fresh = workspace.open();
    let observed = workspace.run(&fresh, "SELECT n FROM constrained ORDER BY rowid");
    let rows = workspace.page(&fresh, &observed, 0, 0);
    assert_eq!(
        (rows[0][0]["value"].as_str(), rows[1][0]["value"].as_str()),
        (Some("11"), Some("20"))
    );
    workspace.desktop.close(&workspace.session).unwrap();
}

/// A replaced page loses its editor ids, and nothing lists editors. The page-load
/// handler closes them as their Close would: the statement is interrupted and the
/// open transaction is rolled back.
#[test]
fn a_replaced_page_closes_its_running_tabs_and_rolls_back() {
    let w = Workspace::new("read_write");
    let tab = w.open();
    let args=w.run_args(&tab,"BEGIN; UPDATE edits SET n=9; WITH RECURSIVE c(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM c) SELECT sum(n) FROM c; COMMIT;");
    w.call("sqlite_editor_run", &tab, args).unwrap();
    w.observe(&tab, |s| entry(s, 2)["state"] == "running");
    let context = w.desktop.context();
    assert!(!context.to_string().contains(tab.as_str().unwrap()));
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(entry(&w.status(&tab), 2)["state"], "running");
    let held = Connection::open(&w.path)
        .unwrap()
        .execute("UPDATE edits SET n=5", []);
    assert!(held.is_err(), "the open transaction holds the write lock");

    let reloaded = Instant::now();
    crate::workbench_windows::page_loaded(w.desktop.app.handle(), w.desktop.main.label());
    while w.call("sqlite_editor_status", &tab, json!({})).is_ok() {
        assert!(
            reloaded.elapsed() < Duration::from_secs(5),
            "the tab was not closed"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    println!(
        "page_loaded: SQLite tab closed after {:?}",
        reloaded.elapsed()
    );
    assert_eq!(w.fresh_value(), 1, "the update was rolled back");
    Connection::open(&w.path)
        .unwrap()
        .execute("UPDATE edits SET n=2", [])
        .unwrap();
    w.desktop.close(&w.session).unwrap();
}

/// An open the reload overtakes: the page that sent it was replaced while its native
/// open ran, after the release had taken the window's editors. The open closes its
/// session and says so, rather than leaving a tab no page can address.
#[test]
fn an_open_overtaken_by_a_reload_closes_its_session() {
    use tauri::Manager;
    let w = Workspace::new("read_write");
    let host = w
        .desktop
        .app
        .state::<crate::workspaces::Workspaces>()
        .sole();
    let (seen, resume) = host.pause_next_editor_open();
    let main = w.desktop.main.clone();
    let args = json!({"sessionId":w.session,"requestId":uid()});
    let opening = std::thread::spawn(move || invoke(&main, "sqlite_editor_open", args));
    let editor = json!(tauri::async_runtime::block_on(seen).unwrap().to_string());
    crate::workbench_windows::page_loaded(w.desktop.app.handle(), w.desktop.main.label());
    resume.send(()).unwrap();
    let opened = opening.join().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let status = w.call("sqlite_editor_status", &editor, json!({}));
    println!(
        "open overtaken by a reload: SQLite open {}; its editor afterwards: {}",
        match &opened {
            Ok(_) => "succeeded".to_string(),
            Err(e) => format!("failed: {e}"),
        },
        if status.is_ok() {
            "still open"
        } else {
            "closed"
        }
    );
    assert!(
        opened.unwrap_err().to_string().contains("reloaded"),
        "the open reports the reload"
    );
    assert!(status.is_err(), "the overtaken editor was closed");
    let fresh = w.open();
    assert_eq!(
        entry(&w.run(&fresh, "SELECT 1"), 0)["state"],
        "completed",
        "the source stays for the new page"
    );
    w.desktop.close(&w.session).unwrap();
}

/// A desktop with the SQLite and DuckDB editor commands, the query export's start and
/// the export list, as the page has them.
pub(super) fn export_desktop() -> Desktop {
    use crate::{MongoBrowser, Workbench, desktop_context, profiles::Profiles};
    use tauri::test::mock_builder;
    let private = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(Profiles::new(private.path().to_owned()))
        .manage(crate::sqlserver::SqlServer::new(false))
        .manage(crate::export_commands::Exports::open(
            &private.path().join("exports"),
        ))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .invoke_handler(tauri::generate_handler![
            crate::workbench_context,
            crate::workbench::duckdb_editors::duckdb_editor_open,
            crate::workbench::duckdb_editors::duckdb_editor_status,
            crate::workbench::duckdb_editors::duckdb_editor_run,
            crate::workbench::duckdb_editors::duckdb_editor_preview,
            crate::workbench::duckdb_editors::duckdb_editor_format,
            crate::workbench::duckdb_editors::duckdb_editor_page,
            crate::workbench::duckdb_editors::duckdb_editor_close,
            crate::workbench::duckdb_sources::duckdb_source_open,
            crate::workbench::duckdb_sources::workbench_disconnect,
            crate::workbench::sqlite_editors::sqlite_editor_close,
            crate::workbench::sqlite_editors::sqlite_editor_page,
            crate::workbench::sqlite_editors::sqlite_editor_run,
            crate::workbench::sqlite_editors::sqlite_editor_status,
            crate::workbench::sqlite_editors::sqlite_editor_open,
            crate::workbench::sqlite_files::sqlite_file_admit,
            crate::workbench::sqlite_files::sqlite_file_disconnect,
            crate::query_export::query_export_start,
            crate::export_commands::export_list,
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    Desktop { private, app, main }
}

/// The retained result of `run` on `editor`, as an export request names it.
pub(super) fn retained(
    engine: QueryExportEngine,
    session: &Value,
    editor: &Value,
    run: &Value,
) -> QueryExportRequest {
    QueryExportRequest::Retained {
        source: QueryResultSource {
            engine,
            session_id: session.as_str().unwrap().into(),
            editor_id: editor.as_str().unwrap().into(),
            run_id: run.as_str().unwrap().into(),
            statement: 0,
            result: 0,
            page: QueryResultPage {
                index: 0,
                size: Some(1000),
            },
        },
    }
}

/// A reload while an export holds its SQL tab leaves the tab to the export. The
/// replaced page could still send a Run with the tab's id and the run id it knew:
/// the tab refuses it, and a new export, and the export goes on to publish. With
/// the refusal turned off (`keep_runs`), the same Run writes to the file.
#[test]
fn a_tab_kept_for_its_export_refuses_the_replaced_pages_run() {
    use crate::query_export::{ExportingEditors, settled_for_test, start_for_test};
    for keep_runs in [false, true] {
        let w = Workspace::on(export_desktop(), "read_write");
        let tab = w.open();
        let shown = w.run(&tab, "SELECT n FROM edits");
        let editor = Uuid::parse_str(tab.as_str().unwrap()).unwrap();
        if keep_runs {
            ExportingEditors::keep_runs_for_test(editor);
        }
        let (held, resume) = ExportingEditors::pause_export_for_test(editor);
        let request = retained(
            QueryExportEngine::Sqlite,
            &w.session,
            &tab,
            &shown["batch"]["id"],
        );
        let path = w.desktop.private.path().join("kept.csv");
        let job = start_for_test(&w.desktop.main, &request, &path).unwrap();
        tauri::async_runtime::block_on(held).unwrap();
        crate::workbench_windows::page_loaded(w.desktop.app.handle(), w.desktop.main.label());

        let late = w.call(
            "sqlite_editor_run",
            &tab,
            w.run_args(&tab, "UPDATE edits SET n=n+10"),
        );
        let again = start_for_test(
            &w.desktop.main,
            &request,
            &w.desktop.private.path().join("again.csv"),
        );
        if keep_runs {
            assert!(late.is_ok(), "{late:?}");
            w.observe(&tab, |s| s["batch"]["active"] == false);
            assert_eq!(w.fresh_value(), 11, "the Run wrote to the file");
        } else {
            let refused = late.unwrap_err().to_string();
            assert!(refused.contains("reloaded"), "{refused}");
            assert!(again.unwrap_err().to_string().contains("reloaded"));
            assert_eq!(w.fresh_value(), 1, "nothing reached the file");
            assert_eq!(w.status(&tab)["batch"]["id"], shown["batch"]["id"]);
        }
        resume.send(()).unwrap();
        let phase = settled_for_test(&w.desktop.main, &job);
        let closed = Instant::now();
        while w.call("sqlite_editor_status", &tab, json!({})).is_ok() {
            assert!(
                closed.elapsed() < Duration::from_secs(5),
                "the tab was not closed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        println!(
            "SQLite tab kept for its export (refusal {}): late Run {}; the export {phase}; \
             the tab closed {:?} after it settled",
            if keep_runs { "off" } else { "on" },
            if keep_runs { "ran" } else { "refused" },
            closed.elapsed()
        );
        if !keep_runs {
            assert_eq!(phase, "published");
            assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), "n\r\n1");
        }
        w.desktop.close(&w.session).unwrap();
    }
}

/// A batch the page started before the reload, on a tab a retained-result export
/// then keeps, sends no statement after the reload: its first UPDATE keeps its
/// effect in autocommit and its second is not sent. With the refusal off, the second
/// is sent too.
#[test]
fn a_batch_on_a_tab_kept_for_its_export_stops_at_its_next_statement() {
    use crate::query_export::{ExportingEditors, settled_for_test, start_for_test};
    use tauri::Manager;
    for keep_runs in [false, true] {
        let w = Workspace::on(export_desktop(), "read_write");
        let tab = w.open();
        let shown = w.run(&tab, "SELECT n FROM edits");
        let editor = Uuid::parse_str(tab.as_str().unwrap()).unwrap();
        if keep_runs {
            ExportingEditors::keep_runs_for_test(editor);
        }
        let (held, resume) = ExportingEditors::pause_export_for_test(editor);
        let request = retained(
            QueryExportEngine::Sqlite,
            &w.session,
            &tab,
            &shown["batch"]["id"],
        );
        let job = start_for_test(
            &w.desktop.main,
            &request,
            &w.desktop.private.path().join("kept.csv"),
        )
        .unwrap();
        tauri::async_runtime::block_on(held).unwrap();
        // The page's batch runs its first statement and waits at its receipt.
        let host = w
            .desktop
            .app
            .state::<crate::workspaces::Workspaces>()
            .sole();
        let (observed, release) = tauri::async_runtime::block_on(
            host.pause_sqlite_receipt(w.session.as_str().unwrap(), tab.as_str().unwrap()),
        );
        w.call(
            "sqlite_editor_run",
            &tab,
            w.run_args(&tab, "UPDATE edits SET n=n+10; UPDATE edits SET n=n+100;"),
        )
        .unwrap();
        tauri::async_runtime::block_on(async {
            tokio::time::timeout(Duration::from_secs(10), observed)
                .await
                .unwrap()
                .unwrap();
        });
        crate::workbench_windows::page_loaded(w.desktop.app.handle(), w.desktop.main.label());
        release.send(()).unwrap();
        let settled = w.observe(&tab, |s| s["batch"]["active"] == false);
        let next = &settled["batch"]["statements"][1]["state"];
        let value = w.fresh_value();
        println!(
            "SQLite batch on a kept tab (refusal {}): first {}, next {next}; n is {value}",
            if keep_runs { "off" } else { "on" },
            settled["batch"]["statements"][0]["state"]
        );
        assert_eq!(settled["batch"]["statements"][0]["state"], "completed");
        if keep_runs {
            assert_eq!(next, "completed");
            assert_eq!(value, 111, "both statements wrote");
        } else {
            assert_eq!(next, "not_run");
            assert_eq!(value, 11, "only the first statement wrote");
        }
        resume.send(()).unwrap();
        settled_for_test(&w.desktop.main, &job);
        let closed = Instant::now();
        while w.call("sqlite_editor_status", &tab, json!({})).is_ok() {
            assert!(
                closed.elapsed() < Duration::from_secs(5),
                "the tab was not closed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        w.desktop.close(&w.session).unwrap();
    }
}

/// How a test sets up the workspace's overtaken opens.
#[derive(Clone, Copy)]
enum Overtaken {
    Released,
    UnderLock,
    Uncounted,
}

/// An open that its page's reload overtook, held just before it closes its tab: the
/// probe says whether its session has closed, the sender lets the close go on, and the
/// thread ends with what the open returned.
type Closing = (
    Box<dyn Fn() -> bool + Send>,
    tokio::sync::oneshot::Sender<()>,
    std::thread::JoinHandle<Result<Value, Value>>,
);

fn overtaken_and_closing(w: &Workspace, how: Overtaken) -> Closing {
    let host = w
        .desktop
        .app
        .state::<crate::workspaces::Workspaces>()
        .sole();
    match how {
        Overtaken::Released => {}
        Overtaken::UnderLock => host.close_overtaken_under_lock_for_test(),
        Overtaken::Uncounted => host.leave_overtaken_uncounted_for_test(),
    }
    let (seen, resume) = host.pause_next_editor_open();
    let (closing, finish) = host.pause_next_overtaken_close();
    let main = w.desktop.main.clone();
    let args = json!({"sessionId":w.session,"requestId":uid()});
    let opening = std::thread::spawn(move || invoke(&main, "sqlite_editor_open", args));
    tauri::async_runtime::block_on(seen).unwrap();
    crate::workbench_windows::page_loaded(w.desktop.app.handle(), w.desktop.main.label());
    resume.send(()).unwrap();
    let (_, probe) = tauri::async_runtime::block_on(closing).unwrap();
    (probe, finish, opening)
}

/// A new page's open, which ends in the returned receiver.
fn opening(w: &Workspace) -> std::sync::mpsc::Receiver<Result<Value, Value>> {
    let main = w.desktop.main.clone();
    let args = json!({"sessionId":w.session,"requestId":uid()});
    let (sent, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent.send(invoke(&main, "sqlite_editor_open", args));
    });
    answer
}

const PROMPT: Duration = Duration::from_secs(2);

/// An overtaken open releases the workspace state lock before it closes its tab, so the
/// new page's open proceeds; the closing tab keeps its place among the eight until its
/// close ends, so the new page cannot have eight tabs while it closes.
#[test]
fn an_overtaken_tab_closes_outside_the_workspace_lock_and_keeps_its_place() {
    let w = Workspace::new("read_write");
    let (closed, finish, overtaken) = overtaken_and_closing(&w, Overtaken::Released);
    let first = opening(&w)
        .recv_timeout(PROMPT)
        .expect("an open proceeds while the overtaken tab closes");
    assert!(first.is_ok(), "{first:?}");
    for _ in 1..7 {
        w.open();
    }
    let eighth = opening(&w).recv_timeout(PROMPT).unwrap();
    println!("eighth tab while the overtaken one closes: {eighth:?}");
    assert!(
        eighth.unwrap_err().to_string().contains("ninth tab"),
        "the closing tab still counts"
    );
    assert!(!closed(), "the overtaken tab is still closing");
    finish.send(()).unwrap();
    assert!(
        overtaken
            .join()
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("reloaded"),
        "the open reports the reload"
    );
    assert!(closed(), "the overtaken tab's session closed");
    let eighth = opening(&w).recv_timeout(PROMPT).unwrap();
    assert!(
        eighth.is_ok(),
        "its place is free once it closed: {eighth:?}"
    );
    w.desktop.close(&w.session).unwrap();
}

/// A disconnect while an overtaken tab is still closing closes it before it returns.
#[test]
fn a_disconnect_waits_for_an_overtaken_tab_that_is_closing() {
    let w = Workspace::new("read_write");
    let (closed, finish, overtaken) = overtaken_and_closing(&w, Overtaken::Released);
    assert!(!closed());
    w.desktop.close(&w.session).unwrap();
    println!(
        "overtaken tab closed when the disconnect returned: {}",
        closed()
    );
    assert!(closed(), "the disconnect closed the overtaken tab");
    finish.send(()).unwrap();
    assert!(overtaken.join().unwrap().is_err());
}

/// Negative control: an overtaken open that closes its tab under the workspace state
/// lock holds the new page's open until its close ends.
#[test]
fn control_an_overtaken_close_under_the_lock_holds_the_workspace() {
    let w = Workspace::new("read_write");
    let (_, finish, overtaken) = overtaken_and_closing(&w, Overtaken::UnderLock);
    let held = opening(&w);
    let answer = held.recv_timeout(PROMPT);
    println!("open while an overtaken tab closes under the lock: {answer:?}");
    assert!(answer.is_err(), "the open waits for the close");
    finish.send(()).unwrap();
    assert!(overtaken.join().unwrap().is_err());
    assert!(held.recv_timeout(PROMPT).unwrap().is_ok());
    w.desktop.close(&w.session).unwrap();
}

/// Negative control: an overtaken tab that does not count while it closes lets the new
/// page open eight tabs beside it.
#[test]
fn control_an_uncounted_overtaken_close_lets_a_ninth_session_open() {
    let w = Workspace::new("read_write");
    let (closed, finish, overtaken) = overtaken_and_closing(&w, Overtaken::Uncounted);
    for _ in 0..8 {
        let opened = opening(&w).recv_timeout(PROMPT).unwrap();
        assert!(opened.is_ok(), "{opened:?}");
    }
    assert!(!closed(), "nine sessions are open at once");
    finish.send(()).unwrap();
    assert!(overtaken.join().unwrap().is_err());
    w.desktop.close(&w.session).unwrap();
}

/// A Run and export, or a retained-result export, is listed with the table exports: the
/// quit question counts it, and the exit cancels it through its journal and waits for it.
/// Before this, the exit did not list query exports at all.
#[test]
fn the_exit_lists_and_cancels_a_running_query_export() {
    use crate::query_export::{ExportingEditors, settled_for_test, start_for_test};
    let w = Workspace::on(export_desktop(), "read_write");
    let tab = w.open();
    let shown = w.run(&tab, "SELECT n FROM edits");
    let editor = Uuid::parse_str(tab.as_str().unwrap()).unwrap();
    let (held, resume) = ExportingEditors::pause_export_for_test(editor);
    let request = retained(
        QueryExportEngine::Sqlite,
        &w.session,
        &tab,
        &shown["batch"]["id"],
    );
    let path = w.desktop.private.path().join("listed.csv");
    let job = start_for_test(&w.desktop.main, &request, &path).unwrap();
    tauri::async_runtime::block_on(held).unwrap();
    let exports = w.desktop.app.state::<crate::export_commands::Exports>();
    let listed: Vec<_> = exports
        .running_jobs()
        .into_iter()
        .map(|(id, owner)| (id.to_string(), owner))
        .collect();
    assert_eq!(listed, vec![(job.clone(), "main".to_owned())]);
    // An export of a shown result runs no statement: the questions use the plain line.
    assert!(exports.statements.jobs().is_empty());
    let ended = exports.stop_for_exit();
    resume.send(()).unwrap();
    tauri::async_runtime::block_on(ended);
    assert!(exports.running_jobs().is_empty());
    let phase = settled_for_test(&w.desktop.main, &job);
    println!("a query export listed before the exit's snapshot ended {phase}");
    assert_eq!(phase, "cancelled");
    assert!(!path.exists(), "the cancelled export left its file");
    w.desktop.close(&w.session).unwrap();
}

/// A Run and export runs its own statement: it is listed with the exports and also as a
/// statement, until its worker ends, so the questions say quitting cancels its statement.
#[test]
fn a_run_and_export_is_listed_as_a_statement_until_it_ends() {
    use crate::query_export::{ExportingEditors, settled_for_test, start_for_test};
    use datastratum_core::{QueryExportRequest, QueryRunSource};
    let w = Workspace::on(export_desktop(), "read_write");
    let tab = w.open();
    let shown = w.run(&tab, "SELECT n FROM edits");
    let editor = Uuid::parse_str(tab.as_str().unwrap()).unwrap();
    let (held, resume) = ExportingEditors::pause_export_for_test(editor);
    let request = QueryExportRequest::Run {
        source: QueryRunSource {
            engine: QueryExportEngine::Sqlite,
            session_id: w.session.as_str().unwrap().into(),
            editor_id: tab.as_str().unwrap().into(),
            previous_run_id: shown["batch"]["id"].as_str().map(Into::into),
            sql: "SELECT n FROM edits".into(),
            start: 0,
            end: 0,
            bindings: Vec::new(),
            sequence: None,
        },
    };
    let path = w.desktop.private.path().join("statement.csv");
    let job = start_for_test(&w.desktop.main, &request, &path).unwrap();
    tauri::async_runtime::block_on(held).unwrap();
    let exports = w.desktop.app.state::<crate::export_commands::Exports>();
    let id = Uuid::parse_str(&job).unwrap();
    assert_eq!(exports.statements.jobs(), vec![(id, "main".to_owned())]);
    assert_eq!(exports.running_jobs(), vec![(id, "main".to_owned())]);
    resume.send(()).unwrap();
    let phase = settled_for_test(&w.desktop.main, &job);
    println!("a Run and export listed as a statement ended {phase}");
    // Its worker task unlists it as it returns, just after recording the outcome.
    let unlisted = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !exports.statements.jobs().is_empty() && std::time::Instant::now() < unlisted {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(exports.statements.jobs().is_empty());
    w.desktop.close(&w.session).unwrap();
}

/// Once the exit has taken its snapshot of running exports, a query export reaching its
/// admission is refused: it is not recorded, and no file is created.
#[test]
fn a_query_export_after_the_exits_snapshot_is_refused_unrecorded() {
    use crate::query_export::start_for_test;
    let w = Workspace::on(export_desktop(), "read_write");
    let tab = w.open();
    let shown = w.run(&tab, "SELECT n FROM edits");
    let request = retained(
        QueryExportEngine::Sqlite,
        &w.session,
        &tab,
        &shown["batch"]["id"],
    );
    let exports = w.desktop.app.state::<crate::export_commands::Exports>();
    tauri::async_runtime::block_on(exports.stop_for_exit());
    let path = w.desktop.private.path().join("late.csv");
    let refused = start_for_test(&w.desktop.main, &request, &path)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains(crate::export_commands::NOT_STARTED),
        "{refused}"
    );
    assert!(!path.exists(), "the refused export created its file");
    let jobs = invoke(&w.desktop.main, "export_list", json!({})).unwrap();
    assert_eq!(jobs, json!([]), "the refused export was recorded");
    w.desktop.close(&w.session).unwrap();
}

/// The exit takes its snapshot while a query export is being admitted, after its listing
/// and its record, and its cancel came too early to find that record. The check after the
/// admission sees the exit: the export is refused, recorded as never started rather than
/// unknown, and creates no file. Without that check it would run and publish.
#[test]
fn a_query_export_admitted_as_the_exit_begins_is_recorded_as_not_started() {
    use crate::query_export::{ExportingEditors, start_for_test};
    let w = Workspace::on(export_desktop(), "read_write");
    let tab = w.open();
    let shown = w.run(&tab, "SELECT n FROM edits");
    let editor = Uuid::parse_str(tab.as_str().unwrap()).unwrap();
    ExportingEditors::exit_after_admission_for_test(editor);
    let request = retained(
        QueryExportEngine::Sqlite,
        &w.session,
        &tab,
        &shown["batch"]["id"],
    );
    let path = w.desktop.private.path().join("during.csv");
    let refused = start_for_test(&w.desktop.main, &request, &path)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains(crate::export_commands::NOT_STARTED),
        "{refused}"
    );
    let exports = w.desktop.app.state::<crate::export_commands::Exports>();
    assert!(exports.running_jobs().is_empty());
    let jobs = invoke(&w.desktop.main, "export_list", json!({})).unwrap();
    let jobs = jobs.as_array().unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    println!(
        "a query export admitted as the exit began: {} ({})",
        jobs[0]["phase"], jobs[0]["message"]
    );
    assert_eq!(jobs[0]["phase"], "failed");
    assert!(
        jobs[0]["message"]
            .as_str()
            .unwrap()
            .contains(crate::export_commands::NOT_STARTED)
    );
    assert!(!path.exists(), "the export created its file");
    w.desktop.close(&w.session).unwrap();
}
