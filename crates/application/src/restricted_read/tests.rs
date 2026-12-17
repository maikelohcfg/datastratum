use super::*;
use datastratum_core::RestrictedReadErrorKind as Kind;
use std::sync::Mutex;

fn kind(dialect: Dialect, sql: &str) -> Option<Kind> {
    admit(dialect, sql).err().map(|e| e.kind)
}

#[test]
fn admission_rejects_scripts_parameters_and_oversized_text() {
    for dialect in [Dialect::Postgresql, Dialect::Mysql] {
        assert_eq!(kind(dialect, "SELECT 1"), None);
        assert_eq!(kind(dialect, "SELECT 1;"), None);
        assert_eq!(kind(dialect, "  -- note\n SELECT 1 ; "), None);
        assert_eq!(
            kind(dialect, "SELECT 1; SELECT 2"),
            Some(Kind::MultipleStatements)
        );
        assert_eq!(
            kind(dialect, "COMMIT; INSERT INTO t VALUES (1)"),
            Some(Kind::MultipleStatements)
        );
        assert_eq!(kind(dialect, ""), Some(Kind::InvalidRequest));
        assert_eq!(kind(dialect, "SELECT '\0'"), Some(Kind::InvalidRequest));
        let large = format!("SELECT '{}'", "x".repeat(RESTRICTED_READ_MAX_SQL_BYTES));
        assert_eq!(kind(dialect, &large), Some(Kind::TooLarge));
    }
    assert_eq!(
        kind(Dialect::Postgresql, "SELECT $1"),
        Some(Kind::Parameters)
    );
    // A semicolon inside a literal is not a boundary.
    assert_eq!(kind(Dialect::Postgresql, "SELECT 'a;b'"), None);
    assert_eq!(kind(Dialect::Mysql, "SELECT 'a;b'"), None);
    // A client-side delimiter script is not one server statement.
    assert!(kind(Dialect::Mysql, "DELIMITER //\nSELECT 1//\nSELECT 2//").is_some());
    // SQLite defers to its native prepare.
    assert_eq!(kind(Dialect::Sqlite, "SELECT 1; SELECT 2"), None);
}

#[test]
fn digest_identifies_the_exact_bytes() {
    let a = statement_digest("SELECT 1");
    assert_eq!(
        a,
        "sha256:e004ebd5b5532a4b85984a62f8ad48a81aa3460c1ca07701f386135d72cdecf5"
    );
    assert_ne!(a, statement_digest("SELECT 1 "));
}

#[derive(Default)]
struct Journal(Mutex<Vec<RestrictedReadAudit>>, bool);
impl RestrictedReadAuditSink for Journal {
    fn record(&self, event: &RestrictedReadAudit) -> Result<(), AuditUnavailable> {
        if self.1 {
            return Err(AuditUnavailable);
        }
        self.0.lock().unwrap().push(event.clone());
        Ok(())
    }
}

fn sqlite_target(dir: &std::path::Path) -> RestrictedTarget {
    use datastratum_sqlite::{Access, Intent, Selection};
    let db = dir.join("service.sqlite");
    if !db.exists() {
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch(
            "CREATE TABLE t(id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1),(2),(3);",
        )
        .unwrap();
    }
    let state = dir.join("state");
    let _ = std::fs::create_dir(&state);
    RestrictedTarget::Sqlite(
        Selection::capture(&db, &state, Intent::Open)
            .unwrap()
            .open(Access::ReadOnly)
            .unwrap(),
    )
}

fn request(operation: RestrictedOperation, sql: &str) -> RestrictedReadRequest {
    RestrictedReadRequest {
        client: "client-a".into(),
        connection_id: "file".into(),
        connection_revision: 1,
        operation,
        sql: sql.into(),
        caps: RestrictedReadCaps {
            max_rows: 2,
            ..Default::default()
        },
    }
}

