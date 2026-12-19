use super::{jobs::Gate, local};
use crate::{
    duckdb_source_ipc_tests::{native_writer, release_writer},
    editor_commands::test_invoke as invoke,
    sqlite_file_ipc_tests::Desktop,
};
use datastratum_core::{DuckdbSourceKind as Kind, ExportFormat, Value as Cell};
use datastratum_export::{ExportColumn, ExportWriter};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindowBuilder};
use tokio::sync::oneshot;
use uuid::Uuid;

fn id() -> String {
    Uuid::new_v4().to_string()
}
fn fixture(root: &Path, name: &str) -> PathBuf {
    let p = root.join(name);
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../fixtures/.local/files-duckdb")
            .join(name),
        &p,
    )
    .unwrap();
    p
}
fn product_export(path: &Path) {
    let column = |name: &str, oid, modifier, nullable| ExportColumn {
        name: name.into(),
        type_oid: oid,
        type_modifier: modifier,
        nullable,
    };
    let schema = vec![
        column("id", 23, -1, false),
        column("metric", 1700, 4 + (30 << 16) + 8, false),
        column("note", 25, -1, true),
    ];
    let mut writer = ExportWriter::new(
        fs::File::create_new(path).unwrap(),
        ExportFormat::Parquet,
        schema,
    )
    .unwrap();
    let a = vec![
        Cell::Int64("1".into()),
        Cell::Decimal("123456789012345.12345678".into()),
        Cell::Null,
    ];
    let b = vec![
        Cell::Int64("2".into()),
        Cell::Decimal("-0.00000001".into()),
        Cell::Text(String::new()),
    ];
    writer.write_page(&[a, b]).unwrap();
    assert_eq!(writer.finish().unwrap().rows, 2);
}

