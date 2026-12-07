use crate::{
    MongoBrowser, Workbench, desktop_context, editor_commands::test_invoke as invoke,
    profiles::Profiles, workbench::sqlite_files,
};
use datastratum_core::SqliteFileIntent as Intent;
#[cfg(unix)]
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{fs, path::Path};
use tauri::{
    App, Manager, WebviewWindow, WebviewWindowBuilder,
    test::{MockRuntime, mock_builder},
};
use uuid::Uuid;

pub(super) struct Desktop {
    pub(super) private: tempfile::TempDir,
    pub(super) app: App<MockRuntime>,
    pub(super) main: WebviewWindow<MockRuntime>,
}

impl Desktop {
    pub(super) fn new() -> Self {
        let private = tempfile::tempdir().unwrap();
        let app = mock_builder()
            .manage(Profiles::new(private.path().to_owned()))
            .manage(crate::workspaces::Workspaces::single_with_mongo(
                Workbench::new(None),
                MongoBrowser::new(None),
            ))
            .invoke_handler(tauri::generate_handler![
                crate::workbench_context,
                crate::workbench::analytics::analytics_open,
                crate::workbench::analytics::analytics_status,
                crate::workbench::analytics::sources::analytics_review,
                crate::workbench::analytics::sources::analytics_release,
                crate::workbench::analytics::analytics_copy,
                crate::workbench::analytics::analytics_join,
                crate::workbench::analytics::analytics_cancel,
                crate::workbench::analytics::analytics_close,
                crate::workbench::analytics::analytics_definitions,
                crate::workbench::analytics::analytics_save,
                crate::workbench::duckdb_editors::duckdb_editor_open,
                crate::workbench::duckdb_editors::duckdb_editor_status,
                crate::workbench::duckdb_editors::duckdb_editor_preview,
                crate::workbench::duckdb_editors::duckdb_editor_format,
                crate::workbench::duckdb_editors::duckdb_editor_run,
                crate::workbench::duckdb_editors::duckdb_editor_cancel,
                crate::workbench::duckdb_editors::duckdb_editor_page,
                crate::workbench::duckdb_editors::duckdb_editor_close,
                crate::workbench::duckdb_sources::duckdb_source_release,
                crate::workbench::duckdb_sources::duckdb_source_open,
                crate::workbench::duckdb_sources::duckdb_source_status,
                crate::workbench::duckdb_sources::duckdb_source_preview,
                crate::workbench::duckdb_sources::duckdb_source_data,
                crate::workbench::duckdb_sources::workbench_disconnect,
                crate::workbench::sqlite_editors::sqlite_editor_close,
                crate::workbench::sqlite_editors::sqlite_editor_cancel,
                crate::workbench::sqlite_editors::sqlite_editor_format,
                crate::workbench::sqlite_editors::sqlite_editor_page,
                crate::workbench::sqlite_editors::sqlite_editor_preview,
                crate::workbench::sqlite_editors::sqlite_editor_run,
                crate::workbench::sqlite_editors::sqlite_editor_status,
                crate::workbench::sqlite_editors::sqlite_editor_open,
                crate::profile_commands::profile_open,
                crate::profile_commands::profile_connect,
                sqlite_files::sqlite_file_forget,
                sqlite_files::sqlite_file_admit,
                sqlite_files::sqlite_file_disconnect,
                crate::workbench::sqlite_tables::sqlite_table_open,
                crate::workbench::sqlite_tables::sqlite_table_status,
                crate::workbench::sqlite_tables::sqlite_table_page,
                crate::workbench::sqlite_tables::sqlite_table_stage,
                crate::workbench::sqlite_tables::sqlite_table_grid,
                crate::workbench::sqlite_tables::sqlite_table_review,
                crate::workbench::sqlite_tables::sqlite_table_apply,
                crate::workbench::sqlite_tables::sqlite_table_resolve,
                crate::workbench::sqlite_tables::sqlite_table_verify,
                crate::workbench::sqlite_tables::sqlite_table_close,
                crate::workbench::sqlite_catalog::sqlite_catalog_objects,
                crate::workbench::sqlite_catalog::sqlite_catalog_columns,
                crate::workbench::sqlite_catalog::sqlite_catalog_validate,
            ])
            .build(desktop_context())
            .unwrap();
        let main = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self { private, app, main }
    }
    pub(super) fn capture(&self, path: &Path, intent: Intent) -> String {
        tauri::async_runtime::block_on(
            self.app
                .state::<crate::workspaces::Workspaces>()
                .sole()
                .capture_sqlite_file(path.to_owned(), self.private.path().to_owned(), intent),
        )
        .unwrap()
        .selection_id
    }
    pub(super) fn context(&self) -> Value {
        invoke(&self.main, "workbench_context", json!({})).unwrap()
    }
    pub(super) fn close(&self, session: &Value) -> Result<Value, Value> {
        invoke(
            &self.main,
            "sqlite_file_disconnect",
            json!({"sessionId": session}),
        )
    }
}
pub(super) fn request(selection: &str, access: &str) -> Value {
    json!({"selectionId":selection,"requestId":Uuid::new_v4().to_string(),"access":access})
}

