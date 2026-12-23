//! Registry, routing and cross-workspace isolation through the packaged IPC ACLs.
use super::*;
use crate::{desktop_context, profiles::Profiles, workbench::sqlite_files};
use datastratum_core::{ProfileAuthentication, ProfileTransport, SqliteFileIntent};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tauri::{
    App, WebviewWindow, WebviewWindowBuilder,
    ipc::{CallbackFn, InvokeBody},
    test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder},
    webview::InvokeRequest,
};

/// Invoke a command as the WebView does, naming `workspace` in the invoke header.
pub(crate) fn call(
    window: &WebviewWindow<MockRuntime>,
    workspace: Option<&str>,
    command: &str,
    args: Value,
) -> Result<Value, Value> {
    let mut headers = tauri::http::HeaderMap::new();
    if let Some(key) = workspace {
        headers.insert(HEADER, key.parse().unwrap());
    }
    crate::workbench_windows::page::test_header(window, &mut headers);
    let url = if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    get_ipc_response(
        window,
        InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: url.parse().unwrap(),
            body: InvokeBody::Json(args),
            headers,
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .map(|response| response.deserialize().unwrap())
}

struct Desktop {
    private: tempfile::TempDir,
    app: App<MockRuntime>,
    main: WebviewWindow<MockRuntime>,
}

impl Desktop {
    fn new() -> Self {
        let private = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let first = launch_pair(&shared, None, None);
        let app = mock_builder()
            .manage(Profiles::new(private.path().to_owned()))
            .manage(Workspaces::new(shared, first))
            .manage(crate::workbench_windows::WorkbenchWindows::default())
            .invoke_handler(crate::workbench_windows::authorize(
                tauri::generate_handler![
                    crate::workbench_context,
                    workspaces_list,
                    workspace_open,
                    workspace_close,
                    crate::profile_commands::profile_open,
                    crate::profile_commands::profile_discard,
                    crate::workbench_windows::workbench_window_open,
                    crate::workbench_windows::workbench_window_start,
                    sqlite_files::sqlite_file_admit,
                    sqlite_files::sqlite_file_disconnect,
                    crate::workbench::sqlite_catalog::sqlite_catalog_objects,
                    crate::workbench::sqlite_editors::sqlite_editor_open,
                    crate::workbench::sqlite_editors::sqlite_editor_run,
                    crate::workbench::sqlite_editors::sqlite_editor_status,
                    crate::workbench::sqlite_editors::sqlite_editor_page,
                ],
            ))
            .build(desktop_context())
            .unwrap();
        let main = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        // The page the tests speak for has started, as Tauri reports before its scripts run.
        crate::workbench_windows::page_loaded(app.handle(), MAIN_WINDOW);
        Self { private, app, main }
    }

    fn keys(&self) -> Vec<String> {
        let list = call(&self.main, None, "workspaces_list", json!({})).unwrap();
        assert_eq!(list["limit"], MAX_WORKSPACES);
        serde_json::from_value(list["keys"].clone()).unwrap()
    }

    fn open(&self) -> String {
        call(&self.main, None, "workspace_open", json!({}))
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn context(&self, key: &str) -> Result<Value, Value> {
        call(&self.main, Some(key), "workbench_context", json!({}))
    }

    /// Admit a local file through the workspace's own native choice, as the picker does.
    fn admit(&self, key: &str, path: &Path) -> String {
        self.admit_in(&self.main, key, path)
    }

    fn admit_in(&self, window: &WebviewWindow<MockRuntime>, key: &str, path: &Path) -> String {
        let registry = self.app.state::<Workspaces>();
        let workspace = registry
            .get_for(window.label(), Uuid::parse_str(key).unwrap())
            .unwrap();
        let choice = tauri::async_runtime::block_on(workspace.workbench.capture_sqlite_file(
            path.to_owned(),
            self.private.path().to_owned(),
            SqliteFileIntent::Open,
        ))
        .unwrap();
        let opened = call(
            window,
            Some(key),
            "sqlite_file_admit",
            json!({"selectionId":choice.selection_id,"requestId":Uuid::new_v4().to_string(),"access":"read_only"}),
        )
        .unwrap();
        opened["receipt"]["sessionId"].as_str().unwrap().to_owned()
    }

    fn query(&self, key: &str, session: &str, sql: &str) -> Result<Value, Value> {
        let editor = call(
            &self.main,
            Some(key),
            "sqlite_editor_open",
            json!({"sessionId":session,"requestId":Uuid::new_v4().to_string()}),
        )?["editorId"]
            .clone();
        let ids = json!({"sessionId":session,"editorId":editor});
        let mut run = ids.clone();
        run.as_object_mut().unwrap().extend(
            json!({"sql":sql,"start":0,"end":0,"scope":"all","requestId":Uuid::new_v4().to_string(),"previousRunId":null})
                .as_object()
                .unwrap()
                .clone(),
        );
        call(&self.main, Some(key), "sqlite_editor_run", run)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            let status = call(&self.main, Some(key), "sqlite_editor_status", ids.clone())?;
            if status["batch"]["active"] == false {
                break status;
            }
            assert!(Instant::now() < deadline, "editor did not finish: {status}");
            std::thread::sleep(Duration::from_millis(5));
        };
        let mut page = ids;
        page.as_object_mut().unwrap().extend(
            json!({"runId":status["batch"]["id"],"statement":0,"page":0})
                .as_object()
                .unwrap()
                .clone(),
        );
        call(&self.main, Some(key), "sqlite_editor_page", page)
    }
}

#[test]
fn native_window_sees_only_its_own_workspaces_and_setup_drafts() {
    let desktop = Desktop::new();
    let registry = desktop.app.state::<Workspaces>();
    let main = desktop.keys()[0].clone();
    let independent = registry.register_window("workbench-review").unwrap();
    let secondary =
        WebviewWindowBuilder::new(&desktop.app, independent.owner(), Default::default())
            .build()
            .unwrap();
    crate::workbench_windows::page_loaded(desktop.app.handle(), independent.owner());
    let foreign =
        WebviewWindowBuilder::new(&desktop.app, "workbench-unregistered", Default::default())
            .build()
            .unwrap();
    let key = independent.key().to_string();
    assert_eq!(
        call(&secondary, None, "workspaces_list", json!({})).unwrap()["keys"],
        json!([key])
    );
    assert_eq!(desktop.keys().as_slice(), std::slice::from_ref(&main));
    assert!(call(&foreign, None, "workspaces_list", json!({})).is_err());
    assert!(call(&foreign, None, "profile_open", json!({})).is_err());
    assert!(call(&secondary, Some(&main), "workbench_context", json!({})).is_err());
    assert!(call(&desktop.main, Some(&key), "workspace_close", json!({})).is_err());
    let files = tempfile::tempdir().unwrap();
    let main_session = desktop.admit(&main, &file(files.path(), "primary.sqlite", 1));
    let other_session =
        desktop.admit_in(&secondary, &key, &file(files.path(), "secondary.sqlite", 2));
    assert_ne!(main_session, other_session);

    let draft = call(&secondary, None, "profile_open", json!({})).unwrap();
    let id = crate::profiles::id(draft["draftId"].as_str().unwrap()).unwrap();
    assert!(
        call(
            &desktop.main,
            None,
            "profile_discard",
            json!({"draftId":id})
        )
        .is_err()
    );
    let primary = call(&desktop.main, None, "profile_open", json!({})).unwrap();
    let primary = crate::profiles::id(primary["draftId"].as_str().unwrap()).unwrap();

    crate::workbench_windows::destroyed(desktop.app.handle(), secondary.label());
    assert!(
        registry
            .get_for(secondary.label(), independent.key())
            .is_none()
    );
    assert!(call(&secondary, None, "workspace_open", json!({})).is_err());
    assert_eq!(desktop.keys(), [main.as_str()]);
    let profiles = desktop.app.state::<Profiles>();
    tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let exists = profiles
                    .run(move |r| {
                        r.require_window_draft(primary, MAIN_WINDOW)?;
                        Ok(r.require_window_draft(id, "workbench-review").is_ok())
                    })
                    .await
                    .unwrap();
                if !exists && registry.get(independent.key()).is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    });
    assert_eq!(
        first_value(
            &desktop
                .query(&main, &main_session, "SELECT n FROM marker")
                .unwrap()
        ),
        "1"
    );
}

