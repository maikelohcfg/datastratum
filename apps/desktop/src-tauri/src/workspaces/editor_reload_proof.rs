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
        // Publishing passes on its own to published or to an unconfirmed publication.
        if !["queued", "streaming", "cancelling", "publishing"].contains(&phase.as_str().unwrap()) {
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
    crate::workbench_windows::page_loaded(app.handle(), MAIN_WINDOW);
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
    let exporting_page = crate::workbench_windows::page::tests::current(&main);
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
    // The replaced page's Run on the editor its export holds. Sent with that page's
    // number, the page gate refuses it first. Sent with the current number, as a request
    // the gate admitted would be, it finds no editor: the release took it out of the
    // handle registry every editor command looks up.
    let start = json!({"sessionId": session, "editorId": editor,
        "requestId": Uuid::new_v4().to_string(), "source": "SELECT 1", "start": 0, "end": 0,
        "scope": "all", "timeLimitSeconds": 0});
    assert_eq!(
        invoke_as(&main, Some(&exporting_page), "editor_start", start.clone()),
        Err(refused("editor_start", MAIN_WINDOW))
    );
    let late = call(&main, Some(&key), "editor_start", start);
    println!("the replaced page's Run on the exporting editor, past the gate: {late:?}");
    let late = late.expect_err("a Run reached the editor its export holds");
    assert!(
        late.to_string().contains("The SQL editor is closed."),
        "refused by the editor registry, not the gate: {late}"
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
    let replaced = crate::workbench_windows::page::tests::current(&main);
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
    // The person pressed Cancel export just before the reload: it arrives from the
    // replaced page and is carried out. Negative control: a command that is not a stop is
    // refused from that page.
    use crate::workbench_windows::page::tests::{invoke_as, refused};
    assert_eq!(
        invoke_as(&main, Some(&replaced), "export_list", json!({})),
        Err(refused("export_list", MAIN_WINDOW))
    );
    invoke_as(
        &main,
        Some(&replaced),
        "export_cancel",
        json!({"jobId": job}),
    )
    .unwrap();
    let gone = disconnects(admin, &pid, Duration::from_secs(10));
    assert_eq!(waiting(admin, lock), "", "the statement left the server");
    let phase = settled(&main, &key, &job);
    assert_eq!(phase, "cancelled");
    assert!(!path.exists(), "no file was published");
    println!("table export_cancel: export session closed after {gone:?}; job {phase}");

    // Review note N1: a query export started inside the editor's open transaction.
    // The reload leaves it to finish; its write is then rolled back with the
    // transaction when the editor closes. What does the export job record?
    in_transaction_export(admin, schema, &app, &main, &key, &session, private.path());
    export_marks(admin, schema, &app, &main, &key, &session, private.path());

    // Review note N2: a statement that completed before the reload keeps its effect,
    // and only the activity journal records it.
    completed_before_reload(
        admin,
        schema,
        lock,
        &app,
        &main,
        &key,
        &session,
        private.path(),
    );

    // An open the reload overtakes, by both open commands: the legacy one and the
    // keyed (lazy) one the page uses.
    overtaken_open(admin, &app, &main, &key, &session, None);
    overtaken_open(
        admin,
        &app,
        &main,
        &key,
        &session,
        Some(Uuid::new_v4().to_string()),
    );
}

/// The backends of this database other than the asking one.
fn backends(admin: &mut Session) -> Vec<String> {
    let listed = text(&sql(
        admin,
        "SELECT coalesce(string_agg(pid::text, ',' ORDER BY pid), '') FROM pg_catalog.pg_stat_activity \
         WHERE datname = current_database() AND pid <> pg_backend_pid()",
    ));
    listed
        .split(',')
        .filter(|pid| !pid.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The page that sent an open is replaced while the open's session connects, after
/// the release took the window's editors. The open closes its session and says so.
fn overtaken_open(
    admin: &mut Session,
    app: &tauri::App<MockRuntime>,
    main: &Window,
    key: &str,
    session: &str,
    request: Option<String>,
) {
    let before = backends(admin);
    let host = app.state::<Workspaces>().sole();
    let (seen, resume) = host.pause_next_editor_open();
    let mut args = json!({"sessionId": session});
    if let Some(request) = &request {
        args["requestId"] = json!(request);
    }
    let opening = {
        let (main, key) = (main.clone(), key.to_owned());
        thread::spawn(move || call(&main, Some(&key), "editor_open", args))
    };
    let editor = tauri::async_runtime::block_on(seen).unwrap().to_string();
    let opened: Vec<String> = backends(admin)
        .into_iter()
        .filter(|pid| !before.contains(pid))
        .collect();
    assert_eq!(opened.len(), 1, "the open made one session: {opened:?}");
    let reloaded = Instant::now();
    crate::workbench_windows::page_loaded(app.handle(), MAIN_WINDOW);
    resume.send(()).unwrap();
    let answer = opening.join().unwrap();
    let answered = Instant::now();
    while connected(admin, &opened[0]) && answered.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(50));
    }
    let gone = (!connected(admin, &opened[0])).then(|| answered.elapsed());
    let peek = call(
        main,
        Some(key),
        "editor_peek",
        json!({"sessionId": session, "editorId": editor}),
    );
    println!(
        "open overtaken by a reload ({}): PostgreSQL open {}; {:?} after page_loaded, its backend closed after {gone:?} more (None: still connected); editor_peek {}",
        if request.is_some() { "keyed" } else { "legacy" },
        match &answer {
            Ok(_) => "succeeded".to_owned(),
            Err(error) => format!("failed: {error}"),
        },
        reloaded.elapsed(),
        if peek.is_ok() {
            "still answers"
        } else {
            "refused"
        }
    );
    assert!(
        answer.unwrap_err().to_string().contains("reloaded"),
        "the open reports the reload"
    );
    assert!(peek.is_err(), "the overtaken editor was closed");
    assert!(gone.is_some(), "the overtaken session's backend was closed");
    // The connection stays for the new page.
    open_editor(main, key, session);
}

#[allow(clippy::too_many_arguments)]
fn completed_before_reload(
    admin: &mut Session,
    schema: &str,
    lock: u32,
    app: &tauri::App<MockRuntime>,
    main: &Window,
    key: &str,
    session: &str,
    private: &std::path::Path,
) {
    let editor = open_editor(main, key, session);
    let source =
        format!("INSERT INTO {schema}.source VALUES (200); SELECT count(*) FROM {schema}.gated");
    call(
        main,
        Some(key),
        "editor_start",
        json!({"sessionId": session, "editorId": editor, "requestId": Uuid::new_v4().to_string(),
            "source": source, "start": 0, "end": 0, "scope": "all", "timeLimitSeconds": 0}),
    )
    .unwrap();
    let pid = blocked(admin, lock);
    crate::workbench_windows::page_loaded(app.handle(), MAIN_WINDOW);
    disconnects(admin, &pid, Duration::from_secs(10));
    let kept = text(&sql(
        admin,
        &format!("SELECT count(*)::text FROM {schema}.source WHERE id = 200"),
    ));
    assert_eq!(
        kept, "1",
        "the completed autocommit insert keeps its effect"
    );
    let context = call(main, Some(key), "workbench_context", json!({})).unwrap();
    assert!(
        !context.to_string().contains(&editor),
        "no window names the editor"
    );
    // The journal: every activity.sqlite under the private folder.
    let mut journals = Vec::new();
    let mut folders = vec![private.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.file_name().is_some_and(|n| n == "activity.sqlite") {
                journals.push(path);
            }
        }
    }
    let mut recorded = Vec::new();
    for journal in &journals {
        let log = rusqlite::Connection::open(journal).unwrap();
        let mut rows = log
            .prepare(
                "SELECT o.action, o.state, coalesce(CAST(e.affected_rows AS TEXT), '') FROM operation o \
                 LEFT JOIN event e ON e.operation_id = o.id AND e.state = o.state \
                 ORDER BY o.rowid DESC LIMIT 2",
            )
            .unwrap();
        let found: Vec<(String, String, String)> = rows
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        recorded.extend(found);
    }
    println!(
        "completed before the reload: row kept {kept}; journals {}; last two operations, newest first: {recorded:?}",
        journals.len()
    );
    assert!(
        recorded
            .iter()
            .any(|(_, state, rows)| state == "completed" && rows == "1"),
        "the journal records the completed insert: {recorded:?}"
    );
}

