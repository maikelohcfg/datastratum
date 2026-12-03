//! Independent review of the multi-connection change: closing a workspace while work
//! runs in it, and whether one busy workspace delays another. These drive the same IPC
//! handlers as the registry tests, against local SQLite files.
use super::*;

/// Runs for minutes unless SQLite is interrupted. Reads nothing from disk.
const COUNT: &str = "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM c WHERE n < 60000000000) SELECT count(*) FROM c";

impl Desktop {
    fn admit_as(&self, key: &str, path: &Path, access: &str) -> Result<String, Value> {
        let registry = self.app.state::<Workspaces>();
        let workspace = registry.get(Uuid::parse_str(key).unwrap()).unwrap();
        let choice = tauri::async_runtime::block_on(workspace.workbench.capture_sqlite_file(
            path.to_owned(),
            self.private.path().to_owned(),
            SqliteFileIntent::Open,
        ))
        .map_err(|e| json!(e))?;
        let opened = call(
            &self.main,
            Some(key),
            "sqlite_file_admit",
            json!({"selectionId":choice.selection_id,"requestId":Uuid::new_v4().to_string(),"access":access}),
        )?;
        Ok(opened["receipt"]["sessionId"].as_str().unwrap().to_owned())
    }

    /// Start a statement in a new editor and return once the editor reports it active.
    fn start(&self, key: &str, session: &str, sql: &str) -> Value {
        let editor = call(
            &self.main,
            Some(key),
            "sqlite_editor_open",
            json!({"sessionId":session,"requestId":Uuid::new_v4().to_string()}),
        )
        .unwrap()["editorId"]
            .clone();
        let ids = json!({"sessionId":session,"editorId":editor});
        let mut run = ids.clone();
        run.as_object_mut().unwrap().extend(
            json!({"sql":sql,"start":0,"end":0,"scope":"all","requestId":Uuid::new_v4().to_string(),"previousRunId":null})
                .as_object()
                .unwrap()
                .clone(),
        );
        call(&self.main, Some(key), "sqlite_editor_run", run).unwrap();
        ids
    }
}

/// Whether another process could take the write lock on this file right now.
fn writable(path: &Path) -> bool {
    let observer = Connection::open(path).unwrap();
    observer.busy_timeout(Duration::ZERO).unwrap();
    observer.execute_batch("BEGIN IMMEDIATE; ROLLBACK;").is_ok()
}

fn marker(path: &Path) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row("SELECT n FROM marker", [], |row| row.get(0))
        .unwrap()
}

/// `workspace_close` confirms only after the workspace's sessions have ended. A write
/// still running when the connection is closed must not keep its lock, and must not
/// take effect afterwards.
#[test]
fn closing_a_workspace_ends_the_write_running_in_it() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let a = desktop.keys().remove(0);
    let b = desktop.open();
    let path = file(data.path(), "busy.sqlite", 1);
    let other = file(data.path(), "other.sqlite", 2);
    let session = desktop.admit_as(&a, &path, "read_write").unwrap();
    let second = desktop.admit_as(&b, &other, "read_only").unwrap();
    // The write lock is taken when the statement starts; the subquery then runs for minutes.
    let ids = desktop.start(&a, &session, &format!("UPDATE marker SET n = ({COUNT})"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while writable(&path) {
        assert!(Instant::now() < deadline, "the update never took its lock");
        std::thread::sleep(Duration::from_millis(20));
    }

    let started = Instant::now();
    let remaining: Vec<String> = serde_json::from_value(
        call(&desktop.main, Some(&a), "workspace_close", json!({})).unwrap(),
    )
    .unwrap();
    let took = started.elapsed();
    assert_eq!(remaining, std::slice::from_ref(&b));
    assert!(took < Duration::from_secs(10), "close took {took:?}");

    // The close was confirmed, so nothing of that workspace may still be running.
    assert!(
        writable(&path),
        "workspace_close confirmed while the closed workspace still holds the write lock"
    );
    assert_eq!(marker(&path), 1, "the interrupted update took effect");
    // Its identifiers are gone, through its own key and through the other workspace.
    assert_eq!(
        call(&desktop.main, Some(&a), "sqlite_editor_status", ids.clone()).unwrap_err(),
        json!(CLOSED)
    );
    assert!(call(&desktop.main, Some(&b), "sqlite_editor_status", ids).is_err());
    // The other workspace is untouched.
    assert_eq!(
        first_value(&desktop.query(&b, &second, "SELECT n FROM marker").unwrap()),
        "2"
    );
}

/// One workspace running a long statement must not delay another workspace's commands,
/// nor the session resolution every MCP, AI and background path goes through.
#[test]
fn a_busy_workspace_does_not_delay_another() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let a = desktop.keys().remove(0);
    let b = desktop.open();
    let first = desktop
        .admit_as(&a, &file(data.path(), "first.sqlite", 1), "read_only")
        .unwrap();
    let second = desktop
        .admit_as(&b, &file(data.path(), "second.sqlite", 2), "read_only")
        .unwrap();
    let running = desktop.start(&a, &first, COUNT);
    let status = call(&desktop.main, Some(&a), "sqlite_editor_status", running).unwrap();
    assert_eq!(
        status["batch"]["active"], true,
        "statement started: {status}"
    );

    let registry = desktop.app.state::<Workspaces>();
    let bounded = |session: &str| {
        tauri::async_runtime::block_on(async {
            tokio::time::timeout(Duration::from_secs(3), registry.for_session(session))
                .await
                .map(|w| w.key().to_string())
        })
    };
    let started = Instant::now();
    assert_eq!(bounded(&second).as_deref(), Ok(b.as_str()));
    assert_eq!(bounded(&first).as_deref(), Ok(a.as_str()));
    assert_eq!(
        first_value(&desktop.query(&b, &second, "SELECT n FROM marker").unwrap()),
        "2"
    );
    // The busy workspace still answers its own status poll.
    assert_eq!(desktop.context(&a).unwrap()["receipt"]["sessionId"], first);
    let took = started.elapsed();
    assert!(
        took < Duration::from_secs(3),
        "another workspace waited {took:?}"
    );

    // Closing the idle workspace leaves the running statement alone.
    call(&desktop.main, Some(&b), "workspace_close", json!({})).unwrap();
    assert_eq!(bounded(&first).as_deref(), Ok(a.as_str()));
    call(&desktop.main, Some(&a), "workspace_close", json!({})).unwrap();
    assert!(Uuid::parse_str(&bounded(&first).unwrap()).unwrap().is_nil());
}

