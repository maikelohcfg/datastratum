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

    /// Added with the fix for M1: a catalog read on a route that stops delivering ends at
    /// the client deadline, the connection is closed and reported as such, and the
    /// workspace stops holding the session, so closing it afterwards is not delayed.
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
            ])
            .build(desktop_context())
            .unwrap();
        let main = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let desktop = Desktop { private, app, main };
        let a = desktop.keys().remove(0);
        let target = desktop.context(&a).unwrap()["target"].clone();
        unsafe { std::env::set_var("PGPORT", direct.to_string()) };
        let session = target["sessionId"].as_str().unwrap().to_owned();
        let schema = target["schema"].as_str().unwrap().to_owned();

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
        let refused = read.unwrap_err();
        assert!(
            refused.to_string().contains("stopped answering"),
            "{refused}"
        );
        assert!(took >= Duration::from_secs(14), "ended early: {took:?}");
        assert!(
            took < Duration::from_secs(30),
            "no client deadline: {took:?}"
        );

        let registry = desktop.app.state::<Workspaces>();
        let resolved = tauri::async_runtime::block_on(registry.for_session(&session));
        assert!(resolved.key().is_nil(), "the closed session still resolves");
        let closed = call(&desktop.main, Some(&a), "workspace_close", json!({}));
        paused.store(false, Ordering::SeqCst);
        assert!(closed.is_ok(), "{closed:?}");
    }
}
