//! Live multi-connection proof against the disposable fixtures. Run it through
//! `scripts/check-multi-connection-desktop.py`, which starts the verified-TLS MySQL
//! server, supplies the PostgreSQL fixture endpoints and observes every checkpoint from
//! the database side (pg_stat_activity and the MySQL processlist).
use super::{tests::call, *};
use crate::{desktop_context, profiles::Profiles, workbench::sqlite_files};
use datastratum_core::{ProfileEngine, SqliteFileIntent};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use tauri::{
    WebviewWindow, WebviewWindowBuilder,
    test::{MockRuntime, mock_builder},
};

type Window = WebviewWindow<MockRuntime>;

/// Point the launcher at one PostgreSQL fixture. The launcher reads these only when its
/// workspace first connects; each connection keeps its own endpoint afterwards.
fn launcher_environment(root: &Path, target: &str) {
    let read = |name: &str| {
        fs::read_to_string(root.join(format!("{target}.{name}")))
            .unwrap()
            .trim()
            .to_owned()
    };
    let values = [
        ("PGHOST", "127.0.0.1".to_owned()),
        ("PGPORT", read("port")),
        ("PGDATABASE", "datastratum_fixture".to_owned()),
        ("PGUSER", read("user")),
        ("PGPASSWORD", read("password")),
        ("DATASTRATUM_FIXTURE_TARGET", target.to_owned()),
    ];
    for (name, value) in values {
        // SAFETY: this ignored proof runs alone (`--exact`) and no command is in flight
        // while the variables change.
        unsafe { std::env::set_var(name, value) };
    }
}

