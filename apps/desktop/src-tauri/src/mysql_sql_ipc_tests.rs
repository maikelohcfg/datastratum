//! Saved-profile editor commands through the same IPC ACLs as the packaged main WebView.
use crate::{
    MongoBrowser, Workbench, desktop_context,
    editor_commands::test_invoke as invoke,
    mysql_profile_tests::draft_as,
    profile_commands,
    profiles::{Profiles, id},
    workbench::mysql_editors,
};
use datastratum_core::{
    ProfileEngine, QueryExportChunk, QueryExportEngine, QueryExportRequest, QueryExportSink,
    QueryResultPage, QueryResultSource, QueryRunSource,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{
    Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use uuid::Uuid;

struct Editor<'a> {
    view: &'a WebviewWindow<MockRuntime>,
    source: Value,
    id: Value,
    last: Value,
}
impl Editor<'_> {
    fn call(&self, command: &str, extra: Value) -> Result<Value, Value> {
        let mut args = json!({"source":self.source,"editorId":self.id});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        invoke(self.view, command, args)
    }
    fn run(&mut self, sql: &str, scope: &str, start: u32, end: u32) -> Value {
        let snap = self
            .call(
                "mysql_editor_run",
                json!({"sql":sql,"scope":scope,"start":start,"end":end,"previousRunId":self.last}),
            )
            .unwrap();
        self.last = snap["batch"]["id"].clone();
        snap
    }
    fn wait(&self) -> Value {
        let deadline = Instant::now() + Duration::from_secs(18);
        loop {
            let snap = self.call("mysql_editor_status", json!({})).unwrap();
            if snap["batch"]["active"] == false {
                return snap;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    fn all(&mut self, sql: &str) -> Value {
        self.run(sql, "all", 0, 0);
        self.wait()
    }
    fn page(&self, statement: usize, page: usize) -> Value {
        self.call(
            "mysql_editor_page",
            json!({"runId":self.last,"statement":statement,"result":0,"page":page}),
        )
        .unwrap()
    }

    fn export_source(&self, page: QueryResultPage) -> QueryResultSource {
        QueryResultSource {
            engine: QueryExportEngine::Mysql,
            session_id: self.source["sessionId"].as_str().unwrap().into(),
            editor_id: self.id.as_str().unwrap().into(),
            run_id: self.last.as_str().unwrap().into(),
            statement: 0,
            result: 0,
            page,
        }
    }
}
fn checkpoint(root: &Path, name: &str) {
    fs::write(root.join(name), []).unwrap();
    let timeout = Instant::now() + Duration::from_secs(24);
    while !root.join(format!("{name}.ok")).exists() {
        assert!(Instant::now() < timeout, "fixture checkpoint {name}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
#[ignore = "requires scripts/check-mysql-sql-desktop.py"]
fn independent_editors_resolve_scopes_and_reconcile_native_outcomes() {
    let dir = std::path::PathBuf::from(std::env::var_os("DS_MYSQL_SQL_IPC").unwrap());
    let family = fs::read_to_string(dir.join("family")).unwrap();
    let engine = if family == "mysql" {
        ProfileEngine::Mysql
    } else {
        ProfileEngine::Mariadb
    };
    let private = tempfile::tempdir().unwrap();
    let profiles = Profiles::new(private.path().into());
    let app = mock_builder()
        .manage(profiles)
        .manage(crate::sqlserver::SqlServer::new(false))
        .manage(crate::export_commands::Exports::open(
            &private.path().join("exports"),
        ))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .invoke_handler(tauri::generate_handler![
            profile_commands::profile_save,
            profile_commands::profile_connect,
            profile_commands::profile_disconnect,
            profile_commands::profile_remove,
            crate::workbench_context,
            mysql_editors::mysql_editor_open,
            mysql_editors::mysql_editor_preview,
            mysql_editors::mysql_editor_validate_format,
            mysql_editors::mysql_editor_run,
            mysql_editors::mysql_editor_status,
            mysql_editors::mysql_editor_page,
            mysql_editors::mysql_editor_cancel,
            mysql_editors::mysql_editor_close,
            crate::query_export::query_export_start,
            crate::export_commands::export_list
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "aux", Default::default())
        .build()
        .unwrap();
    let d = block_on(draft_as(&app, &dir, engine, false, "ds_editor_writer"));
    let args = json!({"draftId":d.draft_id,"fields":d.fields});
    invoke(&main, "profile_save", args.clone()).unwrap();
    let t = invoke(&main, "profile_connect", args).unwrap()["target"].clone();
    let source = json!({"connectionId":t["connectionId"],"connectionRevision":t["connectionRevision"],"database":t["database"],"sessionId":t["sessionId"]});
    let open = |req: Uuid| json!({"source":source,"requestId":req.to_string()});
    let req = Uuid::new_v4();
    assert!(invoke(&other, "mysql_editor_open", open(req)).is_err());
    let mut wrong = open(req);
    wrong["source"]["database"] = json!("other_database");
    assert!(invoke(&main, "mysql_editor_open", wrong).is_err());
    let a = invoke(&main, "mysql_editor_open", open(req)).unwrap();
    assert_eq!(a, invoke(&main, "mysql_editor_open", open(req)).unwrap());
    let b = invoke(&main, "mysql_editor_open", open(Uuid::new_v4())).unwrap();
    assert_ne!(a["editorId"], b["editorId"]);
    assert_ne!(a["editorId"], t["sessionId"]);
    assert_eq!(a["transaction"], "idle");
    assert_eq!(a["autocommit"], true);
    assert!(a["batch"].is_null());
    let mut first = Editor {
        view: &main,
        source: source.clone(),
        id: a["editorId"].clone(),
        last: Value::Null,
    };
    let mut second = Editor {
        view: &main,
        source: source.clone(),
        id: b["editorId"].clone(),
        last: Value::Null,
    };
    let script = "SELECT 'x;y';\nSELECT 27;\nSELECT 39;";
    let pos = script.find("SELECT 27").unwrap() as u32;
    let preview = first
        .call(
            "mysql_editor_preview",
            json!({"sql":script,"scope":"selection","start":pos,"end":pos+9}),
        )
        .unwrap();
    assert_eq!(preview.as_array().unwrap().len(), 1);
    assert!(
        first
            .call(
                "mysql_editor_preview",
                json!({"sql":script,"scope":"selection","start":pos+2,"end":pos+9})
            )
            .is_err()
    );
    first
        .call(
            "mysql_editor_validate_format",
            json!({"sql":"select 1;","formatted":"SELECT\n  1;","start":0,"end":0}),
        )
        .unwrap();
    assert!(
        first
            .call(
                "mysql_editor_validate_format",
                json!({"sql":"SELECT 'x';","formatted":"SELECT 'y';","start":0,"end":0})
            )
            .is_err()
    );
    checkpoint(&dir, "unsent");
    first.run(script, "selection", pos, pos + 9);
    first.wait();
    assert_eq!(first.page(0, 0)["page"]["rows"][0][0]["value"], "27");
    first.run(script, "statement", 0, 0);
    first.wait();
    assert_eq!(first.page(0, 0)["page"]["rows"][0][0]["value"], "x;y");
    let old_run = first.last.clone();
    let rows = "SELECT id,unsigned_value,exact_value,binary_value,local_time,notes FROM fixture_type_samples ORDER BY id";
    let snap = first.all(&format!(
        "{rows}; SELECT ds_absent_column FROM fixture_type_samples LIMIT 0; SELECT 979979;"
    ));
    let steps = &snap["batch"]["statements"];
    assert_eq!(steps[0]["state"], "completed");
    assert_eq!(steps[1]["state"], "failed");
    assert_eq!(steps[1]["code"], 1054);
    assert_eq!(steps[1]["sqlstate"], "42S22");
    assert_eq!(steps[2]["state"], "not_run");
    assert!(
        first
            .call(
                "mysql_editor_page",
                json!({"runId":old_run,"statement":0,"result":0,"page":0})
            )
            .is_err()
    );
    assert!(
        second
            .call(
                "mysql_editor_page",
                json!({"runId":first.last,"statement":0,"result":0,"page":0})
            )
            .is_err()
    );
    let p = first.page(0, 0);
    let data = &p["page"]["rows"];
    assert_eq!(
        data[0][1],
        json!({"kind":"uint64","value":"18446744073709551615"})
    );
    assert_eq!(
        data[0][2]["value"],
        "12345678901234567890.123456789012345678"
    );
    assert_eq!(data[0][3]["value"], json!([0, 255, 171]));
    assert_eq!(data[1][3]["value"], json!([]));
    assert_eq!(data[0][4]["value"], "2024-11-03 01:30:00.123456");
    assert_eq!(data[0][5]["kind"], "null");
    assert_eq!(data[1][5]["value"], "");
    assert_eq!(first.all("START TRANSACTION;")["transaction"], "active");
    second.all("SELECT @@session.autocommit");
    assert_eq!(
        second.call("mysql_editor_status", json!({})).unwrap()["transaction"],
        "idle"
    );
    assert_eq!(first.all("ROLLBACK;")["transaction"], "idle");
    let snap =
        first.all("SELECT seq, REPEAT('x',9000) AS payload FROM fixture_numbers ORDER BY seq");
    let summary = &snap["batch"]["statements"][0]["results"][0];
    assert_eq!(summary["rows"], "1060");
    assert_eq!(summary["pages"], 22);
    assert_eq!(summary["limited"], false);
    assert_eq!(first.page(0, 1)["firstRow"], "51");
    let after_cutoff = first.page(0, 20);
    assert_eq!(after_cutoff["firstRow"], "1001");
    assert_eq!(after_cutoff["page"]["rows"][0][0]["value"], "1001");
    let resized = first
        .call(
            "mysql_editor_page",
            json!({"runId":first.last,"statement":0,"result":0,"page":0,"pageSize":25}),
        )
        .unwrap();
    assert_eq!(resized["pageCount"], 43);
    assert_eq!(resized["page"]["rows"].as_array().unwrap().len(), 25);
    let dense_page = first
        .call(
            "mysql_editor_page",
            json!({"runId":first.last,"statement":0,"result":0,"page":0,"pageSize":1000}),
        )
        .unwrap();
    let dense_count = dense_page["page"]["rows"].as_array().unwrap().len();
    assert!((1..1000).contains(&dense_count));
    assert!(dense_page["page"]["encodedBytes"].as_u64().unwrap() <= 512 * 1024);

    let narrow = first.all("SELECT seq FROM fixture_numbers ORDER BY seq");
    let sized_page = |page, size| {
        first.call(
            "mysql_editor_page",
            json!({"runId":first.last,"statement":0,"result":0,"page":page,"pageSize":size}),
        )
    };
    let full = sized_page(0, 1000).unwrap();
    assert_eq!(full["firstRow"], "1");
    assert_eq!(full["pageCount"], 2);
    assert_eq!(full["page"]["rows"].as_array().unwrap().len(), 1000);
    assert_eq!(full["page"]["rows"][999][0]["value"], "1000");
    let partial = sized_page(1, 1000).unwrap();
    assert_eq!(partial["firstRow"], "1001");
    assert_eq!(partial["pageCount"], 2);
    assert_eq!(partial["page"]["rows"].as_array().unwrap().len(), 60);
    assert_eq!(partial["page"]["rows"][59][0]["value"], "1060");
    assert_eq!(
        sized_page(0, 1001).unwrap_err(),
        "Choose a supported number of rows per page."
    );
    assert_eq!(
        first.call("mysql_editor_status", json!({})).unwrap()["batch"]["id"],
        narrow["batch"]["id"]
    );
    let host = app.state::<crate::workspaces::Workspaces>().sole();
    let saved = first.export_source(QueryResultPage {
        index: 1,
        size: Some(1000),
    });
    let captured = block_on(host.capture_mysql_result(&saved)).unwrap();
    assert!(captured.entire_unavailable.is_none());
    assert_eq!(captured.rows, 1060);
    let page = block_on((captured.read)(saved.page)).unwrap();
    assert_eq!(page.first_row, "1001");
    assert_eq!(page.page.rows.len(), 60);
    assert_eq!(
        page.page.rows[59][0],
        datastratum_core::Value::Int64("1060".into())
    );
    let mut wrong = saved.clone();
    wrong.editor_id = second.id.as_str().unwrap().into();
    assert!(block_on(host.capture_mysql_result(&wrong)).is_err());
    let wide = first.all("SELECT 1 AS seq, REPEAT('x',9437184) AS payload UNION ALL SELECT 2,'following' ORDER BY seq");
    assert!(block_on(host.capture_mysql_result(&saved)).is_err());
    assert!(block_on((captured.guard)()).is_err());
    assert_eq!(wide["batch"]["statements"][0]["state"], "completed");
    let page = first.page(0, 0);
    assert_eq!(
        page["page"]["rows"][0][1],
        json!({"kind":"omitted","bytes":9437184})
    );
    assert_eq!(page["page"]["rows"][1][1]["value"], "following");
    first.all("SELECT seq, IF(seq=1,REPEAT('x',300000),'following') AS payload FROM fixture_numbers WHERE seq<=26 ORDER BY seq");
    let saved = first.export_source(QueryResultPage {
        index: 0,
        size: Some(25),
    });
    let captured = block_on(host.capture_mysql_result(&saved)).unwrap();
    assert!(
        captured
            .entire_unavailable
            .as_deref()
            .is_some_and(|reason| reason.contains("omitted"))
    );
    assert!(
        block_on((captured.read)(saved.page))
            .unwrap_err()
            .contains("omitted")
    );
    let clean_page = block_on((captured.read)(QueryResultPage {
        index: 1,
        size: Some(25),
    }))
    .unwrap();
    assert_eq!(
        clean_page.page.rows,
        vec![vec![
            datastratum_core::Value::Int64("26".into()),
            datastratum_core::Value::Text("following".into()),
        ]]
    );
    let draft = "SELECT 979979; SELECT seq AS exported_seq FROM fixture_numbers WHERE seq>1000 ORDER BY seq";
    let export_run = QueryRunSource {
        engine: QueryExportEngine::Mysql,
        session_id: saved.session_id,
        editor_id: saved.editor_id,
        previous_run_id: Some(saved.run_id),
        sql: draft.into(),
        start: 30,
        end: 30,
        bindings: vec![],
        sequence: None,
    };
    let captured = block_on(host.capture_mysql_run(&export_run)).unwrap();
    assert_eq!(captured.review_sql.trim(), &draft[15..]);
    let chunks = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&chunks);
    let job = Uuid::new_v4().to_string();
    let sink = QueryExportSink::new(
        job.clone(),
        move |chunk| {
            observed.lock().unwrap().push(chunk);
            Box::pin(async { Ok(()) })
        },
        |_| panic!("MySQL uses the async export sink"),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    );
    block_on((captured.execute)(sink)).unwrap();
    let chunks = chunks.lock().unwrap();
    let [
        QueryExportChunk::Columns(columns),
        QueryExportChunk::Rows(rows),
    ] = chunks.as_slice()
    else {
        panic!("expected one tabular schema and one page of rows");
    };
    assert_eq!(columns[0].name, "exported_seq");
    assert_eq!(rows.len(), 60);
    assert_eq!(rows[59][0], datastratum_core::Value::Int64("1060".into()));
    drop(chunks);
    assert!(block_on(host.capture_mysql_run(&export_run)).is_err());
    let status = first.call("mysql_editor_status", json!({})).unwrap();
    assert_eq!(status["batch"]["id"], job);
    assert_eq!(status["batch"]["statements"][0]["state"], "completed");
    first.last = status["batch"]["id"].clone();
    // The export record's transaction mark: the session's state as each export's
    // statement is sent.
    // The exported statement's recorded transaction state, and the rows it sent.
    let mark_rows = |previous: &Value, sql: &str| {
        let run = QueryRunSource {
            previous_run_id: Some(previous.as_str().unwrap().to_owned()),
            sql: sql.into(),
            start: 0,
            end: 0,
            ..export_run.clone()
        };
        let captured = block_on(host.capture_mysql_run(&run)).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let rows = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::clone(&rows);
        let id = Uuid::new_v4().to_string();
        let sink = QueryExportSink::new(
            id.clone(),
            move |chunk| {
                if let QueryExportChunk::Rows(chunk) = chunk {
                    sent.lock().unwrap().extend(chunk);
                }
                Box::pin(async { Ok(()) })
            },
            |_| panic!("MySQL uses the async export sink"),
            || false,
            || false,
            || Box::pin(std::future::pending()),
        )
        .on_transaction(move |state| recorded.lock().unwrap().push(state));
        block_on((captured.execute)(sink)).unwrap();
        let last = seen.lock().unwrap().last().copied();
        let rows = std::mem::take(&mut *rows.lock().unwrap());
        (json!(id), last, rows)
    };
    let mark = |previous: &Value, sql: &str| {
        let (run, last, _) = mark_rows(previous, sql);
        (run, last)
    };
    let (run, idle) = mark(&first.last, "SELECT 1");
    first.last = run;
    first.all("START TRANSACTION");
    let (run, explicit) = mark(&first.last, "SELECT 2");
    first.last = run;
    first.all("ROLLBACK");
    first.all("SET autocommit=0");
    let (run, implicit) = mark(&first.last, "SELECT 3");
    first.last = run;
    first.all("SET autocommit=1");
    // A statement that commits implicitly ends the open transaction.
    first.all("START TRANSACTION");
    let analyze = first.all("ANALYZE TABLE editor_ledger");
    let (run, committed) = mark(&first.last, "SELECT 4");
    first.last = run;
    // Review F1: one exported CALL that leaves its own transaction open.
    let tab_transaction = |editor: &Editor| {
        editor.call("mysql_editor_status", json!({})).unwrap()["transaction"].clone()
    };
    let (run, procedure_txn) = mark(&first.last, "CALL editor_open_rows()");
    first.last = run;
    let tab_after_txn = tab_transaction(&first);
    first.all("ROLLBACK");
    let (run, procedure_autocommit) = mark(&first.last, "CALL editor_autocommit_rows()");
    first.last = run;
    let tab_after_autocommit = tab_transaction(&first);
    first.all("ROLLBACK");
    first.all("SET autocommit=1");
    // Recheck n3: the state counts once the procedure has ended, whatever the order
    // inside it. One that commits, and one that rolls back after returning the row
    // it changed, are recorded outside a transaction; the second's file holds a
    // change that was undone. One that returns rows and then starts a transaction,
    // touching no table, is recorded inside one.
    let (run, procedure_committed) = mark(&first.last, "CALL editor_commit_rows()");
    first.last = run;
    let tab_after_commit = tab_transaction(&first);
    let ledger = |editor: &mut Editor| {
        editor.all("SELECT amount FROM editor_ledger WHERE id=1");
        editor.page(0, 0)["page"]["rows"][0][0]["value"]
            .as_str()
            .unwrap()
            .parse::<i64>()
            .unwrap()
    };
    let before_undo = ledger(&mut first);
    let (run, procedure_undone, undone_rows) =
        mark_rows(&first.last, "CALL editor_rollback_rows()");
    first.last = run;
    let tab_after_undo = tab_transaction(&first);
    let after_undo = ledger(&mut first);
    let (run, rows_then_open) = mark(&first.last, "CALL editor_rows_then_open()");
    first.last = run;
    let tab_after_late_open = tab_transaction(&first);
    first.all("ROLLBACK");
    println!(
        "{family} export marks (recheck n3): start, rows, commit {procedure_committed:?} (tab then {tab_after_commit}); \
         start, change, rows, rollback {procedure_undone:?} (tab then {tab_after_undo}), exported {undone_rows:?}, \
         amount {before_undo} before and {after_undo} after; rows, then START TRANSACTION {rows_then_open:?} \
         (tab then {tab_after_late_open})"
    );
    // XA START before an export.
    let xa_start = first.all("XA START 'ds_export_mark'");
    let tab_after_xa = (
        xa_start["transaction"].clone(),
        xa_start["autocommit"].clone(),
    );
    let (run, xa) = mark(&first.last, "SELECT 6");
    first.last = run;
    first.all("XA END 'ds_export_mark'");
    first.all("XA ROLLBACK 'ds_export_mark'");
    // XA START, then an export that reads an InnoDB table. MySQL 8.4 refuses XA
    // statements in the prepared-statement protocol the editor uses (1295), so no XA
    // transaction starts there; MariaDB accepts them.
    let xa_read_start = first.all("XA START 'ds_export_read'");
    let xa_accepted = xa_read_start["batch"]["statements"][0]["state"] == "completed";
    let (run, xa_read) = mark(&first.last, "SELECT amount FROM editor_ledger WHERE id=1");
    first.last = run;
    let tab_after_xa_read = tab_transaction(&first);
    first.all("XA END 'ds_export_read'");
    first.all("XA ROLLBACK 'ds_export_read'");
    // XA START, an ordinary run that changes a row, then an export: only where the
    // XA transaction starts, since otherwise the UPDATE would commit on its own.
    let xa_write = xa_accepted.then(|| {
        first.all("XA START 'ds_export_write'");
        let update = first.all("UPDATE editor_ledger SET amount=amount+1 WHERE id=1");
        let (run, recorded) = mark(&first.last, "SELECT amount FROM editor_ledger WHERE id=1");
        first.last = run;
        let tab = tab_transaction(&first);
        let end = first.all("XA END 'ds_export_write'");
        let rollback = first.all("XA ROLLBACK 'ds_export_write'");
        assert_eq!(end["batch"]["statements"][0]["state"], "completed");
        assert_eq!(rollback["batch"]["statements"][0]["state"], "completed");
        (update["transaction"].clone(), recorded, tab)
    });
    println!(
        "{family} XA marks: XA START {} (code {}); export reading a table after it {xa_read:?} (tab then {tab_after_xa_read}); \
         with an UPDATE before the export (tab after the UPDATE, recorded, tab after): {xa_write:?}",
        xa_read_start["batch"]["statements"][0]["state"],
        xa_read_start["batch"]["statements"][0]["code"]
    );
    println!(
        "{family} export marks (F1): CALL that starts a transaction {procedure_txn:?} (tab then {tab_after_txn}), \
         CALL that sets autocommit=0 {procedure_autocommit:?} (tab then {tab_after_autocommit}), after XA START {xa:?} (tab after XA START {tab_after_xa:?})"
    );
    println!(
        "{family} export marks: autocommit {idle:?}, after START TRANSACTION {explicit:?}, with autocommit off {implicit:?}, \
         after START TRANSACTION then ANALYZE TABLE ({}, transaction {}) {committed:?}",
        analyze["batch"]["statements"][0]["state"], analyze["transaction"]
    );
    use datastratum_core::ExportTransaction;
    assert_eq!(idle, Some(ExportTransaction::Idle));
    assert_eq!(explicit, Some(ExportTransaction::Open));
    assert_eq!(implicit, Some(ExportTransaction::Open));
    assert_eq!(analyze["batch"]["statements"][0]["state"], "completed");
    assert_eq!(committed, Some(ExportTransaction::Idle));
    assert_eq!(procedure_txn, Some(ExportTransaction::Open));
    assert_eq!(procedure_autocommit, Some(ExportTransaction::Open));
    assert_eq!(tab_after_txn, json!("active"));
    assert_eq!(tab_after_autocommit, json!("active"));
    assert_eq!(procedure_committed, Some(ExportTransaction::Idle));
    assert_eq!(tab_after_commit, json!("idle"));
    assert_eq!(procedure_undone, Some(ExportTransaction::Idle));
    assert_eq!(tab_after_undo, json!("idle"));
    assert_eq!(
        after_undo, before_undo,
        "the procedure rolled its change back"
    );
    assert_eq!(undone_rows.len(), 1);
    assert!(
        format!("{:?}", undone_rows[0][0]).contains(&(before_undo + 1000).to_string()),
        "the file holds the undone change: {undone_rows:?}"
    );
    assert_eq!(
        rows_then_open,
        Some(ExportTransaction::Open),
        "rows, then START TRANSACTION: tab {tab_after_late_open}"
    );
    assert_eq!(tab_after_late_open, json!("active"));
    // MariaDB runs XA START from a SQL tab and reports the transaction; MySQL 8.4
    // refuses it (1295), so no XA transaction starts and nothing is open.
    if family == "mariadb" {
        assert!(xa_accepted);
        assert_eq!(xa, Some(ExportTransaction::Open));
        assert_eq!(xa_read, Some(ExportTransaction::Open));
        assert_eq!(
            xa_write,
            Some((
                json!("active"),
                Some(ExportTransaction::Open),
                json!("active")
            ))
        );
    } else {
        assert!(!xa_accepted);
        assert_eq!(xa_read_start["batch"]["statements"][0]["code"], 1295);
        assert_eq!(xa, Some(ExportTransaction::Idle));
        assert_eq!(xa_read, Some(ExportTransaction::Idle));
        assert_eq!(xa_write, None);
    }
    assert_eq!(first.all("SELECT 5")["available"], true);
    first.run("SELECT SLEEP(10); SELECT 979979;", "all", 0, 0);
    checkpoint(&dir, "sleeping");
    assert!(first.call("mysql_editor_run",json!({"sql":"SELECT 979979","start":0,"end":0,"scope":"all","previousRunId":first.last})).is_err());
    first
        .call("mysql_editor_cancel", json!({"runId":first.last}))
        .unwrap();
    let scalar = first.wait();
    assert_eq!(scalar["batch"]["statements"][1]["state"], "not_run");
    if scalar["batch"]["statements"][0]["state"] == "completed" {
        // A sole SLEEP expression can successfully return 1 when interrupted.
        assert_eq!(first.page(0, 0)["page"]["rows"][0][0]["value"], "1");
    } else {
        assert_eq!(scalar["batch"]["statements"][0]["code"], 1317);
    }
    first.run(
        "SELECT id FROM fixture_type_samples WHERE SLEEP(10)=0; SELECT 979979;",
        "all",
        0,
        0,
    );
    checkpoint(&dir, "interrupt");
    first
        .call("mysql_editor_cancel", json!({"runId":first.last}))
        .unwrap();
    let cancel = first.wait();
    assert_eq!(cancel["batch"]["statements"][0]["state"], "cancelled");
    assert_eq!(cancel["batch"]["statements"][0]["code"], 1317);
    assert_eq!(cancel["batch"]["statements"][1]["state"], "not_run");
    assert_eq!(
        first.all("SELECT 7")["batch"]["statements"][0]["state"],
        "completed"
    );
    first.call("mysql_editor_close", json!({})).unwrap();
    first.call("mysql_editor_close", json!({})).unwrap();
    assert!(invoke(&main, "mysql_editor_open", open(req)).is_err());
    let start_fresh = || {
        let fresh = invoke(&main, "mysql_editor_open", open(Uuid::new_v4())).unwrap();
        assert!(fresh["batch"].is_null());
        Editor {
            view: &main,
            source: source.clone(),
            id: fresh["editorId"].clone(),
            last: Value::Null,
        }
    };
    let mut writer = start_fresh();
    let staged =
        writer.all("START TRANSACTION; UPDATE editor_ledger SET amount=amount+7 WHERE id=1");
    assert_eq!(staged["transaction"], "active");
    checkpoint(&dir, "commit");
    writer.run("COMMIT; SELECT 979979;", "all", 0, 0);
    let unknown = writer.wait();
    assert_eq!(unknown["available"], false);
    assert_eq!(
        unknown["batch"]["statements"][0]["state"],
        "outcome_unknown"
    );
    assert_eq!(unknown["batch"]["statements"][1]["state"], "not_run");
    assert!(
        writer
            .call(
                "mysql_editor_run",
                json!({"sql":"COMMIT","scope":"all","start":0,"end":0,"previousRunId":writer.last})
            )
            .is_err()
    );
    let mut fresh = start_fresh();
    fresh.all("SELECT amount FROM editor_ledger WHERE id=1");
    assert_eq!(fresh.page(0, 0)["page"]["rows"][0][0]["value"], "7");
    fresh.call("mysql_editor_close", json!({})).unwrap();
    // The failed acknowledgement only retired its own editor connection.
    assert_eq!(
        second.call("mysql_editor_status", json!({})).unwrap()["available"],
        true
    );
    // A replaced page loses its editor ids, and nothing lists editors. The page-load
    // handler closes the window's editors as their Close would: KILL QUERY stops the
    // running statement and the session's end rolls back its open transaction.
    let mut orphan = start_fresh();
    orphan.run(
        "START TRANSACTION; UPDATE editor_ledger SET amount=amount+100 WHERE id=1; SELECT SLEEP(30)",
        "all",
        0,
        0,
    );
    checkpoint(&dir, "reload");
    assert_eq!(
        orphan.call("mysql_editor_status", json!({})).unwrap()["transaction"],
        "active"
    );
    let reloaded = Instant::now();
    crate::workbench_windows::page_loaded(app.handle(), "main");
    while orphan.call("mysql_editor_status", json!({})).is_ok() {
        assert!(
            reloaded.elapsed() < Duration::from_secs(10),
            "the editor was not closed"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    println!(
        "page_loaded: {family} editor closed after {:?}",
        reloaded.elapsed()
    );
    assert!(second.call("mysql_editor_status", json!({})).is_err());
    checkpoint(&dir, "reloaded");
    // An open the reload overtakes: the page that sent it is replaced while its
    // session connects, after the release took the window's editors. The open closes
    // its session and says so, rather than leaving a tab no page can address.
    let (seen, resume) = host.pause_next_editor_open();
    let opening = {
        let (main, args) = (main.clone(), open(Uuid::new_v4()));
        std::thread::spawn(move || invoke(&main, "mysql_editor_open", args))
    };
    let overtaken = block_on(seen).unwrap().to_string();
    crate::workbench_windows::page_loaded(app.handle(), "main");
    resume.send(()).unwrap();
    let answer = opening.join().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let status = Editor {
        view: &main,
        source: source.clone(),
        id: json!(overtaken),
        last: Value::Null,
    }
    .call("mysql_editor_status", json!({}));
    println!(
        "open overtaken by a reload: {family} open {}; its editor afterwards: {}",
        match &answer {
            Ok(_) => "succeeded".to_owned(),
            Err(error) => format!("failed: {error}"),
        },
        if status.is_ok() {
            "still open"
        } else {
            "closed"
        }
    );
    assert!(
        answer.unwrap_err().to_string().contains("reloaded"),
        "the open reports the reload"
    );
    assert!(status.is_err(), "the overtaken editor was closed");
    // An overtaken open closes its tab with the workspace state lock released, so the
    // new page's open proceeds meanwhile. Until the server has disconnected it, the
    // closing tab is counted as a tab whose session is still ending, so the profile
    // still has eight connections at most. Each negative control applies to one open:
    // closed under the lock, the new open waits; left uncounted, one more tab opens.
    let overtake = |source: &Value, control: u8| {
        match control {
            1 => host.close_overtaken_under_lock_for_test(),
            2 => host.leave_overtaken_uncounted_for_test(),
            _ => {}
        }
        let (seen, resume) = host.pause_next_editor_open();
        let (closing, finish) = host.pause_next_overtaken_close();
        let opening = {
            let main = main.clone();
            let args = json!({"source":source,"requestId":Uuid::new_v4().to_string()});
            std::thread::spawn(move || invoke(&main, "mysql_editor_open", args))
        };
        block_on(seen).unwrap();
        crate::workbench_windows::page_loaded(app.handle(), "main");
        resume.send(()).unwrap();
        let (_, closed) = block_on(closing).unwrap();
        (closed, finish, opening)
    };
    let open_soon = |source: &Value| {
        let main = main.clone();
        let args = json!({"source":source,"requestId":Uuid::new_v4().to_string()});
        let (sent, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sent.send(invoke(&main, "mysql_editor_open", args));
        });
        answer
    };
    let prompt = Duration::from_secs(2);
    let open_all = |source: &Value| {
        let mut opened = Vec::new();
        let refusal = loop {
            match open_soon(source).recv_timeout(prompt).unwrap() {
                Ok(tab) => opened.push(tab["editorId"].clone()),
                Err(error) => break error.to_string(),
            }
            assert!(opened.len() <= 9, "no tab limit");
        };
        (opened, refusal)
    };
    let close_all = |source: &Value, opened: Vec<Value>| {
        for id in opened {
            Editor {
                view: &main,
                source: source.clone(),
                id,
                last: Value::Null,
            }
            .call("mysql_editor_close", json!({}))
            .unwrap();
        }
    };
    let (closed, finish, overtaken) = overtake(&source, 0);
    let first = open_soon(&source)
        .recv_timeout(prompt)
        .expect("an open proceeds while the overtaken tab closes")
        .unwrap();
    let (mut during, refusal) = open_all(&source);
    during.push(first["editorId"].clone());
    println!(
        "while an overtaken tab closes: {family} opened {} tabs, then: {refusal}",
        during.len()
    );
    assert!(
        refusal.contains("closed tabs whose statement or session is still ending"),
        "{refusal}"
    );
    assert!(!closed(), "the overtaken session is still open");
    finish.send(()).unwrap();
    assert!(overtaken.join().unwrap().is_err());
    assert!(closed(), "the overtaken session closed");
    let (after, _) = open_all(&source);
    assert_eq!(after.len(), 1, "its place is free once its session closed");
    let counted = during.len();
    close_all(&source, during);
    close_all(&source, after);
    let (_, finish, overtaken) = overtake(&source, 1);
    let held = open_soon(&source);
    let answer = held.recv_timeout(prompt);
    println!("control, closed under the lock: {family} open meanwhile {answer:?}");
    assert!(answer.is_err(), "the open waits for the close");
    finish.send(()).unwrap();
    assert!(overtaken.join().unwrap().is_err());
    let first = held.recv_timeout(prompt).unwrap().unwrap();
    close_all(&source, vec![first["editorId"].clone()]);
    let (closed, finish, overtaken) = overtake(&source, 2);
    let (uncounted, refusal) = open_all(&source);
    println!(
        "control, left uncounted: {family} opened {} tabs beside the closing one, then: {refusal}",
        uncounted.len()
    );
    assert!(!closed());
    assert_eq!(
        uncounted.len(),
        counted + 1,
        "one connection more than the eight: {refusal}"
    );
    finish.send(()).unwrap();
    assert!(overtaken.join().unwrap().is_err());
    close_all(&source, uncounted);
    // A reload while a query export holds its tab leaves the tab to the export. The
    // replaced page could still send a Run with the tab's id and the run id it knew:
    // the tab refuses it before anything reaches the server, and a new export too,
    // and the export publishes. With the refusal turned off, the same Run commits.
    for keep_runs in [false, true] {
        use crate::query_export::{ExportingEditors, settled_for_test, start_for_test};
        let mut kept = start_fresh();
        kept.all("SELECT n FROM editor_kept WHERE id=1");
        let editor = Uuid::parse_str(kept.id.as_str().unwrap()).unwrap();
        if keep_runs {
            ExportingEditors::keep_runs_for_test(editor);
        }
        let (held, resume) = ExportingEditors::pause_export_for_test(editor);
        let request = QueryExportRequest::Retained {
            source: kept.export_source(QueryResultPage {
                index: 0,
                size: Some(1000),
            }),
        };
        let path = private.path().join(format!("kept-{keep_runs}.csv"));
        let job = start_for_test(&main, &request, &path).unwrap();
        block_on(held).unwrap();
        crate::workbench_windows::page_loaded(app.handle(), "main");
        let late = kept.call(
            "mysql_editor_run",
            json!({"sql":"UPDATE editor_kept SET n=n+1 WHERE id=1","scope":"all",
                "start":0,"end":0,"previousRunId":kept.last}),
        );
        let again = start_for_test(&main, &request, &private.path().join("again.csv"));
        if keep_runs {
            assert!(late.is_ok(), "{late:?}");
            kept.wait();
            checkpoint(&dir, "kept-ran");
        } else {
            let refused = late.unwrap_err().to_string();
            assert!(refused.contains("reloaded"), "{refused}");
            assert!(again.unwrap_err().to_string().contains("reloaded"));
            let status = kept.call("mysql_editor_status", json!({})).unwrap();
            assert_eq!(status["batch"]["id"], kept.last, "no run started");
            checkpoint(&dir, "kept-refused");
        }
        resume.send(()).unwrap();
        let phase = settled_for_test(&main, &job);
        let settled = Instant::now();
        while kept.call("mysql_editor_status", json!({})).is_ok() {
            assert!(
                settled.elapsed() < Duration::from_secs(10),
                "the kept tab was not closed"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        println!(
            "{family} tab kept for its export (refusal {}): late Run {}; the export {phase}; \
             the tab closed {:?} after it settled",
            if keep_runs { "off" } else { "on" },
            if keep_runs { "ran" } else { "refused" },
            settled.elapsed()
        );
        if !keep_runs {
            assert_eq!(phase, "published");
            assert_eq!(fs::read_to_string(&path).unwrap().trim(), "n\r\n0");
        }
    }
    // A batch the page started before the reload, on a tab a retained-result export
    // then keeps: the reload comes while its first statement sleeps, and its second
    // statement is not sent. With the refusal off, the second is sent and commits.
    for keep_runs in [false, true] {
        use crate::query_export::{ExportingEditors, settled_for_test, start_for_test};
        let mut kept = start_fresh();
        kept.all("SELECT 1");
        let editor = Uuid::parse_str(kept.id.as_str().unwrap()).unwrap();
        if keep_runs {
            ExportingEditors::keep_runs_for_test(editor);
        }
        let (held, resume) = ExportingEditors::pause_export_for_test(editor);
        let request = QueryExportRequest::Retained {
            source: kept.export_source(QueryResultPage {
                index: 0,
                size: Some(1000),
            }),
        };
        let job = start_for_test(&main, &request, &private.path().join("batch.csv")).unwrap();
        block_on(held).unwrap();
        kept.call(
            "mysql_editor_run",
            json!({"sql":"DO SLEEP(2); UPDATE editor_batch SET n=n+1 WHERE id=1","scope":"all",
                "start":0,"end":0,"previousRunId":kept.last}),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while kept.call("mysql_editor_status", json!({})).unwrap()["batch"]["statements"][0]["state"]
            != "running"
        {
            assert!(
                Instant::now() < deadline,
                "the first statement did not start"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        crate::workbench_windows::page_loaded(app.handle(), "main");
        let ended = kept.wait();
        let next = &ended["batch"]["statements"][1]["state"];
        println!(
            "{family} batch on a kept tab (refusal {}): first {}, next {next}",
            if keep_runs { "off" } else { "on" },
            ended["batch"]["statements"][0]["state"]
        );
        assert_eq!(ended["batch"]["statements"][0]["state"], "completed");
        assert_eq!(next, if keep_runs { "completed" } else { "not_run" });
        checkpoint(
            &dir,
            if keep_runs {
                "batch-ran"
            } else {
                "batch-stopped"
            },
        );
        resume.send(()).unwrap();
        settled_for_test(&main, &job);
        let settled = Instant::now();
        while kept.call("mysql_editor_status", json!({})).is_ok() {
            assert!(
                settled.elapsed() < Duration::from_secs(10),
                "the kept tab was not closed"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    // Closing a tab whose KILL QUERY cannot be sent: the script locks the editor's
    // account, so the control connection is refused while the statement runs on.
    // The close returns within its bound and says the outcome is unknown; the write
    // lands when the statement ends, and the run then closes the session.
    let bounded = start_fresh();
    bounded
        .call(
            "mysql_editor_run",
            json!({"sql":"UPDATE editor_ledger SET amount=amount+1 WHERE id=2 AND SLEEP(12)=0",
            "scope":"all","start":0,"end":0,"previousRunId":bounded.last}),
        )
        .unwrap();
    checkpoint(&dir, "close-locked");
    let closing = Instant::now();
    let closed = bounded.call("mysql_editor_close", json!({}));
    let took = closing.elapsed();
    println!("close with its KILL refused: {family} answered after {took:?}: {closed:?}");
    assert!(took < Duration::from_secs(5), "the close waited {took:?}");
    let refused = closed.unwrap_err().to_string();
    assert!(refused.contains("outcome is unknown"), "{refused}");
    assert!(bounded.call("mysql_editor_status", json!({})).is_err());
    checkpoint(&dir, "close-unlocked");
    // Review N5: the orphaned UPDATE's own journal entry, and its session's end.
    let journal = private.path().join("activity.sqlite");
    let orphan_entry = |session: &Value| -> Vec<(String, String)> {
        let log = rusqlite::Connection::open(&journal).unwrap();
        let mut rows = log
            .prepare(
                "SELECT o.state, coalesce(CAST(e.affected_rows AS TEXT), '') FROM operation o \
                 LEFT JOIN event e ON e.operation_id = o.id AND e.state = o.state \
                 WHERE o.action = 'sql' AND o.session_id = ?1 ORDER BY o.rowid",
            )
            .unwrap();
        rows.query_map([session.as_str().unwrap()], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let lease = |session: &Value| {
        private
            .path()
            .join("activity.sqlite.sessions")
            .join(session.as_str().unwrap())
            .exists()
    };
    let ended = Instant::now();
    while lease(&bounded.id) {
        assert!(
            ended.elapsed() < Duration::from_secs(12),
            "the orphaned statement's session did not end"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        orphan_entry(&bounded.id),
        [("completed".to_owned(), "1".to_owned())],
        "the orphaned UPDATE is recorded with its row"
    );
    // Review C1: Close on a running CALL. The KILL attempt cannot find a procedure's
    // statement, so it polls to its 10 s deadline before the 2 s wait; the procedure
    // runs on, writes, and is recorded when it ends.
    // Review N2: the run then panics while holding its view, after recording the
    // outcome. The unwind still closes the session, so the lease below ends.
    crate::workbench::mysql_editors::unwind_next_run_after_record();
    let call = start_fresh();
    call.call(
        "mysql_editor_run",
        json!({"sql":"CALL editor_slow_write()","scope":"all","start":0,"end":0,
            "previousRunId":call.last}),
    )
    .unwrap();
    checkpoint(&dir, "call-running");
    let closing = Instant::now();
    let closed = call.call("mysql_editor_close", json!({}));
    let took = closing.elapsed();
    println!("close on a running CALL: {family} answered after {took:?}: {closed:?}");
    let refused = closed.unwrap_err().to_string();
    assert!(refused.contains("outcome is unknown"), "{refused}");
    assert!(
        took > Duration::from_secs(9) && took < Duration::from_secs(15),
        "the close took {took:?}"
    );
    // Review N1: until its session ends, the CALL keeps its tab's place.
    let fill = |source: &Value| {
        let mut tabs = Vec::new();
        let refusal = loop {
            match invoke(
                &main,
                "mysql_editor_open",
                json!({"source":source,"requestId":Uuid::new_v4().to_string()}),
            ) {
                Ok(tab) => tabs.push(Editor {
                    view: &main,
                    source: source.clone(),
                    id: tab["editorId"].clone(),
                    last: Value::Null,
                }),
                Err(error) => break error.to_string(),
            }
            assert!(tabs.len() <= 8, "no tab limit");
        };
        (tabs, refusal)
    };
    let close_tabs = |tabs: Vec<Editor>| {
        for tab in tabs {
            tab.call("mysql_editor_close", json!({})).unwrap();
        }
    };
    let (held, refusal) = fill(&source);
    println!(
        "while the CALL runs on: {family} opened {} more tabs, then: {refusal}",
        held.len()
    );
    assert!(
        refusal.contains("closed tabs whose statement or session is still ending"),
        "{refusal}"
    );
    checkpoint(&dir, "call-closed");
    let ended = Instant::now();
    while lease(&call.id) {
        assert!(
            ended.elapsed() < Duration::from_secs(12),
            "the CALL's session did not end"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let recorded = orphan_entry(&call.id);
    println!(
        "close on a running CALL: {family} journal entry {recorded:?}; session ended {:?} after the close answered",
        closing.elapsed() - took
    );
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0].0, "completed", "{recorded:?}");
    // Its place is free once its run, which unwound, has ended its session.
    let freed = start_fresh();
    println!("after the CALL ended: {family} opened one more tab");
    freed.call("mysql_editor_close", json!({})).unwrap();
    close_tabs(held);
    // Close on a running CALL of a procedure that runs with the caller's rights: the
    // KILL QUERY finds it through the session's lock and stops it, so the close
    // answers at once. Its UPDATE waits for a row lock another tab holds, and is
    // interrupted with an error, so the procedure ends without writing.
    let mut holder = start_fresh();
    holder.all("START TRANSACTION; UPDATE editor_invoker SET n=n WHERE id=1");
    let invoker = start_fresh();
    invoker
        .call(
            "mysql_editor_run",
            json!({"sql":"CALL editor_invoker_write()","scope":"all","start":0,"end":0,
                "previousRunId":invoker.last}),
        )
        .unwrap();
    checkpoint(&dir, "invoker-running");
    let closing = Instant::now();
    let closed = invoker.call("mysql_editor_close", json!({}));
    let took = closing.elapsed();
    println!(
        "close on a running invoker-rights CALL: {family} answered after {took:?}: {closed:?}"
    );
    assert!(closed.is_ok(), "{closed:?}");
    assert!(took < Duration::from_secs(3), "the close took {took:?}");
    holder.all("ROLLBACK");
    checkpoint(&dir, "invoker-closed");
    holder.call("mysql_editor_close", json!({})).unwrap();
    let mut second = start_fresh();
    second.run("SELECT SLEEP(3.1); SELECT 979979;", "all", 0, 0);
    checkpoint(&dir, "revise");
    let peer = Profiles::new(private.path().into());
    let profile = id(t["connectionId"].as_str().unwrap()).unwrap();
    block_on(peer.run(move |r| {
        let draft = r.open(Some(profile))?;
        let mut fields = draft.fields;
        fields.name = "Edited elsewhere".into();
        r.save(id(&draft.draft_id)?, fields)
    }))
    .unwrap();
    checkpoint(&dir, "revision-saved");
    assert!(second.call("mysql_editor_status", json!({})).is_err());
    assert!(
        second
            .call(
                "mysql_editor_page",
                json!({"runId":second.last,"statement":0,"result":0,"page":0})
            )
            .is_err()
    );
    let db = rusqlite::Connection::open(private.path().join("activity.sqlite")).unwrap();
    let counts:(i64,i64)=db.query_row("SELECT COUNT(DISTINCT session_id), SUM(state IN ('queued','running','cancelling')) FROM operation WHERE action='sql'",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    // Four of these sessions are tabs kept for their export after the reload (two
    // with a late Run, two with a batch running), and two the invoker-rights CALL and
    // the tab holding its row lock.
    assert_eq!(counts, (14, 0));
    let unknown:i64=db.query_row("SELECT COUNT(*) FROM operation WHERE action='sql' AND state='outcome_unknown' AND session_id=?1",[writer.id.as_str().unwrap()],|r|r.get(0)).unwrap();
    assert_eq!(unknown, 1);
    // Review N1, as decided: Disconnect returns while a closed tab's statement runs
    // on and frees the profile, but a reconnect of the profile still counts the
    // statement against its eight tabs. Removing the profile does not stop the
    // statement from recording its outcome and ending its session.
    // A profile of its own: the first one was edited elsewhere above, which leaves
    // it without the credential this test keeps for the session only.
    let d = block_on(draft_as(&app, &dir, engine, true, "ds_editor_writer"));
    let args = json!({"draftId":d.draft_id,"fields":d.fields});
    invoke(&main, "profile_save", args.clone()).unwrap();
    let connect = || {
        let t = invoke(&main, "profile_connect", args.clone()).unwrap()["target"].clone();
        json!({"connectionId":t["connectionId"],"connectionRevision":t["connectionRevision"],"database":t["database"],"sessionId":t["sessionId"]})
    };
    let disconnect = |source: &Value| {
        let started = Instant::now();
        let done = invoke(
            &main,
            "profile_disconnect",
            json!({"profileId":source["connectionId"],"sessionId":source["sessionId"]}),
        );
        (started.elapsed(), done)
    };
    let before = connect();
    let (mut tabs, _) = fill(&before);
    let long = tabs.remove(0);
    close_tabs(tabs);
    long.call(
        "mysql_editor_run",
        json!({"sql":"CALL editor_long_write()","scope":"all","start":0,"end":0,
            "previousRunId":long.last}),
    )
    .unwrap();
    checkpoint(&dir, "long-running");
    let closed = long
        .call("mysql_editor_close", json!({}))
        .unwrap_err()
        .to_string();
    assert!(closed.contains("outcome is unknown"), "{closed}");
    let (took, done) = disconnect(&before);
    println!("Disconnect while the CALL runs on: {family} answered after {took:?}: {done:?}");
    assert!(
        took < Duration::from_secs(2),
        "the disconnect waited {took:?}"
    );
    let after = connect();
    let (tabs, refusal) = fill(&after);
    println!(
        "after a reconnect: {family} opened {} tabs, then: {refusal}",
        tabs.len()
    );
    assert_eq!(
        tabs.len(),
        7,
        "the running CALL holds one of the eight tabs"
    );
    assert!(
        refusal.contains("closed tabs whose statement or session is still ending"),
        "{refusal}"
    );
    close_tabs(tabs);
    disconnect(&after).1.unwrap();
    // A Disconnect while an overtaken tab is still closing does not wait for the server
    // to disconnect it: as with a closed tab's statement, the tab keeps its place for
    // the profile's next session until its close has ended.
    let again = connect();
    let (closed, finish, overtaken) = overtake(&again, 0);
    let (took, done) = disconnect(&again);
    println!(
        "Disconnect while an overtaken tab closes: {family} answered after {took:?}: {done:?}; the tab closed: {}",
        closed()
    );
    done.unwrap();
    assert!(took < prompt, "the disconnect waited {took:?}");
    assert!(!closed(), "the overtaken tab is still closing");
    let next = connect();
    let (during, refusal) = open_all(&next);
    println!(
        "reconnected while it closes: {family} opened {} tabs, then: {refusal}",
        during.len()
    );
    assert!(
        refusal.contains("closed tabs whose statement or session is still ending"),
        "{refusal}"
    );
    let counted = during.len();
    close_all(&next, during);
    finish.send(()).unwrap();
    assert!(overtaken.join().unwrap().is_err());
    assert!(closed(), "the overtaken session closed");
    let (freed, _) = open_all(&next);
    assert_eq!(freed.len(), counted + 1, "its place is free once it closed");
    close_all(&next, freed);
    disconnect(&next).1.unwrap();
    let after = next;
    let removed = invoke(
        &main,
        "profile_remove",
        json!({"profileId":after["connectionId"],"revision":after["connectionRevision"]}),
    );
    println!("profile removed while the CALL runs on: {family} {removed:?}");
    // `false`: no device keychain entry was retired; this credential was session-only.
    removed.unwrap();
    let gone = id(after["connectionId"].as_str().unwrap()).unwrap();
    assert!(
        block_on(app.state::<Profiles>().run(move |r| r.open(Some(gone)))).is_err(),
        "the profile was removed"
    );
    checkpoint(&dir, "long-removed");
    let ended = Instant::now();
    while lease(&long.id) {
        assert!(
            ended.elapsed() < Duration::from_secs(45),
            "the CALL's session did not end after its profile was removed"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let recorded = orphan_entry(&long.id);
    println!(
        "the CALL ended after its profile was removed: {family} journal entry {recorded:?}, lease gone {:?} after the server showed the procedure ended",
        ended.elapsed()
    );
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0].0, "completed", "{recorded:?}");
    checkpoint(&dir, "closed");
}