/// The same local file admitted read-write in two workspaces: each holds its own
/// session, so a staged write in one must be refused or serialised, never silently lost.
#[test]
fn the_same_file_in_two_workspaces_keeps_two_separate_sessions() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let a = desktop.keys().remove(0);
    let b = desktop.open();
    let path = file(data.path(), "shared.sqlite", 1);
    let first = desktop.admit_as(&a, &path, "read_write").unwrap();
    match desktop.admit_as(&b, &path, "read_write") {
        // Refusing the second open is a sound answer.
        Err(refused) => eprintln!("second open refused: {refused}"),
        Ok(second) => {
            assert_ne!(first, second);
            assert!(desktop.query(&b, &first, "SELECT n FROM marker").is_err());
            assert!(desktop.query(&a, &second, "SELECT n FROM marker").is_err());
            let ids = desktop.start(&a, &first, "UPDATE marker SET n = 7");
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let status =
                    call(&desktop.main, Some(&a), "sqlite_editor_status", ids.clone()).unwrap();
                if status["batch"]["active"] == false {
                    eprintln!("update through the first workspace: {}", status["batch"]);
                    break;
                }
                assert!(Instant::now() < deadline, "update did not finish: {status}");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(marker(&path), 7);
            assert_eq!(
                first_value(&desktop.query(&b, &second, "SELECT n FROM marker").unwrap()),
                "7"
            );
        }
    }
}

/// A PostgreSQL server that stops answering in one workspace, observed from another.
/// Run alone against the project's development fixture:
///
/// ```sh
/// python3 scripts/fixtures/manage.py exec --target development --role reader -- \
///   cargo test --locked -p datastratum-desktop --features fixtures \
///   workspaces::tests::review::stalled -- --ignored --test-threads=1 --nocapture
/// ```
#[cfg(feature = "fixtures")]
mod stalled {
    use super::*;
    use datastratum_application::connection::LauncherConnection;
    use datastratum_postgres::{Event, PageLimits};
    use std::{
        future::ready,
        io::{Read, Write},
        net::{Shutdown, TcpListener, TcpStream},
        sync::atomic::{AtomicBool, Ordering},
    };

