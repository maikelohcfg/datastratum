//! The SQL Server editor and Data tab commands against a server, through the same IPC,
//! saved profile and verified TLS session as the desktop: Cancel and the time limit of an
//! editor run, a Data tab's open, pages, count and Cancel of a blocked read, and what a
//! page reload and a window close leave running.
use super::{
    SqlServer,
    profile_fixture::{enter_credential, invoke},
};
use crate::{Workbench, desktop_context, profile_commands, workspaces::Workspaces};
use datastratum_core::ProfileTransport;
use serde_json::{Value, json};
use std::{
    env,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Manager, WebviewWindow, WebviewWindowBuilder,
    test::{MockRuntime, mock_builder},
};
use uuid::Uuid;

type Window = WebviewWindow<MockRuntime>;

const AUX: &str = "workbench-fixture-aux";
const CLOSING: &str = "workbench-fixture-closing";
/// How long a stopped read may take to return. The server is local; a stop that works
/// returns in well under a second, and a read that is not stopped stays blocked.
const STOPPED: Duration = Duration::from_secs(15);

#[derive(Clone)]
struct Place {
    window: Window,
    key: Uuid,
    catalog: Value,
}

impl Place {
    fn call(&self, command: &str, args: Value) -> Result<Value, Value> {
        invoke(&self.window, self.key, command, args)
    }
    fn editor(&self) -> Editor {
        let tab = self
            .call(
                "sqlserver_open",
                json!({"workspaceKey":self.key,"catalogSession":self.catalog}),
            )
            .unwrap();
        Editor {
            place: self.clone(),
            id: tab["sessionId"].clone(),
            sequence: 0,
        }
    }
    fn object(&self, name: &str) -> i32 {
        let objects = self
            .call(
                "sqlserver_objects",
                json!({"workspaceKey":self.key,"sessionId":self.catalog,"afterId":0,"limit":50,"search":name,"exact":true}),
            )
            .unwrap();
        let item = objects["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == name)
            .unwrap_or_else(|| panic!("{name} not listed: {objects}"));
        item["id"].as_i64().unwrap() as i32
    }
    fn grid(&self, name: &str) -> Grid {
        let opened = self
            .call(
                "sqlserver_grid_open",
                json!({"sessionId":self.catalog,"objectId":self.object(name),"workspaceKey":self.key}),
            )
            .unwrap();
        Grid {
            place: self.clone(),
            id: opened["table"]["tabId"].clone(),
            version: opened["page"]["version"].as_u64().unwrap(),
            opened,
        }
    }
}

struct Editor {
    place: Place,
    id: Value,
    sequence: u32,
}

impl Editor {
    fn request(&mut self, sql: &str, limit: Option<u32>) -> (Uuid, Value) {
        self.sequence += 1;
        let request = Uuid::new_v4();
        let args = json!({"sessionId":self.id,"requestId":request,"sequence":self.sequence,"sql":sql,"scope":"all","start":0,"end":0,"timeLimitSeconds":limit});
        (request, args)
    }
    fn run(&mut self, sql: &str) -> Value {
        let (_, args) = self.request(sql, None);
        self.place
            .call("sqlserver_execute", args)
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    }
    /// The first value of the first result of `sql`, as text.
    fn scalar(&mut self, sql: &str) -> String {
        let run = self.run(sql);
        let page = self
            .place
            .call(
                "sqlserver_page",
                json!({"sessionId":self.id,"runId":run["runId"],"result":0,"index":0}),
            )
            .unwrap();
        let cell = &page["page"]["rows"][0][0];
        cell.as_str()
            .map(str::to_owned)
            .or_else(|| cell["value"].as_str().map(str::to_owned))
            .unwrap_or_else(|| cell.to_string())
    }
    /// Start `sql` on another thread; the receiver gets its result.
    fn start(&mut self, sql: &str, limit: Option<u32>) -> (Uuid, Running) {
        let (request, args) = self.request(sql, limit);
        let place = self.place.clone();
        (
            request,
            Running::spawn(move || place.call("sqlserver_execute", args)),
        )
    }
    fn alive(&self) -> bool {
        self.place
            .call(
                "sqlserver_execution",
                json!({"sessionId":self.id,"sequence":self.sequence}),
            )
            .is_ok()
    }
}

struct Grid {
    place: Place,
    id: Value,
    version: u64,
    opened: Value,
}

impl Grid {
    /// Reads a page; each page read advances the tab's version, which the next call names.
    fn page(&mut self, direction: &str, extra: Value) -> Result<Value, Value> {
        let mut args = json!({"sessionId":self.id,"version":self.version,"direction":direction});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let page = self.place.call("sqlserver_grid_page", args)?;
        self.version = page["version"].as_u64().unwrap();
        Ok(page)
    }
    fn start(&self, direction: &str) -> (Uuid, Running) {
        let request = Uuid::new_v4();
        let args = json!({"sessionId":self.id,"version":self.version,"direction":direction,"requestId":request});
        let place = self.place.clone();
        (
            request,
            Running::spawn(move || place.call("sqlserver_grid_page", args)),
        )
    }
    fn start_count(&self) -> (Uuid, Running) {
        let request = Uuid::new_v4();
        let args = json!({"sessionId":self.id,"version":self.version,"requestId":request});
        let place = self.place.clone();
        (
            request,
            Running::spawn(move || place.call("sqlserver_grid_count", args)),
        )
    }
    fn cancel(&self, request: Uuid) {
        self.place
            .call(
                "sqlserver_grid_cancel_count",
                json!({"sessionId":self.id,"requestId":request}),
            )
            .unwrap();
    }
}

fn ids(page: &Value) -> Vec<i64> {
    page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let cell = &row["values"][0];
            let text = cell["value"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| cell.to_string());
            text.parse()
                .unwrap_or_else(|_| panic!("not an id: {cell} in {row}"))
        })
        .collect()
}

