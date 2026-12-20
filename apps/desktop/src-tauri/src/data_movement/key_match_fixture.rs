use super::DataMovement;
use crate::{
    duckdb_source_ipc_tests::packaged_library,
    native_entry::EntryChoice,
    profiles::{Profiles, id},
    sqlserver::SqlServer,
    workbench_windows::{WorkbenchWindows, authorize},
    workspaces::{Shared, Workspaces, launch_pair, tests::call},
};
use datastratum_core::{
    DuckdbSourceKind, ProfileEngine, ProfileStorage, ProfileTransport, SqliteFileIntent,
    WorkbenchContext,
};
use datastratum_credentials::SecretValue;
use datastratum_postgres::PageLimits;
use datastratum_profiles::SelectedCa;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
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
                crate::workbench::duckdb_sources::workbench_disconnect,
                crate::workbench::sqlite_files::sqlite_file_admit,
                crate::workbench::duckdb_sources::duckdb_source_open,
                crate::data_movement::data_movement_review,
                crate::data_movement::data_movement_start,
                crate::data_movement::data_movement_status,
            ]))
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        crate::workbench_windows::page_loaded(app.handle(), "main");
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

    fn admit_duckdb(&self, workspace: &Value, path: &Path, kind: DuckdbSourceKind) -> Value {
        let scope = workspace.as_str().unwrap();
        let entry = self
            .app
            .state::<Workspaces>()
            .get_for("main", Uuid::parse_str(scope).unwrap())
            .unwrap();
        let selected = block_on(async {
            let stamp = entry.workbench.duck_picker_generation().await;
            entry
                .workbench
                .capture_duck_source(path.to_owned(), self.private.path().to_owned(), kind, stamp)
                .await
        })
        .unwrap();
        let writable = kind == DuckdbSourceKind::Database;
        let opened = call(
            &self.window,
            Some(scope),
            "duckdb_source_open",
            json!({"selectionId":selected.selection_id,"requestId":Uuid::new_v4(),"writable":writable}),
        ).unwrap();
        assert_eq!(opened["receipt"]["writable"], writable, "{opened}");
        json!({"workspaceId":workspace,"sessionId":opened["receipt"]["sessionId"]})
    }

    fn disconnect(&self, endpoint: &Value) {
        let closed = call(
            &self.window,
            endpoint["workspaceId"].as_str(),
            "workbench_disconnect",
            json!({"sessionId":endpoint["sessionId"]}),
        )
        .unwrap();
        assert_eq!(closed["state"], "disconnected", "{closed}");
    }

    /// Connect the PostgreSQL fixture from `PG*` as a saved session profile and
    /// run `setup` on it before the workbench takes the connection.
    async fn connect_postgres(&self, workspace: &Value, setup: &[String]) -> Value {
        let scope = Uuid::parse_str(workspace.as_str().unwrap()).unwrap();
        let entry = self
            .app
            .state::<Workspaces>()
            .get_for("main", scope)
            .unwrap();
        let profiles = self.app.state::<Profiles>();
        let owner = profiles
            .run(|registry| {
                let draft =
                    registry.open_engine_for("main", None, Some(ProfileEngine::Postgresql))?;
                let draft_id = id(&draft.draft_id)?;
                let mut fields = draft.fields;
                fields.name = "PostgreSQL temporal fixture".into();
                fields.host = env::var("PGHOST").unwrap();
                fields.port = env::var("PGPORT").unwrap().parse().unwrap();
                fields.database = env::var("PGDATABASE").unwrap();
                fields.username = env::var("PGUSER").unwrap();
                fields.transport = Some(ProfileTransport::Plain);
                fields.storage = ProfileStorage::Session;
                registry.accept_entry(
                    draft_id,
                    fields.clone(),
                    Some(EntryChoice {
                        secret: SecretValue::new(env::var("PGPASSWORD").unwrap().into_bytes()),
                        storage: ProfileStorage::Session,
                    }),
                )?;
                let saved = registry.save(draft_id, fields)?;
                Ok((id(saved.profile_id.as_deref().unwrap())?, saved.revision))
            })
            .await
            .unwrap();
        let material = profiles
            .run(move |registry| registry.saved_material(owner))
            .await
            .unwrap();
        let fields = material.fields.clone();
        let mut live = material.connect(None).await.unwrap();
        for statement in setup {
            live.session
                .operation()
                .unwrap()
                .run(statement, &[], PageLimits::default(), |_| {
                    std::future::ready(Ok(()))
                })
                .await
                .unwrap();
        }
        let WorkbenchContext::Connected { target } = entry
            .workbench
            .connect_saved(live, owner, fields, &profiles)
            .await
            .unwrap()
        else {
            panic!("PostgreSQL fixture did not connect");
        };
        json!({"workspaceId":workspace,"sessionId":target.session_id})
    }

    /// Connects the workspace and a separate session as the runner's login named by
    /// `user`: `DS_SQLSERVER_FIXTURE_USER` (limited) or `DS_SQLSERVER_FIXTURE_OWNER_USER`
    /// (the fixture database's owner).
    async fn connect_sqlserver(
        &self,
        workspace: &Value,
        user: &str,
    ) -> (Value, datastratum_sqlserver::Session) {
        let scope = Uuid::parse_str(workspace.as_str().unwrap()).unwrap();
        let entry = self
            .app
            .state::<Workspaces>()
            .get_for("main", scope)
            .unwrap();
        let profiles = self.app.state::<Profiles>();
        let username = env::var(user).unwrap();
        let owner = profiles
            .run(|registry| {
                let draft =
                    registry.open_engine_for("main", None, Some(ProfileEngine::Sqlserver))?;
                let draft_id = id(&draft.draft_id)?;
                let mut fields = draft.fields;
                fields.name = "SQL Server large value fixture".into();
                fields.host = "localhost".into();
                fields.port = env::var("DS_SQLSERVER_FIXTURE_PORT")
                    .unwrap()
                    .parse()
                    .unwrap();
                fields.database = "datastratum_driver_fixture".into();
                fields.username = username;
                fields.storage = ProfileStorage::Session;
                let ca = PathBuf::from(env::var_os("DS_SQLSERVER_FIXTURE_CA_FILE").unwrap());
                let fields = registry
                    .select_ca(draft_id, fields, SelectedCa::read(&ca).unwrap())?
                    .fields;
                let password =
                    fs::read_to_string(env::var_os("DS_SQLSERVER_FIXTURE_PASSWORD_FILE").unwrap())
                        .unwrap();
                registry.accept_entry(
                    draft_id,
                    fields.clone(),
                    Some(EntryChoice {
                        secret: SecretValue::new(
                            password.trim_end_matches(['\r', '\n']).as_bytes().to_vec(),
                        ),
                        storage: ProfileStorage::Session,
                    }),
                )?;
                let saved = registry.save(draft_id, fields)?;
                Ok((id(saved.profile_id.as_deref().unwrap())?, saved.revision))
            })
            .await
            .unwrap();
        let material = profiles
            .run(move |registry| registry.saved_material(owner))
            .await
            .unwrap();
        let fields = material.fields.clone();
        let connection = material.connect_sqlserver().await.unwrap();
        let WorkbenchContext::Connected { target } = entry
            .workbench
            .connect_sqlserver(connection, owner, fields, &profiles)
            .await
            .unwrap()
        else {
            panic!("SQL Server fixture did not connect");
        };
        let material = profiles
            .run(move |registry| registry.saved_material(owner))
            .await
            .unwrap();
        let observer = material.connect_sqlserver().await.unwrap();
        (
            json!({"workspaceId":workspace,"sessionId":target.session_id}),
            observer,
        )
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

#[test]
fn sqlite_insert_missing_copies_large_values_and_preserves_destination_edits() {
    let files = tempfile::tempdir().unwrap();
    let source_path = files.path().join("source.sqlite3");
    let destination_path = files.path().join("destination.sqlite3");
    let source = Connection::open(&source_path).unwrap();
    let destination = Connection::open(&destination_path).unwrap();
    for connection in [&source, &destination] {
        connection.execute_batch(
            "CREATE TABLE payloads(id INTEGER PRIMARY KEY, label TEXT NOT NULL, payload BLOB NOT NULL);"
        ).unwrap();
    }
    let label = "λ📦Z".repeat(149_796) + "end ";
    let payload = [0_u8, 255, 128, 165].repeat(262_144);
    for id in [1, 2] {
        source
            .execute(
                "INSERT INTO payloads VALUES (?1, ?2, ?3)",
                rusqlite::params![id, label, payload],
            )
            .unwrap();
    }
    drop(source);
    drop(destination);

    let desktop = Desktop::open();
    let first = desktop.invoke("workspaces_list", json!({}))["keys"][0].clone();
    let second = desktop.invoke("workspace_open", json!({}));
    let source = desktop.admit(&first, &source_path, "read_only");
    let destination = desktop.admit(&second, &destination_path, "read_write");
    let transfer = || {
        desktop.copy(
            &source,
            &destination,
            json!({
                "source":{"schema":"main","name":"payloads"},
                "destination":{"schema":"main","name":"payloads"},
                "action":"copy","writeMode":"insert_missing","matchColumns":["id"],
            }),
        )
    };
    let first = transfer();
    assert_eq!(first["phase"], "verified", "{first}");
    assert_eq!(first["tables"][0]["rowsInserted"], "2", "{first}");
    let edit = Connection::open(&destination_path).unwrap();
    assert_eq!(
        edit.execute(
            "UPDATE payloads SET label='sqlite-local edit', payload=X'00FC'
             WHERE id=1 AND CAST(label AS BLOB)=CAST(?1 AS BLOB) AND payload=?2",
            rusqlite::params![label, payload],
        )
        .unwrap(),
        1
    );
    let second = transfer();
    assert_eq!(second["phase"], "verified", "{second}");
    assert_eq!(second["tables"][0]["rowsInserted"], "0", "{second}");
    assert_eq!(second["tables"][0]["rowsUpdated"], "0", "{second}");
    assert_eq!(second["tables"][0]["rowsSkipped"], "2", "{second}");

    let observe = Connection::open_with_flags(
        &destination_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let observed: (i64, i64) = observe
        .query_row(
            "SELECT count(*), sum(
                (id=1 AND label='sqlite-local edit' AND payload=X'00FC') OR
                (id=2 AND length(CAST(label AS BLOB))=1048576 AND length(payload)=1048576
                 AND CAST(label AS BLOB)=CAST(?1 AS BLOB) AND payload=?2)) FROM payloads",
            rusqlite::params![label, payload],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(observed, (2, 2));
}

fn duckdb_sql(path: &Path, sql: &str) {
    let result = Command::new(if cfg!(windows) { "python" } else { "python3" })
        .arg("-c")
        .arg(
            r#"
import ctypes as c, os, sys
if os.name == "posix":
    os.umask(0o077)
lib = c.CDLL(sys.argv[1])
ptr = c.c_void_p
db, connection = ptr(), ptr()
lib.duckdb_open.argtypes = [c.c_char_p, c.POINTER(ptr)]
lib.duckdb_connect.argtypes = [ptr, c.POINTER(ptr)]
lib.duckdb_query.argtypes = [ptr, c.c_char_p, ptr]
lib.duckdb_disconnect.argtypes = [c.POINTER(ptr)]
lib.duckdb_close.argtypes = [c.POINTER(ptr)]
assert lib.duckdb_open(os.fsencode(sys.argv[2]), c.byref(db)) == 0
assert lib.duckdb_connect(db, c.byref(connection)) == 0
try:
    assert lib.duckdb_query(connection, sys.argv[3].encode(), None) == 0, sys.argv[3]
finally:
    lib.duckdb_disconnect(c.byref(connection))
    lib.duckdb_close(c.byref(db))
"#,
        )
        .arg(packaged_library())
        .arg(path)
        .arg(sql)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn duckdb_and_parquet_move_large_values_with_exact_integer_columns() {
    const SERIAL: i64 = 9_007_199_254_740_993;
    const TABLE: &str = "CREATE TABLE payloads(
        id INTEGER PRIMARY KEY, serial INTEGER NOT NULL, label TEXT NOT NULL, payload BLOB NOT NULL
    );";
    #[cfg(unix)]
    let files = {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    };
    #[cfg(not(unix))]
    let files = tempfile::tempdir().unwrap();
    let sqlite_path = files.path().join("source.sqlite3");
    let return_path = files.path().join("return.sqlite3");
    let duckdb_path = files.path().join("destination.duckdb");
    let parquet_path = files.path().join("payloads.parquet");
    let label = "λ📦Z".repeat(149_796) + "end ";
    let payload = [0_u8, 255, 128, 165].repeat(262_144);
    let seed = Connection::open(&sqlite_path).unwrap();
    seed.execute_batch(TABLE).unwrap();
    for id in [1, 2] {
        seed.execute(
            "INSERT INTO payloads VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![id, SERIAL, label, payload],
        )
        .unwrap();
    }
    drop(seed);
    let edit = Connection::open(&return_path).unwrap();
    edit.execute_batch(TABLE).unwrap();
    edit.execute_batch(&TABLE.replace("payloads", "parquet_rows"))
        .unwrap();
    duckdb_sql(
        &duckdb_path,
        "CREATE TABLE payloads(id BIGINT PRIMARY KEY, serial BIGINT NOT NULL, label VARCHAR NOT NULL, payload BLOB NOT NULL)",
    );

    let desktop = Desktop::open();
    let first = desktop.invoke("workspaces_list", json!({}))["keys"][0].clone();
    let second = desktop.invoke("workspace_open", json!({}));
    let third = desktop.invoke("workspace_open", json!({}));
    let source = desktop.admit(&first, &sqlite_path, "read_only");
    let duck = desktop.admit_duckdb(&second, &duckdb_path, DuckdbSourceKind::Database);
    let returned = desktop.admit(&third, &return_path, "read_write");
    let transfer =
        |source: &Value, from: &str, destination: &Value, to: &str, inserted, skipped| {
            let receipt = desktop.copy(source, destination, json!({
            "source":{"schema":"main","name":from},"destination":{"schema":"main","name":to},
            "action":"copy","writeMode":"insert_missing","matchColumns":["id"],
        }));
            assert_eq!(receipt["phase"], "verified", "{receipt}");
            assert_eq!(receipt["tables"][0]["rowsInserted"], inserted, "{receipt}");
            assert_eq!(receipt["tables"][0]["rowsUpdated"], "0", "{receipt}");
            assert_eq!(receipt["tables"][0]["rowsSkipped"], skipped, "{receipt}");
        };
    transfer(&source, "payloads", &duck, "payloads", "2", "0");
    transfer(&duck, "payloads", &returned, "payloads", "2", "0");
    desktop.disconnect(&duck);
    let equal_duckdb_bytes = "encode(label)=encode(repeat('λ📦Z',149796)||'end ')
        AND payload=from_hex(repeat('00ff80a5',262144))";
    duckdb_sql(&duckdb_path, &format!(
        "SELECT CASE WHEN count(*)=2 AND count_if(serial={SERIAL} AND {equal_duckdb_bytes})=2
                    THEN 1 ELSE error('Large DuckDB values differed') END FROM payloads;
         UPDATE payloads SET serial=-{SERIAL}, label='duckdb-local edit', payload=from_hex('00fb') WHERE id=1;"
    ));
    assert_eq!(
        edit.execute(
            "UPDATE payloads SET serial=-serial, label='sqlite-local edit', payload=X'00FC'
         WHERE id=1 AND serial=?1 AND CAST(label AS BLOB)=CAST(?2 AS BLOB) AND payload=?3",
            rusqlite::params![SERIAL, label, payload],
        )
        .unwrap(),
        1
    );

    let duck = desktop.admit_duckdb(&second, &duckdb_path, DuckdbSourceKind::Database);
    transfer(&source, "payloads", &duck, "payloads", "0", "2");
    transfer(&duck, "payloads", &returned, "payloads", "0", "2");
    desktop.disconnect(&duck);
    let parquet_file = parquet_path.to_str().unwrap().replace('\'', "''");
    duckdb_sql(&duckdb_path, &format!(
        "SELECT CASE WHEN count(*)=2 AND
             count_if(id=1 AND serial=-{SERIAL} AND label='duckdb-local edit' AND payload=from_hex('00fb'))=1 AND
             count_if(id=2 AND serial={SERIAL} AND {equal_duckdb_bytes})=1
         THEN 1 ELSE error('DuckDB edit or large values differed after repeat') END FROM payloads;
         COPY (SELECT * FROM payloads WHERE id=2) TO '{parquet_file}' (FORMAT PARQUET)"
    ));
    let parquet = desktop.admit_duckdb(&second, &parquet_path, DuckdbSourceKind::Parquet);
    transfer(&parquet, "parquet", &returned, "parquet_rows", "1", "0");
    let observed: (i64, i64, i64) = edit.query_row(
        "SELECT (SELECT count(*) FROM payloads),
                (SELECT count(*) FROM payloads WHERE
                    (id=1 AND serial=-?1 AND label='sqlite-local edit' AND payload=X'00FC') OR
                    (id=2 AND serial=?1 AND CAST(label AS BLOB)=CAST(?2 AS BLOB) AND payload=?3)),
                (SELECT CASE WHEN count(*)=1 THEN sum(id=2 AND serial=?1 AND
                    CAST(label AS BLOB)=CAST(?2 AS BLOB) AND payload=?3) ELSE 0 END FROM parquet_rows)",
        rusqlite::params![SERIAL, label, payload],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(observed, (2, 2, 1));
}

#[test]
#[ignore = "requires the disposable PostgreSQL development fixture as its owner role"]
fn postgres_temporal_values_copy_into_duckdb_and_verify() {
    #[cfg(unix)]
    let files = {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    };
    #[cfg(not(unix))]
    let files = tempfile::tempdir().unwrap();
    let duckdb_path = files.path().join("temporal.duckdb");
    duckdb_sql(
        &duckdb_path,
        "CREATE TABLE moments(id BIGINT PRIMARY KEY, stamp TIMESTAMP, instant TIMESTAMPTZ, clock TIME)",
    );
    let schema = format!("movement_temporal_{}", Uuid::new_v4().simple());
    let desktop = Desktop::open();
    let first = desktop.invoke("workspaces_list", json!({}))["keys"][0].clone();
    let second = desktop.invoke("workspace_open", json!({}));
    let setup = [
        format!("CREATE SCHEMA {schema}"),
        format!(
            "CREATE TABLE {schema}.moments (id BIGINT PRIMARY KEY, stamp TIMESTAMP, instant TIMESTAMPTZ, clock TIME)"
        ),
        // Whole seconds, six fraction digits, a non-zero offset and NULLs.
        format!(
            "INSERT INTO {schema}.moments VALUES
            (1,'2024-01-01 12:00:00','2024-01-01 12:00:00+00','12:00:00'),
            (2,'2026-12-07 09:23:45.123456','2026-12-07 09:23:45.123456+02','23:59:59.999999'),
            (3,NULL,NULL,NULL)"
        ),
    ];
    let source = block_on(desktop.connect_postgres(&first, &setup));
    let duck = desktop.admit_duckdb(&second, &duckdb_path, DuckdbSourceKind::Database);
    let table = json!({
        "source":{"schema":schema,"name":"moments"},"destination":{"schema":"main","name":"moments"},
        "action":"copy","writeMode":"insert_missing","matchColumns":["id"],
    });
    for (inserted, skipped) in [("3", "0"), ("0", "3")] {
        let receipt = desktop.copy(&source, &duck, table.clone());
        assert_eq!(receipt["phase"], "verified", "{receipt}");
        assert_eq!(receipt["tables"][0]["rowsInserted"], inserted, "{receipt}");
        assert_eq!(receipt["tables"][0]["rowsSkipped"], skipped, "{receipt}");
    }
    desktop.disconnect(&duck);
    duckdb_sql(
        &duckdb_path,
        "SELECT CASE WHEN count(*)=3
            AND count_if(id=1 AND stamp=TIMESTAMP '2024-01-01 12:00:00'
                AND epoch_us(instant)=1704110400000000 AND clock=TIME '12:00:00')=1
            AND count_if(id=2 AND stamp=TIMESTAMP '2026-12-07 09:23:45.123456'
                AND epoch_us(instant)=1796628225123456 AND clock=TIME '23:59:59.999999')=1
            AND count_if(id=3 AND stamp IS NULL AND instant IS NULL AND clock IS NULL)=1
         THEN 1 ELSE error('PostgreSQL temporal values differed in DuckDB') END FROM moments",
    );
    block_on(desktop.connect_postgres(
        &desktop.invoke("workspace_open", json!({})),
        &[format!("DROP SCHEMA {schema} CASCADE")],
    ));
}

#[test]
#[ignore = "requires a disposable SQL Server TLS fixture; does not pass yet: TEXT into NVARCHAR(20) is refused first"]
fn sqlserver_reviews_block_rewriting_foreign_keys_triggers_and_row_filters() {
    assert_eq!(env::var("DS_SQLSERVER_FIXTURE").as_deref(), Ok("1"));
    let files = tempfile::tempdir().unwrap();
    let sqlite_path = files.path().join("guards.sqlite3");
    let edit = Connection::open(&sqlite_path).unwrap();
    edit.execute_batch(
        "CREATE TABLE incoming(id INTEGER PRIMARY KEY, code TEXT NOT NULL, note TEXT);
         INSERT INTO incoming VALUES (1,'renamed','note');
         CREATE TABLE tenants(id INTEGER PRIMARY KEY, tenant INTEGER NOT NULL);",
    )
    .unwrap();
    let desktop = Desktop::open();
    let first = desktop.invoke("workspaces_list", json!({}))["keys"][0].clone();
    let second = desktop.invoke("workspace_open", json!({}));
    let sqlite = desktop.admit(&first, &sqlite_path, "read_write");
    // Its setup creates a schema, a trigger, a function and a security policy, which
    // needs the database's owner; the reviews read that schema as the same login.
    let (sqlserver, mut observer) =
        block_on(desktop.connect_sqlserver(&second, "DS_SQLSERVER_FIXTURE_OWNER_USER"));
    let suffix = Uuid::new_v4().simple().to_string();
    let schema = format!("guards_{suffix}");
    for statement in [
        format!("CREATE SCHEMA {schema}"),
        format!(
            "CREATE TABLE {schema}.parent (id BIGINT PRIMARY KEY, code NVARCHAR(20) NOT NULL UNIQUE, note NVARCHAR(20))"
        ),
        format!("INSERT INTO {schema}.parent VALUES (1,N'code',NULL)"),
        format!(
            "CREATE TABLE {schema}.child (id BIGINT PRIMARY KEY, code NVARCHAR(20) CONSTRAINT child_follows REFERENCES {schema}.parent(code) ON UPDATE CASCADE)"
        ),
        format!(
            "CREATE TABLE {schema}.audited (id BIGINT PRIMARY KEY, code NVARCHAR(20) NOT NULL, note NVARCHAR(20))"
        ),
        format!(
            "CREATE TABLE {schema}.audit_log (id BIGINT IDENTITY PRIMARY KEY, seen DATETIME2 NOT NULL)"
        ),
        format!(
            "EXEC(N'CREATE TRIGGER {schema}.audited_insert ON {schema}.audited AFTER INSERT AS INSERT INTO {schema}.audit_log(seen) VALUES (SYSUTCDATETIME())')"
        ),
        format!("CREATE TABLE {schema}.tenants (id BIGINT PRIMARY KEY, tenant INT NOT NULL)"),
        format!("INSERT INTO {schema}.tenants VALUES (1,1),(2,2)"),
        format!(
            "EXEC(N'CREATE FUNCTION {schema}.own_tenant(@tenant INT) RETURNS TABLE WITH SCHEMABINDING AS RETURN SELECT 1 AS allowed WHERE @tenant = 1')"
        ),
        format!(
            "CREATE SECURITY POLICY {schema}.tenant_filter ADD FILTER PREDICATE {schema}.own_tenant(tenant) ON {schema}.tenants WITH (STATE = ON)"
        ),
    ] {
        block_on(sqlserver_sql(&mut observer, &statement));
    }
    let review = |source: &Value,
                  destination: &Value,
                  from: (&str, &str),
                  to: (&str, &str),
                  mode: &str| {
        desktop.invoke(
            "data_movement_review",
            json!({"request":{
                "mode":"copy","source":source,"destination":destination,"sourceObjects":[],
                "tables":[{
                    "source":{"schema":from.0,"name":from.1},"destination":{"schema":to.0,"name":to.1},
                    "action":"copy","writeMode":mode,"matchColumns":["id"],
                }],
            }}),
        )
    };
    for mode in ["upsert", "update_only"] {
        let issues = review(
            &sqlite,
            &sqlserver,
            ("main", "incoming"),
            (&schema, "parent"),
            mode,
        )["issues"]
            .clone();
        assert!(
            issues
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| issue.as_str().unwrap().contains(&format!(
                    "through foreign key \"child_follows\" on {schema}.child (ON UPDATE CASCADE)"
                ))),
            "{issues}"
        );
    }
    assert_eq!(
        review(
            &sqlite,
            &sqlserver,
            ("main", "incoming"),
            (&schema, "parent"),
            "insert_missing"
        )["issues"],
        json!([])
    );
    for mode in ["append", "insert_missing", "update_only"] {
        let issues = review(
            &sqlite,
            &sqlserver,
            ("main", "incoming"),
            (&schema, "audited"),
            mode,
        )["issues"]
            .clone();
        assert!(
            issues.as_array().unwrap().iter().any(|issue| issue
                .as_str()
                .unwrap()
                .ends_with(crate::sqlserver::movement::TRIGGERS)),
            "{issues}"
        );
    }
    let refused = review(
        &sqlserver,
        &sqlite,
        (&schema, "tenants"),
        ("main", "tenants"),
        "insert_missing",
    );
    assert!(
        refused["issues"].to_string().contains(&format!(
            "security policy [{schema}].[tenant_filter] filters rows of {schema}.tenants"
        )),
        "{refused}"
    );
    for statement in [
        format!("DROP SECURITY POLICY {schema}.tenant_filter"),
        format!("DROP FUNCTION {schema}.own_tenant"),
        format!(
            "DROP TABLE {schema}.child, {schema}.parent, {schema}.audited, {schema}.audit_log, {schema}.tenants"
        ),
        format!("DROP SCHEMA {schema}"),
    ] {
        block_on(sqlserver_sql(&mut observer, &statement));
    }
}

async fn sqlserver_sql(session: &mut datastratum_sqlserver::Session, sql: &str) {
    let (_cancel, receiver) = tokio::sync::watch::channel(false);
    session
        .execute(sql, datastratum_sqlserver::Limits::default(), receiver)
        .await
        .unwrap();
}

#[test]
#[ignore = "requires a disposable SQL Server TLS fixture"]
fn sqlserver_and_sqlite_move_large_values_and_preserve_destination_edits() {
    assert_eq!(env::var("DS_SQLSERVER_FIXTURE").as_deref(), Ok("1"));
    const SERIAL: i64 = 9_007_199_254_740_993;
    let files = tempfile::tempdir().unwrap();
    let sqlite_path = files.path().join("local.sqlite3");
    let edit = Connection::open(&sqlite_path).unwrap();
    edit.execute_batch("CREATE TABLE payloads(id INTEGER PRIMARY KEY, serial INTEGER NOT NULL, label TEXT NOT NULL, payload BLOB NOT NULL)").unwrap();
    let desktop = Desktop::open();
    let first = desktop.invoke("workspaces_list", json!({}))["keys"][0].clone();
    let second = desktop.invoke("workspace_open", json!({}));
    let sqlite = desktop.admit(&first, &sqlite_path, "read_write");
    let (sqlserver, mut observer) =
        block_on(desktop.connect_sqlserver(&second, "DS_SQLSERVER_FIXTURE_USER"));
    let suffix = Uuid::new_v4().simple().to_string();
    let incoming = format!("large_input_{suffix}");
    let returned = format!("large_return_{suffix}");
    let table = "(id BIGINT PRIMARY KEY, serial BIGINT NOT NULL, label NVARCHAR(MAX) NOT NULL, payload VARBINARY(MAX) NOT NULL)";
    let text = "REPLICATE(CONVERT(nvarchar(max),N'λ📦Z'),149796)+N'end '";
    let bytes = "CONVERT(varbinary(max),REPLICATE(CONVERT(varchar(max),'00ff80a5'),262144),2)";
    block_on(sqlserver_sql(&mut observer, &format!(
        "CREATE TABLE dbo.{incoming} {table}; CREATE TABLE dbo.{returned} {table};
         INSERT INTO dbo.{incoming} VALUES (1,{SERIAL},{text},{bytes}), (2,{SERIAL},{text},{bytes});"
    )));
    let into_sqlite = json!({
        "source":{"schema":"dbo","name":incoming},"destination":{"schema":"main","name":"payloads"},
        "action":"copy","writeMode":"insert_missing","matchColumns":["id"],
    });
    let into_server = json!({
        "source":{"schema":"main","name":"payloads"},"destination":{"schema":"dbo","name":returned},
        "action":"copy","writeMode":"insert_missing","matchColumns":["id"],
    });
    let transfer = |source: &Value, destination: &Value, table: &Value, inserted, skipped| {
        let receipt = desktop.copy(source, destination, table.clone());
        assert_eq!(receipt["phase"], "verified", "{receipt}");
        assert_eq!(receipt["tables"][0]["rowsInserted"], inserted, "{receipt}");
        assert_eq!(receipt["tables"][0]["rowsUpdated"], "0", "{receipt}");
        assert_eq!(receipt["tables"][0]["rowsSkipped"], skipped, "{receipt}");
    };
    transfer(&sqlserver, &sqlite, &into_sqlite, "2", "0");
    transfer(&sqlite, &sqlserver, &into_server, "2", "0");
    let label = "λ📦Z".repeat(149_796) + "end ";
    let payload = [0_u8, 255, 128, 165].repeat(262_144);
    assert_eq!(
        edit.execute(
            "UPDATE payloads SET serial=-serial,label='sqlite-local edit',payload=X'00FC'
         WHERE id=1 AND serial=?1 AND CAST(label AS BLOB)=CAST(?2 AS BLOB) AND payload=?3",
            rusqlite::params![SERIAL, label, payload],
        )
        .unwrap(),
        1
    );
    let exact = format!("serial={SERIAL} AND DATALENGTH(CONVERT(varchar(max),label COLLATE Latin1_General_100_BIN2_UTF8))=1048576
        AND CONVERT(varbinary(max),label)=CONVERT(varbinary(max),{text})
        AND DATALENGTH(payload)=1048576 AND payload={bytes}");
    block_on(sqlserver_sql(&mut observer, &format!(
        "IF (SELECT COUNT(*) FROM dbo.{returned} WHERE id=1 AND {exact}) <> 1
             THROW 50000, 'SQL Server large values differed before the edit', 1;
         UPDATE dbo.{returned} SET serial=-serial,label=N'server-local edit',payload=0x00FA WHERE id=1;"
    )));
    transfer(&sqlserver, &sqlite, &into_sqlite, "0", "2");
    transfer(&sqlite, &sqlserver, &into_server, "0", "2");
    block_on(sqlserver_sql(&mut observer, &format!(
        "IF (SELECT COUNT(*) FROM dbo.{returned}) <> 2 OR
             (SELECT COUNT(*) FROM dbo.{returned} WHERE id=2 AND {exact}) <> 1 OR
             (SELECT COUNT(*) FROM dbo.{returned} WHERE id=1 AND serial=-{SERIAL}
                 AND CONVERT(varbinary(max),label)=CONVERT(varbinary(max),N'server-local edit') AND payload=0x00FA) <> 1
             THROW 50000, 'SQL Server large values or destination edit differed', 1;
         DROP TABLE dbo.{returned}, dbo.{incoming};"
    )));
    let observed: (i64, i64) = edit.query_row(
        "SELECT count(*), sum((id=1 AND serial=-?1 AND label='sqlite-local edit' AND payload=X'00FC') OR
                (id=2 AND serial=?1 AND CAST(label AS BLOB)=CAST(?2 AS BLOB) AND payload=?3)) FROM payloads",
        rusqlite::params![SERIAL, label, payload],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(observed, (2, 2));
}
