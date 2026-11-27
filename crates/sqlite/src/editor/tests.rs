use super::*;
use crate::{Intent, Selection};
use datastratum_core::Value;
use rusqlite::Connection;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::{TempDir, tempdir};

struct Fixture {
    dir: TempDir,
    path: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let path = dir.path().join("editor.sqlite3");
        Connection::open(&path).unwrap().execute_batch("CREATE TABLE records(id INTEGER PRIMARY KEY,value); INSERT INTO records(value) VALUES(1)").unwrap();
        Self { dir, path }
    }
    fn session(&self, access: Access) -> Session {
        Selection::capture(&self.path, &self.dir.path().join("private"), Intent::Open)
            .unwrap()
            .open(access)
            .unwrap()
    }
}
fn go(e: &mut Editor, sql: &str) -> Outcome {
    let units = plan(sql, 0, 0, Scope::All).unwrap();
    assert_eq!(units.len(), 1);
    e.execute(&units[0], Arc::new(AtomicBool::new(false)))
}
fn ok(e: &mut Editor, sql: &str) -> Outcome {
    let r = go(e, sql);
    assert_eq!(r.error, None, "{sql}");
    r
}
const TRIGGER: &str = "CREATE TRIGGER record_change AFTER UPDATE ON records BEGIN SELECT 'a; b'; SELECT CASE WHEN NEW.value IS NULL THEN 'empty' ELSE 'set' END; END;";
#[test]
fn statement_boundaries_selection_format_and_utf16() {
    let doc = format!("-- 🌮;\n{TRIGGER}\nSELECT 'done;';");
    let all = plan(&doc, 0, 0, Scope::All).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].end_line, 2);
    assert_eq!(all[1].start_line, 3);
    let i = doc[..doc.find("THEN").unwrap()].encode_utf16().count() as u32;
    assert_eq!(
        plan(&doc, i, i, Scope::Statement).unwrap()[0].sql(),
        TRIGGER
    );
    assert!(matches!(
        plan(&doc, i, i + 4, Scope::Selection),
        Err(SyntaxError::Partial)
    ));
    assert!(matches!(
        plan(&doc, 4, 4, Scope::Statement),
        Err(SyntaxError::Range)
    ));
    let end = doc.find("\nSELECT 'done").unwrap();
    let end = doc[..end].encode_utf16().count() as u32;
    assert_eq!(plan(&doc, 0, end, Scope::Selection).unwrap().len(), 1);
    let original = "select id,'😀; x' as label,value from records where id > 0 order by id;";
    let formatted = format_sql(original).unwrap();
    assert!(formatted.starts_with("SELECT id,\n"));
    assert!(formatted.contains("'😀; x' AS label"));
    assert!(formatted.contains("\nORDER BY id;"));
    validate_format(original, &formatted).unwrap();
    assert!(validate_format(original, &formatted.replace("😀; x", "😀; X")).is_err());
    assert!(format_sql(TRIGGER).is_err());
    assert!(format_sql("select :from").is_err());
}
#[test]
fn preview_never_prepares_sql_and_schema_dependencies_run_in_order() {
    let f = Fixture::new();
    let mut e = f.session(Access::ReadWrite).open_editor().unwrap();
    let before = e
        .file
        .db
        .pragma_query_one::<i32>(None, "user_version")
        .unwrap();
    let preview = plan("PRAGMA user_version=37;", 0, 0, Scope::All).unwrap();
    assert_eq!(preview.len(), 1);
    assert_eq!(
        e.file
            .db
            .pragma_query_one::<i32>(None, "user_version")
            .unwrap(),
        before
    );
    let sql = format!(
        "CREATE TABLE receipt(v); INSERT INTO receipt VALUES('recorded'); {TRIGGER} UPDATE records SET value=2; SELECT v FROM receipt;"
    );
    let units = plan(&sql, 0, 0, Scope::All).unwrap();
    assert_eq!(units.len(), 5);
    let cancel = Arc::new(AtomicBool::new(false));
    for u in &units[..4] {
        assert_eq!(e.execute(u, cancel.clone()).error, None);
    }
    assert_eq!(
        e.execute(&units[4], cancel).rows,
        vec![vec![Value::Text("recorded".into())]]
    );
    let err = go(&mut e, "SELECT absent_column FROM receipt")
        .error
        .unwrap();
    assert_eq!(err.code, Some(ffi::SQLITE_ERROR));
}
#[test]
fn actual_storage_classes_and_empty_or_non_utf8_values_survive() {
    let f = Fixture::new();
    let mut e = f.session(Access::ReadOnly).open_editor().unwrap();
    let r = ok(
        &mut e,
        "SELECT 9007199254740993 AS v, 1.25, NULL, '', X'', X'00FFAB', CAST(X'FF' AS TEXT) UNION ALL SELECT '9007199254740993',0.0,NULL,'',X'',X'',NULL;",
    );
    assert_eq!(
        r.rows[0],
        vec![
            Value::Int64("9007199254740993".into()),
            Value::Float("1.25".into()),
            Value::Null,
            Value::Text(String::new()),
            Value::Bytes(vec![]),
            Value::Bytes(vec![0, 255, 171]),
            Value::NativeBinary(vec![255])
        ]
    );
    assert_eq!(r.rows[1][0], Value::Text("9007199254740993".into()));
    assert_eq!(r.affected_rows, None);
    assert_eq!(
        go(&mut e, "UPDATE records SET value=2").error.unwrap().code,
        Some(ffi::SQLITE_READONLY)
    );
}
#[test]
fn file_scope_survives_all_entry_points_and_native_modes() {
    let f = Fixture::new();
    let target = f.dir.path().join("other.sqlite3");
    let mut e = f.session(Access::ReadWrite).open_editor().unwrap();
    for sql in [
        format!("ATTACH '{}' AS other", target.display()),
        format!("VACUUM INTO '{}'", target.display()),
        "DETACH main".into(),
        "PRAGMA temp_store_directory='.'".into(),
        "PRAGMA query_only=OFF".into(),
        "PRAGMA user_version=42".into(),
    ] {
        let r = go(&mut e, &sql);
        assert_eq!(r.error.unwrap().code, Some(ffi::SQLITE_AUTH));
        assert!(!target.exists());
    }
    assert!(
        go(&mut e, "SELECT load_extension('unused')")
            .error
            .is_some()
    );
    assert_eq!(
        ok(&mut e, "PRAGMA user_version").rows,
        vec![vec![Value::Int64("0".into())]]
    );
    assert!(go(&mut e, "SELECT ?1").error.is_some());
}
#[test]
fn independent_transactions_busy_commit_and_close_rollback() {
    let f = Fixture::new();
    let s = f.session(Access::ReadWrite);
    let mut writer = s.open_editor().unwrap();
    let mut reader = s.open_editor().unwrap();
    assert!(!ok(&mut reader, "BEGIN").autocommit);
    ok(&mut reader, "SELECT value FROM records");
    assert!(!ok(&mut writer, "BEGIN IMMEDIATE").autocommit);
    ok(&mut writer, "UPDATE records SET value=2");
    let blocked = go(&mut writer, "COMMIT");
    assert_eq!(blocked.error.unwrap().code, Some(ffi::SQLITE_BUSY));
    assert!(!blocked.autocommit);
    assert!(ok(&mut reader, "ROLLBACK").autocommit);
    assert!(ok(&mut writer, "COMMIT").autocommit);
    assert_eq!(
        ok(&mut reader, "SELECT value FROM records").rows[0][0],
        Value::Int64("2".into())
    );
    ok(&mut writer, "SAVEPOINT stage");
    ok(&mut writer, "UPDATE records SET value=3");
    ok(&mut writer, "ROLLBACK TO stage");
    ok(&mut writer, "UPDATE records SET value=4");
    writer.close().unwrap();
    assert_eq!(
        ok(&mut reader, "SELECT value FROM records").rows[0][0],
        Value::Int64("2".into())
    );
}
#[test]
fn limited_returning_reaches_the_terminal_write_receipt() {
    let f = Fixture::new();
    let s = f.session(Access::ReadWrite);
    let mut e = s.open_editor().unwrap();
    let r = ok(
        &mut e,
        "WITH RECURSIVE nums(v) AS (VALUES(1) UNION ALL SELECT v+1 FROM nums WHERE v<1210) INSERT INTO records(value) SELECT v FROM nums RETURNING id,value",
    );
    assert!(r.limited && r.autocommit);
    assert_eq!(r.rows.len(), 1000);
    assert_eq!(r.affected_rows, Some(1210));
    let r = ok(
        &mut e,
        "INSERT INTO records(value) VALUES(2) RETURNING zeroblob(65537)",
    );
    assert!(r.limited);
    assert!(r.rows.is_empty());
    assert_eq!(r.affected_rows, Some(1));
    let mut reader = s.open_editor().unwrap();
    assert_eq!(
        ok(&mut reader, "SELECT count(*) FROM records").rows[0][0],
        Value::Int64("1212".into())
    );
}
#[test]
fn cancellation_before_dispatch_and_native_interrupt_are_distinct() {
    let f = Fixture::new();
    let s = f.session(Access::ReadWrite);
    let mut e = s.open_editor().unwrap();
    let skip = plan("DELETE FROM records", 0, 0, Scope::All).unwrap();
    let cancelled = e.execute(&skip[0], Arc::new(AtomicBool::new(true)));
    assert_eq!(
        cancelled.error.unwrap(),
        Error::new(Failure::Interrupted, None)
    );
    ok(&mut e, "BEGIN");
    let handle = e.interrupt_handle();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker = cancelled.clone();
    let query=plan("WITH RECURSIVE numbers(v) AS (VALUES(1) UNION ALL SELECT v+1 FROM numbers WHERE v<1000000000) SELECT sum(v) FROM numbers;",0,0,Scope::All).unwrap();
    let job = std::thread::spawn(move || {
        let result = e.execute(&query[0], worker);
        (e, result)
    });
    std::thread::sleep(Duration::from_millis(40));
    cancelled.store(true, Ordering::Release);
    handle.interrupt();
    let (mut e, result) = job.join().unwrap();
    assert_eq!(
        result.error.unwrap(),
        Error::new(Failure::Interrupted, Some(ffi::SQLITE_INTERRUPT))
    );
    assert!(!result.autocommit);
    assert!(ok(&mut e, "ROLLBACK").autocommit);
    assert_eq!(
        ok(&mut e, "SELECT count(*) FROM records").rows[0][0],
        Value::Int64("1".into())
    );
}
#[cfg(unix)]
#[test]
fn stale_file_rejects_new_editors_and_existing_dispatch() {
    let f = Fixture::new();
    let s = f.session(Access::ReadWrite);
    let mut e = s.open_editor().unwrap();
    fs::rename(&f.path, f.path.with_extension("moved")).unwrap();
    Connection::open(&f.path)
        .unwrap()
        .execute_batch("CREATE TABLE replacement(v)")
        .unwrap();
    assert!(s.open_editor().is_err());
    assert_eq!(
        go(&mut e, "UPDATE records SET value=0").error.unwrap().kind,
        Failure::File
    );
}
#[test]
#[ignore = "requires the generated project SQLite fixture"]
fn project_fixture_copy_executes_with_exact_types_and_preserves_its_bytes() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("copy.db");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/.local/files-sqlite/ecommerce.sqlite3");
    fs::copy(fixture, &path).unwrap();
    let original = fs::read(&path).unwrap();
    let f = Fixture { dir, path };
    let s = f.session(Access::ReadOnly);
    let mut e = s.open_editor().unwrap();
    let r = ok(
        &mut e,
        "SELECT CASE id WHEN 1 THEN exact_integer ELSE decimal_text END AS reading,notes FROM type_samples ORDER BY id",
    );
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int64("9007199254740993".into()), Value::Null],
            vec![Value::Text("-0.00000001".into()), Value::Text("".into())]
        ]
    );
    e.close().unwrap();
    s.close().unwrap();
    assert_eq!(fs::read(&f.path).unwrap(), original);
}

