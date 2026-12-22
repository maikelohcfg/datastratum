//! The page gate through the packaged IPC path: `authorize` around real commands, as the
//! WebView sends them. The mock runtime raises no page-load or window events, so the tests
//! call the handlers `main.rs` installs for them (`page_loaded`, `destroyed`) where Tauri
//! would.
use super::{HEADER, Page, STOPS};
use crate::{
    MongoBrowser, Workbench, desktop_context,
    profiles::Profiles,
    workbench_windows::{WorkbenchWindows, authorize, destroyed, page_loaded},
    workspaces::{MAIN_WINDOW, Workspaces},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Mutex, mpsc},
    time::Duration,
};
use tauri::{
    App, Manager, State, WebviewWindow, WebviewWindowBuilder,
    ipc::{CallbackFn, InvokeBody},
    test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder},
    webview::InvokeRequest,
};
use uuid::Uuid;

type Window = WebviewWindow<MockRuntime>;

/// Send the window's current page number, as the page that holds it does.
pub(crate) fn test_header<R: tauri::Runtime>(
    window: &tauri::WebviewWindow<R>,
    headers: &mut tauri::http::HeaderMap,
) {
    if let Some(number) = window
        .try_state::<WorkbenchWindows>()
        .and_then(|windows| windows.pages.current(window.label()))
    {
        headers.insert(HEADER, number.to_string().parse().expect("page header"));
    }
}