#[test]
fn native_admission_is_owned_and_recoverable_after_a_lost_reply() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("new project.sqlite");
    let picked = desktop.capture(&path, Intent::Create);
    let args = request(&picked, "read_write");
    let other = WebviewWindowBuilder::new(&desktop.app, "other", Default::default())
        .build()
        .unwrap();
    assert!(invoke(&other, "sqlite_file_admit", args.clone()).is_err());
    assert!(!path.exists());
    let created = invoke(&desktop.main, "sqlite_file_admit", args.clone()).unwrap();
    assert_eq!(created["state"], "sqlite");
    let receipt = &created["receipt"];
    assert_eq!(receipt["created"], true);
    assert_eq!(receipt["access"], "read_write");
    assert_eq!(receipt["selectionId"], picked);
    assert_eq!(receipt["requestId"], args["requestId"]);
    assert_eq!(receipt["name"], "new project.sqlite");
    assert_eq!(
        receipt["sizeBytes"],
        path.metadata().unwrap().len().to_string()
    );
    assert_eq!(desktop.context(), created);
    let draft = invoke(
        &desktop.main,
        "profile_open",
        json!({"engine":"postgresql"}),
    )
    .unwrap();
    let blocked = invoke(
        &desktop.main,
        "profile_connect",
        json!({
            "draftId":draft["draftId"], "fields":draft["fields"]
        }),
    )
    .unwrap_err();
    assert!(
        blocked
            .as_str()
            .unwrap()
            .contains("Disconnect the active session")
    );

    assert_eq!(
        invoke(&desktop.main, "sqlite_file_admit", args.clone()).unwrap(),
        created
    );
    let mut mismatch = args.clone();
    mismatch["access"] = json!("read_only");
    assert_eq!(
        invoke(&desktop.main, "sqlite_file_admit", mismatch).unwrap_err()["kind"],
        "stale"
    );
    assert_eq!(
        desktop.close(&json!("obsolete")).unwrap_err()["kind"],
        "stale"
    );
    assert!(tauri::async_runtime::block_on(
        desktop
            .app
            .state::<crate::workspaces::Workspaces>()
            .sole()
            .has_active(None)
    ));
    assert_eq!(
        desktop.close(&receipt["sessionId"]).unwrap()["state"],
        "disconnected"
    );
    assert_eq!(
        invoke(&desktop.main, "sqlite_file_admit", args).unwrap_err()["kind"],
        "stale"
    );
    let before = fs::read(&path).unwrap();
    let reopened = desktop.capture(&path, Intent::Open);
    let second = invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&reopened, "read_only"),
    )
    .unwrap();
    assert_eq!(second["receipt"]["created"], false);
    assert_eq!(second["receipt"]["access"], "read_only");
    assert_ne!(second["receipt"]["sessionId"], receipt["sessionId"]);
    assert_eq!(
        desktop.close(&receipt["sessionId"]).unwrap_err()["kind"],
        "stale"
    );
    assert_eq!(desktop.context(), second);
    desktop.close(&second["receipt"]["sessionId"]).unwrap();
    assert_eq!(before, fs::read(path).unwrap());
}

#[test]
fn picker_tokens_cannot_create_over_existing_files_or_open_a_renderer_path() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("existing later.sqlite3");
    let token = desktop.capture(&path, Intent::Create);
    fs::write(&path, b"another application owns this file").unwrap();
    let failure = invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&token, "read_write"),
    )
    .unwrap_err();
    assert_eq!(failure["kind"], "occupied");
    assert_eq!(
        fs::read(&path).unwrap(),
        b"another application owns this file"
    );
    let mut unpicked = request("no-file-grant", "read_write");
    unpicked["path"] = json!(path);
    assert_eq!(
        invoke(&desktop.main, "sqlite_file_admit", unpicked).unwrap_err()["kind"],
        "stale"
    );
    let malformed = desktop.capture(&path, Intent::Open);
    let failure = invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&malformed, "read_only"),
    )
    .unwrap_err();
    assert_eq!(failure["kind"], "invalid");
    assert_eq!(failure["code"], 26);
    let discarded = desktop.capture(&path, Intent::Open);
    invoke(
        &desktop.main,
        "sqlite_file_forget",
        json!({"selectionId":discarded}),
    )
    .unwrap();
    assert_eq!(
        invoke(
            &desktop.main,
            "sqlite_file_admit",
            request(&discarded, "read_only")
        )
        .unwrap_err()["kind"],
        "stale"
    );
    assert_eq!(desktop.context()["state"], "disconnected");
}

