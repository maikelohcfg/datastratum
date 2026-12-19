//! A replaced page closes the PostgreSQL SQL editors it opened, and leaves a query
//! export to the export list's Cancel.
//!
//! Commands go through the packaged IPC ACLs as the WebView sends them. The mock runtime
//! raises no page-load events, so the test calls the handler `main.rs` installs for them
//! (`page_loaded`) where Tauri would.
use super::{tests::call, *};
use crate::{desktop_context, export_commands::Exports, profiles::Profiles, sqlserver::SqlServer};
use datastratum_application::connection::connect_from_environment;
use datastratum_core::{
    ExportFormat, QueryExportEngine, QueryExportRequest, QueryExportScope, QueryRunSource, Row,
    TableQuery, Value as Cell,
};
use datastratum_postgres::{Event, PageLimits, Session};
use serde_json::{Value, json};
use std::{
    future::ready,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    thread,
};
use tauri::{
    WebviewWindow, WebviewWindowBuilder,
    test::{MockRuntime, mock_builder},
};

type Window = WebviewWindow<MockRuntime>;

fn sql(session: &mut Session, query: &str) -> Vec<Row> {
    tauri::async_runtime::block_on(async {
        let mut rows = Vec::new();
        session
            .operation()
            .unwrap()
            .run(query, &[], PageLimits::default(), |event| {
                if let Event::Page(page) = event {
                    rows.extend(page.rows);
                }
                ready(Ok(()))
            })
            .await
            .unwrap();
        rows
    })
}

fn text(rows: &[Row]) -> String {
    match rows {
        [row] => match row.as_slice() {
            [Cell::Text(value)] => value.clone(),
            other => panic!("unexpected cell {other:?}"),
        },
        other => panic!("unexpected rows {other:?}"),
    }
}

/// Backends that wait for the advisory lock, as `pid,pid`.
fn waiting(admin: &mut Session, lock: u32) -> String {
    text(&sql(
        admin,
        &format!(
            "SELECT coalesce(string_agg(pid::text, ',' ORDER BY pid), '') FROM pg_catalog.pg_locks \
             WHERE locktype = 'advisory' AND objid = {lock} AND objsubid = 1 AND NOT granted"
        ),
    ))
}

fn connected(admin: &mut Session, pid: &str) -> bool {
    text(&sql(
        admin,
        &format!("SELECT count(*)::text FROM pg_catalog.pg_stat_activity WHERE pid = {pid}"),
    )) == "1"
}

