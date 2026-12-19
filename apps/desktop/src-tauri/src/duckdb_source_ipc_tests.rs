use crate::{editor_commands::test_invoke as invoke, sqlite_file_ipc_tests::Desktop};
use datastratum_core::DuckdbSourceKind as Kind;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tauri::{Manager, WebviewWindowBuilder};
use uuid::Uuid;

pub(super) fn capture(desktop: &Desktop, path: &Path, kind: Kind) -> String {
    let host = desktop.app.state::<crate::workspaces::Workspaces>().sole();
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
    let host = desktop.app.state::<crate::workspaces::Workspaces>().sole();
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
    let host = desktop.app.state::<crate::workspaces::Workspaces>().sole();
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
    let late = tauri::async_runtime::block_on(host.capture_duck_source(
        dir.path().join("other.sqlite"),
        desktop.private.path().to_owned(),
        Kind::Database,
        stamp,
    ));
    assert_eq!(
        late.unwrap_err().kind,
        datastratum_core::DuckdbSourceErrorKind::Busy
    );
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

pub(super) fn packaged_library() -> PathBuf {
    let runtime = match std::env::consts::OS {
        "windows" => "windows/duckdb.dll",
        "macos" => "macos/libduckdb.dylib",
        "linux" => "linux/libduckdb.so",
        _ => unreachable!(),
    };
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/duckdb-runtime")
        .join(runtime)
}

/// The helper runs in a separate OS process, so reading a test assertion cannot
/// release the writer's process-owned POSIX file locks.
pub(super) fn native_writer(path: &Path) -> (std::process::Child, bool) {
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    let mut writer = Command::new(if cfg!(windows) { "python" } else { "python3" })
        .arg("-c")
        .arg(
            r#"
import ctypes as c, os, sys
lib = c.CDLL(sys.argv[1])
db = c.c_void_p()
lib.duckdb_open.argtypes = [c.c_char_p, c.POINTER(c.c_void_p)]
lib.duckdb_close.argtypes = [c.POINTER(c.c_void_p)]
if lib.duckdb_open(os.fsencode(sys.argv[2]), c.byref(db)) == 0:
    print("opened", flush=True)
    sys.stdin.readline()
    lib.duckdb_close(c.byref(db))
else:
    print("denied", flush=True)
"#,
        )
        .arg(packaged_library())
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut outcome = String::new();
    BufReader::new(writer.stdout.take().unwrap())
        .read_line(&mut outcome)
        .unwrap();
    assert!(matches!(outcome.trim(), "opened" | "denied"));
    (writer, outcome.trim() == "opened")
}

pub(super) fn release_writer(mut child: std::process::Child) {
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}

#[test]
fn local_picker_grants_preserve_the_database_lock_until_disconnect() {
    let desktop = Desktop::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("disposable.duckdb");
    // Create the disposable fixture directly with the pinned runtime.
    let (initial, created) = native_writer(&path);
    assert!(created);
    release_writer(initial);
    let sqlite_grant = desktop.capture(&path, datastratum_core::SqliteFileIntent::Open);
    let token = capture(&desktop, &path, Kind::Database);
    let host = desktop.app.state::<crate::workspaces::Workspaces>().sole();
    let stamp = tauri::async_runtime::block_on(host.duck_picker_generation());
    let job = args(&token);
    let (writer, opened) = native_writer(&path);
    assert!(opened);
    let failure = open(&desktop, job.clone()).unwrap_err();
    assert_eq!(failure["kind"], "busy");
    assert_eq!(desktop.context()["state"], "disconnected");
    release_writer(writer);
    let opened = open(&desktop, job).unwrap();
    assert_eq!(opened["receipt"]["selectionId"], token);
    // A late DuckDB picker and a different engine's picker must both be rejected
    // before capturing a descriptor to this file. Forgetting an old grant cannot
    // drop a descriptor on the now-live database either.
    let late = tauri::async_runtime::block_on(host.capture_duck_source(
        path.clone(),
        desktop.private.path().to_owned(),
        Kind::Database,
        stamp,
    ));
    assert_eq!(
        late.unwrap_err().kind,
        datastratum_core::DuckdbSourceErrorKind::Busy
    );
    let other = tauri::async_runtime::block_on(host.capture_sqlite_file(
        path.clone(),
        desktop.private.path().to_owned(),
        datastratum_core::SqliteFileIntent::Open,
    ));
    assert_eq!(
        other.unwrap_err().kind,
        datastratum_core::SqliteFileErrorKind::Busy
    );
    invoke(
        &desktop.main,
        "sqlite_file_forget",
        json!({"selectionId":sqlite_grant}),
    )
    .unwrap();
    let (contender, was_allowed) = native_writer(&path);
    assert!(!was_allowed, "The active DuckDB read lock was lost");
    release_writer(contender);
    invoke(
        &desktop.main,
        "workbench_disconnect",
        json!({"sessionId":opened["receipt"]["sessionId"]}),
    )
    .unwrap();
    let (final_writer, released) = native_writer(&path);
    assert!(released);
    release_writer(final_writer);
}

#[test]
#[ignore = "requires the generated project DuckDB files"]
fn table_data_is_a_native_grant_with_exact_filtering_and_a_read_only_boundary() {
    let desktop = Desktop::new();
    let directory = tempfile::tempdir().unwrap();
    for (kind, filename) in [
        (Kind::Database, "analytics.duckdb"),
        (Kind::Parquet, "samples.parquet"),
    ] {
        let path = copy_fixture(directory.path(), filename);
        let grant = capture(&desktop, &path, kind);
        let result = open(&desktop, args(&grant)).unwrap();
        let receipt = &result["receipt"];
        let session = &receipt["sessionId"];
        let table = if kind == Kind::Database {
            receipt["tables"][0]["tableId"].clone()
        } else {
            Value::Null
        };
        let id = Uuid::new_v4().to_string();
        let run = |command| {
            invoke(
                &desktop.main,
                "duckdb_source_data",
                json!({"sessionId":session,"dataId":id,"command":command}),
            )
        };
        let page = run(json!({"kind":"open","tableId":table})).unwrap();
        assert_eq!(page["dataId"], id);
        assert_eq!(page["tableId"], table);
        assert_eq!(page["canWrite"], false);
        assert!(!page["rows"].as_array().unwrap().is_empty());
        let count = run(json!({"kind":"page","version":page["version"],"direction":"count","token":Uuid::new_v4().to_string()})).unwrap();
        assert_eq!(count["version"], page["version"]);
        assert_eq!(count["rows"], page["rows"]);
        assert!(count["rowCount"].as_str().unwrap().parse::<u64>().unwrap() > 0);
        assert_eq!(count["stopped"], false);
        // A cancel that arrives before its read, as when the read still waits for the
        // source lock, stops that read: the shown page comes back marked as stopped.
        let token = Uuid::new_v4().to_string();
        assert!(
            run(json!({"kind":"cancel","token":token}))
                .unwrap()
                .is_null()
        );
        let stopped = run(
            json!({"kind":"page","version":page["version"],"direction":"refresh","token":token}),
        )
        .unwrap();
        assert_eq!(stopped["stopped"], true);
        assert_eq!(stopped["rows"], page["rows"]);
        // The early cancel belongs to that read only.
        let next = run(json!({"kind":"page","version":page["version"],"direction":"refresh","token":Uuid::new_v4().to_string()})).unwrap();
        assert_eq!(next["stopped"], false);
        let page = next;
        let decimals = page["columns"]
            .as_array()
            .unwrap()
            .iter()
            .position(|c| c["nativeType"].as_str().unwrap().starts_with("DECIMAL"));
        if let Some(column) = decimals {
            let lexeme = page["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|row| row[column]["value"].as_str())
                .unwrap();
            let filtered=run(json!({"kind":"query","version":page["version"],"query":{
                "filters":[{"column":column,"operator":"eq","value":{"kind":"decimal","value":lexeme}}],
                "order":[],"limit":25
            }})).unwrap();
            assert!(!filtered["rows"].as_array().unwrap().is_empty());
            assert!(
                filtered["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|row| row[column]["value"] == lexeme)
            );
            assert!(run(json!({"kind":"stage","version":filtered["version"],"changes":[{"kind":"delete","rowId":filtered["rowIds"][0]}]})).is_err());
        }
        run(json!({"kind":"close"})).unwrap();
        assert!(
            run(json!({"kind":"page","version":page["version"],"direction":"refresh"})).is_err()
        );
        invoke(
            &desktop.main,
            "workbench_disconnect",
            json!({"sessionId":session}),
        )
        .unwrap();
    }
}

/// The table whose reads this test holds, through the hook it installs; the `_filtered`
/// one is held only when the read has a filter.
const SLOW: &str = "slow_reads";

/// While set, reads of `slow_saves` are held too, so a save's refresh reaches its bound.
static HOLD_SAVES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The same for `reload_saves`, so the reload test and the save test, which share the
/// installed hook, do not hold each other's reads.
static HOLD_RELOAD_SAVES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn slow_reads(table: &str, filtered: bool) -> bool {
    table == SLOW
        || (filtered && table == "slow_reads_filtered")
        || (table == "slow_saves" && HOLD_SAVES.load(std::sync::atomic::Ordering::Acquire))
        || (table == "reload_saves" && HOLD_RELOAD_SAVES.load(std::sync::atomic::Ordering::Acquire))
}

/// A disposable database whose reads the test build holds for minutes once the hook is
/// installed: `SLOW` always, and `SLOW_filtered` only when the read has a filter.
fn slow_fixture(root: &Path) -> PathBuf {
    datastratum_duckdb::data::install_slow_read(slow_reads);
    let path = root.join("slow.duckdb");
    let slow = SLOW;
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
for name in (sys.argv[3], sys.argv[3] + "_filtered"):
    text = "CREATE TABLE " + name + " (x BIGINT); INSERT INTO " + name + " VALUES (1)"
    assert lib.duckdb_query(conn,text.encode(),None)==0,text
for name in ("slow_saves", "reload_saves"):
    text = "CREATE TABLE " + name + " (id BIGINT PRIMARY KEY, v BIGINT); INSERT INTO " + name + " VALUES (1, 10), (2, 20)"
    assert lib.duckdb_query(conn,text.encode(),None)==0,text
lib.duckdb_disconnect(c.byref(conn))
lib.duckdb_close(c.byref(db))
"#,
        )
        .arg(packaged_library())
        .arg(&path)
        .arg(slow)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    path
}

/// Opening Table Data and changing its columns have no deadline when the window sends a
/// token: they run past the old 5 s bound until Cancel, and the tab can be opened again.
/// The same reads without a token keep the 5 s bound. Close and disconnect stop a
/// running read instead of waiting behind it.
#[test]
fn table_data_open_and_columns_run_until_cancelled_and_keep_the_bound_without_a_token() {
    use std::time::{Duration, Instant};
    let bound = datastratum_duckdb::data::UNCANCELLABLE_READ;
    let past = bound + Duration::from_secs(1);
    let desktop = Desktop::new();
    let directory = tempfile::tempdir().unwrap();
    let path = slow_fixture(directory.path());
    let grant = capture(&desktop, &path, Kind::Database);
    let receipt = open(&desktop, args(&grant)).unwrap()["receipt"].clone();
    let session = receipt["sessionId"].clone();
    let table = |name: String| {
        receipt["tables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name.as_str())
            .unwrap()["tableId"]
            .clone()
    };
    let slow = table(SLOW.to_owned());
    let filtered = table(format!("{SLOW}_filtered"));
    let run = |id: &str, command: Value| {
        invoke(
            &desktop.main,
            "duckdb_source_data",
            json!({"sessionId":session,"dataId":id,"command":command}),
        )
    };
    // Runs `command` and, `after` it started, sends `then` from another thread.
    let race = |id: &str,
                command: Value,
                after: Duration,
                then: &(dyn Fn() -> Result<Value, Value> + Sync)| {
        std::thread::scope(|threads| {
            let started = Instant::now();
            let other = threads.spawn(move || {
                std::thread::sleep(after);
                let sent = Instant::now();
                (then(), sent.elapsed())
            });
            let result = run(id, command);
            let elapsed = started.elapsed();
            let (other, other_took) = other.join().unwrap();
            (result, elapsed, other, other_took)
        })
    };

    // Open with a token, cancelled past the old bound: no tab opens, and it can be retried.
    let id = Uuid::new_v4().to_string();
    let token = Uuid::new_v4().to_string();
    let (opened, elapsed, cancelled, _) = race(
        &id,
        json!({"kind":"open","tableId":slow,"token":token}),
        past,
        &|| run(&id, json!({"kind":"cancel","token":token})),
    );
    let error = opened.unwrap_err();
    assert!(elapsed >= past, "{elapsed:?}");
    assert!(cancelled.unwrap().is_null());
    assert!(
        error["message"].as_str().unwrap().contains("cancelled"),
        "{error}"
    );
    assert!(
        run(
            &id,
            json!({"kind":"page","version":1,"direction":"refresh"})
        )
        .is_err()
    );

    // Open without a token keeps the 5 s bound.
    let started = Instant::now();
    let error = run(
        &Uuid::new_v4().to_string(),
        json!({"kind":"open","tableId":slow}),
    )
    .unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        elapsed >= bound && elapsed < bound * 3,
        "{elapsed:?} {error}"
    );
    assert_eq!(error["kind"], "limit", "{error}");

    // Columns with a token, on a tab that opened: past the bound until Cancel, which
    // leaves the shown page as it was.
    let id = Uuid::new_v4().to_string();
    let page = run(
        &id,
        json!({"kind":"open","tableId":filtered,"token":Uuid::new_v4().to_string()}),
    )
    .unwrap();
    let query = json!({"filters":[{"column":0,"operator":"eq","value":{"kind":"int64","value":"1"}}],"order":[],"limit":25});
    let columns = json!(["x"]);
    let token = Uuid::new_v4().to_string();
    let (changed, elapsed, _, _) = race(
        &id,
        json!({"kind":"columns","version":page["version"],"columns":columns,"query":query,"token":token}),
        past,
        &|| run(&id, json!({"kind":"cancel","token":token})),
    );
    let changed = changed.unwrap();
    assert!(elapsed >= past, "{elapsed:?}");
    assert_eq!(changed["stopped"], true);
    assert_eq!(changed["rows"], page["rows"]);

    // Columns without a token keeps the bound.
    let started = Instant::now();
    let error = run(
        &id,
        json!({"kind":"columns","version":page["version"],"columns":columns,"query":query}),
    )
    .unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        elapsed >= bound && elapsed < bound * 3,
        "{elapsed:?} {error}"
    );

    // Close stops the tab's running read rather than waiting for it.
    let (_, elapsed, closed, close_took) = race(
        &id,
        json!({"kind":"query","version":page["version"],"query":query,"token":Uuid::new_v4().to_string()}),
        Duration::from_secs(1),
        &|| run(&id, json!({"kind":"close"})),
    );
    assert!(closed.unwrap().is_null());
    assert!(close_took < bound, "{close_took:?}");
    assert!(elapsed < bound, "{elapsed:?}");

    // Disconnect stops a running open in the same way.
    let id = Uuid::new_v4().to_string();
    let (opened, elapsed, disconnected, disconnect_took) = race(
        &id,
        json!({"kind":"open","tableId":slow,"token":Uuid::new_v4().to_string()}),
        Duration::from_secs(1),
        &|| {
            invoke(
                &desktop.main,
                "workbench_disconnect",
                json!({"sessionId":session}),
            )
        },
    );
    assert!(opened.is_err());
    disconnected.unwrap();
    assert!(disconnect_took < bound, "{disconnect_took:?}");
    assert!(elapsed < bound, "{elapsed:?}");
}

/// A save whose refresh reaches its 5 s bound keeps the save: the page says the rows
/// could not be read again, and Refresh rows reads them.
#[test]
fn a_save_whose_refresh_reaches_its_bound_says_so_and_refresh_rows_reads_them() {
    use std::sync::atomic::Ordering;
    use std::time::Instant;
    let bound = datastratum_duckdb::data::UNCANCELLABLE_READ;
    let desktop = Desktop::new();
    let directory = tempfile::tempdir().unwrap();
    let path = slow_fixture(directory.path());
    // A writable source must be private to its owner.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let grant = capture(&desktop, &path, Kind::Database);
    let mut request = args(&grant);
    request["writable"] = json!(true);
    let receipt = open(&desktop, request).unwrap()["receipt"].clone();
    let session = receipt["sessionId"].clone();
    let table = receipt["tables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "slow_saves")
        .unwrap()["tableId"]
        .clone();
    let id = Uuid::new_v4().to_string();
    let run = |command: Value| {
        invoke(
            &desktop.main,
            "duckdb_source_data",
            json!({"sessionId":session,"dataId":id,"command":command}),
        )
    };
    let page =
        run(json!({"kind":"open","tableId":table,"token":Uuid::new_v4().to_string()})).unwrap();
    assert_eq!(page["canWrite"], true, "{page}");
    assert_eq!(page["rowsUnread"], false);
    let staged = run(json!({"kind":"stage","version":page["version"],"changes":[
        {"kind":"update","rowId":page["rowIds"][0],"fields":[{"column":1,"value":"11"}]}]}))
    .unwrap();
    let reviewed = run(json!({"kind":"review","version":staged["version"]})).unwrap();
    HOLD_SAVES.store(true, Ordering::Release);
    let started = Instant::now();
    let saved = run(json!({"kind":"apply","reviewId":reviewed["batchReview"]["id"]}));
    let elapsed = started.elapsed();
    HOLD_SAVES.store(false, Ordering::Release);
    let saved = saved.unwrap();
    assert_eq!(saved["batchReceipt"]["state"], "committed", "{saved}");
    assert_eq!(saved["rowsUnread"], true, "{saved}");
    assert!(saved["rows"].as_array().unwrap().is_empty());
    assert!(elapsed >= bound && elapsed < bound * 3, "{elapsed:?}");
    let refreshed = run(
        json!({"kind":"page","version":saved["version"],"direction":"refresh",
        "token":Uuid::new_v4().to_string()}),
    )
    .unwrap();
    assert_eq!(refreshed["rowsUnread"], false, "{refreshed}");
    assert!(
        refreshed["rows"].to_string().contains("\"11\""),
        "{refreshed}"
    );
}

/// A replaced page cannot name the Table Data tabs it opened. `page_loaded` stops their
/// running reads at once and closes them once it has the source, after a save in flight
/// has ended as on a tab close. Tabs the new page opens are kept.
#[test]
fn a_replaced_page_stops_and_closes_its_table_data_tabs() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    let bound = datastratum_duckdb::data::UNCANCELLABLE_READ;
    let desktop = Desktop::new();
    let directory = tempfile::tempdir().unwrap();
    let path = slow_fixture(directory.path());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let grant = capture(&desktop, &path, Kind::Database);
    let mut request = args(&grant);
    request["writable"] = json!(true);
    let receipt = open(&desktop, request).unwrap()["receipt"].clone();
    let session = receipt["sessionId"].clone();
    let table = |name: &str| {
        receipt["tables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()["tableId"]
            .clone()
    };
    let (slow, saves) = (table(SLOW), table("reload_saves"));
    let run = |id: &str, command: Value| {
        invoke(
            &desktop.main,
            "duckdb_source_data",
            json!({"sessionId":session,"dataId":id,"command":command}),
        )
    };
    let open_tab = |table: &Value| {
        let id = Uuid::new_v4().to_string();
        let page = run(
            &id,
            json!({"kind":"open","tableId":table,"token":Uuid::new_v4().to_string()}),
        );
        (id, page)
    };
    let reload = || {
        let started = Instant::now();
        crate::workbench_windows::page_loaded(desktop.app.handle(), desktop.main.label());
        started.elapsed()
    };
    // Waits until the old tab is closed: its commands then find no tab.
    let closed = |id: &str, version: &Value| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while run(
            id,
            json!({"kind":"page","version":version,"direction":"refresh"}),
        )
        .is_ok()
        {
            assert!(Instant::now() < deadline, "the old tab stayed open");
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    // The old page has seven tabs and an eighth opening, with no deadline.
    let old: Vec<_> = (0..7).map(|_| open_tab(&saves)).collect();
    let old_version = old[0].1.as_ref().unwrap()["version"].clone();
    let (opening, waited, took) = std::thread::scope(|threads| {
        let opening = threads.spawn(|| {
            let started = Instant::now();
            let opened = open_tab(&slow).1;
            (opened, started.elapsed())
        });
        std::thread::sleep(Duration::from_secs(1));
        let took = reload();
        let (opened, waited) = opening.join().unwrap();
        (opened, waited, took)
    });
    eprintln!("reload: page_loaded returned in {took:?}; the old open ended after {waited:?}");
    assert!(took < Duration::from_millis(100), "{took:?}");
    let error = opening.unwrap_err();
    assert!(waited < bound, "{waited:?} {error}");
    assert!(
        error["message"].as_str().unwrap().contains("cancelled"),
        "{error}"
    );
    closed(&old[0].0, &old_version);
    for (id, page) in &old[1..] {
        closed(id, &page.as_ref().unwrap()["version"]);
    }

    // The new page can open all eight tabs again.
    let new: Vec<_> = (0..8).map(|_| open_tab(&saves)).collect();
    for (_, page) in &new {
        page.as_ref().unwrap();
    }
    let (id, page) = (&new[0].0, new[0].1.as_ref().unwrap());

    // A save in flight when the page is replaced ends, then its tab closes. A tab opened
    // after the reload is kept, and it opens even when it reaches the source before the
    // release does, with all eight of the old page's tabs still listed.
    let staged = run(
        id,
        json!({"kind":"stage","version":page["version"],"changes":[
        {"kind":"update","rowId":page["rowIds"][0],"fields":[{"column":1,"value":"11"}]}]}),
    )
    .unwrap();
    let reviewed = run(id, json!({"kind":"review","version":staged["version"]})).unwrap();
    HOLD_RELOAD_SAVES.store(true, Ordering::Release);
    let (saved, took, kept) = std::thread::scope(|threads| {
        let saving = threads.spawn(|| {
            run(
                id,
                json!({"kind":"apply","reviewId":reviewed["batchReview"]["id"]}),
            )
        });
        std::thread::sleep(Duration::from_secs(1));
        let workspace = desktop.app.state::<crate::workspaces::Workspaces>().sole();
        let hold = workspace.workbench.hold_duckdb_release();
        let took = reload();
        // Sent by the new page while the save still holds the source.
        let kept = threads.spawn(|| open_tab(&saves));
        let saved = saving.join().unwrap();
        HOLD_RELOAD_SAVES.store(false, Ordering::Release);
        let kept = kept.join().unwrap();
        drop(hold);
        (saved, took, kept)
    });
    assert!(took < Duration::from_millis(100), "{took:?}");
    let saved = saved.unwrap();
    assert_eq!(saved["batchReceipt"]["state"], "committed", "{saved}");
    closed(id, &saved["version"]);
    for (id, page) in &new[1..] {
        closed(id, &page.as_ref().unwrap()["version"]);
    }
    let (kept, page) = (kept.0, kept.1.unwrap());
    let read = run(
        &kept,
        json!({"kind":"page","version":page["version"],"direction":"refresh"}),
    )
    .unwrap();
    assert!(read["rows"].to_string().contains("\"11\""), "{read}");
}