    /// A loopback relay to the fixture. While paused it delivers nothing in either
    /// direction and closes nothing, like a route that stops delivering packets.
    fn relay(upstream: u16) -> (u16, Arc<AtomicBool>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let paused = Arc::new(AtomicBool::new(false));
        let flag = paused.clone();
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let Ok(server) = TcpStream::connect(("127.0.0.1", upstream)) else {
                    continue;
                };
                for (mut from, mut to) in [
                    (client.try_clone().unwrap(), server.try_clone().unwrap()),
                    (server, client),
                ] {
                    let paused = flag.clone();
                    std::thread::spawn(move || {
                        from.set_read_timeout(Some(Duration::from_millis(25)))
                            .unwrap();
                        let mut buffer = [0; 16 * 1024];
                        loop {
                            if paused.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(25));
                                continue;
                            }
                            match from.read(&mut buffer) {
                                Ok(0) => break,
                                Ok(n) => {
                                    // Bytes caught by the stall are delivered when it ends.
                                    while paused.load(Ordering::SeqCst) {
                                        std::thread::sleep(Duration::from_millis(25));
                                    }
                                    if to.write_all(&buffer[..n]).is_err() {
                                        break;
                                    }
                                }
                                Err(e)
                                    if matches!(
                                        e.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) => {}
                                Err(_) => break,
                            }
                        }
                        let _ = to.shutdown(Shutdown::Write);
                    });
                }
            }
        });
        (port, paused)
    }

    /// Ask the fixture directly, not through the relay, what one backend is doing.
    fn backend_state(pid: &str) -> Option<String> {
        tauri::async_runtime::block_on(async {
            let source =
                LauncherConnection::from_environment(ConnectionMode::LoopbackFixture).unwrap();
            let mut session = source.connect().await.unwrap();
            let mut state = None;
            let sql = format!(
                "SELECT coalesce(state, '') FROM pg_catalog.pg_stat_activity WHERE pid = {}",
                pid.parse::<u32>().unwrap()
            );
            session
                .operation()
                .unwrap()
                .run(&sql, &[], PageLimits::default(), |event| {
                    if let Event::Page(page) = event
                        && let Some([datastratum_core::Value::Text(text)]) =
                            page.rows.first().map(Vec::as_slice)
                    {
                        state = Some(text.clone());
                    }
                    ready(Ok(()))
                })
                .await
                .unwrap();
            let _ = session.close().await;
            state
        })
    }

    fn first_text(value: &Value) -> String {
        match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Array(items) => items
                .iter()
                .map(first_text)
                .find(|s| !s.is_empty())
                .unwrap_or_default(),
            Value::Object(map) => map
                .get("value")
                .map(first_text)
                .or_else(|| map.values().map(first_text).find(|s| !s.is_empty()))
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// What another workspace and the server saw while workspace A's route was stalled.
    struct Observed {
        resolution_waited: bool,
        connect_check_waited: bool,
        close: Result<Value, Value>,
        close_took: Duration,
        read_pending_at_close: bool,
        backend_at_close: Option<String>,
        pid: String,
    }

    const BOUND: Duration = Duration::from_secs(4);

    fn observe() -> Observed {
        let direct: u16 = std::env::var("PGPORT").unwrap().parse().unwrap();
        let (through, paused) = relay(direct);
        let port = |value: u16| {
            // SAFETY: these ignored tests run one at a time (`--test-threads=1`).
            unsafe { std::env::set_var("PGPORT", value.to_string()) };
        };
        unsafe { std::env::set_var("DATASTRATUM_FIXTURE_TARGET", "development") };
        port(through);

        let private = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let first = launch_pair(
            &shared,
            Some((
                ConnectionMode::LoopbackFixture,
                private.path().join("development"),
            )),
            None,
        );
        let app = mock_builder()
            .manage(Profiles::new(private.path().join("profiles")))
            .manage(Workspaces::new(shared, first))
            .invoke_handler(tauri::generate_handler![
                crate::workbench_context,
                crate::schema_columns,
                workspaces_list,
                workspace_open,
                workspace_close,
                crate::editor_commands::editor_open,
                crate::editor_commands::editor_start,
                crate::editor_commands::editor_peek,
                crate::editor_commands::editor_page,
                sqlite_files::sqlite_file_admit,
                crate::workbench::sqlite_editors::sqlite_editor_open,
                crate::workbench::sqlite_editors::sqlite_editor_run,
                crate::workbench::sqlite_editors::sqlite_editor_status,
                crate::workbench::sqlite_editors::sqlite_editor_page,
            ])
            .build(desktop_context())
            .unwrap();
        let main = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let desktop = Desktop { private, app, main };
        let registry = desktop.app.state::<Workspaces>();

        // Workspace A: PostgreSQL development through the relay, one open transaction.
        let a = desktop.keys().remove(0);
        let target = desktop.context(&a).unwrap()["target"].clone();
        let session = target["sessionId"].as_str().unwrap().to_owned();
        let schema = target["schema"].as_str().unwrap().to_owned();
        port(direct);
        let editor = call(
            &desktop.main,
            Some(&a),
            "editor_open",
            json!({"sessionId": session}),
        )
        .unwrap()["editorId"]
            .as_str()
            .unwrap()
            .to_owned();
        let ids = json!({"sessionId": session, "editorId": editor});
        let request = Uuid::new_v4().to_string();
        let mut start = ids.clone();
        start.as_object_mut().unwrap().extend(
            json!({"previousRunId": null, "requestId": request, "source": "BEGIN; SELECT pg_backend_pid();",
                "start": 0, "end": 0, "scope": "all"})
            .as_object()
            .unwrap()
            .clone(),
        );
        call(&desktop.main, Some(&a), "editor_start", start).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while call(&desktop.main, Some(&a), "editor_peek", ids.clone()).unwrap()["batch"]["active"]
            != false
        {
            assert!(Instant::now() < deadline, "editor did not finish");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut page = ids.clone();
        page.as_object_mut().unwrap().extend(
            json!({"runId": request, "statement": 1, "index": 0})
                .as_object()
                .unwrap()
                .clone(),
        );
        let pid = first_text(
            &call(&desktop.main, Some(&a), "editor_page", page).unwrap()["page"]["rows"][0][0],
        );
        assert_eq!(backend_state(&pid).as_deref(), Some("idle in transaction"));

        // Workspace B: an unrelated local file.
        let b = desktop.open();
        let data = tempfile::tempdir().unwrap();
        let second = desktop
            .admit_as(&b, &file(data.path(), "second.sqlite", 2), "read_only")
            .unwrap();

        // The route to A's server stalls while A's Explorer reads a table's columns.
        paused.store(true, Ordering::SeqCst);
        let (done, columns) = std::sync::mpsc::channel();
        {
            let (main, a, session, schema) = (
                desktop.main.clone(),
                a.clone(),
                session.clone(),
                schema.clone(),
            );
            std::thread::spawn(move || {
                let outcome = call(
                    &main,
                    Some(&a),
                    "schema_columns",
                    json!({"sessionId": session, "schema": schema, "table": "orders"}),
                );
                let _ = done.send(outcome.is_ok());
            });
        }
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            columns.try_recv().is_err(),
            "the catalog read is waiting on the stalled route"
        );

        let bounded = BOUND;

        // B's own commands name B directly and keep working.
        assert_eq!(
            first_value(&desktop.query(&b, &second, "SELECT n FROM marker").unwrap()),
            "2"
        );
        // Every MCP, AI and background path resolves its session through the registry.
        let resolved = tauri::async_runtime::block_on(async {
            tokio::time::timeout(bounded, registry.for_session(&second)).await
        });
        if let Ok(workspace) = &resolved {
            assert_eq!(workspace.key().to_string(), b);
        }
        // `profile_connect` runs this check for B while it holds the desktop-wide profile lock.
        let elsewhere = tauri::async_runtime::block_on(async {
            tokio::time::timeout(
                bounded,
                registry.open_elsewhere(Uuid::new_v4(), Uuid::parse_str(&b).unwrap()),
            )
            .await
        });

        // Close A while its server is unreachable. Its transaction cannot be rolled back
        // from here, so the close must not be reported as confirmed.
        let started = Instant::now();
        let closed = call(&desktop.main, Some(&a), "workspace_close", json!({}));
        let took = started.elapsed();
        let still_reading = columns.try_recv().is_err();
        let server = backend_state(&pid);
        eprintln!(
            "workspace_close -> {closed:?} after {took:?}; catalog read still pending: {still_reading}; server reports backend {pid}: {server:?}"
        );
        // After the close, resolution no longer visits A.
        let after = tauri::async_runtime::block_on(async {
            tokio::time::timeout(bounded, registry.for_session(&second)).await
        });
        eprintln!(
            "resolution of B after closing A: {}",
            if after.is_ok() {
                "prompt"
            } else {
                "still blocked"
            }
        );

        // The route recovers; record whether the closed workspace's sessions then end.
        paused.store(false, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut last = backend_state(&pid);
        while last.is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(250));
            last = backend_state(&pid);
        }
        eprintln!(
            "after the route recovered, catalog read returned: {:?}; backend {pid}: {last:?}",
            columns.try_recv()
        );
        Observed {
            resolution_waited: resolved.is_err(),
            connect_check_waited: elsewhere.is_err(),
            close: closed,
            close_took: took,
            read_pending_at_close: still_reading,
            backend_at_close: server,
            pid,
        }
    }

    /// One connection whose server stops answering must not delay the session resolution
    /// that every MCP, AI and background path uses for the other connections, nor the
    /// check `profile_connect` makes for another workspace under the desktop-wide profile lock.
    #[test]
    #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
    fn a_stalled_connection_does_not_delay_another_workspace() {
        let seen = observe();
        assert!(
            !seen.resolution_waited,
            "resolving workspace B's own session waited more than {BOUND:?} on workspace A's stalled catalog read"
        );
        assert!(
            !seen.connect_check_waited,
            "the profile-uniqueness check for a connect in workspace B waited more than {BOUND:?} on workspace A"
        );
    }

    /// `workspace_close` may confirm only what it observed. With the server unreachable the
    /// open transaction cannot be rolled back from here, so the outcome is unknown and
    /// must be reported as such instead of as a completed close.
    #[test]
    #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
    fn closing_a_stalled_connection_is_not_reported_as_closed() {
        let seen = observe();
        assert!(
            !(seen.close.is_ok() && seen.backend_at_close.is_some()),
            "workspace_close confirmed after {:?} while the server still holds backend {} as {:?} \
             (a catalog read was still pending in the closed workspace: {})",
            seen.close_took,
            seen.pid,
            seen.backend_at_close,
            seen.read_pending_at_close
        );
    }

    /// Added with the fix for M1 and changed with R2 of the re-review: a catalog read on a
    /// route that stops delivering fails at the client deadline and retires only the catalog
    /// session. The SQL tab keeps its session and open transaction, the session still
    /// resolves to its workspace, and once the route recovers the Explorer's next object
    /// list reopens the catalog under the same session id without reconnecting the tab.
    #[test]
    #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
    fn a_stalled_catalog_read_ends_at_its_deadline() {
        let direct: u16 = std::env::var("PGPORT").unwrap().parse().unwrap();
        let (through, paused) = relay(direct);
        // SAFETY: these ignored tests run one at a time (`--test-threads=1`).
        unsafe {
            std::env::set_var("DATASTRATUM_FIXTURE_TARGET", "development");
            std::env::set_var("PGPORT", through.to_string());
        }
        let private = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let first = launch_pair(
            &shared,
            Some((
                ConnectionMode::LoopbackFixture,
                private.path().join("development"),
            )),
            None,
        );
        let app = mock_builder()
            .manage(Profiles::new(private.path().join("profiles")))
            .manage(Workspaces::new(shared, first))
            .invoke_handler(tauri::generate_handler![
                crate::workbench_context,
                crate::schema_columns,
                workspaces_list,
                workspace_open,
                workspace_close,
                crate::editor_commands::editor_open,
                crate::editor_commands::editor_start,
                crate::editor_commands::editor_peek,
                crate::editor_commands::editor_page,
            ])
            .build(desktop_context())
            .unwrap();
        let main = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let desktop = Desktop { private, app, main };
        let a = desktop.keys().remove(0);
        let target = desktop.context(&a).unwrap()["target"].clone();
        let session = target["sessionId"].as_str().unwrap().to_owned();
        let schema = target["schema"].as_str().unwrap().to_owned();

        // A SQL tab with an open transaction, through the same relay.
        let editor = call(
            &desktop.main,
            Some(&a),
            "editor_open",
            json!({"sessionId": session}),
        )
        .unwrap()["editorId"]
            .as_str()
            .unwrap()
            .to_owned();
        unsafe { std::env::set_var("PGPORT", direct.to_string()) };
        let ids = json!({"sessionId": session, "editorId": editor});
        let previous = std::cell::RefCell::new(None::<String>);
        let run = |source: &str, statement: u32| {
            let request = Uuid::new_v4().to_string();
            let before = previous.replace(Some(request.clone()));
            let mut start = ids.clone();
            start.as_object_mut().unwrap().extend(
                json!({"previousRunId": before, "requestId": request, "source": source,
                    "start": 0, "end": 0, "scope": "all"})
                .as_object()
                .unwrap()
                .clone(),
            );
            call(&desktop.main, Some(&a), "editor_start", start).unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            while call(&desktop.main, Some(&a), "editor_peek", ids.clone()).unwrap()["batch"]["active"]
                != false
            {
                assert!(Instant::now() < deadline, "editor did not finish");
                std::thread::sleep(Duration::from_millis(20));
            }
            let mut page = ids.clone();
            page.as_object_mut().unwrap().extend(
                json!({"runId": request, "statement": statement, "index": 0})
                    .as_object()
                    .unwrap()
                    .clone(),
            );
            first_text(
                &call(&desktop.main, Some(&a), "editor_page", page).unwrap()["page"]["rows"][0][0],
            )
        };
        let pid = run("BEGIN; SELECT pg_backend_pid();", 1);
        assert_eq!(backend_state(&pid).as_deref(), Some("idle in transaction"));

        paused.store(true, Ordering::SeqCst);
        let started = Instant::now();
        let read = call(
            &desktop.main,
            Some(&a),
            "schema_columns",
            json!({"sessionId": session, "schema": schema, "table": "orders"}),
        );
        let took = started.elapsed();
        eprintln!("stalled catalog read -> {read:?} after {took:?}");
        let refused = read.unwrap_err().to_string();
        assert!(refused.contains("within 15 seconds"), "{refused}");
        assert!(refused.contains("keep their sessions"), "{refused}");
        assert!(took >= Duration::from_secs(14), "ended early: {took:?}");
        assert!(
            took < Duration::from_secs(30),
            "no client deadline: {took:?}"
        );

        // Nothing else of the connection ended.
        let registry = desktop.app.state::<Workspaces>();
        let resolved = tauri::async_runtime::block_on(registry.for_session(&session));
        assert_eq!(
            resolved.key().to_string(),
            a,
            "the tab's session no longer resolves"
        );
        assert_eq!(desktop.context(&a).unwrap()["state"], "connected");
        paused.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(
            backend_state(&pid).as_deref(),
            Some("idle in transaction"),
            "the stall ended the SQL tab's transaction"
        );

        // The Explorer's next object list reopens the catalog under the same session id.
        let workspace = registry.get(Uuid::parse_str(&a).unwrap()).unwrap();
        let page = tauri::async_runtime::block_on(
            workspace
                .workbench
                .objects(&session, &schema, None, 50, false),
        );
        drop(workspace);
        assert!(page.is_ok(), "the catalog was not reopened: {page:?}");
        let columns = call(
            &desktop.main,
            Some(&a),
            "schema_columns",
            json!({"sessionId": session, "schema": schema, "table": "orders"}),
        );
        assert!(columns.is_ok(), "{columns:?}");
        assert_eq!(
            desktop.context(&a).unwrap()["target"]["sessionId"],
            session.as_str()
        );
        // The same tab, on the same backend, still in its transaction.
        assert_eq!(run("SELECT pg_backend_pid();", 0), pid);
        assert_eq!(backend_state(&pid).as_deref(), Some("idle in transaction"));

        // With the route up, closing rolls the transaction back and is confirmed.
        let closed = call(&desktop.main, Some(&a), "workspace_close", json!({}));
        assert!(closed.is_ok(), "{closed:?}");
        let gone = Instant::now() + Duration::from_secs(5);
        while backend_state(&pid).is_some() && Instant::now() < gone {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(backend_state(&pid), None);
    }

    /// Re-review of the fixes for M1 and M2: the same stalled route, closed and retried.
    mod reopened {
        use super::*;

        pub(super) struct Seen {
            pub(super) first: Result<Value, Value>,
            pub(super) first_took: Duration,
            pub(super) last: Result<Value, Value>,
            pub(super) last_at: Duration,
            pub(super) listed_after_last: bool,
            pub(super) backend_at_last: Option<String>,
            pub(super) other_file_open_took: Option<Duration>,
            pub(super) pid: String,
        }

        /// `read_in_flight`: a catalog read is waiting on the stalled route when the close
        /// starts. `hold_profile_lock`: a command in the stalled workspace that takes the
        /// desktop-wide profile lock is waiting too, and another workspace opens a file.
        pub(super) fn scenario(read_in_flight: bool, hold_profile_lock: bool, mode: &str) -> Seen {
            let direct: u16 = std::env::var("PGPORT").unwrap().parse().unwrap();
            let (through, paused) = relay(direct);
            let port = |value: u16| {
                // SAFETY: these ignored tests run one at a time (`--test-threads=1`).
                unsafe { std::env::set_var("PGPORT", value.to_string()) };
            };
            unsafe { std::env::set_var("DATASTRATUM_FIXTURE_TARGET", "development") };
            port(through);
            let private = tempfile::tempdir().unwrap();
            let shared = Shared::default();
            let first = launch_pair(
                &shared,
                Some((
                    ConnectionMode::LoopbackFixture,
                    private.path().join("development"),
                )),
                None,
            );
            let app = mock_builder()
                .manage(Profiles::new(private.path().join("profiles")))
                .manage(Workspaces::new(shared, first))
                .invoke_handler(tauri::generate_handler![
                    crate::workbench_context,
                    crate::schema_columns,
                    workspaces_list,
                    workspace_open,
                    workspace_close,
                    crate::editor_commands::editor_open,
                    crate::editor_commands::editor_start,
                    crate::editor_commands::editor_peek,
                    crate::editor_commands::editor_page,
                    sqlite_files::sqlite_file_admit,
                    crate::workbench::sqlite_editors::sqlite_editor_open,
                    crate::workbench::sqlite_editors::sqlite_editor_run,
                    crate::workbench::sqlite_editors::sqlite_editor_status,
                    crate::workbench::sqlite_editors::sqlite_editor_page,
                ])
                .build(desktop_context())
                .unwrap();
            let main = WebviewWindowBuilder::new(&app, "main", Default::default())
                .build()
                .unwrap();
            let desktop = Desktop { private, app, main };
            let registry = desktop.app.state::<Workspaces>();
            let a = desktop.keys().remove(0);
            let target = desktop.context(&a).unwrap()["target"].clone();
            let session = target["sessionId"].as_str().unwrap().to_owned();
            let schema = target["schema"].as_str().unwrap().to_owned();
            port(direct);
            let editor = call(
                &desktop.main,
                Some(&a),
                "editor_open",
                json!({"sessionId": session}),
            )
            .unwrap()["editorId"]
                .as_str()
                .unwrap()
                .to_owned();
            let ids = json!({"sessionId": session, "editorId": editor});
            let request = Uuid::new_v4().to_string();
            let mut start = ids.clone();
            start.as_object_mut().unwrap().extend(
                json!({"previousRunId": null, "requestId": request, "source": "BEGIN; SELECT pg_backend_pid();",
                    "start": 0, "end": 0, "scope": "all"})
                .as_object()
                .unwrap()
                .clone(),
            );
            call(&desktop.main, Some(&a), "editor_start", start).unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            while call(&desktop.main, Some(&a), "editor_peek", ids.clone()).unwrap()["batch"]["active"]
                != false
            {
                assert!(Instant::now() < deadline, "editor did not finish");
                std::thread::sleep(Duration::from_millis(20));
            }
            let mut page = ids.clone();
            page.as_object_mut().unwrap().extend(
                json!({"runId": request, "statement": 1, "index": 0})
                    .as_object()
                    .unwrap()
                    .clone(),
            );
            let pid = first_text(
                &call(&desktop.main, Some(&a), "editor_page", page).unwrap()["page"]["rows"][0][0],
            );
            assert_eq!(backend_state(&pid).as_deref(), Some("idle in transaction"));

            let b = desktop.open();
            let data = tempfile::tempdir().unwrap();
            let second = desktop
                .admit_as(&b, &file(data.path(), "second.sqlite", 2), "read_only")
                .unwrap();
            let c = desktop.open();
            // Chosen before the stall: the choice itself waits on this workspace's state.
            let choice_in_a = hold_profile_lock.then(|| {
                let registry_a = registry.get(Uuid::parse_str(&a).unwrap()).unwrap();
                tauri::async_runtime::block_on(registry_a.workbench.capture_sqlite_file(
                    file(data.path(), "in-a.sqlite", 3),
                    desktop.private.path().to_owned(),
                    SqliteFileIntent::Open,
                ))
                .unwrap()
            });

            paused.store(true, Ordering::SeqCst);
            let clock = Instant::now();
            if read_in_flight {
                let (main, a, session, schema) = (
                    desktop.main.clone(),
                    a.clone(),
                    session.clone(),
                    schema.clone(),
                );
                std::thread::spawn(move || {
                    let outcome = call(
                        &main,
                        Some(&a),
                        "schema_columns",
                        json!({"sessionId": session, "schema": schema, "table": "orders"}),
                    );
                    eprintln!(
                        "  [{:>5.1?}] stalled catalog read returned {:?}",
                        clock.elapsed(),
                        outcome.map(|_| "columns").map_err(|e| e.to_string())
                    );
                });
                std::thread::sleep(Duration::from_millis(500));
            }

            if mode == "transient" {
                std::thread::sleep(Duration::from_millis(15_500));
                paused.store(false, Ordering::SeqCst);
                std::thread::sleep(Duration::from_secs(3));
                let backend = backend_state(&pid);
                let context = desktop.context(&a);
                let peek = call(&desktop.main, Some(&a), "editor_peek", ids.clone());
                eprintln!(
                    "  [{:>5.1?}] route recovered after 16 s; backend {pid}: {backend:?}; context: {:?}; editor: {:?}",
                    clock.elapsed(),
                    context.as_ref().map(|c| c["state"].clone()),
                    peek.as_ref().map(|_| "answers").map_err(|e| e.to_string())
                );
                return Seen {
                    first: context.clone(),
                    first_took: clock.elapsed(),
                    last: peek,
                    last_at: clock.elapsed(),
                    listed_after_last: true,
                    backend_at_last: backend,
                    other_file_open_took: None,
                    pid,
                };
            }
            let mut other_file_open_took = None;
            if hold_profile_lock {
                // A command in the stalled workspace that takes the desktop-wide profile
                // lock and then this workspace's state, as Disconnect does for a saved profile.
                let choice = choice_in_a.clone().unwrap();
                let (main, key) = (desktop.main.clone(), a.clone());
                std::thread::spawn(move || {
                    let outcome = call(
                        &main,
                        Some(&key),
                        "sqlite_file_admit",
                        json!({"selectionId":choice.selection_id,"requestId":Uuid::new_v4().to_string(),"access":"read_only"}),
                    );
                    eprintln!(
                        "  [{:>5.1?}] profile-lock command in the stalled workspace returned {:?}",
                        clock.elapsed(),
                        outcome.map(|_| "opened").map_err(|e| e.to_string())
                    );
                });
                std::thread::sleep(Duration::from_millis(500));
                let started = Instant::now();
                let third =
                    desktop.admit_as(&c, &file(data.path(), "third.sqlite", 4), "read_only");
                other_file_open_took = Some(started.elapsed());
                eprintln!(
                    "  [{:>5.1?}] opening a file in another workspace took {:?}: {:?}",
                    clock.elapsed(),
                    started.elapsed(),
                    third.map(|_| "opened").map_err(|e| e.to_string())
                );
            }

            // B keeps working and resolves promptly throughout.
            assert_eq!(
                first_value(&desktop.query(&b, &second, "SELECT n FROM marker").unwrap()),
                "2"
            );
            let started = Instant::now();
            let first = call(&desktop.main, Some(&a), "workspace_close", json!({}));
            let first_took = started.elapsed();
            let listed = |desktop: &Desktop| desktop.keys().contains(&a);
            eprintln!(
                "  [{:>5.1?}] workspace_close #1 after {first_took:?} -> {first:?}; still listed: {}; backend {pid}: {:?}",
                clock.elapsed(),
                listed(&desktop),
                backend_state(&pid)
            );
            if listed(&desktop) {
                // While the close runs: the workspace refuses work, stays reserved, and
                // no longer resolves background work.
                let refused = call(
                    &desktop.main,
                    Some(&a),
                    "editor_open",
                    json!({"sessionId": session}),
                );
                eprintln!(
                    "  [{:>5.1?}] editor_open while closing -> {refused:?}",
                    clock.elapsed()
                );
                let resolved = tauri::async_runtime::block_on(registry.for_session(&session));
                eprintln!(
                    "  [{:>5.1?}] for_session(closing session) resolves to detached: {}; has_active: {}",
                    clock.elapsed(),
                    resolved.key().is_nil(),
                    tauri::async_runtime::block_on(registry.has_active(None))
                );
                let (main, key) = (desktop.main.clone(), a.clone());
                std::thread::spawn(move || {
                    let started = Instant::now();
                    let context = call(&main, Some(&key), "workbench_context", json!({}));
                    eprintln!(
                        "  [{:>5.1?}] workbench_context of the closing workspace took {:?} -> {:?}",
                        clock.elapsed(),
                        started.elapsed(),
                        context
                    );
                });
            }
            if mode == "no_retry" {
                // The person does not press close again. The close finishes on its own.
                std::thread::sleep(Duration::from_secs(22));
                let still = listed(&desktop);
                let context = desktop.context(&a);
                let refused = call(
                    &desktop.main,
                    Some(&a),
                    "sqlite_file_admit",
                    json!({"selectionId":Uuid::new_v4().to_string(),"requestId":Uuid::new_v4().to_string(),"access":"read_only"}),
                );
                eprintln!(
                    "  [{:>5.1?}] 22 s later, no second close: still listed: {still}; context: {context:?}; a command there -> {refused:?}; has_active: {}",
                    clock.elapsed(),
                    tauri::async_runtime::block_on(registry.has_active(None))
                );
                let backend = backend_state(&pid);
                paused.store(false, Ordering::SeqCst);
                return Seen {
                    first,
                    first_took,
                    last: refused,
                    last_at: clock.elapsed(),
                    listed_after_last: still,
                    backend_at_last: backend,
                    other_file_open_took: None,
                    pid,
                };
            }
            let mut last = first.clone();
            let mut last_at = clock.elapsed();
            let limit = Instant::now() + Duration::from_secs(50);
            while listed(&desktop) && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(500));
                let next = call(&desktop.main, Some(&a), "workspace_close", json!({}));
                if next != last {
                    eprintln!(
                        "  [{:>5.1?}] workspace_close retry -> {next:?}; still listed: {}; backend {pid}: {:?}",
                        clock.elapsed(),
                        listed(&desktop),
                        backend_state(&pid)
                    );
                }
                last = next;
                last_at = clock.elapsed();
            }
            let listed_after_last = listed(&desktop);
            let backend_at_last = backend_state(&pid);
            eprintln!(
                "  [{:>5.1?}] final close result {last:?}; listed: {listed_after_last}; backend {pid}: {backend_at_last:?} (route still stalled)",
                clock.elapsed()
            );
            // B is untouched by all of it.
            assert_eq!(
                first_value(&desktop.query(&b, &second, "SELECT n FROM marker").unwrap()),
                "2"
            );
            paused.store(false, Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut state = backend_state(&pid);
            while state.is_some() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(250));
                state = backend_state(&pid);
            }
            eprintln!(
                "  [{:>5.1?}] after the route recovered, backend {pid}: {state:?}",
                clock.elapsed()
            );
            Seen {
                first,
                first_took,
                last,
                last_at,
                listed_after_last,
                backend_at_last,
                other_file_open_took,
                pid,
            }
        }

        fn never_confirmed_while_the_server_holds_the_session(seen: &Seen) {
            assert!(
                seen.first.is_err() || seen.backend_at_last.is_none(),
                "the first close was confirmed after {:?}",
                seen.first_took
            );
            assert!(
                !(seen.last.is_ok() && seen.backend_at_last.is_some()),
                "workspace_close reported a confirmed close {:?} after the route stalled (first attempt: {:?}), \
                 while the server still held backend {} as {:?}; still listed: {}",
                seen.last_at,
                seen.first,
                seen.pid,
                seen.backend_at_last,
                seen.listed_after_last
            );
        }

        /// The route stalls with a transaction open and nothing else in flight; the
        /// connection is closed and the close retried until the workspace is gone.
        #[test]
        #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
        fn a_retried_close_of_an_idle_stalled_connection_is_never_confirmed() {
            never_confirmed_while_the_server_holds_the_session(&scenario(false, false, "retry"));
        }

        /// The same with a catalog read waiting on the route, as in the original M2 scenario.
        #[test]
        #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
        fn a_retried_close_during_a_stalled_read_is_never_confirmed() {
            never_confirmed_while_the_server_holds_the_session(&scenario(true, false, "retry"));
        }

        /// A catalog read delayed for 16 seconds on a route that then recovers must not end
        /// the open transaction of a SQL tab nobody closed.
        #[test]
        #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
        fn a_transient_stall_does_not_end_an_open_transaction() {
            let seen = scenario(true, false, "transient");
            assert_eq!(
                seen.backend_at_last.as_deref(),
                Some("idle in transaction"),
                "a 16-second stall of an Explorer read ended the SQL tab's session and its open transaction; the workspace reports {:?}",
                seen.first
            );
        }

        /// A close that was reported as still running, and then finishes, must not leave a
        /// workspace that refuses every command until someone closes it a second time.
        #[test]
        #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
        fn a_finished_close_leaves_the_registry_without_a_second_request() {
            let seen = scenario(true, false, "no_retry");
            assert!(seen.first.is_err());
            assert!(
                !seen.listed_after_last,
                "22 seconds after the unconfirmed close the workspace is still listed and answers a command with {:?}",
                seen.last
            );
        }

        /// A command that holds the desktop-wide profile lock while it waits for the stalled
        /// workspace must not keep another workspace from opening a file.
        #[test]
        #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
        fn the_profile_lock_is_not_held_while_waiting_on_a_stalled_connection() {
            let seen = scenario(true, true, "retry");
            let took = seen.other_file_open_took.unwrap();
            assert!(
                took < BOUND,
                "opening a local file in another workspace waited {took:?} behind the stalled connection"
            );
        }
    }

    /// Third review pass: a SQL tab with a statement in flight when the route stops delivering.
    mod third {
        use super::*;
        use std::sync::mpsc::channel;

        struct Rig {
            desktop: Desktop,
            a: String,
            session: String,
            connection: String,
            editor: String,
            paused: Arc<AtomicBool>,
            previous: std::cell::RefCell<Option<String>>,
            began: Instant,
        }

        fn rig() -> Rig {
            let direct: u16 = std::env::var("PGPORT").unwrap().parse().unwrap();
            let (through, paused) = relay(direct);
            let port = |value: u16| {
                // SAFETY: these ignored tests run one at a time (`--test-threads=1`).
                unsafe { std::env::set_var("PGPORT", value.to_string()) };
            };
            unsafe { std::env::set_var("DATASTRATUM_FIXTURE_TARGET", "development") };
            port(through);
            let private = tempfile::tempdir().unwrap();
            let shared = Shared::default();
            let first = launch_pair(
                &shared,
                Some((
                    ConnectionMode::LoopbackFixture,
                    private.path().join("development"),
                )),
                None,
            );
            let app = mock_builder()
                .manage(Profiles::new(private.path().join("profiles")))
                .manage(Workspaces::new(shared, first))
                .invoke_handler(tauri::generate_handler![
                    crate::workbench_context,
                    crate::schema_columns,
                    workspaces_list,
                    workspace_open,
                    workspace_close,
                    crate::editor_commands::editor_open,
                    crate::editor_commands::editor_start,
                    crate::editor_commands::editor_peek,
                    crate::editor_commands::editor_page,
                    crate::profile_commands::profile_disconnect,
                    sqlite_files::sqlite_file_admit,
                ])
                .build(desktop_context())
                .unwrap();
            let main = WebviewWindowBuilder::new(&app, "main", Default::default())
                .build()
                .unwrap();
            let desktop = Desktop { private, app, main };
            let a = desktop.keys().remove(0);
            let target = desktop.context(&a).unwrap()["target"].clone();
            let session = target["sessionId"].as_str().unwrap().to_owned();
            let connection = target["connectionId"].as_str().unwrap().to_owned();
            let editor = call(
                &desktop.main,
                Some(&a),
                "editor_open",
                json!({"sessionId": session}),
            )
            .unwrap()["editorId"]
                .as_str()
                .unwrap()
                .to_owned();
            // Direct observations of the fixture do not go through the relay.
            port(direct);
            Rig {
                desktop,
                a,
                session,
                connection,
                editor,
                paused,
                previous: Default::default(),
                began: Instant::now(),
            }
        }

        impl Rig {
            fn ids(&self) -> Value {
                json!({"sessionId": self.session, "editorId": self.editor})
            }
            fn at(&self) -> f32 {
                self.began.elapsed().as_secs_f32()
            }
            fn stall(&self, on: bool) {
                self.paused.store(on, Ordering::SeqCst);
            }
            /// Start a batch in A's SQL tab without waiting for it.
            fn start(&self, source: &str) -> String {
                let request = Uuid::new_v4().to_string();
                let before = self.previous.replace(Some(request.clone()));
                let mut start = self.ids();
                start.as_object_mut().unwrap().extend(
                    json!({"previousRunId": before, "requestId": request, "source": source,
                        "start": 0, "end": 0, "scope": "all"})
                    .as_object()
                    .unwrap()
                    .clone(),
                );
                call(&self.desktop.main, Some(&self.a), "editor_start", start).unwrap();
                request
            }
            fn run(&self, source: &str, statement: u32) -> String {
                let request = self.start(source);
                let deadline = Instant::now() + Duration::from_secs(20);
                while call(&self.desktop.main, Some(&self.a), "editor_peek", self.ids()).unwrap()["batch"]
                    ["active"]
                    != false
                {
                    assert!(Instant::now() < deadline, "editor did not finish");
                    std::thread::sleep(Duration::from_millis(20));
                }
                let mut page = self.ids();
                page.as_object_mut().unwrap().extend(
                    json!({"runId": request, "statement": statement, "index": 0})
                        .as_object()
                        .unwrap()
                        .clone(),
                );
                first_text(
                    &call(&self.desktop.main, Some(&self.a), "editor_page", page).unwrap()["page"]
                        ["rows"][0][0],
                )
            }
            fn listed(&self) -> bool {
                self.desktop.keys().contains(&self.a)
            }
            fn close(&self) -> (Duration, Result<Value, Value>) {
                let started = Instant::now();
                let result = call(
                    &self.desktop.main,
                    Some(&self.a),
                    "workspace_close",
                    json!({}),
                );
                (started.elapsed(), result)
            }
            /// A file choice captured for `key`, ready to be admitted from another thread.
            fn choice(&self, key: &str, name: &str) -> (tempfile::TempDir, Value) {
                let data = tempfile::tempdir().unwrap();
                let path = file(data.path(), name, 7);
                let registry = self.desktop.app.state::<Workspaces>();
                let workspace = registry.get(Uuid::parse_str(key).unwrap()).unwrap();
                let choice =
                    tauri::async_runtime::block_on(workspace.workbench.capture_sqlite_file(
                        path,
                        self.desktop.private.path().to_owned(),
                        SqliteFileIntent::Open,
                    ))
                    .unwrap();
                (
                    data,
                    json!({"selectionId": choice.selection_id, "requestId": Uuid::new_v4().to_string(), "access": "read_only"}),
                )
            }
        }

        fn short(value: &impl std::fmt::Debug) -> String {
            let text = format!("{value:?}");
            text.chars().take(230).collect()
        }

        /// Disconnect in one connection whose SQL tab has a statement in flight on a
        /// route that stopped delivering must not hold the desktop-wide profile lock
        /// while it waits for that statement: another connection's file open, connect,
        /// disconnect or profile edit would wait with it.
        #[test]
        #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
        fn a_disconnect_waiting_on_a_stalled_statement_does_not_hold_the_profile_lock() {
            let rig = rig();
            let pid = rig.run("SELECT pg_backend_pid();", 0);
            let b = rig.desktop.open();
            let (_data, admit) = rig.choice(&b, "other.sqlite");
            rig.start("SELECT pg_sleep(40);");
            let active = Instant::now() + Duration::from_secs(10);
            while backend_state(&pid).as_deref() != Some("active") {
                assert!(Instant::now() < active, "the statement did not start");
                std::thread::sleep(Duration::from_millis(50));
            }
            rig.stall(true);
            let stalled = Instant::now();

            let (sent, disconnect) = channel();
            {
                let (main, a) = (rig.desktop.main.clone(), rig.a.clone());
                let args = json!({"profileId": rig.connection, "sessionId": rig.session});
                std::thread::spawn(move || {
                    let started = Instant::now();
                    let result = call(&main, Some(&a), "profile_disconnect", args);
                    let _ = sent.send((started.elapsed(), result));
                });
            }
            std::thread::sleep(Duration::from_secs(1));
            let (sent, opened) = channel();
            {
                let main = rig.desktop.main.clone();
                std::thread::spawn(move || {
                    let started = Instant::now();
                    let result = call(&main, Some(&b), "sqlite_file_admit", admit);
                    let _ = sent.send((started.elapsed(), result.map(|_| "opened")));
                });
            }
            let prompt = opened.recv_timeout(Duration::from_secs(12));
            eprintln!(
                "  [{:>5.1}] file open in another workspace while A's Disconnect waits: {}",
                rig.at(),
                short(&prompt)
            );
            let early = disconnect.try_recv().ok();
            let server = backend_state(&pid);
            eprintln!(
                "  [{:>5.1}] A's Disconnect while stalled: {}; backend {pid}: {server:?}",
                rig.at(),
                short(&early)
            );
            rig.stall(false);
            let recovered = stalled.elapsed();
            let late = prompt
                .clone()
                .ok()
                .or_else(|| opened.recv_timeout(Duration::from_secs(60)).ok());
            eprintln!(
                "  [{:>5.1}] route recovered after {recovered:.1?}; file open: {}; Disconnect: {}",
                rig.at(),
                short(&late),
                short(
                    &early
                        .clone()
                        .or_else(|| disconnect.recv_timeout(Duration::from_secs(60)).ok())
                )
            );
            // However the wait is bounded, a Disconnect that could not end the statement
            // must not report that the session ended.
            assert!(
                !(server.is_some() && early.is_some_and(|(_, result)| result.is_ok())),
                "Disconnect was confirmed while the server still ran the statement"
            );
            let waited = prompt.map(|(took, _)| took);
            assert!(
                waited.is_ok_and(|took| took < BOUND),
                "opening a file in another workspace waited {waited:?} on workspace A's Disconnect, which holds the desktop-wide profile lock while it waits for a statement on a stalled route"
            );
        }

        /// Close with a statement in flight inside a transaction, on a route that stopped
        /// delivering: neither the statement nor the transaction can be ended from here,
        /// so the close is never reported as confirmed while the server still runs it,
        /// however the wait for the SQL tab is bounded.
        #[test]
        #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
        fn a_close_with_a_statement_in_flight_is_never_confirmed_while_the_server_runs_it() {
            let rig = rig();
            let pid = rig.run("BEGIN; SELECT pg_backend_pid();", 1);
            rig.start("SELECT pg_sleep(60);");
            let active = Instant::now() + Duration::from_secs(10);
            while backend_state(&pid).as_deref() != Some("active") {
                assert!(Instant::now() < active, "the statement did not start");
                std::thread::sleep(Duration::from_millis(50));
            }
            rig.stall(true);
            for attempt in 1..=4 {
                let (took, result) = rig.close();
                let server = backend_state(&pid);
                eprintln!(
                    "  [{:>5.1}] workspace_close #{attempt} after {took:.1?} -> {}; listed: {}; backend {pid}: {server:?}",
                    rig.at(),
                    short(&result),
                    rig.listed()
                );
                assert!(
                    result.is_err() || server.is_none(),
                    "the close was confirmed while the server still ran the statement in its transaction"
                );
                assert!(took < BOUND, "workspace_close waited {took:?}");
                std::thread::sleep(Duration::from_secs(1));
            }
            rig.stall(false);
            let end = Instant::now() + Duration::from_secs(20);
            while backend_state(&pid).is_some() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(250));
            }
            eprintln!(
                "  [{:>5.1}] route recovered: listed {}; backend {pid}: {:?}",
                rig.at(),
                rig.listed(),
                backend_state(&pid)
            );
            assert_eq!(backend_state(&pid), None, "the session outlived the close");
        }
    }
}
