use crate::{
    editor_commands::test_invoke as invoke,
    sqlite_file_ipc_tests::{Desktop, request},
};
use datastratum_core::SqliteFileIntent;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::Path;
use tauri::WebviewWindowBuilder;

fn connect(desktop: &Desktop, path: &Path) -> Value {
    let grant = desktop.capture(path, SqliteFileIntent::Open);
    invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&grant, "read_only"),
    )
    .unwrap()["receipt"]["sessionId"]
        .clone()
}
fn objects(
    desktop: &Desktop,
    session: &Value,
    page: &Value,
    direction: &str,
) -> Result<Value, Value> {
    invoke(
        &desktop.main,
        "sqlite_catalog_objects",
        json!({"sessionId":session,"pageId":page,"direction":direction}),
    )
}
fn columns(
    desktop: &Desktop,
    session: &Value,
    page: &Value,
    object: &Value,
    prior: &Value,
    direction: &str,
) -> Result<Value, Value> {
    invoke(
        &desktop.main,
        "sqlite_catalog_columns",
        json!({"sessionId":session,"pageId":page,"objectId":object,"columnsPageId":prior,"direction":direction}),
    )
}

#[test]
fn catalog_pages_and_object_grants_belong_to_one_admitted_file() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("inventory.sqlite3");
    let writer = Connection::open(&path).unwrap();
    let wide = (0..52)
        .map(|i| format!("c{i:02} TEXT"))
        .collect::<Vec<_>>()
        .join(",");
    writer.execute_batch(&format!("CREATE TABLE inventory ({wide}) STRICT; CREATE VIEW inventory_view AS SELECT c00 FROM inventory;")).unwrap();
    for i in 0..26 {
        writer
            .execute_batch(&format!("CREATE TABLE stock{i:02}(id INTEGER PRIMARY KEY)"))
            .unwrap();
    }
    let session = connect(&desktop, &path);
    let other = WebviewWindowBuilder::new(&desktop.app, "another-window", Default::default())
        .build()
        .unwrap();
    assert!(
        invoke(
            &other,
            "sqlite_catalog_objects",
            json!({"sessionId":session,"direction":"first"})
        )
        .is_err()
    );
    let first = objects(&desktop, &session, &Value::Null, "first").unwrap();
    assert_eq!(first["objects"].as_array().unwrap().len(), 25);
    let listed = &first["objects"][0];
    assert_eq!(listed["name"], "inventory");
    assert_eq!(listed["strict"], true);
    let page = &first["pageId"];
    let object = &listed["objectId"];
    assert_eq!(
        columns(
            &desktop,
            &session,
            page,
            &json!("inventory"),
            &Value::Null,
            "first"
        )
        .unwrap_err()["kind"],
        "stale"
    );
    let first_columns = columns(&desktop, &session, page, object, &Value::Null, "first").unwrap();
    assert_eq!(first_columns["columns"].as_array().unwrap().len(), 50);
    assert_eq!(first_columns["columns"][0]["declaredType"], "TEXT");
    let last_columns = columns(
        &desktop,
        &session,
        page,
        object,
        &first_columns["columnsPageId"],
        "next",
    )
    .unwrap();
    assert_eq!(last_columns["offset"], 50);
    assert_eq!(last_columns["columns"][1]["name"], "c51");
    assert_eq!(
        columns(
            &desktop,
            &session,
            page,
            object,
            &first_columns["columnsPageId"],
            "next"
        )
        .unwrap_err()["kind"],
        "stale"
    );
    let previous = columns(
        &desktop,
        &session,
        page,
        object,
        &last_columns["columnsPageId"],
        "previous",
    )
    .unwrap();
    assert_eq!(previous["columns"], first_columns["columns"]);
    let next = objects(&desktop, &session, page, "next").unwrap();
    assert_eq!(next["offset"], 25);
    assert_eq!(next["objects"].as_array().unwrap().len(), 3);
    assert_eq!(
        columns(&desktop, &session, page, object, &Value::Null, "first").unwrap_err()["kind"],
        "stale"
    );
    let back = objects(&desktop, &session, &next["pageId"], "previous").unwrap();
    assert_ne!(back["pageId"], *page);
    let inventory = |page: &Value, direction: &str| {
        invoke(
            &desktop.main,
            "sqlite_catalog_objects",
            json!({"sessionId":session,"pageId":page,"direction":direction,"inventory":true}),
        )
    };
    let start = inventory(&Value::Null, "first").unwrap();
    let end = inventory(&start["pageId"], "next").unwrap();
    assert_eq!(end["offset"], 25);
    assert_eq!(
        columns(
            &desktop,
            &session,
            &start["pageId"],
            &start["objects"][0]["objectId"],
            &Value::Null,
            "first",
        )
        .unwrap()["columns"][0]["name"],
        "c00"
    );
    assert_eq!(
        inventory(&start["pageId"], "next").unwrap_err()["kind"],
        "stale"
    );
    inventory(&Value::Null, "first").unwrap();
    assert_eq!(
        columns(
            &desktop,
            &session,
            &end["pageId"],
            &end["objects"][0]["objectId"],
            &Value::Null,
            "first",
        )
        .unwrap_err()["kind"],
        "stale"
    );
    desktop.close(&session).unwrap();
    let reopened = connect(&desktop, &path);
    assert_ne!(reopened, session);
    assert_eq!(
        objects(&desktop, &session, &Value::Null, "first").unwrap_err()["kind"],
        "closed"
    );
    assert_eq!(
        columns(
            &desktop,
            &reopened,
            &back["pageId"],
            &back["objects"][0]["objectId"],
            &Value::Null,
            "first"
        )
        .unwrap_err()["kind"],
        "stale"
    );
}