fn in_transaction_export(
    admin: &mut Session,
    schema: &str,
    app: &tauri::App<MockRuntime>,
    main: &Window,
    key: &str,
    session: &str,
    private: &std::path::Path,
) {
    let lock = 1 + Uuid::new_v4().as_u128() as u32 % 2_000_000_000;
    sql(
        admin,
        &format!(
            "CREATE VIEW {schema}.gated_write AS SELECT id FROM {schema}.source WHERE \
             pg_catalog.pg_advisory_xact_lock_shared({lock})::pg_catalog.text IS NOT NULL"
        ),
    );
    sql(
        admin,
        &format!("SELECT pg_catalog.pg_advisory_lock({lock})::pg_catalog.text"),
    );
    let editor = open_editor(main, key, session);
    let begin = Uuid::new_v4().to_string();
    call(
        main,
        Some(key),
        "editor_start",
        json!({"sessionId": session, "editorId": editor, "requestId": begin,
            "source": "BEGIN", "start": 0, "end": 5, "scope": "all", "timeLimitSeconds": 0}),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let peek = call(
            main,
            Some(key),
            "editor_peek",
            json!({"sessionId": session, "editorId": editor}),
        )
        .unwrap();
        if peek["batch"]["active"] == json!(false) {
            assert_eq!(peek["transaction"], json!("active"), "{peek}");
            break;
        }
        assert!(Instant::now() < deadline, "BEGIN did not finish: {peek}");
        thread::sleep(Duration::from_millis(50));
    }
    let sql_text = format!(
        "INSERT INTO {schema}.source SELECT id + 1000 FROM {schema}.gated_write RETURNING id"
    );
    let request = QueryExportRequest::Run {
        source: QueryRunSource {
            engine: QueryExportEngine::Postgres,
            session_id: session.to_owned(),
            editor_id: editor.clone(),
            previous_run_id: Some(begin),
            end: sql_text.len() as u32,
            sql: sql_text,
            start: 0,
            bindings: Vec::new(),
            sequence: None,
        },
    };
    let path = private.join("returning.csv");
    let token = crate::query_export::grant_for_test(
        &app.state::<Exports>(),
        Uuid::parse_str(key).unwrap(),
        MAIN_WINDOW,
        &request,
        QueryExportScope::Entire,
        ExportFormat::Csv,
        &path,
    );
    let job = Uuid::new_v4().to_string();
    call(
        main,
        Some(key),
        "query_export_start",
        json!({"request": request, "scope": "entire", "format": "csv", "jobId": job,
            "destinationToken": token.to_string()}),
    )
    .unwrap();
    let pid = blocked(admin, lock);
    crate::workbench_windows::page_loaded(app.handle(), MAIN_WINDOW);
    thread::sleep(Duration::from_secs(1));
    assert_eq!(
        waiting(admin, lock),
        pid,
        "the export still runs after the reload"
    );
    // The export's statement ends: its rows are written and the job settles.
    sql(
        admin,
        &format!("SELECT pg_catalog.pg_advisory_unlock({lock})::pg_catalog.text"),
    );
    let phase = settled(main, key, &job);
    let record = find_job(main, key, &job);
    // Then the editor, left to its export, closes and rolls its transaction back.
    let gone = disconnects(admin, &pid, Duration::from_secs(10));
    let written = text(&sql(
        admin,
        &format!("SELECT count(*)::text FROM {schema}.source WHERE id > 1000"),
    ));
    let file = std::fs::read_to_string(&path).ok();
    println!(
        "in-transaction export: job {phase}, transaction {}, statementCompleted {}, rows {}, message {:?}; \
         file {}; editor session closed {gone:?} after the export; rows left in the table: {written}",
        record["transaction"],
        record["statementCompleted"],
        record["rows"],
        record["message"],
        file.as_ref().map_or("absent".to_owned(), |f| format!(
            "{} lines",
            f.lines().count()
        )),
    );
    assert_eq!(
        written, "0",
        "the transaction, export write included, was rolled back"
    );
    // The job is published with the rows the write returned, and it records that
    // its statement ran inside an open transaction.
    assert_eq!(phase, "published");
    assert_eq!(record["rows"], json!("10"));
    assert_eq!(record["message"], Value::Null);
    assert_eq!(record["transaction"], json!("open"));
    assert_eq!(file.map(|f| f.lines().count()), Some(11));
}