#[test]
fn window_attempts_passwordless_connections_and_preserves_connection_diagnostics() {
    let desktop = Desktop::new();
    let profiles = desktop.app.state::<Profiles>();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    for (authentication, expected) in [
        (ProfileAuthentication::None, "session could not be opened"),
        (ProfileAuthentication::Password, "attach a credential"),
    ] {
        let profile = tauri::async_runtime::block_on(profiles.run(move |r| {
            let draft = r.open(None)?;
            let mut fields = draft.fields;
            fields.name = format!("New window {authentication:?}");
            fields.host = "127.0.0.1".into();
            fields.port = port;
            fields.database = "postgres".into();
            fields.username = "fixture".into();
            fields.authentication = Some(authentication);
            fields.transport = Some(ProfileTransport::Plain);
            r.save(crate::profiles::id(&draft.draft_id)?, fields)?
                .profile_id
                .ok_or_else(|| "Missing saved profile".into())
        }))
        .unwrap();
        call(
            &desktop.main,
            None,
            "workbench_window_open",
            json!({"profileId":profile}),
        )
        .unwrap();
        let windows = desktop.app.webview_windows();
        for label in windows.keys().filter(|label| *label != MAIN_WINDOW) {
            crate::workbench_windows::page_loaded(desktop.app.handle(), label);
        }
        let opened = windows.values().find(|w| {
            w.label() != MAIN_WINDOW && {
                call(w, None, "workbench_window_start", json!({})).is_ok_and(|startup| {
                    if startup[0] != profile {
                        return false;
                    }
                    assert!(
                        startup[1].to_string().to_lowercase().contains(expected),
                        "{startup}"
                    );
                    true
                })
            }
        });
        assert!(opened.is_some());
    }
}

