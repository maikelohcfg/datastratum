use super::DataMovement;
use crate::{
    profiles::Profiles,
    sqlserver::SqlServer,
    workbench_windows::{WorkbenchWindows, authorize},
    workspaces::{Shared, Workspaces, launch_pair, tests::call},
};
use datastratum_core::SqliteFileIntent;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};
use tauri::{
    App, Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use uuid::Uuid;

struct Desktop {
    private: tempfile::TempDir,
    app: App<MockRuntime>,
    window: WebviewWindow<MockRuntime>,
}

impl Desktop {
    fn open() -> Self {
        let private = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let first = launch_pair(&shared, None, None);
        let app = mock_builder()
            .manage(Profiles::new(private.path().to_owned()))
            .manage(Workspaces::new(shared, first))
            .manage(WorkbenchWindows::default())
            .manage(SqlServer::new(false))
            .manage(DataMovement::open(private.path()))
            .invoke_handler(authorize(tauri::generate_handler![
                crate::workspaces::workspaces_list,
                crate::workspaces::workspace_open,
                crate::workbench::sqlite_files::sqlite_file_admit,
                crate::data_movement::data_movement_review,
                crate::data_movement::data_movement_start,
                crate::data_movement::data_movement_status,
            ]))
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self {
            private,
            app,
            window,
        }
    }

    fn invoke(&self, command: &str, arguments: Value) -> Value {
        call(&self.window, None, command, arguments)
            .unwrap_or_else(|error| panic!("{command}: {error}"))
    }

    fn admit(&self, workspace: &Value, path: &Path, access: &str) -> Value {
        let scope = workspace.as_str().unwrap();
        let entry = self
            .app
            .state::<Workspaces>()
            .get_for("main", Uuid::parse_str(scope).unwrap())
            .unwrap();
        let selected = block_on(entry.workbench.capture_sqlite_file(
            path.to_owned(),
            self.private.path().to_owned(),
            SqliteFileIntent::Open,
        ))
        .unwrap();
        let opened = call(
            &self.window,
            Some(scope),
            "sqlite_file_admit",
            json!({
                "selectionId":selected.selection_id,"requestId":Uuid::new_v4(),"access":access,
            }),
        )
        .unwrap();
        json!({"workspaceId":workspace,"sessionId":opened["receipt"]["sessionId"]})
    }

    fn copy(&self, source: &Value, destination: &Value, table: Value) -> Value {
        let review = self.invoke(
            "data_movement_review",
            json!({"request":{
                "mode":"copy","source":source,"destination":destination,"sourceObjects":[],
                "tables":[table],
            }}),
        );
        assert_eq!(review["issues"], json!([]), "{review}");
        let args = json!({"reviewId":review["id"]});
        self.invoke("data_movement_start", args.clone());
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let receipt = self.invoke("data_movement_status", args.clone());
            if receipt["phase"] != "running" {
                return receipt;
            }
            assert!(Instant::now() < deadline, "{receipt}");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn sqlite_insert_missing_uses_native_equality_and_checks_the_complete_source() {
    let files = tempfile::tempdir().unwrap();
    let source_path = files.path().join("source.sqlite3");
    let destination_path = files.path().join("destination.sqlite3");
    let seed = Connection::open(&source_path).unwrap();
    seed.execute_batch(
        "CREATE TABLE incoming(id INTEGER PRIMARY KEY, tenant INTEGER NOT NULL, code TEXT NOT NULL, label TEXT NOT NULL);
         INSERT INTO incoming VALUES (1,7,'case','source case'),(2,7,'Pad ','source pad'),
            (3,8,'Case','different tenant'),(4,9,'keep','source label');
         CREATE TABLE repeated(id INTEGER PRIMARY KEY, tenant INTEGER NOT NULL, code TEXT NOT NULL, label TEXT NOT NULL);
         INSERT INTO repeated VALUES (1,7,'case','first');
         WITH RECURSIVE ids(id) AS (VALUES(2) UNION ALL SELECT id+1 FROM ids WHERE id<270)
           INSERT INTO repeated SELECT id,7,printf('other-%d',id),'filler' FROM ids;
         INSERT INTO repeated VALUES (271,7,'CASE','duplicate');",
    )
    .unwrap();
    drop(seed);
    let seed = Connection::open(&destination_path).unwrap();
    for (table, collation) in [
        ("sensitive", "BINARY"),
        ("folded", "NOCASE"),
        ("trimmed", "RTRIM"),
    ] {
        seed.execute_batch(&format!(
            "CREATE TABLE {table}(id INTEGER PRIMARY KEY, tenant INTEGER NOT NULL, code TEXT NOT NULL COLLATE {collation},
                label TEXT NOT NULL, UNIQUE (tenant,code));
             INSERT INTO {table} VALUES (901,7,'Case','local case'),(902,7,'Pad','local pad'),(903,9,'keep','local keep');",
        ))
        .unwrap();
    }
    drop(seed);

    let desktop = Desktop::open();
    let first = desktop.invoke("workspaces_list", json!({}))["keys"][0].clone();
    let second = desktop.invoke("workspace_open", json!({}));
    let source = desktop.admit(&first, &source_path, "read_only");
    let destination = desktop.admit(&second, &destination_path, "read_write");
    let transfer =
        |from, to| {
            desktop.copy(&source, &destination, json!({
        "source":{"schema":"main","name":from},"destination":{"schema":"main","name":to},
        "action":"copy","writeMode":"insert_missing","matchColumns":["tenant","code"],
    }))
        };
    let observe = Connection::open_with_flags(
        &destination_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let edit = Connection::open(&destination_path).unwrap();
    for (table, inserted, skipped, inserted_ids) in [
        ("sensitive", "3", "1", vec![1, 2, 3]),
        ("folded", "2", "2", vec![2, 3]),
        ("trimmed", "2", "2", vec![1, 3]),
    ] {
        let first = transfer("incoming", table);
        assert_eq!(first["phase"], "verified", "{first}");
        assert_eq!(first["tables"][0]["rowsInserted"], inserted, "{first}");
        assert_eq!(first["tables"][0]["rowsSkipped"], skipped, "{first}");
        assert_eq!(
            edit.execute(
                &format!("UPDATE {table} SET label='local edit after copy' WHERE id=3"),
                []
            )
            .unwrap(),
            1
        );
        let second = transfer("incoming", table);
        assert_eq!(second["phase"], "verified", "{second}");
        assert_eq!(second["tables"][0]["rowsInserted"], "0", "{second}");
        assert_eq!(second["tables"][0]["rowsUpdated"], "0", "{second}");
        assert_eq!(second["tables"][0]["rowsSkipped"], "4", "{second}");
        let mut rows = observe
            .prepare(&format!("SELECT id,label FROM {table} ORDER BY id"))
            .unwrap();
        let actual = rows
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let mut expected = inserted_ids
            .into_iter()
            .map(|id| {
                let label =
                    ["source case", "source pad", "local edit after copy"][(id - 1) as usize];
                (id, label.to_owned())
            })
            .collect::<Vec<_>>();
        expected.extend([
            (901, "local case".into()),
            (902, "local pad".into()),
            (903, "local keep".into()),
        ]);
        assert_eq!(actual, expected);
    }

    let duplicate = transfer("repeated", "folded");
    assert_eq!(duplicate["phase"], "failed", "{duplicate}");
    assert_eq!(duplicate["rowsCommitted"], "0", "{duplicate}");
    assert!(
        duplicate["message"]
            .as_str()
            .unwrap()
            .contains("same mapped match key"),
        "{duplicate}"
    );
    let count: i64 = observe
        .query_row("SELECT count(*) FROM folded", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 5);
}