struct Workspace<'a> {
    desktop: &'a Desktop,
    id: String,
    opening: Value,
}
impl<'a> Workspace<'a> {
    fn open(desktop: &'a Desktop, def: Option<&str>) -> Self {
        let args = json!({"requestId":id(),"definitionId":def});
        let snap = invoke(&desktop.main, "analytics_open", args.clone()).unwrap();
        assert_eq!(
            invoke(&desktop.main, "analytics_open", args.clone()).unwrap(),
            snap
        );
        assert_eq!(snap["datasets"], json!([]));
        assert!(snap["job"].is_null() && snap["output"].is_null());
        let ws = Self {
            desktop,
            id: snap["workspaceId"].as_str().unwrap().into(),
            opening: args,
        };
        assert_eq!(
            desktop.context(),
            json!({"state":"analytics","workspaceId":ws.id})
        );
        ws
    }
    fn invoke(&self, cmd: &str, mut args: Value) -> Result<Value, Value> {
        args["workspaceId"] = json!(self.id);
        invoke(&self.desktop.main, cmd, args)
    }
    fn call(&self, cmd: &str, args: Value) -> Value {
        self.invoke(cmd, args).unwrap()
    }
    fn select(&self, path: &Path, kind: Kind) -> Value {
        let wb = self
            .desktop
            .app
            .state::<crate::workspaces::Workspaces>()
            .sole();
        tauri::async_runtime::block_on(async {
            let generation = wb.analytics_picker(&self.id, kind).await.unwrap();
            serde_json::to_value(
                wb.capture_analytics(
                    self.id.clone(),
                    kind,
                    generation,
                    path.to_owned(),
                    self.desktop.private.path().into(),
                )
                .await
                .unwrap(),
            )
            .unwrap()
        })
    }
    fn review(&self, sel: &Value, table: Option<&str>) -> Value {
        let table_id = table.map(|name| {
            sel["tables"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == name)
                .unwrap()["tableId"]
                .clone()
        });
        self.call(
            "analytics_review",
            json!({"selectionId":sel["selectionId"],"tableId":table_id}),
        )
    }
    fn wait(&self) -> Value {
        let deadline = Instant::now() + Duration::from_secs(25);
        while Instant::now() < deadline {
            let snap = self.call("analytics_status", json!({}));
            if !matches!(
                snap["job"]["state"].as_str(),
                Some("running" | "cancelling")
            ) {
                return snap;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("Analytics did not return a terminal job")
    }
    fn start_copy(&self, review: &Value, alias: &str) -> Value {
        let args = json!({"requestId":id(),"reviewId":review["reviewId"],"alias":alias});
        self.call("analytics_copy", args.clone());
        args
    }
    fn copy(&self, path: &Path, kind: Kind, table: Option<&str>, alias: &str) -> Value {
        let review = self.review(&self.select(path, kind), table);
        assert_eq!(review["schemaMatches"], true);
        assert_eq!(review["fits"], true, "{review}");
        let args = self.start_copy(&review, alias);
        let settled = self.wait();
        assert_eq!(settled["job"]["state"], "completed", "{settled}");
        assert_eq!(self.call("analytics_copy", args), settled);
        settled
    }
    fn gate(&self, before: bool) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, wait) = oneshot::channel();
        let (release, done) = oneshot::channel();
        let wb = self
            .desktop
            .app
            .state::<crate::workspaces::Workspaces>()
            .sole();
        tauri::async_runtime::block_on(async {
            let mut state = wb.state.lock().await;
            local(&mut state, &self.id).unwrap().receipt_gate = Some(Gate {
                before,
                entered,
                release: done,
            });
        });
        (wait, release)
    }
    fn close(&self) {
        self.call("analytics_close", json!({}));
        self.call("analytics_close", json!({}));
    }
}
#[test]
#[ignore = "requires project DuckDB 1.4.2 fixtures"]
fn exported_parquet_and_base_table_join_exactly_then_reopen_without_grants() {
    // Workspaces opened from now on in this process are files in a private folder.
    let workspaces =
        std::env::temp_dir().join(format!("datastratum-analytics-{}", std::process::id()));
    datastratum_duckdb::resources::configure_analytics(datastratum_duckdb::resources::Analytics {
        root: workspaces,
        memory_bytes: 512 << 20,
        threads: 1,
        disk_budget_bytes: 1 << 30,
    });
    let desktop = Desktop::new();
    let root = tempfile::tempdir().unwrap();
    let db = fixture(root.path(), "analytics.duckdb");
    let pq = root.path().join("private-export-name.parquet");
    product_export(&pq);
    let ws = Workspace::open(&desktop, None);
    let second = WebviewWindowBuilder::new(&desktop.app, "secondary", Default::default())
        .build()
        .unwrap();
    assert!(invoke(&second, "analytics_status", json!({"workspaceId":ws.id})).is_err());
    ws.copy(
        &db,
        Kind::Database,
        Some("materialized_customers"),
        "regions",
    );
    let (writer, available) = native_writer(&db);
    assert!(available);
    release_writer(writer);
    let copied = ws.copy(&pq, Kind::Parquet, None, "samples");
    // The copy reports its rows, the disk it took and the workspace's use of its budget.
    assert_eq!(
        copied["job"]["copiedRows"], copied["datasets"][1]["rows"],
        "{copied}"
    );
    assert!(copied["datasets"][1]["storedBytes"].is_string(), "{copied}");
    assert_eq!(copied["storage"]["budgetBytes"], "1073741824", "{copied}");
    assert_ne!(copied["storage"]["usedBytes"], "0", "{copied}");
    let moved_db = db.with_file_name("moved.duckdb");
    fs::rename(&db, &moved_db).unwrap();
    let moved_pq = pq.with_file_name("moved.parquet");
    fs::rename(&pq, &moved_pq).unwrap();
    let config = json!({"leftKey":"id","rightKey":"id","group":"region","measure":"metric"});
    let join = json!({"requestId":id(),"config":config});
    ws.call("analytics_join", join.clone());
    let snap = ws.wait();
    assert_eq!(snap["job"]["state"], "completed", "{snap}");
    let chart = &snap["output"]["chartRows"];
    assert_eq!(chart[0][1]["value"], "123456789012345.12345678");
    assert_eq!(chart[1][1]["value"], "-0.00000001");
    assert_eq!(snap["output"]["joinedRows"].as_array().unwrap().len(), 2);
    assert_eq!(ws.call("analytics_join", join.clone()), snap);
    let save = json!({"requestId":id(),"jobId":join["requestId"],"name":"Totals by region"});
    let def = ws.call("analytics_save", save.clone());
    assert_eq!(ws.call("analytics_save", save), def);
    let disk = rusqlite::Connection::open(desktop.private.path().join("analytics.sqlite")).unwrap();
    let sql: String = disk
        .query_row("SELECT chart_sql FROM definitions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sql, snap["output"]["chartSql"]);
    let db_bytes = fs::read(desktop.private.path().join("analytics.sqlite")).unwrap();
    for marker in [
        "private-export-name",
        "123456789012345.12345678",
        ws.id.as_str(),
    ] {
        assert!(
            !db_bytes
                .windows(marker.len())
                .any(|w| w == marker.as_bytes())
        );
    }
    // Stored text is for display. Reopening reconstructs from a typed schema and configuration.
    disk.execute(
        "UPDATE definitions SET chart_sql='invalid archived statement text'",
        [],
    )
    .unwrap();
    let journal =
        rusqlite::Connection::open(desktop.private.path().join("activity.sqlite")).unwrap();
    let operation: (String, String) = journal
        .query_row(
            "SELECT action,state FROM operation WHERE id=?1",
            [join["requestId"].as_str().unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(operation, ("analytics_join".into(), "completed".into()));
    ws.close();
    assert_eq!(desktop.context()["state"], "disconnected");
    assert_eq!(
        invoke(&desktop.main, "analytics_open", ws.opening.clone()).unwrap_err()["kind"],
        "stale"
    );
    assert_eq!(
        invoke(&desktop.main, "analytics_definitions", json!({})).unwrap(),
        json!([def.clone()])
    );
    let restored = Workspace::open(&desktop, Some(def["id"].as_str().unwrap()));
    assert_ne!(restored.id, ws.id);
    ws.close();
    assert!(restored.invoke("analytics_join", join).is_err());
    let select = restored.select(&moved_db, Kind::Database);
    let wrong = restored.review(&select, Some("type_samples"));
    assert_eq!(wrong["schemaMatches"], false);
    assert!(
        restored
            .invoke(
                "analytics_copy",
                json!({"requestId":id(),"alias":"regions","reviewId":wrong["reviewId"]})
            )
            .is_err()
    );
    let right = restored.review(&select, Some("materialized_customers"));
    restored.start_copy(&right, "regions");
    assert_eq!(restored.wait()["job"]["state"], "completed");
    restored.copy(&moved_pq, Kind::Parquet, None, "samples");
    restored.call("analytics_join", json!({"requestId":id(),"config":config}));
    assert_eq!(restored.wait()["output"]["chartRows"], *chart);
    restored.close();
}
#[test]
#[ignore = "requires project DuckDB 1.4.2 fixtures"]
fn source_replacement_cancellation_and_completion_race_preserve_prior_results() {
    let desktop = Desktop::new();
    let root = tempfile::tempdir().unwrap();
    let db = fixture(root.path(), "analytics.duckdb");
    let pq = fixture(root.path(), "samples.parquet");
    let ws = Workspace::open(&desktop, None);
    ws.copy(
        &db,
        Kind::Database,
        Some("materialized_customers"),
        "regions",
    );
    let review = ws.review(&ws.select(&pq, Kind::Parquet), None);
    let old = pq.with_file_name("original.parquet");
    fs::rename(&pq, &old).unwrap();
    fs::copy(&old, &pq).unwrap();
    let stale_copy = ws.start_copy(&review, "samples");
    let failed = ws.wait();
    assert_eq!(failed["job"]["state"], "failed", "{failed}");
    assert_eq!(failed["datasets"].as_array().unwrap().len(), 1);
    for (before, outcome, count) in [(true, "cancelled", 1), (false, "completed", 2)] {
        let review = ws.review(&ws.select(&pq, Kind::Parquet), None);
        let (entered, release) = ws.gate(before);
        let job = ws.start_copy(&review, "samples");
        tauri::async_runtime::block_on(entered).unwrap();
        assert!(
            ws.invoke("analytics_cancel", json!({"jobId":id()}))
                .is_err()
        );
        assert!(ws.invoke("analytics_copy", stale_copy.clone()).is_err());
        assert_eq!(
            ws.call("analytics_cancel", json!({"jobId":job["requestId"]}))["job"]["state"],
            "cancelling"
        );
        release.send(()).unwrap();
        let actual = ws.wait();
        assert_eq!(actual["job"]["state"], outcome, "{actual}");
        assert_eq!(actual["datasets"].as_array().unwrap().len(), count);
    }
    ws.close();
}

#[test]
fn picker_grants_cannot_release_another_readers_lock_or_cross_workspace_boundaries() {
    use crate::duckdb_source_ipc_tests::capture;
    use datastratum_core::SqliteFileIntent;

    let desktop = Desktop::new();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("lock.duckdb");
    let (created, opened) = native_writer(&path);
    assert!(opened);
    release_writer(created);

    let old_duck = capture(&desktop, &path, Kind::Database);
    let old_sqlite = desktop.capture(&path, SqliteFileIntent::Open);
    let workspace = Workspace::open(&desktop, None);
    let selected = workspace.select(&path, Kind::Database);
    let host = desktop.app.state::<crate::workspaces::Workspaces>().sole();
    let replaced =
        tauri::async_runtime::block_on(host.analytics_picker(&workspace.id, Kind::Database))
            .unwrap();
    let current = workspace.select(&path, Kind::Database);
    let stale = tauri::async_runtime::block_on(host.capture_analytics(
        workspace.id.clone(),
        Kind::Database,
        replaced,
        path.clone(),
        desktop.private.path().into(),
    ));
    assert!(stale.is_err());
    workspace.call(
        "analytics_release",
        json!({"selectionId":selected["selectionId"]}),
    );
    invoke(
        &desktop.main,
        "duckdb_source_release",
        json!({"selectionId":old_duck}),
    )
    .unwrap();
    invoke(
        &desktop.main,
        "sqlite_file_forget",
        json!({"selectionId":old_sqlite}),
    )
    .unwrap();
    let (locked, opened) = native_writer(&path);
    assert!(!opened);
    release_writer(locked);

    workspace.call(
        "analytics_release",
        json!({"selectionId":current["selectionId"]}),
    );
    let (writer, opened) = native_writer(&path);
    assert!(opened);
    release_writer(writer);
    workspace.close();
    assert!(workspace.invoke("analytics_status", json!({})).is_err());
}