fn file(dir: &Path, name: &str, value: i64) -> std::path::PathBuf {
    let path = dir.join(name);
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TABLE marker(n INTEGER); INSERT INTO marker VALUES({value});"
        ))
        .unwrap();
    path
}

fn first_value(page: &Value) -> Value {
    let rows = page
        .get("rows")
        .or_else(|| page.get("page").and_then(|p| p.get("rows")))
        .unwrap_or_else(|| panic!("result page: {page}"));
    rows[0][0]["value"].clone()
}

#[test]
fn the_header_names_exactly_one_open_workspace() {
    assert_eq!(header_key(None), Err(UNNAMED));
    assert_eq!(header_key(Some(b"\xff\xfe")), Err(UNNAMED));
    assert_eq!(header_key(Some(b"not-a-key")), Err(UNNAMED));
    let key = Uuid::new_v4();
    // Only the canonical hyphenated form issued by the registry is accepted.
    assert_eq!(
        header_key(Some(key.simple().to_string().as_bytes())),
        Err(UNNAMED)
    );
    assert_eq!(header_key(Some(key.to_string().as_bytes())), Ok(key));

    let registry = Workspaces::single(Workbench::new(None));
    let only = registry.keys()[0];
    assert_eq!(
        resolve(&registry, Some(key.to_string().as_bytes())).err(),
        Some(CLOSED)
    );
    assert_eq!(
        resolve(&registry, Some(only.to_string().as_bytes()))
            .unwrap()
            .key(),
        only
    );
}

#[tokio::test]
async fn the_registry_is_bounded_and_always_keeps_a_place_to_connect() {
    let registry = Workspaces::single(Workbench::new(None));
    let first = registry.keys()[0];
    let opened: Vec<_> = (1..MAX_WORKSPACES)
        .map(|_| registry.open().unwrap().key())
        .collect();
    assert_eq!(registry.keys().len(), MAX_WORKSPACES);
    assert_eq!(registry.open().err(), Some(full()));
    assert_eq!(
        registry.close(Uuid::new_v4()).await.err().as_deref(),
        Some(CLOSED)
    );
    for key in &opened {
        let remaining = registry.close(*key).await.unwrap();
        assert!(!remaining.contains(key));
    }
    assert_eq!(registry.keys(), [first]);
    let replacement = registry.close(first).await.unwrap();
    assert_eq!(replacement.len(), 1);
    assert_ne!(replacement[0], first);
    assert!(registry.get(first).is_none());
}