/// Wait up to 20 s for one backend to wait on the lock, and return its pid.
fn blocked(admin: &mut Session, lock: u32) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let pids = waiting(admin, lock);
        if !pids.is_empty() {
            assert!(!pids.contains(','), "one statement waits, not {pids}");
            return pids;
        }
        assert!(
            Instant::now() < deadline,
            "the statement never reached the lock"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

fn disconnects(admin: &mut Session, pid: &str, within: Duration) -> Duration {
    let start = Instant::now();
    while connected(admin, pid) {
        assert!(start.elapsed() < within, "backend {pid} was not closed");
        thread::sleep(Duration::from_millis(50));
    }
    start.elapsed()
}

/// The export's phase once it leaves its active phases, within 10 s.
fn settled(main: &Window, key: &str, job: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let jobs = call(main, Some(key), "export_list", json!({})).unwrap();
        let phase = jobs
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == json!(job))
            .unwrap()["phase"]
            .clone();
        if phase != "cancelling" && phase != "streaming" && phase != "queued" {
            return phase;
        }
        assert!(
            Instant::now() < deadline,
            "the export did not settle: {phase}"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

fn find_job(main: &Window, key: &str, job: &str) -> Value {
    call(main, Some(key), "export_list", json!({}))
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["id"] == json!(job))
        .expect("the new page lists the export")
        .clone()
}

fn open_editor(main: &Window, key: &str, session: &str) -> String {
    call(
        main,
        Some(key),
        "editor_open",
        json!({"sessionId": session}),
    )
    .unwrap()["editorId"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
#[ignore = "requires the DataStratum development PostgreSQL fixture"]
fn a_replaced_page_closes_its_editors_and_leaves_exports_to_their_cancel() {
    let (mut admin, mut holder) = tauri::async_runtime::block_on(async {
        let admin = connect_from_environment(ConnectionMode::LoopbackFixture).await;
        let holder = connect_from_environment(ConnectionMode::LoopbackFixture).await;
        (admin.unwrap().0, holder.unwrap().0)
    });
    let schema = format!("ds_editor_reload_{}", Uuid::new_v4().simple());
    let lock = 1 + Uuid::new_v4().as_u128() as u32 % 2_000_000_000;
    for statement in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.source (id integer PRIMARY KEY)"),
        format!("INSERT INTO {schema}.source SELECT pg_catalog.generate_series(1, 10)"),
        format!(
            "CREATE VIEW {schema}.gated AS SELECT id FROM {schema}.source WHERE \
             pg_catalog.pg_advisory_xact_lock_shared({lock})::pg_catalog.text IS NOT NULL"
        ),
    ] {
        sql(&mut admin, &statement);
    }
    sql(
        &mut holder,
        &format!("SELECT pg_catalog.pg_advisory_lock({lock})::pg_catalog.text"),
    );
    let proof = catch_unwind(AssertUnwindSafe(|| {
        proof(&mut admin, &schema, lock);
    }));
    sql(
        &mut holder,
        &format!("SELECT pg_catalog.pg_advisory_unlock({lock})::pg_catalog.text"),
    );
    sql(&mut admin, &format!("DROP SCHEMA {schema} CASCADE"));
    if let Err(panic) = proof {
        resume_unwind(panic);
    }
}

fn proof(admin: &mut Session, schema: &str, lock: u32) {
    let private = tempfile::tempdir().unwrap();
    let shared = Shared::default();
    let first = launch_pair(
        &shared,
        Some((ConnectionMode::LoopbackFixture, private.path().join("dev"))),
        None,
    );
    let app = mock_builder()
        .manage(Profiles::new(private.path().join("profiles")))
        .manage(Workspaces::new(shared, first))
        .manage(crate::workbench_windows::WorkbenchWindows::default())
        .manage(Exports::open(&private.path().join("exports")))
        .manage(SqlServer::new(false))
        .invoke_handler(crate::workbench_windows::authorize(
            tauri::generate_handler![
                crate::workbench_context,
                workspaces_list,
                crate::editor_commands::editor_open,
                crate::editor_commands::editor_start,
                crate::editor_commands::editor_peek,
                crate::editor_commands::editor_cancel,
                crate::query_export::query_export_start,
                crate::export_commands::export_list,
                crate::export_commands::export_cancel,
                crate::export_commands::export_start,
                crate::table_commands::table_open,
            ],
        ))
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let key = app.state::<Workspaces>().keys()[0].to_string();
    let context = call(&main, Some(&key), "workbench_context", json!({})).unwrap();
    let session = context["target"]["sessionId"].as_str().unwrap().to_owned();

    // An editor run with no time limit writes a row in an open transaction and then
    // waits behind the lock. The page is replaced: the new page lists and reattaches
    // to its workspaces, as `connection-shell.tsx` does on load. Neither answer names
    // the editor, and nothing else lists editors, so no page can cancel the run.
    let editor = open_editor(&main, &key, &session);
    let source = format!(
        "BEGIN; INSERT INTO {schema}.source VALUES (100); SELECT count(*) FROM {schema}.gated"
    );
    call(
        &main,
        Some(&key),
        "editor_start",
        json!({"sessionId": session, "editorId": editor, "requestId": Uuid::new_v4().to_string(),
            "source": source, "start": 0, "end": 0, "scope": "all", "timeLimitSeconds": 0}),
    )
    .unwrap();
    let pid = blocked(admin, lock);
    let listed = call(&main, None, "workspaces_list", json!({})).unwrap();
    let context = call(&main, Some(&key), "workbench_context", json!({})).unwrap();
    assert_eq!(listed["keys"], json!([key]));
    assert!(!listed.to_string().contains(&editor) && !context.to_string().contains(&editor));
    thread::sleep(Duration::from_secs(5));
    assert_eq!(waiting(admin, lock), pid, "the run still waits");
    let row_lock = format!(
        "SELECT count(*)::text FROM pg_catalog.pg_locks WHERE pid = {pid} \
         AND relation = '{schema}.source'::pg_catalog.regclass AND mode = 'RowExclusiveLock'"
    );
    assert_eq!(
        text(&sql(admin, &row_lock)),
        "1",
        "the insert is in the open transaction"
    );
    println!("after reload, before page_loaded: run still waits at 5 s (pid {pid})");

    // The page-load handler closes the editor as its Close would.
    let reloaded = Instant::now();
    crate::workbench_windows::page_loaded(app.handle(), MAIN_WINDOW);
    let sent = reloaded.elapsed();
    let gone = disconnects(admin, &pid, Duration::from_secs(10));
    assert_eq!(waiting(admin, lock), "", "the statement left the server");
    let committed = format!("SELECT count(*)::text FROM {schema}.source WHERE id = 100");
    assert_eq!(
        text(&sql(admin, &committed)),
        "0",
        "the transaction was rolled back"
    );
    assert!(
        call(
            &main,
            Some(&key),
            "editor_peek",
            json!({"sessionId": session, "editorId": editor})
        )
        .is_err()
    );
    assert_eq!(
        call(&main, Some(&key), "workbench_context", json!({})).unwrap()["state"],
        "connected",
        "the connection stays for the new page"
    );
    println!(
        "page_loaded returned in {sent:?}; editor session closed after {gone:?}; row 100 not committed"
    );

    // A query export runs inside its editor. A replaced page leaves it running: the
    // new page finds it in the export list, which is not scoped to a page, and its
    // Cancel export stops the statement. The editor closes once the export ends.
    let editor = open_editor(&main, &key, &session);
    let sql_text = format!("SELECT id FROM {schema}.gated");
    let request = QueryExportRequest::Run {
        source: QueryRunSource {
            engine: QueryExportEngine::Postgres,
            session_id: session.clone(),
            editor_id: editor.clone(),
            previous_run_id: None,
            end: sql_text.len() as u32,
            sql: sql_text,
            start: 0,
            bindings: Vec::new(),
            sequence: None,
        },
    };
    let path = private.path().join("gated.csv");
    let token = crate::query_export::grant_for_test(
        &app.state::<Exports>(),
        Uuid::parse_str(&key).unwrap(),
        MAIN_WINDOW,
        &request,
        QueryExportScope::Entire,
        ExportFormat::Csv,
        &path,
    );
    let job = Uuid::new_v4().to_string();
    call(
        &main,
        Some(&key),
        "query_export_start",
        json!({"request": request, "scope": "entire", "format": "csv", "jobId": job,
            "destinationToken": token.to_string()}),
    )
    .unwrap();
    let pid = blocked(admin, lock);
    crate::workbench_windows::page_loaded(app.handle(), MAIN_WINDOW);
    thread::sleep(Duration::from_secs(3));
    assert_eq!(
        waiting(admin, lock),
        pid,
        "the export still runs after the reload"
    );
    let shown = find_job(&main, &key, &job);
    assert_eq!(shown["sourceTabId"], json!(editor));
    println!(
        "after page_loaded: export {} still waits at 3 s and is listed",
        shown["phase"]
    );
    let answer = call(&main, Some(&key), "export_cancel", json!({"jobId": job})).unwrap();
    let gone = disconnects(admin, &pid, Duration::from_secs(10));
    assert_eq!(waiting(admin, lock), "", "the statement left the server");
    let phase = settled(&main, &key, &job);
    assert_eq!(phase, "cancelled");
    assert!(!path.exists(), "no file was published");
    println!(
        "export_cancel answered {}; editor session closed after {gone:?}; job {phase}",
        answer["phase"]
    );

    // A table export reads on its own connection from the source captured at its
    // start. The replaced page's Data tab closes, and the export runs on until the
    // export list's Cancel export stops it.
    let opened = call(
        &main,
        Some(&key),
        "table_open",
        json!({"sessionId": session, "requestId": Uuid::new_v4().to_string(),
            "schema": schema, "name": "gated"}),
    )
    .unwrap();
    let tab = opened["tabId"].as_str().unwrap().to_owned();
    let path = private.path().join("table.csv");
    let token = crate::export_commands::grant_table_for_test(
        &app.state::<Exports>(),
        Uuid::parse_str(&session).unwrap(),
        Uuid::parse_str(&tab).unwrap(),
        ExportFormat::Csv,
        &path,
    );
    let job = Uuid::new_v4().to_string();
    call(
        &main,
        Some(&key),
        "export_start",
        json!({"sessionId": session, "tabId": tab, "jobId": job,
            "destinationToken": token.to_string(), "format": "csv",
            "query": TableQuery::default(), "filtered": false}),
    )
    .unwrap();
    let pid = blocked(admin, lock);
    crate::workbench_windows::page_loaded(app.handle(), MAIN_WINDOW);
    thread::sleep(Duration::from_secs(3));
    assert_eq!(
        waiting(admin, lock),
        pid,
        "the table export still runs after the reload"
    );
    let shown = find_job(&main, &key, &job);
    assert_eq!(shown["sourceTabId"], json!(tab));
    println!(
        "after page_loaded: table export {} still waits at 3 s and is listed",
        shown["phase"]
    );
    call(&main, Some(&key), "export_cancel", json!({"jobId": job})).unwrap();
    let gone = disconnects(admin, &pid, Duration::from_secs(10));
    assert_eq!(waiting(admin, lock), "", "the statement left the server");
    let phase = settled(&main, &key, &job);
    assert_eq!(phase, "cancelled");
    assert!(!path.exists(), "no file was published");
    println!("table export_cancel: export session closed after {gone:?}; job {phase}");
}