#[cfg(unix)]
#[test]
fn replacing_an_opened_file_retires_its_session_and_requires_a_fresh_selection() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("inventory.sqlite3");
    Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE inventory (sku TEXT)")
        .unwrap();
    let token = desktop.capture(&path, Intent::Open);
    let args = request(&token, "read_only");
    let opened = invoke(&desktop.main, "sqlite_file_admit", args.clone()).unwrap();
    fs::rename(&path, data.path().join("previous.sqlite3")).unwrap();
    fs::write(&path, b"replacement").unwrap();
    let closed = desktop.context();
    assert_eq!(closed["state"], "sqlite_closed");
    assert_eq!(closed["receipt"], opened["receipt"]);
    assert_eq!(closed["error"]["kind"], "replaced");
    assert_eq!(
        invoke(&desktop.main, "sqlite_file_admit", args).unwrap(),
        closed
    );
    assert!(!tauri::async_runtime::block_on(
        desktop
            .app
            .state::<crate::workspaces::Workspaces>()
            .sole()
            .has_active(None)
    ));
    desktop.close(&opened["receipt"]["sessionId"]).unwrap();
    assert_eq!(fs::read(path).unwrap(), b"replacement");
}

#[test]
fn concurrent_creates_issue_one_active_receipt_and_preserve_the_winning_file() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("concurrent.sqlite");
    let first = request(&desktop.capture(&path, Intent::Create), "read_write");
    let second = request(&desktop.capture(&path, Intent::Create), "read_write");
    let barrier = std::sync::Barrier::new(2);
    let run = |args: &Value| {
        barrier.wait();
        invoke(&desktop.main, "sqlite_file_admit", args.clone())
    };
    let results = std::thread::scope(|scope| {
        let other = scope.spawn(|| run(&first));
        let main = run(&second);
        [other.join().unwrap(), main]
    });
    let winner = results.iter().position(Result::is_ok).unwrap();
    let receipt = &results[winner].as_ref().unwrap()["receipt"];
    assert_eq!(results[1 - winner].as_ref().unwrap_err()["kind"], "busy");
    assert_eq!(&desktop.context()["receipt"], receipt);
    let bytes = fs::read(&path).unwrap();
    desktop.close(&receipt["sessionId"]).unwrap();
    let pending = [&first, &second][1 - winner];
    assert_eq!(
        invoke(&desktop.main, "sqlite_file_admit", pending.clone()).unwrap_err()["kind"],
        "occupied"
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn native_non_unicode_choices_and_receipts_preserve_distinct_filenames() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let mut displays = Vec::new();
    for byte in [0xFE, 0xFF] {
        let name = [b'd', b'b', byte];
        let path = data.path().join(OsStr::from_bytes(&name));
        let choice = tauri::async_runtime::block_on(
            desktop
                .app
                .state::<crate::workspaces::Workspaces>()
                .sole()
                .capture_sqlite_file(
                    path.clone(),
                    desktop.private.path().to_owned(),
                    Intent::Create,
                ),
        )
        .unwrap();
        assert_eq!(choice.name, format!("\"db\\x{byte:02X}\""));
        assert!(choice.path.contains(&format!("\\x{byte:02X}")));
        // APFS accepts Unicode filenames. Linux supports these raw bytes on disk.
        #[cfg(target_os = "linux")]
        {
            let opened = invoke(
                &desktop.main,
                "sqlite_file_admit",
                request(&choice.selection_id, "read_write"),
            )
            .unwrap();
            let receipt = &opened["receipt"];
            assert_eq!(receipt["name"], choice.name);
            assert_eq!(receipt["path"], choice.path);
            assert!(path.is_file());
            desktop.close(&receipt["sessionId"]).unwrap();
        }
        displays.push(choice.path);
    }
    assert_ne!(displays[0], displays[1]);
}