#[tokio::test]
async fn job_and_editor_limits_are_shared_by_every_workspace() {
    let registry = Workspaces::single(Workbench::new(None));
    let a = registry.sole();
    let b = registry.open().unwrap();
    let c = registry.open().unwrap();
    let held = [
        a.workbench.jobs.admit().unwrap(),
        b.workbench.jobs.admit().unwrap(),
        c.workbench.jobs.admit().unwrap(),
    ];
    assert_eq!(
        a.workbench.jobs.admit().err(),
        Some(crate::background_jobs::FULL)
    );
    assert_eq!(
        registry.jobs().admit().err(),
        Some(crate::background_jobs::FULL)
    );
    drop(held);
    assert!(c.workbench.jobs.admit().is_ok());
    // PostgreSQL editors in every workspace draw from one pool of 20 sessions.
    let pool = &registry.shared.editor_slots;
    let permits = pool
        .clone()
        .try_acquire_many_owned(EDITOR_SLOTS as u32)
        .unwrap();
    assert_eq!(pool.available_permits(), 0);
    drop(permits);
    assert_eq!(pool.available_permits(), EDITOR_SLOTS);
}

#[tokio::test]
async fn work_bound_to_a_closed_session_resolves_to_no_connection() {
    let registry = Workspaces::single(Workbench::new(None));
    let detached = registry.for_session(&Uuid::new_v4().to_string()).await;
    assert_eq!(detached.key(), Uuid::nil());
    assert!(registry.for_session("").await.key().is_nil());
    assert!(detached.saved_postgres_target().await.is_none());
    assert!(!detached.owns_session(""));
    assert!(
        registry
            .saved_postgres_database("any", 1, "any")
            .await
            .is_none()
    );
}

#[test]
fn a_window_opens_32_connections_and_refuses_the_33rd() {
    assert_eq!(MAX_WORKSPACES, 32);
    let desktop = Desktop::new();
    let opened: Vec<_> = (1..32).map(|_| desktop.open()).collect();
    let keys = desktop.keys();
    assert_eq!(keys.len(), 32);
    assert!(opened.iter().all(|key| keys.contains(key)));
    let refused = call(&desktop.main, None, "workspace_open", json!({})).unwrap_err();
    assert_eq!(
        refused,
        "32 connections are open, the most one window holds. Close a connection before opening another."
    );
    assert_eq!(desktop.keys(), keys);
    // Every one of them still answers through its own key.
    for key in &keys {
        assert!(desktop.context(key).is_ok());
    }
}

#[tokio::test]
async fn key_value_and_document_sessions_resolve_to_their_own_workspace() {
    use crate::workspaces::held::Held;
    let registry = Workspaces::single(Workbench::new(None));
    let redis = registry.keys()[0];
    let mongo = registry.open().unwrap().key();
    let (redis_profile, mongo_profile) = (Uuid::new_v4(), Uuid::new_v4());
    registry
        .get(redis)
        .unwrap()
        .workbench
        .keys
        .publish_for_test(Held::connection(
            redis_profile.to_string(),
            2,
            "redis-session".into(),
            true,
        ));
    registry
        .get(mongo)
        .unwrap()
        .mongo
        .publish_for_test(Held::connection(
            mongo_profile.to_string(),
            5,
            "mongo-session".into(),
            true,
        ));

    assert_eq!(registry.for_session("redis-session").await.key(), redis);
    assert_eq!(registry.for_session("mongo-session").await.key(), mongo);
    assert!(!registry.get(redis).unwrap().owns_session("mongo-session"));
    assert!(registry.has_active(Some(redis_profile)).await);
    assert!(registry.open_elsewhere(mongo_profile, redis).await);
    assert!(!registry.open_elsewhere(mongo_profile, mongo).await);
    // MCP SQL grants name a relational profile; a key-value or document profile never
    // satisfies one.
    assert!(registry.holding_profile(mongo_profile, 5).await.is_none());

    registry
        .get(mongo)
        .unwrap()
        .mongo
        .publish_for_test(Held::default());
    assert!(registry.for_session("mongo-session").await.key().is_nil());
    assert!(!registry.has_active(Some(mongo_profile)).await);
}

