use crate::{Workbench, editor_commands::test_invoke as invoke, sqlite_file_ipc_tests::Desktop};
use datastratum_core::DuckdbSourceKind as Kind;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tauri::{Manager, WebviewWindowBuilder};
use uuid::Uuid;

fn capture(desktop: &Desktop, path: &Path, kind: Kind) -> String {
    let host = desktop.app.state::<Workbench>();
    tauri::async_runtime::block_on(async {
        let stamp = host.duck_picker_generation().await;
        host.capture_duck_source(
            path.to_owned(),
            desktop.private.path().to_owned(),
            kind,
            stamp,
        )
        .await
    })
    .unwrap()
    .selection_id
}

fn args(token: &str) -> Value {
    json!({"selectionId":token,"requestId":Uuid::new_v4().to_string()})
}
fn open(desktop: &Desktop, args: Value) -> Result<Value, Value> {
    invoke(&desktop.main, "duckdb_source_open", args)
}
fn preview(desktop: &Desktop, session: &Value, table: &Value) -> Result<Value, Value> {
    invoke(
        &desktop.main,
        "duckdb_source_preview",
        json!({"sessionId":session,"tableId":table}),
    )
}
fn copy_fixture(root: &Path, filename: &str) -> PathBuf {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../fixtures/.local/files-duckdb")
        .join(filename);
    let path = root.join(filename);
    fs::copy(fixture, &path).expect("Generate the project DuckDB fixture first");
    path
}

#[test]
fn picker_grants_are_revocable_and_a_disconnected_renderer_cannot_submit_a_path() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("sample.parquet");
    fs::write(&path, b"invalid source").unwrap();
    let host = desktop.app.state::<Workbench>();
    let expired = tauri::async_runtime::block_on(host.duck_picker_generation());
    let old = capture(&desktop, &path, Kind::Database);
    let current = capture(&desktop, &path, Kind::Parquet);
    assert_eq!(open(&desktop, args(&old)).unwrap_err()["kind"], "stale");
    assert!(
        tauri::async_runtime::block_on(host.capture_duck_source(
            path.clone(),
            desktop.private.path().to_owned(),
            Kind::Parquet,
            expired
        ))
        .is_err()
    );
    invoke(
        &desktop.main,
        "duckdb_source_release",
        json!({"selectionId": old}),
    )
    .unwrap();
    let other = WebviewWindowBuilder::new(&desktop.app, "secondary", Default::default())
        .build()
        .unwrap();
    assert!(invoke(&other, "duckdb_source_open", args(&current)).is_err());
    assert_eq!(
        open(&desktop, args(&current)).unwrap_err()["kind"],
        "invalid"
    );
    assert_eq!(open(&desktop, args(&current)).unwrap_err()["kind"], "stale");
    let token = capture(&desktop, &path, Kind::Parquet);
    invoke(
        &desktop.main,
        "duckdb_source_release",
        json!({"selectionId":token}),
    )
    .unwrap();
    let mut job = args(&token);
    job["path"] = json!(path);
    assert_eq!(open(&desktop, job).unwrap_err()["kind"], "stale");
    assert_eq!(desktop.context()["state"], "disconnected");
    assert_eq!(fs::read(path).unwrap(), b"invalid source");
}

