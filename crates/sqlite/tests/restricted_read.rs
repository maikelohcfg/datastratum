//! Native refusals of the restricted SQLite read handle against a real file.
use datastratum_core::{
    RestrictedReadCaps, RestrictedReadError, RestrictedReadErrorKind, RestrictedTruncation, Value,
};
use datastratum_sqlite::restricted_read::{execute, explain, inspect};
use datastratum_sqlite::{Access, Intent, Selection, Session};
use rusqlite::{Connection, ffi};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

struct Fixture {
    _dir: tempfile::TempDir,
    db: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let db = root.join("probe.sqlite");
        let state = root.join("state");
        std::fs::create_dir(&state).unwrap();
        let c = Connection::open(&db).unwrap();
        c.execute_batch(
            "CREATE TABLE probe(id INTEGER PRIMARY KEY, big INTEGER, real REAL, label TEXT, raw BLOB);
             INSERT INTO probe VALUES (1, 9223372036854775807, 0.1, 'one', x'00ff'),
                                      (2, -9223372036854775808, 1e300, 'two', x'');
             CREATE INDEX probe_label ON probe(label);
             CREATE TABLE wide(id INTEGER PRIMARY KEY, body TEXT);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50)
             INSERT INTO wide SELECT i, printf('%.500c', 'x') FROM n;",
        )
        .unwrap();
        drop(c);
        Self {
            _dir: dir,
            db,
            state,
        }
    }
    fn session(&self, access: Access) -> Session {
        Selection::capture(&self.db, &self.state, Intent::Open)
            .unwrap()
            .open(access)
            .unwrap()
    }
    fn run(
        &self,
        sql: &str,
    ) -> Result<datastratum_core::RestrictedReadResult, RestrictedReadError> {
        self.run_with(sql, RestrictedReadCaps::default())
    }
    fn run_with(
        &self,
        sql: &str,
        caps: RestrictedReadCaps,
    ) -> Result<datastratum_core::RestrictedReadResult, RestrictedReadError> {
        execute(
            self.session(Access::ReadOnly),
            sql,
            caps,
            Arc::new(AtomicBool::new(false)),
        )
    }
    fn snapshot(&self) -> (i64, i64, String) {
        let c = Connection::open(&self.db).unwrap();
        let rows = c
            .query_row("SELECT count(*) FROM probe", [], |r| r.get(0))
            .unwrap();
        let objects = c
            .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
            .unwrap();
        let labels = c
            .query_row("SELECT group_concat(label) FROM probe", [], |r| r.get(0))
            .unwrap();
        (rows, objects, labels)
    }
}

fn refused(result: Result<impl std::fmt::Debug, RestrictedReadError>) -> RestrictedReadError {
    let e = result.expect_err("the statement must be refused");
    assert_ne!(e.kind, RestrictedReadErrorKind::Timeout, "{e:?}");
    e
}

#[test]
fn writes_and_session_changes_are_refused_by_sqlite() {
    let f = Fixture::new();
    let before = f.snapshot();
    for sql in [
        "INSERT INTO probe(id) VALUES (9)",
        "UPDATE probe SET label = 'x'",
        "DELETE FROM probe",
        "REPLACE INTO probe(id) VALUES (1)",
        "WITH c AS (SELECT 1) INSERT INTO probe(id) SELECT 9 FROM c",
        "CREATE TABLE t(x)",
        "CREATE TEMP TABLE t(x)",
        "CREATE TEMP VIEW v AS SELECT 1",
        "DROP TABLE probe",
        "ALTER TABLE probe ADD COLUMN y",
        "CREATE INDEX i ON probe(label)",
        "ATTACH DATABASE ':memory:' AS other",
        "DETACH DATABASE temp",
        "PRAGMA query_only = 0",
        "PRAGMA writable_schema = 1",
        "PRAGMA journal_mode = DELETE",
        "SELECT * FROM pragma_query_only",
        "BEGIN",
        "BEGIN IMMEDIATE",
        "COMMIT",
        "SAVEPOINT s",
        "VACUUM",
        "VACUUM INTO '/tmp/restricted-read-copy.sqlite'",
        "ANALYZE",
        "REINDEX",
        "REINDEX probe_label",
    ] {
        let e = refused(f.run(sql));
        assert_eq!(e.kind, RestrictedReadErrorKind::Refused, "{sql}: {e:?}");
        // SQLITE_AUTH (23) from the authorizer during preparation, or
        // SQLITE_READONLY (8) where SQLite consults no authorizer (VACUUM)
        // and sqlite3_stmt_readonly reports a writing statement.
        let code = e.native_code.map(|c| c & 0xff);
        assert!(
            matches!(code, Some(ffi::SQLITE_AUTH | ffi::SQLITE_READONLY)),
            "{sql}: {e:?}"
        );
        println!("refused {sql:?}: {}", e.native_code.unwrap());
    }
    let e = refused(f.run("SELECT 1; INSERT INTO probe(id) VALUES (9)"));
    assert!(
        matches!(
            e.kind,
            RestrictedReadErrorKind::MultipleStatements | RestrictedReadErrorKind::Refused
        ),
        "{e:?}"
    );
    // SQLite reports a denied function as SQLITE_ERROR from the authorizer.
    let e = refused(f.run("SELECT load_extension('anything')"));
    assert_eq!(e.native_code, Some(ffi::SQLITE_ERROR));
    assert!(e.message.contains("not authorized"), "{e:?}");
    let e = refused(f.run("SELECT 1; SELECT 2"));
    assert_eq!(e.kind, RestrictedReadErrorKind::MultipleStatements);
    let e = refused(f.run("SELECT ?1"));
    assert_eq!(e.kind, RestrictedReadErrorKind::Parameters);
    let e = refused(f.run("SELECT * FROM missing"));
    assert_eq!(e.native_code, Some(ffi::SQLITE_ERROR));
    assert_eq!(f.snapshot(), before, "the file must be unchanged");
    assert!(!PathBuf::from("/tmp/restricted-read-copy.sqlite").exists());
}

