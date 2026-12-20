//! A replaced page or a destroyed window stops the PostgreSQL Data tab reads it started.
//!
//! Commands go through the packaged IPC ACLs as the WebView sends them. The mock runtime
//! raises no page-load or window events, so the test calls the handlers `main.rs` installs
//! for them (`page_loaded`, `destroyed`) where Tauri would.
use super::{tests::call, *};
use crate::{desktop_context, profiles::Profiles};
use datastratum_application::connection::connect_from_environment;
use datastratum_core::{Row, TableQuery, Value as Cell};
use datastratum_postgres::{Event, PageLimits, Session};
use serde_json::{Value, json};
use std::{
    future::ready,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::mpsc,
    thread,
};
use tauri::{
    WebviewWindow, WebviewWindowBuilder,
    test::{MockRuntime, mock_builder},
};

type Window = WebviewWindow<MockRuntime>;

const OTHER_WINDOW: &str = "workbench-reload-other";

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

/// Backends that wait for the advisory lock the gated view takes, as `pid,pid`.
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

fn waiters(admin: &mut Session, lock: u32) -> Vec<String> {
    let pids = waiting(admin, lock);
    pids.split(',')
        .filter(|pid| !pid.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Wait up to 20 s for one more backend than `known` to wait on the lock; return its pid.
fn blocked(admin: &mut Session, lock: u32, known: &[&str]) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let pids = waiters(admin, lock);
        if pids.len() > known.len() {
            assert_eq!(pids.len(), known.len() + 1, "{pids:?}");
            let new = pids.iter().find(|pid| !known.contains(&pid.as_str()));
            return new.expect("the known readers still wait").clone();
        }
        assert!(Instant::now() < deadline, "the read never reached the lock");
        thread::sleep(Duration::from_millis(100));
    }
}

/// Send one `table_page` call on its own thread, as the WebView's pending invoke.
fn in_flight(
    window: &Window,
    key: &str,
    args: Value,
) -> mpsc::Receiver<(Result<Value, Value>, Duration)> {
    let (sender, receiver) = mpsc::channel();
    let (window, key) = (window.clone(), key.to_owned());
    thread::spawn(move || {
        let start = Instant::now();
        let result = call(&window, Some(&key), "table_page", args);
        let _ = sender.send((result, start.elapsed()));
    });
    receiver
}

fn open_tab(window: &Window, key: &str, session: &str, schema: &str) -> String {
    let info = call(
        window,
        Some(key),
        "table_open",
        json!({"sessionId": session, "requestId": Uuid::new_v4().to_string(),
            "schema": schema, "name": "gated"}),
    )
    .unwrap();
    info["tabId"].as_str().unwrap().to_owned()
}