/// A command running on its own thread, as the webview's concurrent calls do.
struct Running {
    started: Instant,
    result: mpsc::Receiver<Result<Value, Value>>,
}

impl Running {
    fn spawn(work: impl FnOnce() -> Result<Value, Value> + Send + 'static) -> Self {
        let (send, result) = mpsc::channel();
        thread::spawn(move || {
            let _ = send.send(work());
        });
        Self {
            started: Instant::now(),
            result,
        }
    }
    /// Still running after `wait`.
    fn blocked_for(&self, wait: Duration) -> bool {
        matches!(
            self.result.recv_timeout(wait),
            Err(mpsc::RecvTimeoutError::Timeout)
        )
    }
    /// The result, if it arrives within `within` of `from`.
    fn ended(self, from: Instant, within: Duration) -> Option<(Duration, Result<Value, Value>)> {
        let result = self.result.recv_timeout(within).ok()?;
        let _ = self.started;
        Some((from.elapsed(), result))
    }
}

fn connect(app: &AppHandle<MockRuntime>, window: &Window, key: Uuid, saved: &mut Value) -> Place {
    let profiles = app.state::<crate::profiles::Profiles>();
    let args = if saved.is_null() {
        let opened = invoke(window, key, "profile_open", json!({"engine":"sqlserver"})).unwrap();
        let prepared = enter_credential(&profiles, opened, ProfileTransport::VerifiedTls);
        let args = json!({"draftId":prepared.draft_id,"fields":prepared.fields});
        *saved = invoke(window, key, "profile_save", args.clone()).unwrap();
        args
    } else {
        let reopened = invoke(
            window,
            key,
            "profile_open",
            json!({"profileId":saved["profileId"]}),
        )
        .unwrap();
        json!({"draftId":reopened["draftId"],"fields":reopened["fields"]})
    };
    let target = invoke(window, key, "profile_connect", args).unwrap()["target"].clone();
    Place {
        window: window.clone(),
        key,
        catalog: target["sessionId"].clone(),
    }
}