#[tokio::test(flavor = "current_thread")]
async fn every_call_writes_one_audit_event_and_a_failed_audit_withholds_the_result() {
    let dir = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir.path()).unwrap();
    let journal = Journal::default();
    let never = std::future::pending::<()>;

    let run1 = run(
        sqlite_target(&dir),
        &request(RestrictedOperation::Execute, "SELECT id FROM t ORDER BY id"),
        never(),
        &journal,
    )
    .await;
    let Ok(RestrictedOutput::Rows(rows)) = &run1.result else {
        panic!("{:?}", run1.result)
    };
    assert_eq!(
        (rows.row_count, rows.truncated),
        (2, Some(RestrictedTruncation::Rows))
    );

    let run2 = run(
        sqlite_target(&dir),
        &request(RestrictedOperation::Execute, "DELETE FROM t"),
        never(),
        &journal,
    )
    .await;
    assert_eq!(run2.result.unwrap_err().kind, Kind::Refused);

    let run3 = run(
        sqlite_target(&dir),
        &request(RestrictedOperation::Explain, "SELECT * FROM t WHERE id = 2"),
        never(),
        &journal,
    )
    .await;
    assert!(matches!(run3.result, Ok(RestrictedOutput::Plan(_))));

    let run4 = run(
        sqlite_target(&dir),
        &request(RestrictedOperation::Execute, ""),
        never(),
        &journal,
    )
    .await;
    assert_eq!(run4.result.unwrap_err().kind, Kind::InvalidRequest);

    let events = journal.0.lock().unwrap().clone();
    assert_eq!(events.len(), 4, "one event per call");
    assert_eq!(events[0].outcome, "completed");
    assert_eq!(events[0].row_count, 2);
    assert_eq!(events[0].truncated, Some(RestrictedTruncation::Rows));
    assert_eq!(events[0].statement_digest, run1.statement_digest);
    assert_eq!(events[1].outcome, "native_refusal");
    assert_eq!(events[1].native_code.map(|c| c & 0xff), Some(23));
    assert_eq!(events[2].operation, RestrictedOperation::Explain);
    assert_eq!(events[3].outcome, "invalid_request");

    let failing = Journal(Mutex::default(), true);
    let withheld = run(
        sqlite_target(&dir),
        &request(RestrictedOperation::Execute, "SELECT 1"),
        never(),
        &failing,
    )
    .await;
    assert_eq!(withheld.result.unwrap_err().kind, Kind::Unavailable);
}

#[tokio::test(flavor = "current_thread")]
async fn cancelling_the_caller_interrupts_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir.path()).unwrap();
    let journal = Journal::default();
    let started = std::time::Instant::now();
    let result = run(
        sqlite_target(&dir),
        &request(
            RestrictedOperation::Execute,
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n",
        ),
        tokio::time::sleep(std::time::Duration::from_millis(200)),
        &journal,
    )
    .await;
    assert_eq!(result.result.unwrap_err().kind, Kind::Cancelled);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(journal.0.lock().unwrap()[0].outcome, "cancelled");
}

#[tokio::test(flavor = "current_thread")]
async fn approved_run_keeps_the_exact_audit_and_rechecks_the_identity() {
    let dir = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir.path()).unwrap();
    let mut observed = sqlite_target(&dir);
    let mut identity = observed.inspect().await.unwrap();
    observed.close();
    let request = request(
        RestrictedOperation::Execute,
        "SELECT id FROM t ORDER BY id ",
    );
    let journal = Journal::default();
    let approved = run_guided(
        sqlite_target(&dir),
        &request,
        std::future::pending(),
        &journal,
        &identity,
    )
    .await;
    assert!(
        matches!(approved.result, Ok(RestrictedOutput::Rows(_))),
        "{:?}",
        approved.result
    );
    identity.database.push_str("-different");
    let stale = run_guided(
        sqlite_target(&dir),
        &request,
        std::future::pending(),
        &journal,
        &identity,
    )
    .await;
    let error = stale.result.unwrap_err();
    assert_eq!(error.kind, Kind::SessionChanged);
    assert!(error.infrastructure);
    let events = journal.0.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].statement_digest, statement_digest(&request.sql));
    assert_eq!(events[1].statement_digest, events[0].statement_digest);
    assert_eq!(events[1].outcome, "session_changed");
}