/// Invoke as a page that sends `page` as its number (none: no header), naming the
/// window's only workspace when it has one.
pub(crate) fn invoke_as(
    window: &Window,
    page: Option<&str>,
    command: &str,
    args: Value,
) -> Result<Value, Value> {
    let mut headers = crate::workspaces::test_headers(window);
    headers.remove(HEADER);
    if let Some(page) = page {
        headers.insert(HEADER, page.parse().unwrap());
    }
    get_ipc_response(
        window,
        InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: if cfg!(windows) {
                "http://tauri.localhost"
            } else {
                "tauri://localhost"
            }
            .parse()
            .unwrap(),
            body: InvokeBody::Json(args),
            headers,
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .map(|response| response.deserialize().unwrap())
}

/// The gate's refusal for `command` in `window`.
pub(crate) fn refused(command: &str, window: &str) -> Value {
    json!(super::refusal(command, window))
}

/// The window's current page number, as its page sends it.
pub(crate) fn current(window: &Window) -> String {
    window
        .state::<WorkbenchWindows>()
        .pages
        .current(window.label())
        .expect("a page has started")
        .to_string()
}

/// Holds `page_probe` between the gate and the body, as a command's task can be held
/// before it registers what it opens.
#[derive(Default)]
struct Hold {
    started: Mutex<Option<mpsc::Sender<()>>>,
    go: tokio::sync::Notify,
}

/// Reports the number the request carried once it may go on, if its page is still the
/// window's page then.
#[tauri::command]
async fn page_probe(page: Page, hold: State<'_, Hold>) -> Result<u64, String> {
    let started = hold.started.lock().unwrap().take();
    if let Some(started) = started {
        let _ = started.send(());
        hold.go.notified().await;
    }
    page.current("page_probe")?;
    assert_eq!(page.label(), MAIN_WINDOW);
    Ok(page.number())
}

struct Desktop {
    _private: tempfile::TempDir,
    app: App<MockRuntime>,
    main: Window,
}

fn desktop() -> Desktop {
    let private = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(Profiles::new(private.path().join("profiles")))
        .manage(Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .manage(WorkbenchWindows::default())
        .manage(crate::export_commands::Exports::open(
            &private.path().join("exports"),
        ))
        .invoke_handler(authorize(tauri::generate_handler![
            super::workbench_page,
            crate::workspaces::workspaces_list,
            crate::export_commands::export_list,
            crate::export_commands::export_cancel,
        ]))
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    Desktop {
        _private: private,
        app,
        main,
    }
}

impl Desktop {
    fn load(&self, label: &str) -> String {
        page_loaded(self.app.handle(), label);
        let window = self.app.get_webview_window(label).unwrap();
        let given = invoke_as(&window, None, "workbench_page", json!({})).unwrap();
        assert_eq!(given.to_string(), current(&window));
        given.to_string()
    }
}

#[test]
fn each_page_is_given_its_number_once() {
    let d = desktop();
    let not_started = json!(super::NOT_STARTED);
    // No page has started in the window yet.
    assert_eq!(
        invoke_as(&d.main, None, "workbench_page", json!({})),
        Err(not_started.clone())
    );
    page_loaded(d.app.handle(), MAIN_WINDOW);
    let first = invoke_as(&d.main, None, "workbench_page", json!({})).unwrap();
    // A second request for the same page's number, as a replaced page whose start
    // arrived late would send, is refused: the page that asked first keeps it.
    assert_eq!(
        invoke_as(&d.main, None, "workbench_page", json!({})),
        Err(not_started.clone())
    );
    assert_eq!(
        invoke_as(&d.main, Some("1"), "workbench_page", json!({})),
        Err(not_started)
    );
    page_loaded(d.app.handle(), MAIN_WINDOW);
    let second = invoke_as(&d.main, None, "workbench_page", json!({})).unwrap();
    assert!(second.as_u64().unwrap() > first.as_u64().unwrap());
}

/// Once the exit began, every request is refused, before the page gate: the exit's waits
/// keep the main run loop turning (`exit_wait`), and what it takes in must not start
/// anything new.
#[test]
fn once_the_exit_began_every_request_is_refused() {
    let d = desktop();
    let page = d.load(MAIN_WINDOW);
    // Negative control: the current page's request is carried out before the exit.
    let listed = invoke_as(&d.main, Some(&page), "workspaces_list", json!({})).unwrap();
    assert_eq!(listed["keys"].as_array().unwrap().len(), 1);
    crate::workbench_windows::exit_began(d.app.handle());
    let quitting = json!(super::super::QUITTING);
    assert_eq!(
        invoke_as(&d.main, Some(&page), "workspaces_list", json!({})),
        Err(quitting.clone())
    );
    assert_eq!(
        invoke_as(&d.main, None, "workbench_page", json!({})),
        Err(quitting)
    );
}

#[test]
fn only_the_current_page_number_is_admitted() {
    let d = desktop();
    // Before any page starts, every command but `workbench_page` is refused.
    assert_eq!(
        invoke_as(&d.main, Some("1"), "workspaces_list", json!({})),
        Err(refused("workspaces_list", MAIN_WINDOW))
    );
    let old = d.load(MAIN_WINDOW);
    // Negative control: the same command from the current page is carried out.
    let listed = invoke_as(&d.main, Some(&old), "workspaces_list", json!({})).unwrap();
    assert_eq!(listed["keys"].as_array().unwrap().len(), 1);
    let new = d.load(MAIN_WINDOW);
    let newer = (new.parse::<u64>().unwrap() + 1).to_string();
    for (sent, case) in [
        (Some(old.as_str()), "the replaced page's number"),
        (None, "no number"),
        (Some(newer.as_str()), "a number no page has had"),
        (Some("0"), "zero"),
        (Some("abc"), "not a number"),
        (Some(""), "empty"),
    ] {
        assert_eq!(
            invoke_as(
                &d.main,
                sent,
                "workspaces_list",
                json!({"secret-argument": "not echoed"})
            ),
            Err(refused("workspaces_list", MAIN_WINDOW)),
            "{case}"
        );
    }
    assert!(
        !refused("workspaces_list", MAIN_WINDOW)
            .to_string()
            .contains("not echoed")
    );
    assert!(invoke_as(&d.main, Some(&new), "workspaces_list", json!({})).is_ok());
    // The window check comes first: a window that is not a workbench is refused as
    // before, whatever number it sends.
    let other = WebviewWindowBuilder::new(&d.app, "workbench-not-registered", Default::default())
        .build()
        .unwrap();
    page_loaded(d.app.handle(), "workbench-not-registered");
    assert_eq!(
        invoke_as(&other, Some(&new), "workspaces_list", json!({})),
        Err(json!(crate::workbench_windows::REFUSED))
    );
    assert_eq!(
        invoke_as(&other, None, "workbench_page", json!({})),
        Err(json!(crate::workbench_windows::REFUSED))
    );
}

#[test]
fn a_stop_from_a_replaced_page_is_carried_out() {
    let d = desktop();
    let old = d.load(MAIN_WINDOW);
    d.load(MAIN_WINDOW);
    let job = Uuid::new_v4().to_string();
    // The command itself answers: no export has that id. The gate did not refuse it.
    for sent in [Some(old.as_str()), None] {
        let answer = invoke_as(&d.main, sent, "export_cancel", json!({"jobId": job}));
        assert!(answer.is_err());
        assert_ne!(answer, Err(refused("export_cancel", MAIN_WINDOW)));
    }
    // Negative control: a command that is not on the stop list is refused.
    assert_eq!(
        invoke_as(&d.main, Some(&old), "export_list", json!({})),
        Err(refused("export_list", MAIN_WINDOW))
    );
    assert!(STOPS.contains(&"export_cancel") && !STOPS.contains(&"export_list"));
}

#[test]
fn two_windows_keep_separate_numbers_and_a_destroyed_window_loses_its_own() {
    let d = desktop();
    let label = "workbench-page-gate-second";
    d.app.state::<Workspaces>().register_window(label).unwrap();
    let second = WebviewWindowBuilder::new(&d.app, label, Default::default())
        .build()
        .unwrap();
    let main_page = d.load(MAIN_WINDOW);
    let second_page = d.load(label);
    assert_ne!(main_page, second_page);
    // Each window admits only its own number.
    assert!(invoke_as(&d.main, Some(&main_page), "workspaces_list", json!({})).is_ok());
    assert!(invoke_as(&second, Some(&second_page), "workspaces_list", json!({})).is_ok());
    assert_eq!(
        invoke_as(&d.main, Some(&second_page), "workspaces_list", json!({})),
        Err(refused("workspaces_list", MAIN_WINDOW))
    );
    // Reloading one window leaves the other's page current.
    let reloaded = d.load(MAIN_WINDOW);
    assert!(invoke_as(&second, Some(&second_page), "workspaces_list", json!({})).is_ok());
    assert_eq!(
        invoke_as(&d.main, Some(&main_page), "workspaces_list", json!({})),
        Err(refused("workspaces_list", MAIN_WINDOW))
    );
    // Destroying the second window removes its number and keeps the main window's.
    let pages = d.app.state::<WorkbenchWindows>().pages.clone();
    assert!(pages.current(label).is_some());
    destroyed(d.app.handle(), label);
    assert_eq!(pages.current(label), None);
    assert_eq!(pages.current(MAIN_WINDOW).unwrap().to_string(), reloaded);
    // Negative control: before `destroyed`, the same lookup found the number.
    assert!(invoke_as(&d.main, Some(&reloaded), "workspaces_list", json!({})).is_ok());
}

/// The window the exit's question opens for Keep running is built by `open_fresh`: it gets
/// its number on its first page like any other window, and loses it when destroyed.
#[test]
fn a_window_opened_for_keep_running_gets_its_number_and_loses_it_when_destroyed() {
    let d = desktop();
    let label = crate::workbench_windows::open_fresh(d.app.handle()).unwrap();
    let pages = d.app.state::<WorkbenchWindows>().pages.clone();
    // Negative control: before its page starts, the window has no number and is refused.
    assert_eq!(pages.current(&label), None);
    let fresh = d.app.get_webview_window(&label).unwrap();
    assert_eq!(
        invoke_as(&fresh, Some("1"), "workspaces_list", json!({})),
        Err(refused("workspaces_list", &label))
    );
    let number = d.load(&label);
    assert!(invoke_as(&fresh, Some(&number), "workspaces_list", json!({})).is_ok());
    destroyed(d.app.handle(), &label);
    assert_eq!(pages.current(&label), None);
}

#[test]
fn the_page_extractor_says_when_a_reload_came_after_the_gate() {
    // `page_probe` is a test command, so this app has no packaged ACL; the gate is the
    // same `authorize`.
    let app = mock_builder()
        .manage(Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .manage(WorkbenchWindows::default())
        .manage(Hold::default())
        .invoke_handler(authorize(tauri::generate_handler![
            super::workbench_page,
            page_probe,
        ]))
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let d = Desktop {
        _private: tempfile::tempdir().unwrap(),
        app,
        main,
    };
    let page = d.load(MAIN_WINDOW);
    // Negative control: nothing happens between the gate and the body.
    assert_eq!(
        invoke_as(&d.main, Some(&page), "page_probe", json!({})).unwrap(),
        json!(page.parse::<u64>().unwrap())
    );
    // The gate admits the request, then the window loads a new page before the
    // command's body runs.
    let (started, running) = mpsc::channel();
    *d.app.state::<Hold>().started.lock().unwrap() = Some(started);
    let window = d.main.clone();
    let sent = page.clone();
    let probe =
        std::thread::spawn(move || invoke_as(&window, Some(&sent), "page_probe", json!({})));
    running.recv_timeout(Duration::from_secs(10)).unwrap();
    page_loaded(d.app.handle(), MAIN_WINDOW);
    d.app.state::<Hold>().go.notify_one();
    assert_eq!(
        probe.join().unwrap(),
        Err(refused("page_probe", MAIN_WINDOW))
    );
}

#[test]
fn every_stop_list_name_is_a_stop_cancel_or_revoke() {
    // Closes, releases, discards and window or workspace closes stay off the list.
    for name in STOPS {
        assert!(
            name.ends_with("_cancel")
                || name.ends_with("_stop")
                || name.contains("_cancel_")
                || name.ends_with("_revoke")
                || name.ends_with("_revoke_trust")
                || name.ends_with("_end_session")
                // The panel's **Revoke remembered access**.
                || *name == "mcp_access_forget",
            "{name}"
        );
    }
    // The assistant revokes on the list are exactly the twelve whose bodies were read and
    // whose answers are `()` or a `bool` (shown through IPC by
    // `mcp_clients::access::tests::the_assistant_revokes_are_carried_out_from_a_replaced_page_and_answer_nothing`).
    let mut assistant: Vec<_> = STOPS
        .iter()
        .filter(|n| n.starts_with("mcp_"))
        .copied()
        .collect();
    assistant.sort_unstable();
    assert_eq!(
        assistant,
        [
            "mcp_access_forget",
            "mcp_access_revoke",
            "mcp_access_set_revoke",
            "mcp_assistants_end_session",
            "mcp_assistants_revoke_trust",
            "mcp_catalog_revoke",
            "mcp_change_revoke",
            "mcp_clients_revoke",
            "mcp_comparison_revoke",
            "mcp_query_revoke",
            "mcp_row_revoke",
            "mcp_sql_revoke",
        ]
    );
}

/// A disposable DuckDB database with one table, written by the packaged runtime in a
/// separate process.
fn duckdb_fixture(root: &Path) -> std::path::PathBuf {
    let path = root.join("gate.duckdb");
    let output = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" })
        .arg("-c")
        .arg(
            r#"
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
text = "CREATE TABLE gate (id BIGINT PRIMARY KEY, v BIGINT); INSERT INTO gate VALUES (1, 10)"
assert lib.duckdb_query(conn,text.encode(),None)==0,text
lib.duckdb_disconnect(c.byref(conn))
lib.duckdb_close(c.byref(db))
"#,
        )
        .arg(crate::duckdb_source_ipc_tests::packaged_library())
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    path
}

/// DuckDB: a replaced page's open, read and write are refused; the same requests from the
/// current page are carried out, and the written value is read back.
#[test]
fn duckdb_open_read_and_write_from_a_replaced_page_are_refused() {
    let private = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let path = duckdb_fixture(data.path());
    let app = mock_builder()
        .manage(Profiles::new(private.path().join("profiles")))
        .manage(Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .manage(WorkbenchWindows::default())
        .invoke_handler(authorize(tauri::generate_handler![
            super::workbench_page,
            crate::workbench::duckdb_sources::duckdb_source_open,
            crate::workbench::duckdb_sources::duckdb_source_data,
            crate::workbench::duckdb_editors::duckdb_editor_open,
            crate::workbench::duckdb_editors::duckdb_editor_cancel,
        ]))
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let load = || {
        page_loaded(app.handle(), MAIN_WINDOW);
        invoke_as(&main, None, "workbench_page", json!({}))
            .unwrap()
            .to_string()
    };
    let old = load();
    let host = app.state::<Workspaces>().sole();
    let grant = tauri::async_runtime::block_on(async {
        let stamp = host.duck_picker_generation().await;
        host.capture_duck_source(
            path.clone(),
            private.path().to_owned(),
            datastratum_core::DuckdbSourceKind::Database,
            stamp,
        )
        .await
    })
    .unwrap()
    .selection_id;
    let receipt = invoke_as(
        &main,
        Some(&old),
        "duckdb_source_open",
        json!({"selectionId": grant, "requestId": Uuid::new_v4().to_string(), "writable": true}),
    )
    .unwrap()["receipt"]
        .clone();
    let session = receipt["sessionId"].clone();
    let table = receipt["tables"][0]["tableId"].clone();
    let data_call = |page: &str, id: &str, command: Value| {
        invoke_as(
            &main,
            Some(page),
            "duckdb_source_data",
            json!({"sessionId": session, "dataId": id, "command": command}),
        )
    };
    let edit = |page: &str, id: &str, value: &str| {
        let opened = data_call(
            page,
            id,
            json!({"kind": "open", "tableId": table, "token": Uuid::new_v4().to_string()}),
        )
        .unwrap();
        assert_eq!(opened["canWrite"], true, "{opened}");
        let staged = data_call(
            page,
            id,
            json!({"kind": "stage", "version": opened["version"],
            "changes": [{"kind": "update", "rowId": opened["rowIds"][0],
                "fields": [{"column": 1, "value": value}]}]}),
        )
        .unwrap();
        data_call(
            page,
            id,
            json!({"kind": "review", "version": staged["version"]}),
        )
        .unwrap()["batchReview"]["id"]
            .clone()
    };
    let read = |page: &str| {
        let id = Uuid::new_v4().to_string();
        data_call(
            page,
            &id,
            json!({"kind": "open", "tableId": table, "token": Uuid::new_v4().to_string()}),
        )
        .unwrap()["rows"]
            .to_string()
    };
    // The old page reviews a change, then the window loads a new page before the old
    // page's Apply, page read and editor open arrive.
    let old_tab = Uuid::new_v4().to_string();
    let review = edit(&old, &old_tab, "11");
    let new = load();
    let refusal = refused("duckdb_source_data", MAIN_WINDOW);
    assert_eq!(
        data_call(&old, &old_tab, json!({"kind": "apply", "reviewId": review})),
        Err(refusal.clone()),
        "write"
    );
    assert_eq!(
        data_call(
            &old,
            &Uuid::new_v4().to_string(),
            json!({"kind": "open", "tableId": table, "token": Uuid::new_v4().to_string()})
        ),
        Err(refusal),
        "open"
    );
    let editor =
        json!({"sessionId": session, "requestId": Uuid::new_v4().to_string(), "tableId": table});
    assert_eq!(
        invoke_as(&main, Some(&old), "duckdb_editor_open", editor.clone()),
        Err(refused("duckdb_editor_open", MAIN_WINDOW)),
        "editor open"
    );
    // The value is unchanged: the refused Apply wrote nothing.
    let before = read(&new);
    assert!(
        before.contains("\"10\"") && !before.contains("\"11\""),
        "{before}"
    );
    // A stop from the old page is still carried out: the editor answers for itself.
    let cancel = invoke_as(
        &main,
        Some(&old),
        "duckdb_editor_cancel",
        json!({"sessionId": session, "editorId": Uuid::new_v4().to_string(),
            "runId": Uuid::new_v4().to_string()}),
    );
    assert_ne!(cancel, Err(refused("duckdb_editor_cancel", MAIN_WINDOW)));
    // Negative control: the same open, write and read from the current page.
    let tab = Uuid::new_v4().to_string();
    let review = edit(&new, &tab, "11");
    let applied = data_call(&new, &tab, json!({"kind": "apply", "reviewId": review})).unwrap();
    assert_eq!(applied["batchReceipt"]["state"], "committed", "{applied}");
    let after = read(&new);
    assert!(after.contains("\"11\""), "{after}");
    // A writable source has no SQL editors; the editor itself says so, not the gate.
    let opened = invoke_as(&main, Some(&new), "duckdb_editor_open", editor);
    assert!(
        opened
            .as_ref()
            .is_err_and(|error| error.to_string().contains("read-only to use SQL editors")),
        "{opened:?}"
    );
}

/// `main.rs` manages `WorkbenchWindows` on the builder, before `setup` builds the main
/// window and before the workspaces exist, so the main window's first page load gives it a
/// number whenever it comes.
#[test]
fn the_main_windows_first_page_gets_its_number_before_the_workspaces_exist() {
    let early = mock_builder()
        .manage(WorkbenchWindows::default())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let _main = WebviewWindowBuilder::new(&early, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    page_loaded(early.handle(), MAIN_WINDOW);
    assert!(
        early
            .state::<WorkbenchWindows>()
            .pages
            .current(MAIN_WINDOW)
            .is_some()
    );
    // Negative control: managed only after the first page load, as before, the window
    // has no number, and its page could not start.
    let late = mock_builder()
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let _main = WebviewWindowBuilder::new(&late, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    page_loaded(late.handle(), MAIN_WINDOW);
    late.manage(WorkbenchWindows::default());
    assert_eq!(
        late.state::<WorkbenchWindows>().pages.current(MAIN_WINDOW),
        None
    );
}