/// Run `source` in `editor` after run `previous`, wait for it to end, and return its id.
fn run_sql(
    main: &Window,
    key: &str,
    session: &str,
    editor: &str,
    previous: Option<&str>,
    source: &str,
) -> String {
    let id = Uuid::new_v4().to_string();
    call(
        main,
        Some(key),
        "editor_start",
        json!({"sessionId": session, "editorId": editor, "requestId": id,
            "previousRunId": previous, "source": source, "start": 0, "end": source.len(),
            "scope": "all", "timeLimitSeconds": 0}),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let peek = call(
            main,
            Some(key),
            "editor_peek",
            json!({"sessionId": session, "editorId": editor}),
        )
        .unwrap();
        if peek["batch"]["active"] == json!(false) {
            return id;
        }
        assert!(Instant::now() < deadline, "{source} did not finish: {peek}");
        thread::sleep(Duration::from_millis(50));
    }
}

/// Export `sql_text` from `editor` after run `previous`, wait for the job to settle,
/// and return its id and record. The job's id is also its run's id in the editor.
#[allow(clippy::too_many_arguments)]
fn export_and_settle(
    app: &tauri::App<MockRuntime>,
    main: &Window,
    key: &str,
    session: &str,
    editor: &str,
    previous: &str,
    sql_text: String,
    path: &std::path::Path,
) -> (String, Value) {
    let request = QueryExportRequest::Run {
        source: QueryRunSource {
            engine: QueryExportEngine::Postgres,
            session_id: session.to_owned(),
            editor_id: editor.to_owned(),
            previous_run_id: Some(previous.to_owned()),
            end: sql_text.len() as u32,
            sql: sql_text,
            start: 0,
            bindings: Vec::new(),
            sequence: None,
        },
    };
    let token = crate::query_export::grant_for_test(
        &app.state::<Exports>(),
        Uuid::parse_str(key).unwrap(),
        MAIN_WINDOW,
        &request,
        QueryExportScope::Entire,
        ExportFormat::Csv,
        path,
    );
    let job = Uuid::new_v4().to_string();
    call(
        main,
        Some(key),
        "query_export_start",
        json!({"request": request, "scope": "entire", "format": "csv", "jobId": job,
            "destinationToken": token.to_string()}),
    )
    .unwrap();
    assert_eq!(settled(main, key, &job), "published");
    let record = find_job(main, key, &job);
    (job, record)
}