#[test]
fn validating_a_formatted_select_inside_a_mixed_document_preserves_neighbors() {
    let before = "INSERT INTO records(value) VALUES(1);\n";
    let query = "select id,value from records order by id;";
    let after = "\nDELETE FROM records WHERE value IS NULL;";
    let original = format!("{before}{query}{after}");
    let candidate = format!("{before}{}{after}", format_sql(query).unwrap());
    validate_format(&original, &candidate).unwrap();
    validate_format(&candidate, &original).unwrap();
    for (left, right) in [
        ("SELECT X'00';", "SELECT X '00';"),
        ("SELECT 1e-2;", "SELECT 1e -2;"),
        ("SELECT a<=b;", "SELECT a < = b;"),
        ("SELECT $name::one(arg);", "SELECT $name::one (arg);"),
        ("SELECT x AS myName;", "SELECT x AS MYNAME;"),
        ("SELECT 'ABC';", "SELECT 'abc';"),
    ] {
        assert!(validate_format(left, right).is_err());
    }
    for unbalanced in ["SELECT )", "SELECT ((1)"] {
        assert!(format_sql(unbalanced).is_err());
    }
}

#[test]
fn failed_dml_preserves_direct_partial_changes_and_observed_transaction_state() {
    let f = Fixture::new();
    let s = f.session(Access::ReadWrite);
    let mut e = s.open_editor().unwrap();
    let mut observer = s.open_editor().unwrap();
    ok(
        &mut e,
        "CREATE TABLE ordered(id INTEGER PRIMARY KEY, value INTEGER UNIQUE)",
    );
    ok(&mut e, "INSERT INTO ordered VALUES(1,1),(2,2)");
    let r = go(&mut e, "UPDATE OR FAIL ordered SET value=9");
    let error = r.error.unwrap();
    assert_eq!(error.code, Some(ffi::SQLITE_CONSTRAINT_UNIQUE));
    assert!(error.verify_changes && r.autocommit);
    assert_eq!(r.affected_rows, Some(1));
    assert_eq!(
        ok(&mut observer, "SELECT value FROM ordered ORDER BY id").rows,
        vec![
            vec![Value::Int64("9".into())],
            vec![Value::Int64("2".into())]
        ]
    );
    ok(&mut e, "BEGIN");
    let r = go(&mut e, "UPDATE OR FAIL ordered SET value=7");
    assert!(!r.autocommit);
    assert_eq!(r.affected_rows, Some(1));
    assert!(r.error.unwrap().verify_changes);
    assert_eq!(
        ok(&mut e, "SELECT value FROM ordered WHERE id=1").rows[0][0],
        Value::Int64("7".into())
    );
    ok(&mut e, "ROLLBACK");
    assert_eq!(
        ok(&mut e, "SELECT value FROM ordered WHERE id=1").rows[0][0],
        Value::Int64("9".into())
    );
    let abort = go(&mut e, "UPDATE OR ABORT ordered SET value=5");
    assert!(!abort.error.unwrap().verify_changes);
    assert_eq!(abort.affected_rows, None);
    let absent = go(&mut e, "UPDATE missing SET value=3");
    assert!(!absent.error.unwrap().verify_changes);
    assert_eq!(absent.affected_rows, None);
}

#[test]
fn trigger_only_effects_require_verification_without_stale_direct_count() {
    let f = Fixture::new();
    let s = f.session(Access::ReadWrite);
    let mut e = s.open_editor().unwrap();
    ok(&mut e, "CREATE TABLE events(v)");
    ok(&mut e, "CREATE VIEW input AS SELECT value FROM records");
    ok(
        &mut e,
        "CREATE TRIGGER forward INSTEAD OF INSERT ON input BEGIN INSERT INTO events VALUES(NEW.value); SELECT RAISE(FAIL,'later'); END;",
    );
    ok(&mut e, "INSERT INTO records(value) VALUES(3),(4)");
    let failed = go(&mut e, "INSERT INTO input VALUES(12)");
    let err = failed.error.unwrap();
    assert_eq!(err.code, Some(ffi::SQLITE_CONSTRAINT_TRIGGER));
    assert!(err.verify_changes);
    assert_eq!(failed.affected_rows, None);
    assert_eq!(
        ok(&mut e, "SELECT v FROM events").rows[0][0],
        Value::Int64("12".into())
    );
}