#[test]
#[ignore = "requires the DataStratum development PostgreSQL fixture"]
fn a_replaced_page_or_destroyed_window_stops_its_data_tab_reads() {
    let (mut admin, mut holder) = tauri::async_runtime::block_on(async {
        let admin = connect_from_environment(ConnectionMode::LoopbackFixture).await;
        let holder = connect_from_environment(ConnectionMode::LoopbackFixture).await;
        (admin.unwrap().0, holder.unwrap().0)
    });
    let schema = format!("ds_table_reload_{}", Uuid::new_v4().simple());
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
        .invoke_handler(crate::workbench_windows::authorize(
            tauri::generate_handler![
                crate::workbench_context,
                workspaces_list,
                crate::table_commands::table_open,
                crate::table_commands::table_page,
                crate::table_commands::table_available,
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
    // A second window with its own PostgreSQL connection, as a new workbench window has.
    let registry = app.state::<Workspaces>();
    registry
        .owners
        .lock()
        .unwrap()
        .insert(OTHER_WINDOW.to_owned());
    let workspace = Arc::new(Workspace::new(
        Workbench::with_shared(
            Some((
                ConnectionMode::LoopbackFixture,
                private.path().join("other"),
            )),
            &registry.shared,
        ),
        MongoBrowser::new(None),
        OTHER_WINDOW,
    ));
    registry.entries.lock().unwrap().push(workspace.clone());
    let other = WebviewWindowBuilder::new(&app, OTHER_WINDOW, Default::default())
        .build()
        .unwrap();
    crate::workbench_windows::page_loaded(app.handle(), OTHER_WINDOW);
    let other_key = workspace.key().to_string();
    let context = call(&other, Some(&other_key), "workbench_context", json!({})).unwrap();
    let other_session = context["target"]["sessionId"].as_str().unwrap().to_owned();
    let query = serde_json::to_value(TableQuery {
        limit: 100,
        ..TableQuery::default()
    })
    .unwrap();

    // A count behind the lock, then the page is replaced. The new page lists and
    // reattaches to its workspaces, as `connection-shell.tsx` does on load; it cannot
    // name the old tab. Nothing else reaches the host: the count keeps waiting.
    let tab = open_tab(&main, &key, &session, schema);
    let count = in_flight(
        &main,
        &key,
        json!({"sessionId": session, "tabId": tab, "requestId": Uuid::new_v4().to_string(),
            "query": query, "count": true}),
    );
    let pid = blocked(admin, lock, &[]);
    // The other window reads behind the same lock. Its page is not replaced.
    let other_tab = open_tab(&other, &other_key, &other_session, schema);
    let other_count = in_flight(
        &other,
        &other_key,
        json!({"sessionId": other_session, "tabId": other_tab,
            "requestId": Uuid::new_v4().to_string(), "query": query, "count": true}),
    );
    let other_pid = blocked(admin, lock, &[&pid]);
    let listed = call(&main, None, "workspaces_list", json!({})).unwrap();
    assert_eq!(listed["keys"], json!([key]));
    assert_eq!(
        call(&main, Some(&key), "workbench_context", json!({})).unwrap()["state"],
        "connected"
    );
    // Past the 25 s a count had before reads became cancellable.
    thread::sleep(Duration::from_secs(30));
    assert!(count.try_recv().is_err(), "the count is still in flight");
    let mut both = vec![pid.clone(), other_pid.clone()];
    both.sort_by_key(|pid| pid.parse::<u32>().unwrap());
    assert_eq!(waiters(admin, lock), both);
    println!("after reload, before page_loaded: count still waits at 30 s (pid {pid})");

    // The page-load handler closes the old page's Data tabs.
    let reloaded = Instant::now();
    crate::workbench_windows::page_loaded(app.handle(), MAIN_WINDOW);
    let (result, _) = count.recv_timeout(Duration::from_secs(15)).unwrap();
    let ended = reloaded.elapsed();
    // A stopped count answers without a row count, or fails once its tab is closing.
    assert!(
        result
            .as_ref()
            .is_ok_and(|page| page.get("rowCount").is_none())
            || result.is_err(),
        "the count was not stopped: {result:?}"
    );
    assert!(ended < Duration::from_secs(10), "{ended:?}");
    assert_eq!(
        waiters(admin, lock),
        std::slice::from_ref(&other_pid),
        "the statement left the server; the other window's count still waits"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while connected(admin, &pid) {
        assert!(Instant::now() < deadline, "the tab session was not closed");
        thread::sleep(Duration::from_millis(100));
    }
    // The other window's tab stays open: its count still runs and still waits there.
    // (`table_available` would wait for the running count, so it is not asked.)
    assert!(other_count.try_recv().is_err(), "the other count runs on");
    let available = call(
        &main,
        Some(&key),
        "table_available",
        json!({"sessionId": session, "tabId": tab}),
    );
    assert!(!matches!(available, Ok(Value::Bool(true))), "{available:?}");
    assert_eq!(
        call(&main, Some(&key), "workbench_context", json!({})).unwrap()["state"],
        "connected",
        "the connection stays for the new page"
    );
    println!("page_loaded: count ended after {ended:?} with {result:?}");

    // A tab the new page opens after the page load is untouched: its read reaches the
    // lock and waits there until the window is destroyed.
    let tab = open_tab(&main, &key, &session, schema);
    let page = in_flight(
        &main,
        &key,
        json!({"sessionId": session, "tabId": tab, "requestId": Uuid::new_v4().to_string(),
            "query": query, "remaining": 100}),
    );
    let pid = blocked(admin, lock, &[&other_pid]);
    let destroyed = Instant::now();
    crate::workbench_windows::destroyed(app.handle(), MAIN_WINDOW);
    let (result, _) = page.recv_timeout(Duration::from_secs(15)).unwrap();
    let ended = destroyed.elapsed();
    assert!(result.is_err(), "the read ended without a page: {result:?}");
    assert!(ended < Duration::from_secs(10), "{ended:?}");
    assert_eq!(
        waiters(admin, lock),
        std::slice::from_ref(&other_pid),
        "the statement left the server; the other window's count still waits"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while connected(admin, &pid) {
        assert!(Instant::now() < deadline, "the tab session was not closed");
        thread::sleep(Duration::from_millis(100));
    }
    println!(
        "destroyed: page read ended after {ended:?} with {}",
        result.unwrap_err()
    );

    // The other window's count ran on through both; its own window ends it.
    assert!(other_count.try_recv().is_err(), "the other count runs on");
    crate::workbench_windows::destroyed(app.handle(), OTHER_WINDOW);
    let (result, _) = other_count.recv_timeout(Duration::from_secs(15)).unwrap();
    assert!(
        result
            .as_ref()
            .is_ok_and(|page| page.get("rowCount").is_none())
            || result.is_err(),
        "the other count was not stopped: {result:?}"
    );
    assert_eq!(waiting(admin, lock), "", "nothing waits on the server");
    println!("the other window's count waited through both and ended with its window");
}
