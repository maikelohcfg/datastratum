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
            for (conn, client) in listener.incoming().flatten().enumerate() {
                let Ok(server) = TcpStream::connect(("127.0.0.1", upstream)) else {
                    continue;
                };
                for (side, (mut from, mut to)) in [
                    (client.try_clone().unwrap(), server.try_clone().unwrap()),
                    (server, client),
                ]
                .into_iter()
                .enumerate()
                {
                    let paused = flag.clone();
                    std::thread::spawn(move || {
                        let mut tap = Tap {
                            front: side == 0,
                            conn,
                            first: side == 0,
                            header: Vec::new(),
                            skip: 0,
                            keep: None,
                        };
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
                                    tap.feed(&buffer[..n]);
                                    // A cancel request can be held back on its own.
                                    while n >= 8
                                        && buffer[..8] == [0, 0, 0, 16, 4, 210, 22, 46]
                                        && HOLD_CANCEL.load(Ordering::SeqCst)
                                    {
                                        std::thread::sleep(Duration::from_millis(10));
                                    }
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

    /// While set, the relay holds back cancel requests and delivers everything else.
    static HOLD_CANCEL: AtomicBool = AtomicBool::new(false);
    static TAP_ON: AtomicBool = AtomicBool::new(false);
    static TAP: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    /// Names the protocol messages that cross the relay while [`TAP_ON`] is set: every
    /// message from the client, and the server's control messages.
    struct Tap {
        front: bool,
        conn: usize,
        first: bool,
        header: Vec<u8>,
        skip: usize,
        keep: Option<(u8, Vec<u8>)>,
    }
    impl Tap {
        fn feed(&mut self, mut input: &[u8]) {
            while !input.is_empty() {
                if self.skip > 0 {
                    let used = self.skip.min(input.len());
                    if let Some((_, body)) = &mut self.keep {
                        let room = 40usize.saturating_sub(body.len());
                        body.extend_from_slice(&input[..used.min(room)]);
                    }
                    self.skip -= used;
                    input = &input[used..];
                    if self.skip == 0 {
                        self.emit();
                    }
                    continue;
                }
                let want = if self.first { 4 } else { 5 };
                let used = (want - self.header.len()).min(input.len());
                self.header.extend_from_slice(&input[..used]);
                input = &input[used..];
                if self.header.len() == want {
                    let (tag, len) = if self.first {
                        (
                            b'^',
                            u32::from_be_bytes(self.header[..4].try_into().unwrap()),
                        )
                    } else {
                        (
                            self.header[0],
                            u32::from_be_bytes(self.header[1..5].try_into().unwrap()),
                        )
                    };
                    self.first = false;
                    self.header.clear();
                    self.skip = (len as usize).saturating_sub(4);
                    if !self.front && len > 1_000_000 && TAP_ON.load(Ordering::SeqCst) {
                        TAP.lock().unwrap().push(format!(
                            "<{} {} of {len} bytes begins",
                            self.conn, tag as char
                        ));
                    }
                    self.keep = Some((tag, Vec::new()));
                    if self.skip == 0 {
                        self.emit();
                    }
                }
            }
        }
        fn emit(&mut self) {
            let Some((tag, body)) = self.keep.take() else {
                return;
            };
            if !TAP_ON.load(Ordering::SeqCst) {
                return;
            }
            if !self.front
                && !matches!(
                    tag,
                    b'Z' | b'C' | b'E' | b'A' | b'N' | b'S' | b'H' | b'c' | b's' | b'1' | b'3'
                )
            {
                return;
            }
            let text: String = body
                .iter()
                .map(|b| {
                    if b.is_ascii_graphic() || *b == b' ' {
                        *b as char
                    } else {
                        '.'
                    }
                })
                .collect();
            TAP.lock().unwrap().push(format!(
                "{}{} {} [{text}]",
                if self.front { ">" } else { "<" },
                self.conn,
                tag as char
            ));
        }
    }
    fn tap(on: bool) -> Vec<String> {
        TAP_ON.store(on, Ordering::SeqCst);
        std::mem::take(&mut *TAP.lock().unwrap())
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
                    crate::editor_commands::editor_cancel,
                    crate::editor_commands::editor_close,
                    crate::table_commands::table_open,
                    crate::table_commands::table_page,
                    crate::table_commands::table_close,
                    crate::table_commands::table_cancel,
                    crate::table_commands::builder_metadata,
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

        /// Fourth pass (`7833d36..b1c761d`): what a close says once a statement was
        /// abandoned at the bound, and once a session was retired on a route that works.
        mod fourth {
            use super::*;

            const ROW: &str = "(SELECT min(id) FROM public.orders)";
            const STILL: &str = "The connection did not confirm that it closed within";

            fn connect() -> datastratum_postgres::Session {
                tauri::async_runtime::block_on(async {
                    LauncherConnection::from_environment(ConnectionMode::LoopbackFixture)
                        .unwrap()
                        .connect()
                        .await
                        .unwrap()
                })
            }

            fn exec(session: &mut datastratum_postgres::Session, sql: &str) -> Option<String> {
                tauri::async_runtime::block_on(async {
                    let mut text = None;
                    session
                        .operation()
                        .unwrap()
                        .run(sql, &[], PageLimits::default(), |event| {
                            if let Event::Page(page) = event
                                && let Some([datastratum_core::Value::Text(value)]) =
                                    page.rows.first().map(Vec::as_slice)
                            {
                                text = Some(value.clone());
                            }
                            ready(Ok(()))
                        })
                        .await
                        .unwrap();
                    text
                })
            }

            /// One text value read on a session of its own, not through the relay.
            fn scalar(sql: &str) -> Option<String> {
                let mut session = connect();
                let text = exec(&mut session, sql);
                let _ = tauri::async_runtime::block_on(session.close());
                text
            }

            fn gone(pid: &str) -> bool {
                let end = Instant::now() + Duration::from_secs(5);
                while backend_state(pid).is_some() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(100));
                }
                backend_state(pid).is_none()
            }

            /// The journal's SQL operations of workspace A, newest first.
            fn journal(rig: &Rig) -> Vec<String> {
                let path = rig
                    .desktop
                    .private
                    .path()
                    .join("development")
                    .join("activity.sqlite");
                let db = Connection::open(path).unwrap();
                let mut read = db
                    .prepare("SELECT state FROM operation WHERE action = 'sql' ORDER BY rowid DESC")
                    .unwrap();
                read.query_map([], |row| row.get(0))
                    .unwrap()
                    .flatten()
                    .collect()
            }

            impl Rig {
                fn settle(&self) {
                    let deadline = Instant::now() + Duration::from_secs(40);
                    while call(&self.desktop.main, Some(&self.a), "editor_peek", self.ids())
                        .unwrap()["batch"]["active"]
                        != false
                    {
                        assert!(Instant::now() < deadline, "editor did not finish");
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                fn wait_active(&self, pid: &str) {
                    let active = Instant::now() + Duration::from_secs(10);
                    while backend_state(pid).as_deref() != Some("active") {
                        assert!(Instant::now() < active, "the statement did not start");
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                /// Ask to close until the workspace has left; the outcome of the close.
                fn closed(&self) -> Result<Value, Value> {
                    let end = Instant::now() + Duration::from_secs(40);
                    loop {
                        let (took, result) = self.close();
                        eprintln!(
                            "  [{:>5.1}] workspace_close after {took:.1?} -> {}",
                            self.at(),
                            short(&result)
                        );
                        if result.is_ok() || !self.listed() || Instant::now() > end {
                            let waiting = result
                                .as_ref()
                                .is_err_and(|e| e.as_str().is_some_and(|s| s.starts_with(STILL)));
                            return if waiting { self.close().1 } else { result };
                        }
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
            }

            /// A write the server was already running when the route stopped delivering
            /// commits there; its answer cannot come back, and the close abandons it at
            /// the bound. The statement is recorded with an unknown outcome, which is
            /// right. The close must not then say that nothing was committed: it tells
            /// the person that a transaction such a session held "is never committed".
            #[test]
            #[ignore = "requires the DataStratum development PostgreSQL fixture writer"]
            fn a_close_that_abandons_a_write_in_flight_does_not_say_it_was_never_committed() {
                let rig = super::rig();
                let version = || {
                    scalar(&format!(
                        "SELECT xmin::text FROM public.orders WHERE id = {ROW}"
                    ))
                };
                let before = version();
                let pid = rig.run("SELECT pg_backend_pid();", 0);
                rig.start(&format!(
                    "UPDATE public.orders SET total = total WHERE id = {ROW} AND pg_sleep(3) IS NOT NULL;"
                ));
                rig.wait_active(&pid);
                rig.stall(true);
                std::thread::sleep(Duration::from_secs(4));
                let after = version();
                let closed = rig.closed();
                let recorded = journal(&rig);
                rig.stall(false);
                eprintln!(
                    "  [{:>5.1}] row version {after:?} (was {before:?}); journal, newest first: {recorded:?}",
                    rig.at()
                );
                assert_ne!(after, before, "the write did not commit during the stall");
                assert_eq!(
                    recorded.first().map(String::as_str),
                    Some("outcome_unknown"),
                    "the abandoned statement's record"
                );
                let said = closed.expect_err("the close was confirmed").to_string();
                assert!(
                    !said.contains("never committed"),
                    "the close said \"never committed\" about a session whose write in flight had committed: {said}"
                );
            }

            /// Close with a statement running inside a transaction, on a route that
            /// works and with no Stop pressed: the server answers the cancel and ends the
            /// session at once. Before this round the close was confirmed; it must not
            /// now tell the person that a transaction stays open on the server.
            #[test]
            #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
            fn closing_while_a_statement_runs_in_a_transaction_on_a_healthy_route_is_confirmed() {
                let rig = super::rig();
                let pid = rig.run("BEGIN; SELECT pg_backend_pid();", 1);
                rig.start("SELECT pg_sleep(30);");
                rig.wait_active(&pid);
                let closed = rig.closed();
                assert!(gone(&pid), "the session outlived the close");
                assert!(
                    closed.is_ok(),
                    "a close on a healthy route, after which the server holds nothing, was reported as unconfirmed: {closed:?}"
                );
            }

            /// Stop a statement inside a transaction on a healthy route, then close the
            /// tab, Disconnect, or close the connection. The server has ended the session
            /// by then; none of the three may report an unconfirmed end.
            #[test]
            #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
            fn stop_then_close_in_a_transaction_on_a_healthy_route_is_confirmed() {
                let mut unconfirmed = Vec::new();
                for how in ["workspace_close", "editor_close", "profile_disconnect"] {
                    let rig = super::rig();
                    let pid = rig.run("BEGIN; SELECT pg_backend_pid();", 1);
                    let run = rig.start("SELECT pg_sleep(30);");
                    rig.wait_active(&pid);
                    let mut cancel = rig.ids();
                    cancel
                        .as_object_mut()
                        .unwrap()
                        .insert("runId".into(), json!(run));
                    call(&rig.desktop.main, Some(&rig.a), "editor_cancel", cancel).unwrap();
                    rig.settle();
                    assert!(gone(&pid), "the server kept the session after Stop");
                    let result = match how {
                        "editor_close" => call(&rig.desktop.main, Some(&rig.a), how, rig.ids()),
                        "profile_disconnect" => call(
                            &rig.desktop.main,
                            Some(&rig.a),
                            how,
                            json!({"profileId": rig.connection, "sessionId": rig.session}),
                        ),
                        _ => rig.closed(),
                    };
                    eprintln!(
                        "  [{:>5.1}] {how} after Stop -> {}",
                        rig.at(),
                        short(&result)
                    );
                    if let Err(error) = result {
                        unconfirmed.push(format!("{how}: {error}"));
                    }
                }
                assert!(
                    unconfirmed.is_empty(),
                    "Stop then close on a healthy route, with the session already gone from the server, was reported as unconfirmed: {unconfirmed:#?}"
                );
            }

            /// Close while a Data tab's page read is in flight on a healthy route (here
            /// it waits behind another session's table lock). The read is dropped and the
            /// server ends the session; neither close may report an unconfirmed end.
            #[test]
            #[ignore = "requires the DataStratum development PostgreSQL fixture writer"]
            fn closing_while_a_data_tab_loads_on_a_healthy_route_is_confirmed() {
                let mut unconfirmed = Vec::new();
                for how in ["workspace_close", "table_close"] {
                    let rig = super::rig();
                    let tab = call(
                        &rig.desktop.main,
                        Some(&rig.a),
                        "table_open",
                        json!({"sessionId": rig.session, "schema": "public", "name": "orders",
                            "requestId": Uuid::new_v4().to_string()}),
                    )
                    .unwrap()["tabId"]
                        .clone();
                    let page = || {
                        json!({"sessionId": rig.session, "tabId": tab,
                            "requestId": Uuid::new_v4().to_string(),
                            "query": {"filters": [], "order": [], "limit": 5}, "after": null})
                    };
                    call(&rig.desktop.main, Some(&rig.a), "table_page", page()).unwrap();
                    let mut holder = connect();
                    exec(&mut holder, "BEGIN");
                    exec(
                        &mut holder,
                        "LOCK TABLE public.orders IN ACCESS EXCLUSIVE MODE",
                    );
                    let (sent, read) = channel();
                    {
                        let (main, a, args) = (rig.desktop.main.clone(), rig.a.clone(), page());
                        std::thread::spawn(move || {
                            let _ = sent.send(call(&main, Some(&a), "table_page", args));
                        });
                    }
                    std::thread::sleep(Duration::from_millis(800));
                    assert!(read.try_recv().is_err(), "the page read did not wait");
                    let result = match how {
                        "table_close" => call(
                            &rig.desktop.main,
                            Some(&rig.a),
                            how,
                            json!({"sessionId": rig.session, "tabId": tab}),
                        ),
                        _ => rig.closed(),
                    };
                    eprintln!("  [{:>5.1}] {how} -> {}", rig.at(), short(&result));
                    let stopped = read.recv_timeout(Duration::from_secs(5));
                    assert!(
                        stopped.is_ok_and(|read| read.is_err()),
                        "the page read went on"
                    );
                    exec(&mut holder, "ROLLBACK");
                    let _ = tauri::async_runtime::block_on(holder.close());
                    let said = match &result {
                        Ok(value) => value.to_string(),
                        Err(error) => error.to_string(),
                    };
                    if result.is_err() || said.contains("did not acknowledge") {
                        unconfirmed.push(format!("{how}: {said}"));
                    }
                }
                assert!(
                    unconfirmed.is_empty(),
                    "closing while a Data tab loads on a healthy route was reported as unconfirmed: {unconfirmed:#?}"
                );
            }

            /// A read whose result DataStratum refuses here (one value over the frame
            /// limit) retires the session locally, in autocommit, on a healthy route. The
            /// server ends the session at once; the close that follows must not report
            /// that a transaction stays open on the server.
            #[test]
            #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
            fn closing_after_a_result_refused_here_on_a_healthy_route_is_confirmed() {
                let rig = super::rig();
                let pid = rig.run("SELECT pg_backend_pid();", 0);
                rig.start("SELECT repeat('x', 9000000);");
                rig.settle();
                assert!(gone(&pid), "the server kept the session");
                let closed = rig.closed();
                assert!(
                    closed.is_ok(),
                    "a close after a refused result on a healthy route was reported as unconfirmed: {closed:?}"
                );
            }

            /// R12: a file open that was accepted before the close, and reaches the
            /// workbench after the close has disconnected it, must not connect a
            /// workspace that is leaving. It ends stale and leaves the file free.
            #[test]
            #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
            fn a_file_open_accepted_before_the_close_does_not_reconnect_the_closed_workspace() {
                let rig = super::rig();
                let pid = rig.run("BEGIN; SELECT pg_backend_pid();", 1);
                let (data, admit) = rig.choice(&rig.a, "late.sqlite");
                rig.stall(true);
                {
                    // A catalog read on the stalled route keeps the workbench busy.
                    let (main, a) = (rig.desktop.main.clone(), rig.a.clone());
                    let args =
                        json!({"sessionId": rig.session, "schema": "public", "table": "orders"});
                    std::thread::spawn(move || {
                        let _ = call(&main, Some(&a), "schema_columns", args);
                    });
                }
                std::thread::sleep(Duration::from_millis(300));
                let (sent, opened) = channel();
                {
                    let (main, a) = (rig.desktop.main.clone(), rig.a.clone());
                    std::thread::spawn(move || {
                        let _ = sent.send(call(&main, Some(&a), "sqlite_file_admit", admit));
                    });
                }
                std::thread::sleep(Duration::from_millis(300));
                let closed = rig.closed();
                let late = opened.recv_timeout(Duration::from_secs(40));
                eprintln!(
                    "  [{:>5.1}] file open accepted before the close -> {}; workspaces: {}",
                    rig.at(),
                    short(&late),
                    rig.desktop.keys().len()
                );
                rig.stall(false);
                assert!(
                    closed.is_err(),
                    "the close of a stalled session was confirmed"
                );
                assert!(!rig.listed(), "the closed workspace is still listed");
                assert_eq!(
                    late.unwrap()
                        .expect_err("the file opened in a closed workspace")["kind"],
                    "stale"
                );
                assert!(gone(&pid), "the session outlived the recovered route");
                assert!(
                    writable(&data.path().join("late.sqlite")),
                    "the file is still held"
                );
            }

            /// Fifth pass (`b1c761d..32ad2ae`): the drain after a refused frame, the
            /// `ROLLBACK` after an answered cancel, and the closes that still end
            /// unconfirmed on a route that works.
            mod fifth {
                use super::*;

                const BIG: &str = "repeat('x', 9000000)";
                const STREAM: &str =
                    "SELECT g, repeat('y', 100) FROM generate_series(1, 30000000) g;";

                fn version() -> Option<String> {
                    scalar(&format!(
                        "SELECT xmin::text FROM public.orders WHERE id = {ROW}"
                    ))
                }

                /// This process's resident memory in MiB.
                fn resident() -> u64 {
                    let out = std::process::Command::new("ps")
                        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
                        .output()
                        .unwrap();
                    String::from_utf8_lossy(&out.stdout)
                        .trim()
                        .parse::<u64>()
                        .unwrap()
                        / 1024
                }

                /// Lets held cancel requests through again, also when a test fails.
                struct Held;
                impl Drop for Held {
                    fn drop(&mut self) {
                        HOLD_CANCEL.store(false, Ordering::SeqCst);
                    }
                }
                fn hold_cancels() -> Held {
                    HOLD_CANCEL.store(true, Ordering::SeqCst);
                    Held
                }

                impl Rig {
                    fn view(&self) -> Value {
                        call(&self.desktop.main, Some(&self.a), "editor_peek", self.ids()).unwrap()
                    }
                    fn state(&self) -> String {
                        first_text(&self.view()["batch"]["statements"][0]["state"])
                    }
                    fn stop(&self, run: &str) {
                        let mut cancel = self.ids();
                        cancel
                            .as_object_mut()
                            .unwrap()
                            .insert("runId".into(), json!(run));
                        call(&self.desktop.main, Some(&self.a), "editor_cancel", cancel).unwrap();
                    }
                    /// Whether the tab still accepts a statement.
                    fn usable(&self) -> bool {
                        let mut start = self.ids();
                        start.as_object_mut().unwrap().extend(
                            json!({"previousRunId": self.previous.borrow().clone(),
                                "requestId": Uuid::new_v4().to_string(), "source": "SELECT 1;",
                                "start": 0, "end": 0, "scope": "all"})
                            .as_object()
                            .unwrap()
                            .clone(),
                        );
                        call(&self.desktop.main, Some(&self.a), "editor_start", start).is_ok()
                    }
                    /// Run a statement whose reply holds a frame over the limit, wait for the
                    /// server to end the session, and return what crossed the wire on that
                    /// session from the refused frame on: `>` from here, `<` from the server.
                    fn refused(&self, pid: &str, sql: &str) -> Vec<String> {
                        tap(true);
                        self.start(sql);
                        self.settle();
                        assert_eq!(self.state(), "outcome_unknown");
                        assert!(gone(pid), "the server kept the session");
                        let seen = tap(false);
                        let at = seen
                            .iter()
                            .position(|line| line.ends_with("bytes begins"))
                            .expect("no oversized frame crossed the relay");
                        let session = seen[at].split(' ').next().unwrap()[1..].to_owned();
                        let seen: Vec<String> = seen[at + 1..]
                            .iter()
                            .filter_map(|line| {
                                let (who, message) = line.split_once(' ')?;
                                (who[1..] == session).then(|| format!("{}{message}", &who[..1]))
                            })
                            .collect();
                        eprintln!("  [{:>5.1}] after the refused frame: {seen:?}", self.at());
                        seen
                    }
                }

                fn sent(seen: &[String]) -> Vec<&str> {
                    seen.iter()
                        .filter_map(|line| line.strip_prefix('>'))
                        .collect()
                }

                /// R15, not finished. Stop on a result that is already delivering rows ends
                /// the statement here, without the server's answer, as "outcome unknown".
                /// The server ends the session at once. The close that follows must not
                /// report an unconfirmed end. Stop before the first row is answered by the
                /// server and does close confirmed.
                #[test]
                #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
                fn stopping_a_result_that_is_streaming_then_closing_on_a_healthy_route_is_confirmed()
                 {
                    let mut unconfirmed = Vec::new();
                    for begin in [false, true] {
                        let rig = super::super::rig();
                        let pid = if begin {
                            rig.run("BEGIN; SELECT pg_backend_pid();", 1)
                        } else {
                            rig.run("SELECT pg_backend_pid();", 0)
                        };
                        let run = rig.start(STREAM);
                        let first = Instant::now() + Duration::from_secs(30);
                        while rig.view()["batch"]["statements"][0]["rows"] == "0" {
                            assert!(Instant::now() < first, "no row arrived");
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        rig.stop(&run);
                        rig.settle();
                        let state = rig.state();
                        assert!(gone(&pid), "the server kept the session after Stop");
                        let closed = rig.closed();
                        eprintln!(
                            "  [{:>5.1}] transaction {begin}: Stop ended the statement as {state}; close -> {}",
                            rig.at(),
                            short(&closed)
                        );
                        if let Err(error) = closed {
                            unconfirmed
                                .push(format!("transaction {begin}, statement {state}: {error}"));
                        }
                    }
                    assert!(
                        unconfirmed.is_empty(),
                        "Stop on a streaming result, then close, on a healthy route was reported as unconfirmed: {unconfirmed:#?}"
                    );
                }

                /// R15, not finished. A row over the SQL tab's 1 MiB page budget is refused
                /// here long before the 8 MiB frame limit. The session is dropped without
                /// reading the rest of the reply, the server ends it at once, and the close
                /// that follows must not report an unconfirmed end.
                #[test]
                #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
                fn closing_after_a_row_over_the_page_budget_on_a_healthy_route_is_confirmed() {
                    let rig = super::super::rig();
                    let pid = rig.run("SELECT pg_backend_pid();", 0);
                    rig.start("SELECT repeat('x', 2000000);");
                    rig.settle();
                    assert_eq!(rig.state(), "outcome_unknown");
                    assert!(gone(&pid), "the server kept the session");
                    let closed = rig.closed();
                    assert!(
                        closed.is_ok(),
                        "a close after a row over the page budget on a healthy route was reported as unconfirmed: {closed:?}"
                    );
                }

                /// R15, not finished. A close that lands while the query builder loads its
                /// metadata drops that read; the server ends the session at once and the
                /// close must not report an unconfirmed end. The read takes tens of
                /// milliseconds on loopback, so several delays are tried.
                #[test]
                #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
                fn closing_while_the_query_builder_loads_metadata_on_a_healthy_route_is_confirmed()
                {
                    let mut unconfirmed = Vec::new();
                    for delay in [1, 2, 3, 5, 8, 13] {
                        let rig = super::super::rig();
                        let tab = call(
                            &rig.desktop.main,
                            Some(&rig.a),
                            "table_open",
                            json!({"sessionId": rig.session, "schema": "public", "name": "orders",
                                "requestId": Uuid::new_v4().to_string()}),
                        )
                        .unwrap()["tabId"]
                            .clone();
                        let (sent, read) = channel();
                        {
                            let (main, a) = (rig.desktop.main.clone(), rig.a.clone());
                            let args =
                                json!({"sessionId": rig.session, "tabId": tab, "refresh": true});
                            std::thread::spawn(move || {
                                let _ = sent.send(call(&main, Some(&a), "builder_metadata", args));
                            });
                        }
                        std::thread::sleep(Duration::from_millis(delay));
                        let closed = rig.closed();
                        let _ = read.recv_timeout(Duration::from_secs(5));
                        if let Err(error) = closed {
                            unconfirmed.push(format!("{delay} ms after the read began: {error}"));
                        }
                    }
                    assert!(
                        unconfirmed.is_empty(),
                        "a close while the query builder loads metadata on a healthy route was reported as unconfirmed: {unconfirmed:#?}"
                    );
                }

                /// A frame refused inside a transaction: the transport reads the reply to
                /// ReadyForQuery, sends `ROLLBACK` and Terminate and nothing else, and the
                /// close is confirmed. Nothing is committed, whether the transaction was
                /// healthy or had failed. The refused statement stays "outcome unknown".
                #[test]
                #[ignore = "requires the DataStratum development PostgreSQL fixture writer"]
                fn a_frame_refused_inside_a_transaction_ends_with_rollback_and_nothing_else() {
                    for failed in [false, true] {
                        let rig = super::super::rig();
                        let before = version();
                        let pid = rig.run(
                            &format!("BEGIN; UPDATE public.orders SET total = total WHERE id = {ROW}; SELECT pg_backend_pid();"),
                            2,
                        );
                        let seen = rig.refused(
                            &pid,
                            &if failed {
                                format!("SELECT CASE WHEN g = 1 THEN {BIG} ELSE (1 / (g - 2))::text END FROM generate_series(1, 2) g;")
                            } else {
                                format!("UPDATE public.orders SET total = total WHERE id = {ROW} RETURNING {BIG};")
                            },
                        );
                        assert_eq!(sent(&seen), ["Q [ROLLBACK.]", "X []"]);
                        let status = if failed { "<Z [E]" } else { "<Z [T]" };
                        assert!(seen.iter().any(|line| line == status), "{seen:?}");
                        assert_eq!(seen.last().map(String::as_str), Some(">X []"));
                        assert_eq!(
                            journal(&rig).first().map(String::as_str),
                            Some("outcome_unknown")
                        );
                        assert!(!rig.usable(), "the tab went on after the refusal");
                        let closed = rig.closed();
                        assert!(closed.is_ok(), "the close was not confirmed: {closed:?}");
                        assert_eq!(version(), before, "the transaction was committed");
                    }
                }

                /// A write in autocommit whose reply is refused: the transport reads the
                /// reply to the end, so the write commits on the server, and only Terminate
                /// is sent. The statement is recorded as "outcome unknown", never as failed
                /// or rolled back, and the close is confirmed. Before this round the
                /// connection was dropped mid-reply.
                #[test]
                #[ignore = "requires the DataStratum development PostgreSQL fixture writer"]
                fn a_refused_write_in_autocommit_commits_and_is_recorded_as_outcome_unknown() {
                    let rig = super::super::rig();
                    let before = version();
                    let pid = rig.run("SELECT pg_backend_pid();", 0);
                    let seen = rig.refused(
                        &pid,
                        &format!("UPDATE public.orders SET total = total WHERE id = {ROW} RETURNING {BIG};"),
                    );
                    assert_eq!(sent(&seen), ["X []"]);
                    assert!(seen.iter().any(|line| line == "<C [UPDATE 1.]"), "{seen:?}");
                    assert_ne!(version(), before, "the write did not commit");
                    assert_eq!(
                        journal(&rig).first().map(String::as_str),
                        Some("outcome_unknown")
                    );
                    let closed = rig.closed();
                    assert!(closed.is_ok(), "the close was not confirmed: {closed:?}");
                }

                /// Asynchronous messages in the discarded reply (a parameter change and a
                /// notification, both sent before ReadyForQuery) do not confuse the drain.
                #[test]
                #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
                fn asynchronous_messages_after_a_refused_frame_are_discarded() {
                    let rig = super::super::rig();
                    let pid = rig.run("LISTEN review_drain; SELECT pg_backend_pid();", 1);
                    let seen = rig.refused(
                        &pid,
                        &format!("SELECT set_config('application_name', 'drained', false), pg_notify('review_drain', 'p'), {BIG};"),
                    );
                    assert!(
                        seen.iter()
                            .any(|line| line.starts_with("<S [application_name")),
                        "{seen:?}"
                    );
                    assert!(seen.iter().any(|line| line.starts_with("<A [")), "{seen:?}");
                    assert_eq!(sent(&seen), ["X []"]);
                    let closed = rig.closed();
                    assert!(closed.is_ok(), "the close was not confirmed: {closed:?}");
                }

                /// After a refused frame the server keeps sending far more than two
                /// seconds of result. The drain stops at its bound, keeps nothing, and the
                /// close is unconfirmed within the bound.
                #[test]
                #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
                fn a_refused_frame_followed_by_an_endless_reply_ends_unconfirmed_within_the_bound()
                {
                    let rig = super::super::rig();
                    let pid = rig.run("SELECT pg_backend_pid();", 0);
                    let before = resident();
                    rig.start(&format!("SELECT {BIG} FROM generate_series(1, 4000);"));
                    rig.settle();
                    assert_eq!(rig.state(), "outcome_unknown");
                    let started = Instant::now();
                    let closed = rig.closed();
                    let took = started.elapsed();
                    let after = resident();
                    eprintln!(
                        "  [{:>5.1}] close after {took:.2?} -> {}; resident {before} -> {after} MiB",
                        rig.at(),
                        short(&closed)
                    );
                    assert!(
                        closed.is_err(),
                        "the close was confirmed without ReadyForQuery"
                    );
                    assert!(took < BOUND, "the close waited {took:?}");
                    assert!(
                        after < before + 64,
                        "memory grew from {before} to {after} MiB"
                    );
                    assert!(gone(&pid), "the server kept the session");
                }

                /// Stop while `COMMIT` runs (a deferred trigger makes it take three seconds).
                /// With the cancel held back, the `COMMIT` completes: it is recorded as
                /// completed and the row is changed. With the cancel delivered, the `COMMIT`
                /// is cancelled: it is recorded as cancelled and the row is unchanged. Either
                /// way the server answered with no transaction open and the close is confirmed.
                #[test]
                #[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
                fn stop_during_commit_is_recorded_as_what_the_server_answered() {
                    for late in [true, false] {
                        let rig = super::super::rig();
                        let before = version();
                        let pid = rig.run("SELECT pg_backend_pid();", 0);
                        rig.start("CREATE TEMP TABLE slow_commit (i int); CREATE FUNCTION pg_temp.wait() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN PERFORM pg_sleep(3); RETURN NULL; END $f$; CREATE CONSTRAINT TRIGGER w AFTER INSERT ON slow_commit DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION pg_temp.wait();");
                        rig.settle();
                        rig.start(&format!("BEGIN; UPDATE public.orders SET total = total WHERE id = {ROW}; INSERT INTO slow_commit VALUES (1);"));
                        rig.settle();
                        assert_eq!(rig.view()["transaction"], "active");
                        let run = rig.start("COMMIT;");
                        rig.wait_active(&pid);
                        let held = late.then(hold_cancels);
                        std::thread::sleep(Duration::from_millis(300));
                        rig.stop(&run);
                        rig.settle();
                        let recorded = journal(&rig);
                        let after = version();
                        drop(held);
                        let closed = rig.closed();
                        eprintln!(
                            "  [{:>5.1}] cancel held back {late}: COMMIT recorded {:?}; row version {before:?} -> {after:?}; close -> {}",
                            rig.at(),
                            recorded.first(),
                            short(&closed)
                        );
                        if late {
                            assert_eq!(recorded.first().map(String::as_str), Some("completed"));
                            assert_ne!(after, before, "the COMMIT did not commit");
                        } else {
                            assert_eq!(recorded.first().map(String::as_str), Some("cancelled"));
                            assert_eq!(after, before, "a cancelled COMMIT committed");
                        }
                        assert!(closed.is_ok(), "the close was not confirmed: {closed:?}");
                        assert!(gone(&pid), "the server kept the session");
                    }
                }

                /// Stop inside a transaction, with the cancel held back so that the
                /// statement completes: the session then ends with `ROLLBACK`, nothing is
                /// committed, no further statement runs on it, and the close is confirmed.
                #[test]
                #[ignore = "requires the DataStratum development PostgreSQL fixture writer"]
                fn stop_inside_a_transaction_with_a_late_cancel_ends_with_rollback() {
                    let rig = super::super::rig();
                    let before = version();
                    let pid = rig.run(
                        &format!("BEGIN; UPDATE public.orders SET total = total WHERE id = {ROW}; SELECT pg_backend_pid();"),
                        2,
                    );
                    let run = rig.start(&format!("UPDATE public.orders SET total = total WHERE id = {ROW} AND pg_sleep(1.5) IS NOT NULL;"));
                    rig.wait_active(&pid);
                    let held = hold_cancels();
                    rig.stop(&run);
                    rig.settle();
                    assert_eq!(rig.state(), "completed");
                    assert!(gone(&pid), "the server kept the session");
                    assert!(
                        !rig.usable(),
                        "a statement was accepted after the answered cancel"
                    );
                    drop(held);
                    let closed = rig.closed();
                    assert!(closed.is_ok(), "the close was not confirmed: {closed:?}");
                    assert_eq!(version(), before, "the transaction was committed");
                }

                /// Sixth pass (`32ad2ae..2c5d5df`): the one settle every retired session
                /// goes through.
                mod sixth {
                    use super::*;

                    /// A reply of several gigabytes is abandoned at its second row, which is
                    /// over the page budget. No cancel is sent. The driver reads and discards
                    /// what follows without keeping it, the settle stops at its bound, and the
                    /// close is unconfirmed within the bound.
                    #[test]
                    #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
                    fn an_abandoned_reply_of_gigabytes_is_discarded_without_keeping_it() {
                        let rig = super::super::super::rig();
                        let pid = rig.run("SELECT pg_backend_pid();", 0);
                        let before = resident();
                        rig.start("SELECT CASE WHEN g = 2 THEN repeat('x', 2000000) ELSE repeat('y', 1000) END FROM generate_series(1, 8000000) g;");
                        rig.settle();
                        assert_eq!(rig.state(), "outcome_unknown");
                        let started = Instant::now();
                        let mut peak = resident();
                        while started.elapsed() < Duration::from_millis(1200) {
                            assert_eq!(
                                backend_state(&pid).as_deref(),
                                Some("active"),
                                "the server stopped sending: a cancel reached it, or the session ended"
                            );
                            peak = peak.max(resident());
                            std::thread::sleep(Duration::from_millis(200));
                        }
                        let closed = rig.closed();
                        let took = started.elapsed();
                        peak = peak.max(resident());
                        eprintln!(
                            "  [{:>5.1}] close after {took:.2?} -> {}; resident {before} MiB, peak {peak} MiB",
                            rig.at(),
                            short(&closed)
                        );
                        assert!(closed.is_err(), "the close was confirmed without an answer");
                        assert!(took < BOUND, "the close waited {took:?}");
                        assert!(
                            peak < before + 64,
                            "memory grew from {before} to {peak} MiB"
                        );
                        assert!(gone(&pid), "the server kept the session");
                    }

                    /// The frame limit trips while the rest of an abandoned reply is being
                    /// discarded: a row over the page budget is followed by a frame over the
                    /// frame limit. The transport's drain ends the session, with `ROLLBACK`
                    /// once if a transaction is open, and the close is confirmed.
                    #[test]
                    #[ignore = "requires the DataStratum development PostgreSQL fixture reader"]
                    fn a_frame_refused_while_a_reply_is_discarded_ends_through_the_drain() {
                        for begin in [false, true] {
                            let rig = super::super::super::rig();
                            let pid = if begin {
                                rig.run("BEGIN; SELECT pg_backend_pid();", 1)
                            } else {
                                rig.run("SELECT pg_backend_pid();", 0)
                            };
                            let seen = rig.refused(
                                &pid,
                                "SELECT repeat('x', CASE g WHEN 1 THEN 2000000 ELSE 9000000 END) FROM generate_series(1, 2) g;",
                            );
                            let sent = sent(&seen);
                            assert!(
                                sent.iter().all(|message| {
                                    message.starts_with("C [S")
                                        || matches!(*message, "S []" | "Q [ROLLBACK.]" | "X []")
                                }),
                                "{sent:?}"
                            );
                            assert_eq!(
                                sent.iter()
                                    .filter(|message| **message == "Q [ROLLBACK.]")
                                    .count(),
                                usize::from(begin),
                                "{sent:?}"
                            );
                            assert_eq!(sent.last().copied(), Some("X []"));
                            let closed = rig.closed();
                            assert!(closed.is_ok(), "the close was not confirmed: {closed:?}");
                        }
                    }

                    /// A plain Stop of a Data tab page read, outside any close. The read is
                    /// cancelled on the server and says so to the person. The session is then
                    /// dropped, not settled: nothing but the cancel request is sent, and the
                    /// server ends the session when the connection closes. A later close of
                    /// the connection does not report that session again.
                    #[test]
                    #[ignore = "requires the DataStratum development PostgreSQL fixture writer"]
                    fn a_data_tab_read_stopped_outside_a_close_is_cancelled_and_dropped() {
                        let rig = super::super::super::rig();
                        let tab = call(
                            &rig.desktop.main,
                            Some(&rig.a),
                            "table_open",
                            json!({"sessionId": rig.session, "schema": "public", "name": "orders",
                                "requestId": Uuid::new_v4().to_string()}),
                        )
                        .unwrap()["tabId"]
                            .clone();
                        let page = |request: &str| {
                            json!({"sessionId": rig.session, "tabId": tab, "requestId": request,
                                "query": {"filters": [], "order": [], "limit": 5}, "after": null})
                        };
                        call(
                            &rig.desktop.main,
                            Some(&rig.a),
                            "table_page",
                            page(&Uuid::new_v4().to_string()),
                        )
                        .unwrap();
                        let mut holder = connect();
                        exec(&mut holder, "BEGIN");
                        exec(
                            &mut holder,
                            "LOCK TABLE public.orders IN ACCESS EXCLUSIVE MODE",
                        );
                        let waiting = || {
                            scalar(
                                "SELECT count(*)::text FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND query LIKE '%orders%' AND pid <> pg_backend_pid()",
                            )
                        };
                        let request = Uuid::new_v4().to_string();
                        let (sent, read) = channel();
                        {
                            let (main, a, args) =
                                (rig.desktop.main.clone(), rig.a.clone(), page(&request));
                            std::thread::spawn(move || {
                                let _ = sent.send(call(&main, Some(&a), "table_page", args));
                            });
                        }
                        let deadline = Instant::now() + Duration::from_secs(5);
                        while waiting().as_deref() != Some("1") {
                            assert!(Instant::now() < deadline, "the page read did not wait");
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        tap(true);
                        call(
                            &rig.desktop.main,
                            Some(&rig.a),
                            "table_cancel",
                            json!({"sessionId": rig.session, "tabId": tab, "requestId": request}),
                        )
                        .unwrap();
                        let said = read.recv_timeout(Duration::from_secs(5)).unwrap();
                        let deadline = Instant::now() + Duration::from_secs(2);
                        while waiting().as_deref() != Some("0") {
                            assert!(
                                Instant::now() < deadline,
                                "the read still waits on the lock"
                            );
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        std::thread::sleep(Duration::from_millis(300));
                        let seen = tap(false);
                        eprintln!(
                            "  [{:>5.1}] after Stop: {seen:?}; the read said {}",
                            rig.at(),
                            short(&said)
                        );
                        assert!(
                            said.as_ref().is_err_and(|error| error
                                .to_string()
                                .contains("This read stopped")),
                            "{said:?}"
                        );
                        let from_here: Vec<&str> = seen
                            .iter()
                            .filter(|line| line.starts_with('>'))
                            .filter_map(|line| line.split_once(' ').map(|(_, message)| message))
                            .collect();
                        assert_eq!(from_here.len(), 1, "{from_here:?}");
                        assert!(from_here[0].starts_with("^ ["), "{from_here:?}");
                        assert!(
                            seen.iter().any(|line| line.contains("C57014")),
                            "the server did not cancel the read: {seen:?}"
                        );
                        let again = call(
                            &rig.desktop.main,
                            Some(&rig.a),
                            "table_page",
                            page(&Uuid::new_v4().to_string()),
                        );
                        assert!(again.is_err(), "the tab went on with a retired session");
                        let closed = rig.closed();
                        assert!(closed.is_ok(), "the close was not confirmed: {closed:?}");
                        exec(&mut holder, "ROLLBACK");
                        let _ = tauri::async_runtime::block_on(holder.close());
                    }
                }
            }
        }
    }
}
