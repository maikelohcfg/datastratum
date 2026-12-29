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
            .manage(crate::sqlserver::SqlServer::new(false))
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
                crate::profile_commands::profiles_list,
                sqlite_files::sqlite_sample_open,
                crate::data_movement::data_movement_endpoints,
                crate::data_movement::data_movement_objects,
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
                crate::workspaces::workspace_close,
                crate::workbench::sqlite_catalog::sqlite_catalog_objects,
                crate::workbench::sqlite_catalog::sqlite_catalog_columns,
                crate::workbench::sqlite_catalog::sqlite_catalog_validate,
                crate::workbench::live_diagram::live_diagram_read,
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
fn native_sample_opens_only_for_its_workspace_and_supports_real_sqlite_tabs() {
    use std::time::{Duration, Instant};

    let desktop = Desktop::new();
    let window = &desktop.main;
    let registry = desktop.app.state::<crate::workspaces::Workspaces>();
    let workspace = registry.sole();
    let request = json!({"requestId":Uuid::new_v4()});
    let unrelated = WebviewWindowBuilder::new(&desktop.app, "unrelated", Default::default())
        .build()
        .unwrap();
    assert!(invoke(&unrelated, "sqlite_sample_open", request.clone()).is_err());
    assert_eq!(
        invoke(
            window,
            "sqlite_sample_open",
            json!({"requestId":"bad UUID"})
        )
        .unwrap_err()["kind"],
        "stale"
    );
    let profiles = || invoke(window, "profiles_list", json!({"after":null})).unwrap();
    assert_eq!(profiles(), json!([]));
    let opened = invoke(window, "sqlite_sample_open", request.clone()).unwrap();
    assert_eq!(profiles(), json!([]));
    let receipt = &opened["receipt"];
    let session = &receipt["sessionId"];
    assert_eq!(opened["state"], "sqlite");
    assert_eq!(receipt["requestId"], request["requestId"]);
    assert_eq!(receipt["name"], "Sample shop");
    assert_eq!(receipt["sample"], true);
    assert_eq!(receipt["created"], true);
    assert_eq!(receipt["access"], "read_write");
    assert_eq!(receipt["path"], "");
    assert!(!receipt["sqliteVersion"].as_str().unwrap().is_empty());
    let path = tauri::async_runtime::block_on(workspace.workbench.sqlite_sample_test_path());
    assert_eq!(
        receipt["sizeBytes"],
        path.metadata().unwrap().len().to_string()
    );
    assert_eq!(
        invoke(window, "sqlite_sample_open", request.clone()).unwrap(),
        opened
    );
    assert_eq!(
        invoke(
            window,
            "sqlite_sample_open",
            json!({"requestId":Uuid::new_v4()})
        )
        .unwrap_err()["kind"],
        "busy"
    );
    assert_eq!(invoke(window, "sqlite_file_admit", json!({"selectionId":receipt["selectionId"],"requestId":request["requestId"],"access":"read_write"})).unwrap_err()["kind"], "stale");

    assert_eq!(
        invoke(window, "data_movement_endpoints", json!({})).unwrap(),
        json!([])
    );
    assert!(
        invoke(
            window,
            "data_movement_objects",
            json!({"endpoint":{"workspaceId":workspace.key(),"sessionId":session}})
        )
        .is_err()
    );
    let catalog = invoke(
        window,
        "sqlite_catalog_objects",
        json!({"sessionId":session,"direction":"first"}),
    )
    .unwrap();
    let objects = catalog["objects"].as_array().unwrap();
    assert_eq!(
        objects
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["customers", "order_items", "orders", "products"]
    );
    let opened = invoke(window, "sqlite_table_open", json!({"sessionId":session,"pageId":catalog["pageId"],"objectId":objects[0]["objectId"],"requestId":Uuid::new_v4()})).unwrap();
    // The open reads no rows; the window reads them with a read token.
    assert_eq!(opened["needsRead"], true);
    let data = invoke(window, "sqlite_table_page", json!({"sessionId":session,"dataId":opened["dataId"],"version":opened["version"],"direction":"refresh","readToken":Uuid::new_v4().to_string()})).unwrap();
    assert_eq!(
        data["rows"][0]["values"][1],
        json!({"kind":"text","value":"Maya Chen"})
    );
    let orders = invoke(window, "sqlite_table_open", json!({"sessionId":session,"pageId":catalog["pageId"],"objectId":objects[2]["objectId"],"requestId":Uuid::new_v4()})).unwrap();
    let orders = invoke(window, "sqlite_table_page", json!({"sessionId":session,"dataId":orders["dataId"],"version":orders["version"],"direction":"refresh","readToken":Uuid::new_v4().to_string()})).unwrap();
    assert_eq!(orders["objectName"], "orders");
    assert_eq!(orders["access"], "read_write");
    assert_eq!(orders["columns"][2]["name"], "status");
    let grid = |snapshot: &Value, command: Value| {
        invoke(window, "sqlite_table_grid", json!({"sessionId":session,"dataId":snapshot["dataId"],"version":snapshot["version"],"command":command})).unwrap()
    };
    let filtered = grid(
        &orders,
        json!({"kind":"query","query":{
            "filters":[{"column":2,"operator":"eq","value":{"kind":"text","value":"Shipped"}}],
            "order":[{"column":0,"descending":false,"nullsFirst":false}],"limit":25
        }}),
    );
    let order_ids = |snapshot: &Value| {
        snapshot["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["values"][0]["value"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(order_ids(&filtered), [json!("101"), json!("103")]);
    let staged = grid(
        &filtered,
        json!({"kind":"stage","changes":[
            {"kind":"update","rowId":filtered["rows"][0]["rowId"],"fields":[{"column":3,"value":"2026-11-26"}]},
            {"kind":"update","rowId":filtered["rows"][1]["rowId"],"fields":[{"column":2,"value":"Processing"}]}
        ]}),
    );
    let reviewed = grid(&staged, json!({"kind":"review"}));
    assert_eq!(
        reviewed["batchReview"]["statements"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let committed = grid(
        &reviewed,
        json!({"kind":"apply","reviewId":reviewed["batchReview"]["id"]}),
    );
    assert_eq!(
        committed["batchReceipt"]["state"], "committed",
        "{committed}"
    );
    assert_eq!(committed["batchReceipt"]["affectedRows"], json!(["1", "1"]));
    // The commit drops the rows; the window reads them again with a read token.
    assert_eq!(committed["needsRead"], true);
    let committed = invoke(window, "sqlite_table_page", json!({"sessionId":session,"dataId":committed["dataId"],"version":committed["version"],"direction":"refresh","readToken":Uuid::new_v4().to_string()})).unwrap();
    assert_eq!(order_ids(&committed), [json!("101")]);
    assert_eq!(committed["rows"][0]["values"][3]["value"], "2026-11-26");

    let diagram = invoke(
        window,
        "live_diagram_read",
        json!({"source":{"engine":"sqlite","sessionId":session},
        "page":{"after":null,"search":"","includeSystemTables":false}}),
    )
    .unwrap();
    assert_eq!(diagram["database"], "Sample shop");
    let relationships = diagram["relationships"].as_array().unwrap();
    for (source, source_column, target) in [
        ("orders", "customer_id", "customers"),
        ("order_items", "order_id", "orders"),
        ("order_items", "product_id", "products"),
    ] {
        assert!(
            relationships
                .iter()
                .any(|relationship| relationship["source"]["name"] == source
                    && relationship["target"]["name"] == target
                    && relationship["pairs"] == json!([{"source":source_column,"target":"id"}])),
            "{diagram}"
        );
    }

    let editor = invoke(
        window,
        "sqlite_editor_open",
        json!({"sessionId":session,"requestId":Uuid::new_v4()}),
    )
    .unwrap();
    let mut editor_args = json!({"sessionId":session,"editorId":editor["editorId"]});
    let mut run = editor_args.clone();
    run["sql"] = json!(
        "UPDATE orders SET status='Processing' WHERE id=101; SELECT c.name,o.status FROM customers c JOIN orders o ON o.customer_id=c.id WHERE o.id=101;"
    );
    run["requestId"] = json!(Uuid::new_v4());
    run["start"] = json!(0);
    run["end"] = json!(0);
    run["scope"] = json!("all");
    invoke(window, "sqlite_editor_run", run).unwrap();
    let start = Instant::now();
    loop {
        let state = invoke(window, "sqlite_editor_status", editor_args.clone()).unwrap();
        if state["batch"]["active"] == false {
            editor_args["runId"] = state["batch"]["id"].clone();
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "sample query did not complete"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    editor_args["statement"] = json!(1);
    editor_args["page"] = json!(0);
    let page = invoke(window, "sqlite_editor_page", editor_args).unwrap();
    assert_eq!(
        page["page"]["rows"][0],
        json!([{"kind":"text","value":"Maya Chen"},{"kind":"text","value":"Processing"}])
    );

    assert_eq!(desktop.close(session).unwrap()["state"], "disconnected");
    assert!(!path.parent().unwrap().exists());
    assert_eq!(
        invoke(window, "sqlite_sample_open", request).unwrap_err()["kind"],
        "stale"
    );
    let another = invoke(
        window,
        "sqlite_sample_open",
        json!({"requestId":Uuid::new_v4()}),
    )
    .unwrap();
    assert_ne!(another["receipt"]["sessionId"], *session);
    let another_path =
        tauri::async_runtime::block_on(workspace.workbench.sqlite_sample_test_path());
    assert_ne!(another_path, path);
    assert_eq!(
        rusqlite::Connection::open(&another_path)
            .unwrap()
            .query_row("SELECT status FROM orders WHERE id=101", [], |row| row
                .get::<_, String>(
                0
            ))
            .unwrap(),
        "Shipped"
    );
    assert_eq!(desktop.close(session).unwrap_err()["kind"], "stale");
    tauri::async_runtime::block_on(registry.close_window("main"));
    assert!(!another_path.parent().unwrap().exists());
}

#[test]
fn sample_open_leaves_a_regular_database_untouched() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("real.sqlite");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE owned (x TEXT); INSERT INTO owned VALUES ('unchanged');")
        .unwrap();
    let bytes = fs::read(&path).unwrap();
    let picked = desktop.capture(&path, Intent::Open);
    let real = invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&picked, "read_write"),
    )
    .unwrap();
    assert_eq!(real["receipt"]["sample"], false);
    assert_eq!(
        invoke(
            &desktop.main,
            "sqlite_sample_open",
            json!({"requestId":Uuid::new_v4()})
        )
        .unwrap_err()["kind"],
        "busy"
    );
    assert_eq!(desktop.context(), real);
    assert_eq!(
        invoke(&desktop.main, "data_movement_endpoints", json!({})).unwrap()[0]["id"]["sessionId"],
        real["receipt"]["sessionId"]
    );
    desktop.close(&real["receipt"]["sessionId"]).unwrap();
    assert_eq!(fs::read(path).unwrap(), bytes);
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