#[test]
fn commands_reach_only_the_workspace_their_header_names() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let a = desktop.keys().remove(0);
    let b = desktop.open();
    assert_eq!(desktop.keys(), [a.clone(), b.clone()]);

    // A command without a workspace, or for one that is not open, never runs.
    let unnamed = call(&desktop.main, None, "workbench_context", json!({})).unwrap_err();
    assert_eq!(unnamed, json!(UNNAMED));
    let unknown = desktop.context(&Uuid::new_v4().to_string()).unwrap_err();
    assert_eq!(unknown, json!(CLOSED));

    let first = desktop.admit(&a, &file(data.path(), "first.sqlite", 1));
    let second = desktop.admit(&b, &file(data.path(), "second.sqlite", 2));
    assert_eq!(desktop.context(&a).unwrap()["receipt"]["sessionId"], first);
    assert_eq!(desktop.context(&b).unwrap()["receipt"]["sessionId"], second);

    // Each session answers only through its own workspace.
    assert!(
        call(
            &desktop.main,
            Some(&b),
            "sqlite_catalog_objects",
            json!({"sessionId":first,"direction":"first"})
        )
        .is_err()
    );
    assert!(desktop.query(&b, &first, "SELECT n FROM marker").is_err());
    assert!(desktop.query(&a, &second, "SELECT n FROM marker").is_err());
    assert_eq!(
        first_value(&desktop.query(&a, &first, "SELECT n FROM marker").unwrap()),
        "1"
    );
    assert_eq!(
        first_value(&desktop.query(&b, &second, "SELECT n FROM marker").unwrap()),
        "2"
    );

    // A disconnect through the wrong workspace is refused and leaves both open.
    assert!(
        call(
            &desktop.main,
            Some(&b),
            "sqlite_file_disconnect",
            json!({"sessionId":first})
        )
        .is_err()
    );
    call(
        &desktop.main,
        Some(&a),
        "sqlite_file_disconnect",
        json!({"sessionId":first}),
    )
    .unwrap();
    assert_eq!(desktop.context(&a).unwrap()["state"], "disconnected");
    assert_eq!(desktop.context(&b).unwrap()["receipt"]["sessionId"], second);
    assert_eq!(
        first_value(&desktop.query(&b, &second, "SELECT n FROM marker").unwrap()),
        "2"
    );

    // Closing a workspace retires its file session and removes it from the window.
    let remaining: Vec<String> = serde_json::from_value(
        call(&desktop.main, Some(&b), "workspace_close", json!({})).unwrap(),
    )
    .unwrap();
    assert_eq!(remaining, std::slice::from_ref(&a));
    assert_eq!(desktop.context(&b).unwrap_err(), json!(CLOSED));
    assert!(desktop.query(&a, &second, "SELECT n FROM marker").is_err());
}

/// The confusion case for MCP and AI grants: background work carries only the session it
/// was issued for. It must resolve to that session's workspace whichever connection is on
/// screen, and to no connection at all once that session ends, even while another stays open.
#[test]
fn a_grant_bound_to_one_connection_never_resolves_to_another() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let a = desktop.keys().remove(0);
    let b = desktop.open();
    let first = desktop.admit(&a, &file(data.path(), "first.sqlite", 1));
    let second = desktop.admit(&b, &file(data.path(), "second.sqlite", 2));
    let registry = desktop.app.state::<Workspaces>();
    let resolve = |session: &str| {
        tauri::async_runtime::block_on(registry.for_session(session))
            .key()
            .to_string()
    };
    assert_eq!(resolve(&first), a);
    assert_eq!(resolve(&second), b);
    // A grant never names a workspace, so a forged or stale key gives it nothing.
    assert!(Uuid::parse_str(&resolve(&a)).unwrap().is_nil());
    assert!(
        Uuid::parse_str(&resolve(&Uuid::new_v4().to_string()))
            .unwrap()
            .is_nil()
    );

    // Closing A leaves B open; A's grant now fails closed instead of reaching B.
    call(&desktop.main, Some(&a), "workspace_close", json!({})).unwrap();
    let detached = tauri::async_runtime::block_on(registry.for_session(&first));
    assert!(detached.key().is_nil());
    assert!(!detached.owns_session(&second));
    assert!(tauri::async_runtime::block_on(detached.saved_postgres_target()).is_none());
    assert_eq!(resolve(&second), b);
    // Work resolved for A cannot run B's session either.
    assert!(
        tauri::async_runtime::block_on(detached.workbench.context(false))
            .map(|c| !matches!(c, datastratum_core::WorkbenchContext::Sqlite { .. }))
            .unwrap_or(true)
    );
}

mod review;

/// The exit's `close_all` refuses a window registered after it: that window's workspace
/// would be one that no close covers.
#[test]
fn a_window_registered_after_the_exits_close_is_refused() {
    let workspaces = Workspaces::single(Workbench::new(None));
    assert!(workspaces.register_window("before").is_ok());
    tauri::async_runtime::block_on(workspaces.close_all());
    let refused = workspaces.register_window("after").err();
    assert_eq!(refused.as_deref(), Some("DataStratum is quitting."));
    assert!(!workspaces.is_window("after"));
}