/// The export record's transaction mark without a reload: an export inside an open
/// transaction that the person then rolls back, and one in autocommit.
fn export_marks(
    admin: &mut Session,
    schema: &str,
    app: &tauri::App<MockRuntime>,
    main: &Window,
    key: &str,
    session: &str,
    private: &std::path::Path,
) {
    let editor = open_editor(main, key, session);
    let begin = run_sql(main, key, session, &editor, None, "BEGIN");
    let (job, record) = export_and_settle(
        app,
        main,
        key,
        session,
        &editor,
        &begin,
        format!(
            "INSERT INTO {schema}.source SELECT id + 2000 FROM {schema}.source WHERE id <= 10 RETURNING id"
        ),
        &private.join("rolled-back.csv"),
    );
    let inside = text(&sql(
        admin,
        &format!("SELECT count(*)::text FROM {schema}.source WHERE id > 2000"),
    ));
    let rollback = run_sql(main, key, session, &editor, Some(&job), "ROLLBACK");
    let after = text(&sql(
        admin,
        &format!("SELECT count(*)::text FROM {schema}.source WHERE id > 2000"),
    ));
    println!(
        "export then ROLLBACK by the person: job published, transaction {}, rows {}; \
         rows another session saw before the rollback: {inside}, after it: {after}",
        record["transaction"], record["rows"]
    );
    assert_eq!(record["transaction"], json!("open"));
    assert_eq!(record["rows"], json!("10"));
    assert_eq!((inside.as_str(), after.as_str()), ("0", "0"));
    // After the rollback the record is unchanged: its sentence is conditional.
    assert_eq!(find_job(main, key, &job)["transaction"], json!("open"));

    let idle = run_sql(main, key, session, &editor, Some(&rollback), "SELECT 1");
    let (_, plain) = export_and_settle(
        app,
        main,
        key,
        session,
        &editor,
        &idle,
        format!("SELECT id FROM {schema}.source ORDER BY id"),
        &private.join("autocommit.csv"),
    );
    println!(
        "autocommit export: job published, transaction {}",
        plain["transaction"]
    );
    assert_eq!(plain["transaction"], json!("idle"));
}