#[test]
fn reads_are_typed_losslessly_and_capped() {
    let f = Fixture::new();
    let identity = inspect(&f.session(Access::ReadOnly)).unwrap();
    assert!(!identity.can_write && !identity.superuser);
    assert_eq!(identity.database, "probe.sqlite");

    let r = f
        .run("SELECT big, real, label, raw FROM probe ORDER BY id")
        .unwrap();
    assert_eq!(r.truncated, None);
    assert_eq!(r.columns[0].native_type, "INTEGER");
    assert_eq!(r.rows[0][0], Value::Int64("9223372036854775807".into()));
    assert_eq!(r.rows[1][0], Value::Int64("-9223372036854775808".into()));
    assert_eq!(r.rows[0][1], Value::Float("0.1".into()));
    assert_eq!(r.rows[1][1].clone(), Value::Float(1e300f64.to_string()));
    assert_eq!(r.rows[0][3], Value::Bytes(vec![0, 255]));
    assert_eq!(r.rows[1][3], Value::Bytes(vec![]));
    assert_eq!(
        r.encoded_bytes as usize,
        serde_json::to_vec(&r.rows).unwrap().len()
    );

    // Row cap: 200 by default even when the statement asks for more.
    let r = f
        .run("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT i FROM n LIMIT 100000")
        .unwrap();
    assert_eq!(
        (r.row_count, r.truncated),
        (200, Some(RestrictedTruncation::Rows))
    );
    let r = f
        .run_with(
            "SELECT id FROM wide",
            RestrictedReadCaps {
                max_rows: 7,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        (r.row_count, r.truncated),
        (7, Some(RestrictedTruncation::Rows))
    );

    // Byte cap: each row is ~510 bytes of compact JSON.
    let r = f
        .run_with(
            "SELECT body FROM wide ORDER BY id",
            RestrictedReadCaps {
                max_bytes: 2048,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(r.truncated, Some(RestrictedTruncation::Bytes));
    assert_eq!(r.row_count, 3);
    assert!(r.encoded_bytes <= 2048);
    assert_eq!(
        r.encoded_bytes as usize,
        serde_json::to_vec(&r.rows).unwrap().len()
    );
}

#[test]
fn time_cap_and_cancellation_interrupt_the_statement() {
    let f = Fixture::new();
    let endless =
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n";
    let started = Instant::now();
    let e = f
        .run_with(
            endless,
            RestrictedReadCaps {
                timeout_seconds: 1,
                ..Default::default()
            },
        )
        .unwrap_err();
    let took = started.elapsed();
    assert_eq!(e.kind, RestrictedReadErrorKind::Timeout, "{e:?}");
    assert_eq!(e.native_code, Some(ffi::SQLITE_INTERRUPT));
    assert!(took < Duration::from_secs(3), "{took:?}");

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        flag.store(true, Ordering::Release);
    });
    let started = Instant::now();
    let e = execute(
        f.session(Access::ReadOnly),
        endless,
        RestrictedReadCaps::default(),
        cancel,
    )
    .unwrap_err();
    canceller.join().unwrap();
    assert_eq!(e.kind, RestrictedReadErrorKind::Cancelled, "{e:?}");
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn explain_estimates_without_executing_and_writable_handles_are_ineligible() {
    let f = Fixture::new();
    let plan = explain(
        f.session(Access::ReadOnly),
        "SELECT * FROM probe WHERE label = 'one'",
        RestrictedReadCaps::default(),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let nodes: serde_json::Value = serde_json::from_str(&plan.plan_json).unwrap();
    assert!(
        nodes[0]["detail"].as_str().unwrap().contains("probe"),
        "{nodes}"
    );

    // Planning an endless statement returns immediately: it is never stepped.
    let started = Instant::now();
    explain(
        f.session(Access::ReadOnly),
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n",
        RestrictedReadCaps {
            timeout_seconds: 5,
            ..Default::default()
        },
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));

    let before = f.snapshot();
    for sql in ["DELETE FROM probe", "SELECT 1; DELETE FROM probe"] {
        refused(explain(
            f.session(Access::ReadOnly),
            sql,
            RestrictedReadCaps::default(),
            Arc::new(AtomicBool::new(false)),
        ));
    }
    assert_eq!(f.snapshot(), before);

    let writable = f.session(Access::ReadWrite);
    assert_eq!(
        inspect(&writable).unwrap_err().kind,
        RestrictedReadErrorKind::Ineligible
    );
    let e = execute(
        writable,
        "SELECT 1",
        RestrictedReadCaps::default(),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap_err();
    assert_eq!(e.kind, RestrictedReadErrorKind::Ineligible);
}