/// Signal a checkpoint and wait until the observer has verified the database side.
fn stamp(root: &Path, step: &str) {
    fs::write(root.join(step), []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !root.join(format!("{step}.ok")).exists() {
        assert!(Instant::now() < deadline, "observer did not confirm {step}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The first scalar in a result cell, whatever its engine-native tag.
fn scalar(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Array(items) => items
            .iter()
            .map(scalar)
            .find(|s| !s.is_empty())
            .unwrap_or_default(),
        Value::Object(map) => map
            .get("value")
            .map(scalar)
            .or_else(|| map.values().map(scalar).find(|s| !s.is_empty()))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn context(main: &Window, key: &str) -> Value {
    call(main, Some(key), "workbench_context", json!({})).unwrap()
}

/// Open a PostgreSQL editor session in one workspace and run `sql` to completion.
/// Returns the editor id and the first cell of statement `statement`.
fn pg_run(
    main: &Window,
    key: &str,
    session: &str,
    editor: Option<&str>,
    sql: &str,
    statement: u32,
) -> Result<(String, String), Value> {
    let editor = match editor {
        Some(editor) => editor.to_owned(),
        None => call(
            main,
            Some(key),
            "editor_open",
            json!({"sessionId": session}),
        )?["editorId"]
            .as_str()
            .unwrap()
            .to_owned(),
    };
    // A further run names the editor's previous run, as the editor document does.
    let previous = call(
        main,
        Some(key),
        "editor_peek",
        json!({"sessionId": session, "editorId": editor}),
    )?["batch"]["id"]
        .clone();
    let request = Uuid::new_v4().to_string();
    call(
        main,
        Some(key),
        "editor_start",
        json!({"sessionId": session, "editorId": editor, "previousRunId": previous, "requestId": request,
            "source": sql, "start": 0, "end": 0, "scope": "all"}),
    )?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let peek = call(
            main,
            Some(key),
            "editor_peek",
            json!({"sessionId": session, "editorId": editor}),
        )?;
        if peek["batch"]["active"] == false {
            break;
        }
        assert!(Instant::now() < deadline, "editor did not finish: {peek}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let page = call(
        main,
        Some(key),
        "editor_page",
        json!({"sessionId": session, "editorId": editor, "runId": request, "statement": statement, "index": 0}),
    )?;
    Ok((editor, scalar(&page["page"]["rows"][0][0])))
}

#[test]
#[ignore = "requires scripts/check-multi-connection-desktop.py and its fixtures"]
fn several_connections_stay_open_isolated_and_close_cleanly() {
    let root = std::path::PathBuf::from(std::env::var_os("DATASTRATUM_MULTI_PROOF").unwrap());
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
            workspaces_list,
            workspace_open,
            workspace_close,
            crate::editor_commands::editor_open,
            crate::editor_commands::editor_start,
            crate::editor_commands::editor_peek,
            crate::editor_commands::editor_page,
            crate::profile_commands::profile_connect,
            crate::profile_commands::profile_disconnect,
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
    let registry = app.state::<Workspaces>();
    let pid = |name: &str, value: &str| fs::write(root.join(name), value).unwrap();

    // PostgreSQL development, with a transaction left open in one editor.
    let dev = registry.keys()[0].to_string();
    launcher_environment(&root, "development");
    let dev_target = context(&main, &dev)["target"].clone();
    let dev_session = dev_target["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(dev_target["environment"], "Development");
    let (dev_editor, dev_pid) = pg_run(
        &main,
        &dev,
        &dev_session,
        None,
        "BEGIN; SELECT pg_backend_pid();",
        1,
    )
    .unwrap();
    pid("dev-pid", &dev_pid);

    // PostgreSQL staging, a second launcher connection of the same engine.
    let staging = registry
        .open_launch((
            ConnectionMode::LoopbackFixture,
            private.path().join("staging"),
        ))
        .key()
        .to_string();
    launcher_environment(&root, "staging");
    let staging_target = context(&main, &staging)["target"].clone();
    let staging_session = staging_target["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(staging_target["environment"], "Staging");
    assert_ne!(dev_target["connectionId"], staging_target["connectionId"]);

    // MySQL through a saved verified-TLS profile, connected in its own workspace.
    let mysql = call(&main, None, "workspace_open", json!({}))
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let draft = tauri::async_runtime::block_on(crate::mysql_profile_tests::draft_as(
        &app,
        &root.join("mysql"),
        ProfileEngine::Mysql,
        false,
        "ds_profile_reader",
    ));
    let draft = tauri::async_runtime::block_on(crate::profile_commands::profile_save(
        app.state(),
        app.state(),
        crate::workbench_windows::WindowOwner::primary(),
        draft.draft_id.clone(),
        draft.fields.clone(),
    ))
    .unwrap();
    let connected = call(
        &main,
        Some(&mysql),
        "profile_connect",
        json!({"draftId": draft.draft_id, "fields": draft.fields}),
    )
    .unwrap();
    let mysql_target = connected["target"].clone();
    let mysql_session = mysql_target["sessionId"].as_str().unwrap().to_owned();
    // MCP SQL grants name a saved connection and revision, not a session. They resolve
    // only to the workspace holding exactly that revision, never to another connection.
    let mysql_profile = Uuid::parse_str(mysql_target["connectionId"].as_str().unwrap()).unwrap();
    let mysql_revision = mysql_target["connectionRevision"].as_u64().unwrap() as u32;
    let sql_grant_target = |revision: u32| {
        tauri::async_runtime::block_on(registry.holding_profile(mysql_profile, revision))
            .map(|w| w.key().to_string())
    };
    assert_eq!(sql_grant_target(mysql_revision), Some(mysql.clone()));
    assert_eq!(sql_grant_target(mysql_revision + 1), None);
    let launcher = Uuid::parse_str(dev_target["connectionId"].as_str().unwrap()).unwrap();
    assert!(tauri::async_runtime::block_on(registry.holding_profile(launcher, 1)).is_none());
    assert!(
        mysql_target["engine"]
            .as_str()
            .unwrap()
            .starts_with("MySQL"),
        "{mysql_target}"
    );
    // The same profile cannot open a second time in another workspace.
    let again = call(&main, None, "workspace_open", json!({}))
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        call(
            &main,
            Some(&again),
            "profile_connect",
            json!({"draftId": draft.draft_id, "fields": draft.fields})
        )
        .is_err()
    );
    call(&main, Some(&again), "workspace_close", json!({})).unwrap();

    // A SQLite file, admitted through its workspace's own native choice.
    let sqlite = call(&main, None, "workspace_open", json!({}))
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    // The file lives outside the desktop's private state, as a person's file would.
    let files = tempfile::tempdir().unwrap();
    let file = files.path().join("local.sqlite");
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch("CREATE TABLE marker(n INTEGER); INSERT INTO marker VALUES(42);")
        .unwrap();
    let choice = tauri::async_runtime::block_on(
        registry
            .get(Uuid::parse_str(&sqlite).unwrap())
            .unwrap()
            .workbench
            .capture_sqlite_file(file, private.path().to_owned(), SqliteFileIntent::Open),
    )
    .unwrap();
    let opened = call(
        &main,
        Some(&sqlite),
        "sqlite_file_admit",
        json!({"selectionId": choice.selection_id, "requestId": Uuid::new_v4().to_string(), "access": "read_only"}),
    )
    .unwrap();
    let file_session = opened["receipt"]["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(registry.keys().len(), 4);
    stamp(&root, "opened");

    // Queries in staging while development holds its transaction.
    let (staging_editor, staging_pid) = pg_run(
        &main,
        &staging,
        &staging_session,
        None,
        "SELECT pg_backend_pid(); SELECT count(*) FROM public.orders;",
        0,
    )
    .unwrap();
    assert_ne!(staging_pid, dev_pid);
    pid("staging-pid", &staging_pid);
    let (_, orders) = pg_run(
        &main,
        &staging,
        &staging_session,
        Some(&staging_editor),
        "SELECT count(*) FROM public.orders;",
        0,
    )
    .unwrap();
    assert!(orders.parse::<u64>().unwrap() > 0);
    let held = call(
        &main,
        Some(&dev),
        "editor_peek",
        json!({"sessionId": dev_session, "editorId": dev_editor}),
    )
    .unwrap();
    assert_ne!(held["transaction"], "idle", "{held}");
    // Each session answers only through the workspace that owns it.
    assert!(
        call(
            &main,
            Some(&staging),
            "editor_open",
            json!({"sessionId": dev_session})
        )
        .is_err()
    );
    assert!(
        call(
            &main,
            Some(&staging),
            "editor_peek",
            json!({"sessionId": dev_session, "editorId": dev_editor})
        )
        .is_err()
    );
    assert!(pg_run(&main, &dev, &staging_session, None, "SELECT 1", 0).is_err());
    assert!(pg_run(&main, &mysql, &dev_session, None, "SELECT 1", 0).is_err());
    assert!(
        call(&main, Some(&sqlite), "workbench_context", json!({})).unwrap()["receipt"]["sessionId"]
            == file_session
    );
    stamp(&root, "queried");

    // Background work (MCP, AI, jobs) resolves by its bound session, never by focus.
    tauri::async_runtime::block_on(async {
        assert_eq!(
            registry.for_session(&dev_session).await.key().to_string(),
            dev
        );
        assert_eq!(
            registry
                .for_session(&staging_session)
                .await
                .key()
                .to_string(),
            staging
        );
        assert_eq!(
            registry.for_session(&mysql_session).await.key().to_string(),
            mysql
        );
        assert_eq!(
            registry.for_session(&file_session).await.key().to_string(),
            sqlite
        );
    });

    // Disconnect MySQL. A disconnect through another workspace is refused first.
    let profile = mysql_target["connectionId"].clone();
    let disconnect = json!({"profileId": profile, "sessionId": mysql_session});
    assert!(
        call(
            &main,
            Some(&staging),
            "profile_disconnect",
            disconnect.clone()
        )
        .is_err()
    );
    call(&main, Some(&mysql), "profile_disconnect", disconnect).unwrap();
    assert_ne!(context(&main, &mysql)["state"], "connected");
    tauri::async_runtime::block_on(async {
        assert!(registry.for_session(&mysql_session).await.key().is_nil());
        assert!(
            registry
                .holding_profile(mysql_profile, mysql_revision)
                .await
                .is_none()
        );
    });
    let still = call(
        &main,
        Some(&dev),
        "editor_peek",
        json!({"sessionId": dev_session, "editorId": dev_editor}),
    )
    .unwrap();
    assert_ne!(still["transaction"], "idle", "{still}");
    assert_eq!(
        context(&main, &staging)["target"]["sessionId"],
        staging_session
    );
    stamp(&root, "mysql-closed");

    // Quitting closes every workspace; PostgreSQL rolls the open transaction back.
    tauri::async_runtime::block_on(registry.close_all());
    stamp(&root, "closed");
}
