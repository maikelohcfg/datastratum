use crate::{
    duckdb_source_ipc_tests::{capture, native_writer, packaged_library, release_writer},
    editor_commands::test_invoke as invoke,
    sqlite_file_ipc_tests::Desktop,
};
use datastratum_core::DuckdbSourceKind as Kind;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use tauri::WebviewWindowBuilder;
use uuid::Uuid;

fn uid() -> String {
    Uuid::new_v4().to_string()
}

#[test]
fn query_export_scopes_typed_duckdb_rows_to_the_selected_relation() {
    use datastratum_core::{
        QueryExportChunk, QueryExportEngine, QueryExportSink, QueryResultPage, QueryResultSource,
        QueryRunSource, Value as Cell,
    };
    use std::sync::{Arc, Mutex};
    use tauri::Manager;

    let files = tempfile::tempdir().unwrap();
    let (path, _) = fixtures(files.path(), false);
    let desktop = Desktop::new();
    let workspace = Workspace::open(&desktop, &path, Kind::Database);
    let tab = workspace.tab(&workspace.table("samples"));
    let session_id = workspace.session.as_str().unwrap().to_owned();
    let editor_id = tab.as_str().unwrap().to_owned();
    let workbench = desktop.app.state::<crate::workspaces::Workspaces>().sole();
    let sql = "SELECT id, amount, note FROM main.samples ORDER BY id";
    let export = tauri::async_runtime::block_on(workbench.capture_duckdb_run(&QueryRunSource {
        engine: QueryExportEngine::Duckdb,
        session_id: session_id.clone(),
        editor_id: editor_id.clone(),
        previous_run_id: None,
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
    let run_id = uid();
    let marks = Arc::new(Mutex::new(Vec::new()));
    let marked = marks.clone();
    let sink = QueryExportSink::new(
        run_id.clone(),
        |_| Box::pin(async { panic!("expected blocking stream") }),
        move |chunk| {
            match chunk {
                QueryExportChunk::Columns(columns) => {
                    assert_eq!(columns[1].native_type, "DECIMAL(30,8)")
                }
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
    // A DuckDB tab runs one read-only SELECT and cannot hold a transaction.
    assert_eq!(
        *marks.lock().unwrap(),
        [datastratum_core::ExportTransaction::Idle]
    );
    let expected = vec![
        vec![
            Cell::Int64("-9007199254740993".into()),
            Cell::Decimal("-0.00000001".into()),
            Cell::Text(String::new()),
        ],
        vec![
            Cell::Int64("9007199254740993".into()),
            Cell::Decimal("123456789012345.12345678".into()),
            Cell::Null,
        ],
    ];
    assert_eq!(*rows.lock().unwrap(), expected);
    let page = QueryResultPage {
        index: 0,
        size: Some(1000),
    };
    let captured =
        tauri::async_runtime::block_on(workbench.capture_duckdb_result(&QueryResultSource {
            engine: QueryExportEngine::Duckdb,
            session_id,
            editor_id,
            run_id,
            statement: 0,
            result: 0,
            page,
        }))
        .unwrap();
    assert_eq!(captured.rows, 2);
    assert!(captured.entire_unavailable.is_none());
    assert_eq!(
        tauri::async_runtime::block_on((captured.read)(page))
            .unwrap()
            .page
            .rows,
        expected
    );
}

/// Make disposable sources using the same runtime as the desktop, in a separate process.
fn fixtures(root: &Path, large: bool) -> (PathBuf, PathBuf) {
    let database = root.join("analytical.duckdb");
    let parquet = root.join("sample.parquet");
    let output=Command::new(if cfg!(windows){"python"}else{"python3"}).arg("-c").arg(r#"
import ctypes as c, os, sys
lib = c.CDLL(sys.argv[1])
p = c.c_void_p
db, conn = p(), p()
lib.duckdb_open.argtypes = [c.c_char_p,c.POINTER(p)]
lib.duckdb_connect.argtypes = [p,c.POINTER(p)]
lib.duckdb_query.argtypes = [p,c.c_char_p,p]
lib.duckdb_disconnect.argtypes = [c.POINTER(p)]
lib.duckdb_close.argtypes = [c.POINTER(p)]
assert lib.duckdb_open(os.fsencode(sys.argv[2]),c.byref(db))==0
assert lib.duckdb_connect(db,c.byref(conn))==0
def run(text):
    assert lib.duckdb_query(conn,text.encode(),None)==0,text
run("CREATE TABLE samples (id BIGINT, amount DECIMAL(30,8), note VARCHAR)")
run("INSERT INTO samples VALUES (9007199254740993,123456789012345.12345678,NULL),(-9007199254740993,-0.00000001,'')")
run("CREATE TABLE other_table AS SELECT n AS id FROM range(101025) t(n)")
run("COPY samples TO '" + sys.argv[3].replace("'","''") + "' (FORMAT PARQUET)")
if sys.argv[4]=="large":
    run("CREATE TABLE many AS SELECT n AS id, (n * 48271) % 2147483647 AS sort_key FROM range(4000000) t(n)")
lib.duckdb_disconnect(c.byref(conn))
lib.duckdb_close(c.byref(db))
"#).arg(packaged_library()).arg(&database).arg(&parquet).arg(if large{"large"}else{"small"}).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (database, parquet)
}

struct Workspace<'a> {
    desktop: &'a Desktop,
    session: Value,
    tables: Value,
}
impl<'a> Workspace<'a> {
    fn open(desktop: &'a Desktop, path: &Path, kind: Kind) -> Self {
        let grant = capture(desktop, path, kind);
        let receipt = invoke(
            &desktop.main,
            "duckdb_source_open",
            json!({"selectionId":grant,"requestId":uid()}),
        )
        .unwrap()["receipt"]
            .clone();
        Self {
            desktop,
            session: receipt["sessionId"].clone(),
            tables: receipt["tables"].clone(),
        }
    }
    fn table(&self, name: &str) -> Value {
        self.tables
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()["tableId"]
            .clone()
    }
    fn open_args(&self, table: &Value) -> Value {
        json!({"sessionId":self.session,"requestId":uid(),"tableId":table})
    }
    fn tab(&self, table: &Value) -> Value {
        let args = self.open_args(table);
        let snap = invoke(&self.desktop.main, "duckdb_editor_open", args.clone()).unwrap();
        assert!(snap["batch"].is_null());
        assert!(
            snap["starterSql"]
                .as_str()
                .unwrap()
                .to_ascii_uppercase()
                .contains("SELECT")
        );
        assert_eq!(
            invoke(&self.desktop.main, "duckdb_editor_open", args).unwrap(),
            snap
        );
        snap["editorId"].clone()
    }
    fn call(&self, command: &str, tab: &Value, mut args: Value) -> Result<Value, Value> {
        args["sessionId"] = self.session.clone();
        args["editorId"] = tab.clone();
        invoke(
            &self.desktop.main,
            &format!("duckdb_editor_{command}"),
            args,
        )
    }
    fn status(&self, tab: &Value) -> Value {
        self.call("status", tab, json!({})).unwrap()
    }
    fn run_args(&self, tab: &Value, sql: &str) -> Value {
        json!({"sql":sql,"start":0,"end":0,"scope":"all","requestId":uid(),"previousRunId":self.status(tab)["batch"]["id"]})
    }
    fn observe(&self, tab: &Value, f: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let snap = self.status(tab);
            if f(&snap) {
                return snap;
            }
            assert!(Instant::now() < deadline, "Timed out: {snap}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn end(&self, tab: &Value) -> Value {
        self.observe(tab, |s| s["batch"]["active"] == false)
    }
    fn run(&self, tab: &Value, sql: &str) -> Value {
        self.call("run", tab, self.run_args(tab, sql)).unwrap();
        self.end(tab)
    }
    fn page(
        &self,
        tab: &Value,
        snap: &Value,
        statement: usize,
        page: usize,
    ) -> Result<Value, Value> {
        self.call(
            "page",
            tab,
            json!({"runId":snap["batch"]["id"],"statement":statement,"page":page}),
        )
    }
    fn disconnect(&self) {
        invoke(
            &self.desktop.main,
            "workbench_disconnect",
            json!({"sessionId":self.session}),
        )
        .unwrap();
    }
}

#[test]
fn native_scopes_exact_cells_and_per_tab_receipts_in_both_source_modes() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let (db, pq) = fixtures(data.path(), false);
    for (kind, path, relation) in [
        (Kind::Database, &db, "main.samples"),
        (Kind::Parquet, &pq, "selected_file"),
    ] {
        let before = fs::read(path).unwrap();
        let w = Workspace::open(&desktop, path, kind);
        let table = if kind == Kind::Database {
            w.table("samples")
        } else {
            Value::Null
        };
        let tab = w.tab(&table);
        let other = w.tab(&table);
        let foreign = WebviewWindowBuilder::new(&desktop.app, uid(), Default::default())
            .build()
            .unwrap();
        assert!(
            invoke(
                &foreign,
                "duckdb_editor_status",
                json!({"sessionId":w.session,"editorId":tab})
            )
            .is_err()
        );
        let sql =
            format!("SELECT '😀;';\nSELECT id, amount, note FROM {relation} ORDER BY id DESC;");
        let start = sql[..sql.find("SELECT id").unwrap()].encode_utf16().count();
        let length = sql.encode_utf16().count();
        let preview = w
            .call(
                "preview",
                &tab,
                json!({"sql":sql,"start":start,"end":start,"scope":"statement"}),
            )
            .unwrap();
        assert_eq!(preview[0]["startLine"], 2);
        assert_eq!(preview.as_array().unwrap().len(), 1);
        assert!(
            w.call(
                "preview",
                &tab,
                json!({"sql":sql,"start":start+3,"end":length,"scope":"selection"})
            )
            .is_err()
        );
        let original = format!("select id,amount from {relation} order by id");
        // Toolbar capability checks and user formatting can arrive together on an unsent tab.
        let ready = std::sync::Barrier::new(3);
        std::thread::scope(|threads| {
            let mut pending = Vec::new();
            for (command, scope) in [
                ("duckdb_editor_preview", "all"),
                ("duckdb_editor_preview", "statement"),
                ("duckdb_editor_format", "all"),
            ] {
                let window = w.desktop.main.clone();
                let request = json!({"sessionId":w.session,"editorId":tab,"sql":original,"scope":scope,"start":0,"end":0});
                let ready = &ready;
                pending.push(threads.spawn(move || {
                    ready.wait();
                    invoke(&window, command, request)
                }));
            }
            for reply in pending {
                reply.join().unwrap().unwrap();
            }
        });
        let formatted = w
            .call("format", &tab, json!({"sql":original,"start":0,"end":0}))
            .unwrap();
        assert!(formatted.as_str().unwrap().contains("SELECT"));
        let mut args = w.run_args(&tab, &sql);
        args["start"] = json!(start);
        args["end"] = json!(length);
        args["scope"] = json!("selection");
        let request = w.call("run", &tab, args.clone()).unwrap();
        assert_eq!(request["batch"]["id"], args["requestId"]);
        let complete = w.end(&tab);
        assert_eq!(complete["batch"]["statements"][0]["state"], "completed");
        assert!(w.status(&other)["batch"].is_null());
        assert_eq!(w.call("run", &tab, args.clone()).unwrap(), complete);
        args["sql"] = json!("SELECT 2");
        assert_eq!(w.call("run", &tab, args).unwrap_err()["kind"], "rejected");
        let page = w.page(&tab, &complete, 0, 0).unwrap();
        let rows = &page["page"]["rows"];
        assert_eq!(
            rows[0],
            json!([{"kind":"int64","value":"9007199254740993"},{"kind":"decimal","value":"123456789012345.12345678"},{"kind":"null"}])
        );
        assert_eq!(
            rows[1],
            json!([{"kind":"int64","value":"-9007199254740993"},{"kind":"decimal","value":"-0.00000001"},{"kind":"text","value":""}])
        );
        assert_eq!(page["columns"][1]["nativeType"], "DECIMAL(30,8)");
        assert!(w.page(&other, &complete, 0, 0).is_err());
        let refusal = w.run(
            &tab,
            &format!("SELECT id FROM {relation}; SELECT * FROM main.other_table; SELECT 7;"),
        );
        let entries = &refusal["batch"]["statements"];
        assert_eq!(entries[0]["state"], "completed");
        assert_eq!(entries[1]["state"], "refused");
        assert_eq!(entries[2]["state"], "not_sent");
        let error = w.run(&tab, &format!("SELECT absent FROM {relation}; SELECT 1;"));
        assert_eq!(error["batch"]["statements"][0]["state"], "failed");
        assert!(
            error["batch"]["statements"][0]["nativeType"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("binder")
        );
        assert_eq!(error["batch"]["statements"][1]["state"], "not_sent");
        w.call("close", &tab, json!({})).unwrap();
        w.call("close", &tab, json!({})).unwrap();
        assert!(w.call("status", &tab, json!({})).is_err());
        w.disconnect();
        assert!(w.call("status", &other, json!({})).is_err());
        assert_eq!(fs::read(path).unwrap(), before);
    }
}

#[test]
fn table_ownership_bounded_pages_and_fresh_selection_after_replacement() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let (db, pq) = fixtures(data.path(), false);
    let w = Workspace::open(&desktop, &db, Kind::Database);
    assert!(
        invoke(
            &desktop.main,
            "duckdb_editor_open",
            w.open_args(&Value::Null)
        )
        .is_err()
    );
    let mut args = w.open_args(&w.table("other_table"));
    let receipt = invoke(&desktop.main, "duckdb_editor_open", args.clone()).unwrap();
    let tab = &receipt["editorId"];
    args["tableId"] = w.table("samples");
    assert!(invoke(&desktop.main, "duckdb_editor_open", args).is_err());
    let large = w.run(tab, "SELECT id FROM main.other_table ORDER BY id");
    let result = &large["batch"]["statements"][0]["result"];
    assert_eq!(result["limited"], false);
    assert_eq!(result["rows"], "101025");
    assert_eq!(result["pages"], 2021);
    assert_eq!(w.page(tab, &large, 0, 2020).unwrap()["firstRow"], "101001");
    let late = w
        .call(
            "page",
            tab,
            json!({"runId":large["batch"]["id"],"statement":0,"page":100,"pageSize":1000}),
        )
        .unwrap();
    assert_eq!(late["firstRow"], "100001");
    assert_eq!(late["pageCount"], 102);
    assert_eq!(late["page"]["rows"][999][0]["value"], "100999");
    let sibling = w.tab(&w.table("samples"));
    w.call("close", &sibling, json!({})).unwrap();
    let (writer, allowed) = native_writer(&db);
    release_writer(writer);
    assert!(
        !allowed,
        "Closing a sibling editor must preserve the source read lock"
    );
    w.disconnect();
    let (writer, allowed) = native_writer(&db);
    release_writer(writer);
    assert!(allowed, "Disconnect releases all DuckDB query connections");
    let p = Workspace::open(&desktop, &pq, Kind::Parquet);
    assert!(
        invoke(
            &desktop.main,
            "duckdb_editor_open",
            p.open_args(&w.table("samples"))
        )
        .is_err()
    );
    let tab = p.tab(&Value::Null);
    let captured = p.run(&tab, "SELECT id FROM selected_file");
    assert!(p.page(&tab, &captured, 0, 0).is_ok());
    fs::rename(&pq, data.path().join("original.parquet")).unwrap();
    fs::copy(data.path().join("original.parquet"), &pq).unwrap();
    assert!(p.page(&tab, &captured, 0, 0).is_err());
    assert_eq!(desktop.context()["state"], "duckdb_closed");
    let fresh = Workspace::open(&desktop, &pq, Kind::Parquet);
    let new = fresh.tab(&Value::Null);
    assert_ne!(p.session, fresh.session);
    assert_ne!(tab, new);
    assert!(p.call("status", &tab, json!({})).is_err());
    assert!(fresh.status(&new)["batch"].is_null());
    fresh.disconnect();
}

#[test]
fn interruption_is_bound_to_the_dispatched_query_and_other_tabs_can_complete() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let (db, _) = fixtures(data.path(), true);
    let w = Workspace::open(&desktop, &db, Kind::Database);
    let slow = w.tab(&w.table("many"));
    let sibling = w.tab(&w.table("samples"));
    // The statement finishes within tens of milliseconds, so it can complete before this
    // thread sees it running or before the interrupt reaches DuckDB. Repeat until one
    // cancel lands on a running statement; the other-tab refusal holds on every attempt.
    let mut attempts = 0;
    let stopped = loop {
        attempts += 1;
        assert!(attempts <= 50, "No cancel reached a running statement");
        let args = w.run_args(
            &slow,
            "SELECT id, sort_key FROM main.many ORDER BY sort_key; SELECT 2;",
        );
        w.call("run", &slow, args.clone()).unwrap();
        let seen = w.observe(&slow, |s| {
            s["batch"]["statements"][0]["state"] == "running" || s["batch"]["active"] == false
        });
        assert!(
            w.call("cancel", &sibling, json!({"runId":args["requestId"]}))
                .is_err()
        );
        let cancelled = seen["batch"]["active"] == true
            && w.call("cancel", &slow, json!({"runId":args["requestId"]}))
                .is_ok();
        let stopped = w.end(&slow);
        if cancelled && stopped["batch"]["statements"][0]["state"] == "interrupted" {
            break stopped;
        }
    };
    assert_eq!(stopped["batch"]["cancelRequested"], true);
    assert_eq!(stopped["batch"]["statements"][1]["state"], "not_sent");
    assert_eq!(
        w.run(&sibling, "SELECT COUNT(*) FROM main.samples")["batch"]["statements"][0]["state"],
        "completed"
    );
    assert_eq!(
        w.run(&slow, "SELECT 9")["batch"]["statements"][0]["state"],
        "completed"
    );
    w.disconnect();
}

#[test]
fn a_completed_native_query_keeps_its_receipt_when_cancellation_arrives_during_delivery() {
    use tauri::Manager;

    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let (db, _) = fixtures(data.path(), false);
    let w = Workspace::open(&desktop, &db, Kind::Database);
    let tab = w.tab(&w.table("samples"));
    let sibling = w.tab(&w.table("samples"));
    let host = desktop.app.state::<crate::workspaces::Workspaces>().sole();
    let (observed, release) = tauri::async_runtime::block_on(
        host.pause_duckdb_receipt(w.session.as_str().unwrap(), tab.as_str().unwrap()),
    );
    let args = w.run_args(&tab, "SELECT SUM(amount) FROM main.samples; SELECT 1;");
    w.call("run", &tab, args.clone()).unwrap();
    tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), observed)
            .await
            .unwrap()
            .unwrap();
    });
    w.call("cancel", &tab, json!({"runId":args["requestId"]}))
        .unwrap();
    let unaffected = w.run(&sibling, "SELECT COUNT(*) FROM main.samples");
    assert_eq!(unaffected["batch"]["statements"][0]["state"], "completed");
    assert_eq!(unaffected["batch"]["cancelRequested"], false);
    release.send(()).unwrap();
    let settled = w.end(&tab);
    assert_eq!(settled["batch"]["statements"][0]["state"], "completed");
    assert_eq!(settled["batch"]["statements"][1]["state"], "not_sent");
    assert_eq!(
        w.page(&tab, &settled, 0, 0).unwrap()["page"]["rows"][0][0],
        json!({"kind":"decimal","value":"123456789012345.12345677"})
    );
    w.disconnect();
}

/// A replaced page loses its editor ids, and nothing lists editors. The page-load
/// handler closes them as their Close would. A DuckDB tab admits only bounded
/// statements on its one relation, so the test closes a tab between runs; the
/// interruption a close sends is the one the interruption test exercises.
#[test]
fn a_replaced_page_closes_its_tabs() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let (db, _) = fixtures(data.path(), false);
    let w = Workspace::open(&desktop, &db, Kind::Database);
    let tab = w.tab(&w.table("samples"));
    assert_eq!(
        w.run(&tab, "SELECT COUNT(*) FROM main.samples")["batch"]["statements"][0]["state"],
        "completed"
    );
    // A tab cannot open a transaction, which is why its exports record none.
    let begin = w.run(&tab, "BEGIN TRANSACTION");
    println!("DuckDB BEGIN in a tab: {}", begin["batch"]["statements"][0]);
    assert_ne!(begin["batch"]["statements"][0]["state"], "completed");
    let context = invoke(&desktop.main, "workbench_context", json!({})).unwrap();
    assert!(!context.to_string().contains(tab.as_str().unwrap()));

    let reloaded = Instant::now();
    crate::workbench_windows::page_loaded(desktop.app.handle(), desktop.main.label());
    while w.call("status", &tab, json!({})).is_ok() {
        assert!(
            reloaded.elapsed() < Duration::from_secs(5),
            "the tab was not closed"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    println!(
        "page_loaded: DuckDB tab closed after {:?}",
        reloaded.elapsed()
    );
    assert_eq!(
        w.run(&w.tab(&w.table("samples")), "SELECT 9")["batch"]["statements"][0]["state"],
        "completed",
        "the source stays for the new page"
    );
    w.disconnect();
}

/// An open the reload overtakes: the page that sent it was replaced while its native
/// open ran, after the release had taken the window's editors. The open closes its
/// editor and says so, rather than leaving a tab no page can address.
#[test]
fn an_open_overtaken_by_a_reload_closes_its_editor() {
    use tauri::Manager;
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let (db, _) = fixtures(data.path(), false);
    let w = Workspace::open(&desktop, &db, Kind::Database);
    let table = w.table("samples");
    let host = desktop.app.state::<crate::workspaces::Workspaces>().sole();
    let (seen, resume) = host.pause_next_editor_open();
    let main = desktop.main.clone();
    let args = w.open_args(&table);
    let opening = std::thread::spawn(move || invoke(&main, "duckdb_editor_open", args));
    let editor = json!(tauri::async_runtime::block_on(seen).unwrap().to_string());
    crate::workbench_windows::page_loaded(desktop.app.handle(), desktop.main.label());
    resume.send(()).unwrap();
    let opened = opening.join().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let status = w.call("status", &editor, json!({}));
    println!(
        "open overtaken by a reload: DuckDB open {}; its editor afterwards: {}",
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
    assert_eq!(
        w.run(&w.tab(&table), "SELECT 9")["batch"]["statements"][0]["state"],
        "completed",
        "the source stays for the new page"
    );
    w.disconnect();
}

/// A reload while an export holds its SQL tab leaves the tab to the export. The
/// replaced page could still send a Run with the tab's id and the run id it knew:
/// the tab refuses it, and the export goes on to publish. With the refusal turned
/// off (`keep_runs`), the same Run runs.
#[test]
fn a_tab_kept_for_its_export_refuses_the_replaced_pages_run() {
    use crate::query_export::{ExportingEditors, settled_for_test, start_for_test};
    use crate::sqlite_editor_ipc_tests::{export_desktop, retained};
    use datastratum_core::QueryExportEngine;
    let data = tempfile::tempdir().unwrap();
    let (db, _) = fixtures(data.path(), false);
    for keep_runs in [false, true] {
        let desktop = export_desktop();
        let w = Workspace::open(&desktop, &db, Kind::Database);
        let tab = w.tab(&w.table("samples"));
        let shown = w.run(&tab, "SELECT id FROM main.samples ORDER BY id");
        let editor = Uuid::parse_str(tab.as_str().unwrap()).unwrap();
        if keep_runs {
            ExportingEditors::keep_runs_for_test(editor);
        }
        let (held, resume) = ExportingEditors::pause_export_for_test(editor);
        let request = retained(
            QueryExportEngine::Duckdb,
            &w.session,
            &tab,
            &shown["batch"]["id"],
        );
        let path = desktop.private.path().join("kept.csv");
        let job = start_for_test(&desktop.main, &request, &path).unwrap();
        tauri::async_runtime::block_on(held).unwrap();
        crate::workbench_windows::page_loaded(desktop.app.handle(), desktop.main.label());

        // A preview and a format use the tab's DuckDB connection to parse.
        let preview = w.call(
            "preview",
            &tab,
            json!({"sql":"SELECT id FROM main.samples ORDER BY id","start":0,"end":0,"scope":"all"}),
        );
        let format = w.call("format", &tab, json!({"sql":"select 1","start":0,"end":0}));
        if keep_runs {
            assert!(preview.is_ok() && format.is_ok(), "{preview:?} {format:?}");
        } else {
            let preview = preview.unwrap_err().to_string();
            assert!(preview.contains("reloaded"), "{preview}");
            assert!(format.unwrap_err().to_string().contains("reloaded"));
        }
        let late = w.call("run", &tab, w.run_args(&tab, "SELECT 42"));
        let again = start_for_test(
            &desktop.main,
            &request,
            &desktop.private.path().join("again.csv"),
        );
        if keep_runs {
            assert!(late.is_ok(), "{late:?}");
            let ran = w.end(&tab);
            assert_eq!(ran["batch"]["statements"][0]["state"], "completed");
        } else {
            let refused = late.unwrap_err().to_string();
            assert!(refused.contains("reloaded"), "{refused}");
            assert!(again.unwrap_err().to_string().contains("reloaded"));
            assert_eq!(
                w.status(&tab)["batch"]["id"],
                shown["batch"]["id"],
                "no run started"
            );
        }
        resume.send(()).unwrap();
        let phase = settled_for_test(&desktop.main, &job);
        let closed = Instant::now();
        while w.call("status", &tab, json!({})).is_ok() {
            assert!(
                closed.elapsed() < Duration::from_secs(5),
                "the tab was not closed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        println!(
            "DuckDB tab kept for its export (refusal {}): late Run {}; the export {phase}; \
             the tab closed {:?} after it settled",
            if keep_runs { "off" } else { "on" },
            if keep_runs { "ran" } else { "refused" },
            closed.elapsed()
        );
        if !keep_runs {
            assert_eq!(phase, "published");
            assert!(path.exists(), "the file was published");
        }
        w.disconnect();
    }
}

/// A batch the page started before the reload, on a tab a retained-result export
/// then keeps, sends no statement after the reload: it stops at the next one, as a
/// closing tab's batch does. With the refusal off, its next statement is sent.
#[test]
fn a_batch_on_a_tab_kept_for_its_export_stops_at_its_next_statement() {
    use crate::query_export::{ExportingEditors, settled_for_test, start_for_test};
    use crate::sqlite_editor_ipc_tests::{export_desktop, retained};
    use datastratum_core::QueryExportEngine;
    use tauri::Manager;
    let data = tempfile::tempdir().unwrap();
    let (db, _) = fixtures(data.path(), false);
    for keep_runs in [false, true] {
        let desktop = export_desktop();
        let w = Workspace::open(&desktop, &db, Kind::Database);
        let tab = w.tab(&w.table("samples"));
        let shown = w.run(&tab, "SELECT id FROM main.samples ORDER BY id");
        let editor = Uuid::parse_str(tab.as_str().unwrap()).unwrap();
        if keep_runs {
            ExportingEditors::keep_runs_for_test(editor);
        }
        let (held, resume) = ExportingEditors::pause_export_for_test(editor);
        let request = retained(
            QueryExportEngine::Duckdb,
            &w.session,
            &tab,
            &shown["batch"]["id"],
        );
        let job = start_for_test(
            &desktop.main,
            &request,
            &desktop.private.path().join("kept.csv"),
        )
        .unwrap();
        tauri::async_runtime::block_on(held).unwrap();
        // The page's batch runs its first statement and waits at its receipt.
        let host = desktop.app.state::<crate::workspaces::Workspaces>().sole();
        let (observed, release) = tauri::async_runtime::block_on(
            host.pause_duckdb_receipt(w.session.as_str().unwrap(), tab.as_str().unwrap()),
        );
        w.call("run", &tab, w.run_args(&tab, "SELECT 1; SELECT 2;"))
            .unwrap();
        tauri::async_runtime::block_on(async {
            tokio::time::timeout(Duration::from_secs(10), observed)
                .await
                .unwrap()
                .unwrap();
        });
        crate::workbench_windows::page_loaded(desktop.app.handle(), desktop.main.label());
        release.send(()).unwrap();
        let settled = w.end(&tab);
        let next = &settled["batch"]["statements"][1]["state"];
        println!(
            "DuckDB batch on a kept tab (refusal {}): first {}, next {next}",
            if keep_runs { "off" } else { "on" },
            settled["batch"]["statements"][0]["state"]
        );
        assert_eq!(settled["batch"]["statements"][0]["state"], "completed");
        assert_eq!(next, if keep_runs { "completed" } else { "not_sent" });
        resume.send(()).unwrap();
        settled_for_test(&desktop.main, &job);
        let closed = Instant::now();
        while w.call("status", &tab, json!({})).is_ok() {
            assert!(
                closed.elapsed() < Duration::from_secs(5),
                "the tab was not closed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        w.disconnect();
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
/// probe says whether its editor has closed, the sender lets the close go on, and the
/// thread ends with what the open returned.
type Closing = (
    Box<dyn Fn() -> bool + Send>,
    tokio::sync::oneshot::Sender<()>,
    std::thread::JoinHandle<Result<Value, Value>>,
);

fn overtaken_and_closing(w: &Workspace, table: &Value, how: Overtaken) -> Closing {
    use tauri::Manager;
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
    let args = w.open_args(table);
    let opening = std::thread::spawn(move || invoke(&main, "duckdb_editor_open", args));
    tauri::async_runtime::block_on(seen).unwrap();
    crate::workbench_windows::page_loaded(w.desktop.app.handle(), w.desktop.main.label());
    resume.send(()).unwrap();
    let (_, probe) = tauri::async_runtime::block_on(closing).unwrap();
    (probe, finish, opening)
}

/// A new page's open, which ends in the returned receiver.
fn opening(w: &Workspace, table: &Value) -> std::sync::mpsc::Receiver<Result<Value, Value>> {
    let main = w.desktop.main.clone();
    let args = w.open_args(table);
    let (sent, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent.send(invoke(&main, "duckdb_editor_open", args));
    });
    answer
}

const PROMPT: Duration = Duration::from_secs(2);

/// An overtaken open releases the workspace state lock before it closes its editor, so
/// the new page's open proceeds; the closing editor keeps its place among the eight
/// until its close ends, so the new page cannot have eight tabs while it closes.
#[test]
fn an_overtaken_tab_closes_outside_the_workspace_lock_and_keeps_its_place() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let (db, _) = fixtures(data.path(), false);
    let w = Workspace::open(&desktop, &db, Kind::Database);
    let table = w.table("samples");
    let (closed, finish, overtaken) = overtaken_and_closing(&w, &table, Overtaken::Released);
    let first = opening(&w, &table)
        .recv_timeout(PROMPT)
        .expect("an open proceeds while the overtaken tab closes");
    assert!(first.is_ok(), "{first:?}");
    for _ in 1..7 {
        w.tab(&table);
    }
    let eighth = opening(&w, &table).recv_timeout(PROMPT).unwrap();
    println!("eighth tab while the overtaken one closes: {eighth:?}");
    assert!(
        eighth
            .unwrap_err()
            .to_string()
            .contains("before opening another"),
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
    assert!(closed(), "the overtaken tab's editor closed");
    let eighth = opening(&w, &table).recv_timeout(PROMPT).unwrap();
    assert!(
        eighth.is_ok(),
        "its place is free once it closed: {eighth:?}"
    );
    w.disconnect();
}

/// A disconnect while an overtaken tab is still closing closes it before it returns.
#[test]
fn a_disconnect_waits_for_an_overtaken_tab_that_is_closing() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let (db, _) = fixtures(data.path(), false);
    let w = Workspace::open(&desktop, &db, Kind::Database);
    let table = w.table("samples");
    let (closed, finish, overtaken) = overtaken_and_closing(&w, &table, Overtaken::Released);
    assert!(!closed());
    w.disconnect();
    println!(
        "overtaken tab closed when the disconnect returned: {}",
        closed()
    );
    assert!(closed(), "the disconnect closed the overtaken tab");
    finish.send(()).unwrap();
    assert!(overtaken.join().unwrap().is_err());
}

/// Negative control: an overtaken open that closes its editor under the workspace state
/// lock holds the new page's open until its close ends.
#[test]
fn control_an_overtaken_close_under_the_lock_holds_the_workspace() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let (db, _) = fixtures(data.path(), false);
    let w = Workspace::open(&desktop, &db, Kind::Database);
    let table = w.table("samples");
    let (_, finish, overtaken) = overtaken_and_closing(&w, &table, Overtaken::UnderLock);
    let held = opening(&w, &table);
    let answer = held.recv_timeout(PROMPT);
    println!("open while an overtaken tab closes under the lock: {answer:?}");
    assert!(answer.is_err(), "the open waits for the close");
    finish.send(()).unwrap();
    assert!(overtaken.join().unwrap().is_err());
    assert!(held.recv_timeout(PROMPT).unwrap().is_ok());
    w.disconnect();
}

/// Negative control: an overtaken editor that does not count while it closes lets the
/// new page open eight tabs beside it.
#[test]
fn control_an_uncounted_overtaken_close_lets_a_ninth_editor_open() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let (db, _) = fixtures(data.path(), false);
    let w = Workspace::open(&desktop, &db, Kind::Database);
    let table = w.table("samples");
    let (closed, finish, overtaken) = overtaken_and_closing(&w, &table, Overtaken::Uncounted);
    for _ in 0..8 {
        let opened = opening(&w, &table).recv_timeout(PROMPT).unwrap();
        assert!(opened.is_ok(), "{opened:?}");
    }
    assert!(!closed(), "nine editors are open at once");
    finish.send(()).unwrap();
    assert!(overtaken.join().unwrap().is_err());
    w.disconnect();
}