#[test]
#[ignore = "requires the disposable project-owned SQL Server TLS fixture"]
fn sqlserver_editors_and_data_tabs_stop_on_cancel_time_limit_reload_and_close() {
    assert_eq!(env::var("DS_SQLSERVER_FIXTURE").as_deref(), Ok("1"));
    // Data tabs write their read activity under this folder; never the real app's.
    assert!(env::var_os("DATASTRATUM_STATE_DIR").is_some());
    let dir = tempfile::tempdir().unwrap();
    let profiles = crate::profiles::Profiles::new(dir.path().into());
    let registry = Workspaces::single(Workbench::new(None));
    let main_key = registry.sole().key();
    let aux_key = registry.register_window(AUX).unwrap().key();
    let closing_key = registry.register_window(CLOSING).unwrap().key();
    let destroyed = Arc::new(AtomicBool::new(false));
    let seen = destroyed.clone();
    let app = mock_builder()
        .manage(profiles)
        .manage(registry)
        .manage(SqlServer::new(false))
        .manage(crate::workbench_windows::WorkbenchWindows::default())
        .on_window_event(move |window, event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                seen.store(true, Ordering::SeqCst);
                crate::workbench_windows::window_destroyed(window.app_handle(), window.label());
            }
        })
        .invoke_handler(tauri::generate_handler![
            profile_commands::profile_open,
            profile_commands::profile_save,
            profile_commands::profile_connect,
            super::sqlserver_open,
            super::sqlserver_objects,
            super::sqlserver_execute,
            super::sqlserver_execution,
            super::sqlserver_page,
            super::sqlserver_cancel,
            super::sqlserver_close,
            super::grid::sqlserver_grid_open,
            super::grid::sqlserver_grid_page,
            super::grid::sqlserver_grid_count,
            super::grid::sqlserver_grid_cancel_count,
            super::grid::sqlserver_grid_close,
        ])
        .build(desktop_context())
        .unwrap();
    let build = |label: &str| {
        WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap()
    };
    let (main_window, aux_window, closing_window) = (build("main"), build(AUX), build(CLOSING));
    let mut saved = Value::Null;
    let main = connect(app.handle(), &main_window, main_key, &mut saved);
    let aux = connect(app.handle(), &aux_window, aux_key, &mut saved);
    let closing = connect(app.handle(), &closing_window, closing_key, &mut saved);
    println!(
        "{} {}; {}",
        env::consts::OS,
        env::consts::ARCH,
        main.editor()
            .scalar("SELECT @@VERSION")
            .lines()
            .next()
            .unwrap_or_default()
    );

    let mut setup = main.editor();
    setup.run(
        "IF OBJECT_ID(N'dbo.live_grid') IS NOT NULL DROP TABLE dbo.live_grid;
         IF OBJECT_ID(N'dbo.live_scratch') IS NOT NULL DROP TABLE dbo.live_scratch;
         CREATE TABLE dbo.live_grid (id int NOT NULL PRIMARY KEY, label nvarchar(40) NOT NULL);
         CREATE TABLE dbo.live_scratch (id int NOT NULL PRIMARY KEY);
         WITH n AS (SELECT TOP (2500) ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS i
                    FROM sys.all_objects a CROSS JOIN sys.all_objects b)
         INSERT dbo.live_grid (id, label) SELECT i, CONCAT(N'row ', i) FROM n;",
    );

    // Editor Cancel: WAITFOR returns no rows, so the attention lands between results and
    // the session stays usable.
    let mut editor = main.editor();
    let (request, running) = editor.start("WAITFOR DELAY '00:00:30'; SELECT 1", None);
    assert!(running.blocked_for(Duration::from_secs(1)));
    let cancelled = Instant::now();
    main.call(
        "sqlserver_cancel",
        json!({"sessionId":editor.id,"requestId":request}),
    )
    .unwrap();
    let (took, result) = running
        .ended(cancelled, STOPPED)
        .expect("Cancel did not stop the editor run");
    println!("editor cancel: returned after {took:?}: {result:?}");
    assert_eq!(editor.scalar("SELECT 2"), "2");

    // Time limit: the run ends near its limit, without Cancel.
    let limit = Instant::now();
    let (_, running) = editor.start("WAITFOR DELAY '00:00:30'; SELECT 1", Some(2));
    let (took, result) = running
        .ended(limit, Duration::from_secs(20))
        .expect("the time limit did not end the run");
    println!("editor time limit 2 s: returned after {took:?}: {result:?}");
    assert!(
        took >= Duration::from_secs(2) && result.is_err(),
        "{result:?}"
    );
    assert_eq!(editor.scalar("SELECT 3"), "3");

    // A Data tab: open, Next, Last, a typed page number, the count.
    let mut grid = main.grid("live_grid");
    let first = &grid.opened["page"];
    let size = first["rows"].as_array().unwrap().len();
    assert!(size > 0 && first["hasNext"] == true, "{first}");
    assert_eq!(ids(first)[0], 1);
    let next = grid.page("next", json!({})).unwrap();
    assert_eq!(ids(&next)[0], size as i64 + 1);
    let last = grid.page("last", json!({})).unwrap();
    assert_eq!(*ids(&last).last().unwrap(), 2500);
    assert_eq!(last["fromEnd"], true);
    assert_eq!(last["hasNext"], false);
    let offset = (2500 - 1) / size * size;
    let seek = grid.page("seek", json!({"offset":offset})).unwrap();
    assert_eq!(ids(&seek)[0], offset as i64 + 1);
    assert_eq!(seek["rowStart"], offset);
    println!(
        "data tab: page of {size}, estimate {}, seek limit {}",
        last["estimate"], seek["seekLimit"]
    );
    let (_, counting) = grid.start_count();
    let (_, count) = counting
        .ended(Instant::now(), Duration::from_secs(60))
        .unwrap();
    assert_eq!(count.unwrap(), json!("2500"));

    let closing_grid = closing.grid("live_grid");

    // Cancel of a blocked read and count. The other window holds the table, so the read
    // waits on its lock; it is still running past the five seconds after which the page
    // offers Keep waiting and Cancel.
    let mut holder = aux.editor();
    holder
        .run("BEGIN TRANSACTION; SELECT TOP (0) id FROM dbo.live_grid WITH (TABLOCKX, HOLDLOCK);");
    let (request, reading) = grid.start("first");
    assert!(
        reading.blocked_for(Duration::from_millis(5500)),
        "the read was not blocked"
    );
    let stopped = Instant::now();
    grid.cancel(request);
    let (took, result) = reading
        .ended(stopped, STOPPED)
        .expect("Cancel did not stop the read");
    println!("data tab read cancel after 5.5 s: returned after {took:?}: {result:?}");
    let (request, counting) = grid.start_count();
    assert!(
        counting.blocked_for(Duration::from_secs(1)),
        "the count was not blocked"
    );
    let stopped = Instant::now();
    grid.cancel(request);
    let (took, result) = counting
        .ended(stopped, STOPPED)
        .expect("Cancel did not stop the count");
    println!("data tab count cancel: returned after {took:?}: {result:?}");

    // A page reload: the reloaded page cannot name the editors and Data tabs it had, so
    // the page-load handler must stop and close them. An open transaction rolls back.
    let mut orphan = main.editor();
    let (_, writing) = orphan.start(
        "BEGIN TRANSACTION; INSERT dbo.live_scratch (id) VALUES (-1); WAITFOR DELAY '00:01:00';",
        None,
    );
    let (_, reading) = grid.start("first");
    assert!(writing.blocked_for(Duration::from_secs(1)));
    assert!(reading.blocked_for(Duration::ZERO));
    let reloaded = Instant::now();
    crate::workbench_windows::page_loaded(app.handle(), "main");
    let editor_end = writing.ended(reloaded, STOPPED);
    let read_end = reading.ended(reloaded, STOPPED);
    println!("reload: editor {editor_end:?}");
    println!("reload: data tab read {read_end:?}");
    let editor_gone = !orphan.alive();
    let mut check = aux.editor();
    let rolled_back =
        check.scalar("SET LOCK_TIMEOUT 5000; SELECT COUNT(*) FROM dbo.live_scratch WHERE id = -1");

    // A window close: the same, through the Destroyed handler.
    let mut closing_editor = closing.editor();
    let (_, closing_writing) = closing_editor.start(
        "BEGIN TRANSACTION; INSERT dbo.live_scratch (id) VALUES (-2); WAITFOR DELAY '00:01:00';",
        None,
    );
    let (_, closing_reading) = closing_grid.start("first");
    assert!(closing_writing.blocked_for(Duration::from_secs(1)));
    assert!(closing_reading.blocked_for(Duration::ZERO));
    let mut closed = Instant::now();
    closing_window.destroy().unwrap();
    let mut emitted = destroyed.load(Ordering::SeqCst);
    for _ in 0..50 {
        if emitted {
            break;
        }
        thread::sleep(Duration::from_millis(20));
        emitted = destroyed.load(Ordering::SeqCst);
    }
    if !emitted {
        println!("close: the mock runtime sent no Destroyed event; calling its handler");
        closed = Instant::now();
        crate::workbench_windows::window_destroyed(app.handle(), CLOSING);
    }
    let closing_editor_end = closing_writing.ended(closed, STOPPED);
    let closing_read_end = closing_reading.ended(closed, STOPPED);
    println!("close: editor {closing_editor_end:?}");
    println!("close: data tab read {closing_read_end:?}");

    holder.run("COMMIT");
    // With the lock gone, a read that was not stopped ends by itself; the tab must still
    // be gone, not merely busy.
    thread::sleep(Duration::from_millis(500));
    let grid_gone = grid.page("refresh", json!({}));
    println!("reload: the Data tab afterwards: {grid_gone:?}");
    let grid_gone = grid_gone.is_err_and(|error| error.to_string().contains("has closed"));
    let closed_rolled_back =
        check.scalar("SET LOCK_TIMEOUT 5000; SELECT COUNT(*) FROM dbo.live_scratch WHERE id = -2");
    check.run("DROP TABLE dbo.live_grid; DROP TABLE dbo.live_scratch;");

    assert!(
        editor_end.is_some(),
        "reload: the editor run was not stopped"
    );
    assert!(editor_gone, "reload: the editor was not closed");
    assert_eq!(
        rolled_back, "0",
        "reload: the transaction was not rolled back"
    );
    assert!(
        read_end.is_some(),
        "reload: the Data tab read was not stopped"
    );
    assert!(grid_gone, "reload: the Data tab was not closed");
    assert!(
        closing_editor_end.is_some(),
        "close: the editor run was not stopped"
    );
    assert!(
        closing_read_end.is_some(),
        "close: the Data tab read was not stopped"
    );
    assert_eq!(
        closed_rolled_back, "0",
        "close: the transaction was not rolled back"
    );
    let registry = app.state::<Workspaces>();
    tauri::async_runtime::block_on(registry.close_for("main", main_key)).unwrap();
    tauri::async_runtime::block_on(registry.close_for(AUX, aux_key)).unwrap();
}