#[test]
#[ignore = "requires the generated project DuckDB files"]
fn typed_source_previews_and_grants_are_bound_to_the_open_receipt() {
    let desktop = Desktop::new();
    let directory = tempfile::tempdir().unwrap();
    let db = copy_fixture(directory.path(), "analytics.duckdb");
    let pq = copy_fixture(directory.path(), "samples.parquet");
    let mut previous = Value::Null;
    let mut old_object = Value::Null;
    for (kind, path, database) in [
        (Kind::Database, &db, "analytics"),
        (Kind::Parquet, &pq, "memory"),
    ] {
        let before = fs::read(path).unwrap();
        let grant = capture(&desktop, path, kind);
        let job = args(&grant);
        let ctx = open(&desktop, job.clone()).unwrap();
        assert_eq!(ctx["state"], "duckdb");
        let r = &ctx["receipt"];
        assert_eq!(r["databaseName"], database);
        assert_eq!(r["duckdbVersion"], "1.4.2");
        assert_eq!(r["path"], json!(path));
        assert_eq!(r["selectionId"], grant);
        assert_eq!(r["requestId"], job["requestId"]);
        assert_eq!(open(&desktop, job.clone()).unwrap(), ctx);
        assert_eq!(desktop.context(), ctx);
        let session = &r["sessionId"];
        assert_eq!(
            invoke(
                &desktop.main,
                "duckdb_source_status",
                json!({"sessionId":session})
            )
            .unwrap(),
            ctx
        );
        assert_eq!(
            invoke(
                &desktop.main,
                "workbench_disconnect",
                json!({"sessionId":"obsolete"})
            )
            .unwrap_err()["kind"],
            "stale"
        );
        assert_eq!(open(&desktop, args(&grant)).unwrap_err()["kind"], "busy");
        let tables = r["tables"].as_array().unwrap();
        let id = if kind == Kind::Database {
            assert_eq!(tables.len(), 2);
            let sample = tables.iter().find(|t| t["name"] == "type_samples").unwrap();
            let id = sample["tableId"].clone();
            assert!(Uuid::parse_str(id.as_str().unwrap()).is_ok());
            old_object = id.clone();
            assert_eq!(
                preview(&desktop, session, &json!("type_samples")).unwrap_err()["kind"],
                "stale"
            );
            assert_eq!(
                preview(&desktop, session, &Value::Null).unwrap_err()["kind"],
                "stale"
            );
            id
        } else {
            assert!(tables.is_empty());
            assert_eq!(
                preview(&desktop, session, &old_object).unwrap_err()["kind"],
                "stale"
            );
            assert_eq!(
                preview(&desktop, &previous, &Value::Null).unwrap_err()["kind"],
                "stale"
            );
            Value::Null
        };
        let page = preview(&desktop, session, &id).unwrap();
        assert_eq!(page["sessionId"], *session);
        assert_eq!(page["tableId"], id);
        assert_eq!(page["columns"][2]["nativeType"], "BIGINT");
        assert_eq!(page["columns"][3]["nativeType"], "DECIMAL(30,8)");
        let rows = page["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let first = rows
            .iter()
            .find(|r| r[2]["value"] == "9007199254740993")
            .unwrap();
        assert_eq!(
            first[3],
            json!({"kind":"decimal","value":"123456789012345.12345678"})
        );
        assert_eq!(first[4], json!({"kind":"null"}));
        let second = rows
            .iter()
            .find(|r| r[2]["value"] == "-9007199254740993")
            .unwrap();
        assert_eq!(second[4], json!({"kind":"text","value":""}));
        assert_eq!(page["limited"], false);
        let other = WebviewWindowBuilder::new(
            &desktop.app,
            format!("other-{database}"),
            Default::default(),
        )
        .build()
        .unwrap();
        assert!(
            invoke(
                &other,
                "duckdb_source_preview",
                json!({"sessionId":session,"tableId":id})
            )
            .is_err()
        );
        assert_eq!(
            invoke(
                &desktop.main,
                "workbench_disconnect",
                json!({"sessionId":session})
            )
            .unwrap()["state"],
            "disconnected"
        );
        assert_eq!(
            preview(&desktop, session, &id).unwrap_err()["kind"],
            "stale"
        );
        assert_eq!(open(&desktop, job).unwrap_err()["kind"], "stale");
        assert_eq!(fs::read(path).unwrap(), before);
        previous = session.clone();
    }
}

#[test]
#[ignore = "requires the generated project DuckDB files"]
fn replacing_a_parquet_file_retires_the_native_session_and_withdraws_the_sample() {
    let desktop = Desktop::new();
    let directory = tempfile::tempdir().unwrap();
    let pq = copy_fixture(directory.path(), "samples.parquet");
    let job = args(&capture(&desktop, &pq, Kind::Parquet));
    let ctx = open(&desktop, job.clone()).unwrap();
    let session = &ctx["receipt"]["sessionId"];
    assert_eq!(
        preview(&desktop, session, &Value::Null).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let moved = directory.path().join("original.parquet");
    let rename = fs::rename(&pq, &moved);
    // The Win32 picker pin holds the selected file without delete sharing.
    if cfg!(windows) {
        assert_eq!(rename.unwrap_err().raw_os_error(), Some(32));
        assert!(preview(&desktop, session, &Value::Null).is_ok());
        invoke(
            &desktop.main,
            "workbench_disconnect",
            json!({"sessionId":session}),
        )
        .unwrap();
        fs::rename(&pq, moved).unwrap();
        return;
    }
    rename.unwrap();
    fs::write(&pq, b"a different file").unwrap();
    let err = preview(&desktop, session, &Value::Null).unwrap_err();
    assert_eq!(err["kind"], "replaced");
    let retired = desktop.context();
    assert_eq!(retired["state"], "duckdb_closed");
    assert_eq!(retired["receipt"], ctx["receipt"]);
    assert_eq!(retired["error"]["kind"], "replaced");
    assert_eq!(
        invoke(
            &desktop.main,
            "duckdb_source_status",
            json!({"sessionId":session})
        )
        .unwrap(),
        retired
    );
    assert_eq!(open(&desktop, job).unwrap(), retired);
    assert!(preview(&desktop, session, &Value::Null).is_err());
    invoke(
        &desktop.main,
        "workbench_disconnect",
        json!({"sessionId":session}),
    )
    .unwrap();
    assert_eq!(fs::read(pq).unwrap(), b"a different file");
}

#[test]
fn switching_engines_revokes_pending_duckdb_picker_grants() {
    let desktop = Desktop::new();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("pending.duckdb");
    fs::write(&source, b"pending").unwrap();
    let old = capture(&desktop, &source, Kind::Database);
    let host = desktop.app.state::<Workbench>();
    let stamp = tauri::async_runtime::block_on(host.duck_picker_generation());
    let other = desktop.capture(
        &dir.path().join("other.sqlite"),
        datastratum_core::SqliteFileIntent::Create,
    );
    let ctx = invoke(
        &desktop.main,
        "sqlite_file_admit",
        crate::sqlite_file_ipc_tests::request(&other, "read_write"),
    )
    .unwrap();
    assert_eq!(open(&desktop, args(&old)).unwrap_err()["kind"], "busy");
    desktop.close(&ctx["receipt"]["sessionId"]).unwrap();
    assert_eq!(open(&desktop, args(&old)).unwrap_err()["kind"], "stale");
    let result = tauri::async_runtime::block_on(host.capture_duck_source(
        source,
        desktop.private.path().to_owned(),
        Kind::Database,
        stamp,
    ));
    assert_eq!(
        result.unwrap_err().kind,
        datastratum_core::DuckdbSourceErrorKind::Stale
    );
}

#[test]
#[ignore = "requires the generated project DuckDB files and pinned local runtime"]
fn native_writer_lock_preserves_the_original_selection_for_explicit_retry() {
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    let desktop = Desktop::new();
    let dir = tempfile::tempdir().unwrap();
    let path = copy_fixture(dir.path(), "analytics.duckdb");
    let token = capture(&desktop, &path, Kind::Database);
    let job = args(&token);
    let runtime = match std::env::consts::OS {
        "windows" => "windows/duckdb.dll",
        "macos" => "macos/libduckdb.dylib",
        "linux" => "linux/libduckdb.so",
        _ => unreachable!(),
    };
    let library = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/duckdb-runtime")
        .join(runtime);
    // Open a genuine writable DuckDB handle in a separate OS process. Closing the
    // pipe releases it even if an IPC assertion unwinds this test.
    let mut writer = Command::new(if cfg!(windows) { "python" } else { "python3" })
        .arg("-c")
        .arg(
            r#"
import ctypes as c, os, sys
lib = c.CDLL(sys.argv[1])
db = c.c_void_p()
lib.duckdb_open.argtypes = [c.c_char_p, c.POINTER(c.c_void_p)]
lib.duckdb_close.argtypes = [c.POINTER(c.c_void_p)]
assert lib.duckdb_open(os.fsencode(sys.argv[2]), c.byref(db)) == 0
print("ready", flush=True)
sys.stdin.readline()
lib.duckdb_close(c.byref(db))
"#,
        )
        .arg(library)
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(writer.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");
    let failure = open(&desktop, job.clone()).unwrap_err();
    assert_eq!(failure["kind"], "busy");
    assert_eq!(desktop.context()["state"], "disconnected");
    drop(writer.stdin.take());
    assert!(writer.wait().unwrap().success());
    let opened = open(&desktop, job).unwrap();
    assert_eq!(opened["receipt"]["selectionId"], token);
    invoke(
        &desktop.main,
        "workbench_disconnect",
        json!({"sessionId":opened["receipt"]["sessionId"]}),
    )
    .unwrap();
}