#[test]
fn changed_and_locked_schemas_are_reported_and_metadata_reads_do_not_change_the_file() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("stock.sqlite3");
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch("CREATE TABLE stock(a TEXT, b INT, remaining INT GENERATED ALWAYS AS (b+1) STORED, PRIMARY KEY(a,b)) STRICT, WITHOUT ROWID;").unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let session = connect(&desktop, &path);
    let first = objects(&desktop, &session, &Value::Null, "first").unwrap();
    let page = &first["pageId"];
    let obj = &first["objects"][0];
    assert_eq!(obj["withoutRowid"], true);
    let metadata = columns(
        &desktop,
        &session,
        page,
        &obj["objectId"],
        &Value::Null,
        "first",
    )
    .unwrap();
    assert_eq!(metadata["columns"][0]["pkPosition"], 1);
    assert_eq!(metadata["columns"][1]["pkPosition"], 2);
    assert_eq!(metadata["columns"][2]["kind"], "generated_stored");
    assert_eq!(bytes, std::fs::read(&path).unwrap());
    let validate = || {
        invoke(
            &desktop.main,
            "sqlite_catalog_validate",
            json!({"sessionId":session,"pageId":page}),
        )
    };
    assert_eq!(validate().unwrap(), first["schemaVersion"]);
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let busy = columns(
        &desktop,
        &session,
        page,
        &obj["objectId"],
        &Value::Null,
        "first",
    )
    .unwrap_err();
    assert_eq!(busy["kind"], "busy");
    assert_eq!(busy["code"], 5);
    writer
        .execute_batch("ROLLBACK; ALTER TABLE stock ADD COLUMN tag TEXT;")
        .unwrap();
    assert_eq!(
        columns(
            &desktop,
            &session,
            page,
            &obj["objectId"],
            &Value::Null,
            "first"
        )
        .unwrap_err()["kind"],
        "changed"
    );
    assert_eq!(
        columns(
            &desktop,
            &session,
            page,
            &obj["objectId"],
            &Value::Null,
            "first"
        )
        .unwrap_err()["kind"],
        "stale"
    );
    let fresh = objects(&desktop, &session, &Value::Null, "first").unwrap();
    let validate_fresh = || {
        invoke(
            &desktop.main,
            "sqlite_catalog_validate",
            json!({"sessionId":session,"pageId":fresh["pageId"]}),
        )
    };
    assert_eq!(validate_fresh().unwrap(), fresh["schemaVersion"]);
    writer
        .execute_batch("CREATE VIEW inventory AS SELECT tag FROM stock")
        .unwrap();
    assert_eq!(validate_fresh().unwrap_err()["kind"], "changed");
    assert_eq!(validate_fresh().unwrap_err()["kind"], "stale");
    assert_ne!(fresh["schemaVersion"], first["schemaVersion"]);
    assert_eq!(fresh["objects"][0]["columnCount"], 4);
}

#[cfg(unix)]
#[test]
fn catalog_detects_file_replacement_before_returning_metadata() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("live.db");
    Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE original(id)")
        .unwrap();
    let session = connect(&desktop, &path);
    let page = objects(&desktop, &session, &Value::Null, "first").unwrap();
    std::fs::rename(&path, data.path().join("old.db")).unwrap();
    Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE replacement(id)")
        .unwrap();
    let problem = columns(
        &desktop,
        &session,
        &page["pageId"],
        &page["objects"][0]["objectId"],
        &Value::Null,
        "first",
    )
    .unwrap_err();
    assert_eq!(problem["kind"], "closed");
    assert_eq!(desktop.context()["state"], "sqlite_closed");
}
