//! An import whose connection goes silent before its COPY, on the project-owned
//! PostgreSQL development fixture, through a proxy that silences the connection when
//! the client sends a chosen statement. Every statement the import sends before its COPY
//! has its own bound, Cancel is watched throughout, and a session whose rollback was not
//! confirmed is sent at most a ROLLBACK, never a COMMIT.
#![cfg(feature = "fixtures")]

use datastratum_core::{ExportFormat, Value};
use datastratum_import::decode;
use datastratum_postgres::table::{
    Table,
    import::{self, Original, Outcome, Target},
};
use datastratum_postgres::{Session, TransactionStatus};
use std::future::ready;
use std::time::{Duration, Instant};
#[path = "support/silent.rs"]
mod silent;
#[path = "support/table_fixture.rs"]
mod table_fixture;
use silent::{Silent, statements};
use table_fixture::{config, fixture_port, rows, session, with_schema};

/// The first statement of the append's transaction, before any server timeout is set.
const SEARCH_PATH: &[u8] = b"current_setting('search_path')";
/// The Parse that takes the table's lock, sent outside the session's operations.
const INSERT_PARSE: &[u8] = b"RETURNING reviewed.tableoid";
/// The start of the COPY.
const COPY_START: &[u8] = b") FROM STDIN";
/// After the COPY, the first statement of the settings and recheck before COMMIT. The
/// recheck before the COPY sends the same text, so the proxy looks for it only after the
/// COPY's start.
const AFTER_COPY: &[u8] = b"search_path TO pg_catalog, pg_temp";

const UNANSWERED: &str =
    "PostgreSQL did not answer while the append was being prepared (30 seconds).";
const CANCELLED: &str = "The append was cancelled or its authorization changed.";
const LONGEST: Duration = Duration::from_secs(60);

struct Ended {
    outcome: Outcome,
    took: Duration,
    /// The statements each connection sent after the silence.
    sent: Vec<Vec<String>>,
    session_closed: bool,
    rows_stored: Value,
}

/// Append two rows through a proxy that goes silent when the client sends `trigger`.
/// With `cancel_after`, the guard refuses that long after the silence, as Cancel does.
async fn silent_append(schema: &str, trigger: &[u8], cancel_after: Option<Duration>) -> Ended {
    silent_append_after(schema, None, trigger, cancel_after).await
}

/// As [`silent_append`], with the trigger looked for only once the client has sent
/// `after`.
async fn silent_append_after(
    schema: &str,
    after: Option<&[u8]>,
    trigger: &[u8],
    cancel_after: Option<Duration>,
) -> Ended {
    let mut tab = session().await;
    let q = format!("{schema}.target");
    rows(
        &mut tab,
        &format!("CREATE TABLE {q} (id bigint PRIMARY KEY, note text)"),
    )
    .await;
    let table = Table::describe(&mut tab, schema, "target").await.unwrap();
    let proxy = Silent::start(fixture_port()).await;
    let mut job = Session::connect_loopback_fixture(config(proxy.port))
        .await
        .unwrap();
    let target = Target::inspect(&mut job, &table).await.unwrap();
    let original = Original::capture(&mut job).await.unwrap();
    let prepared = target
        .prepare(
            &decode(ExportFormat::Csv, b"id,note\n1,a\n2,b").unwrap(),
            &[Some(1), Some(2)],
        )
        .unwrap();
    match after {
        Some(after) => proxy.silence_on_after(after, trigger),
        None => proxy.silence_on(trigger),
    }
    let mut silenced: Option<Instant> = None;
    let started = Instant::now();
    let outcome = tokio::time::timeout(
        LONGEST,
        import::append(&mut job, &target, &prepared, |_| {
            let go = match cancel_after {
                Some(after) if proxy.is_silent() => {
                    silenced.get_or_insert_with(Instant::now).elapsed() < after
                }
                _ => true,
            };
            ready(go)
        }),
    )
    .await
    .unwrap_or_else(|_| panic!("the import did not end within {LONGEST:?}"));
    let took = started.elapsed();
    assert!(proxy.is_silent(), "the trigger was never sent");
    // A retired session ends in the background within 2 seconds.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let sent = proxy.sent().iter().map(statements).collect();
    let session_closed = job.operation().is_err();
    let rows_stored = rows(&mut tab, &format!("SELECT count(*) FROM {q}")).await[0][0].clone();
    // The job's own backend: the server ends it once the proxy closes its connection.
    drop(job);
    let mut gone = false;
    for _ in 0..100 {
        let left = rows(
            &mut tab,
            &format!(
                "SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE pid = {}",
                original.pid
            ),
        )
        .await;
        if left == [vec![Value::Int64("0".into())]] {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(proxy);
    assert!(gone, "the job's session stayed on the server");
    println!(
        "{}: ended after {took:?} with {outcome:?}; sent after the silence: {sent:?}",
        String::from_utf8_lossy(trigger)
    );
    Ended {
        outcome,
        took,
        sent,
        session_closed,
        rows_stored,
    }
}

/// After the silence the client sent only the statement that met it and `ROLLBACK`:
/// never `COMMIT`, nor any other statement.
fn sent_nothing_else(ended: &Ended, trigger: &[u8]) {
    let trigger = String::from_utf8_lossy(trigger);
    for statement in ended.sent.iter().flatten() {
        assert!(
            statement.contains(trigger.as_ref()) || statement == "ROLLBACK",
            "sent after the silence: {statement}"
        );
        assert!(!statement.to_uppercase().contains("COMMIT"), "{statement}");
    }
}

/// Each statement before the COPY that goes unanswered ends the import at its own
/// 30-second bound. The session is retired unconfirmed, so the import is recorded as
/// aborted: no COMMIT was sent, and the rollback is not claimed.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn each_statement_before_the_copy_has_its_own_bound_on_a_silent_connection() {
    for trigger in [SEARCH_PATH, INSERT_PARSE, COPY_START] {
        with_schema(|schema| async move {
            let ended = silent_append(&schema, trigger, None).await;
            assert!(
                matches!(&ended.outcome, Outcome::Aborted(p) if p.message == UNANSWERED),
                "{:?}",
                ended.outcome
            );
            assert!(ended.took >= Duration::from_secs(30), "{:?}", ended.took);
            assert!(ended.took < Duration::from_secs(40), "{:?}", ended.took);
            assert!(ended.session_closed);
            assert_eq!(ended.rows_stored, Value::Int64("0".into()));
            sent_nothing_else(&ended, trigger);
        })
        .await;
    }
}

/// Cancel before the COPY on a silent connection ends the import within seconds, not at
/// the statement's bound. The rollback cannot be confirmed, so the session is closed, and
/// it is sent at most a ROLLBACK after the silence, never a COMMIT.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn cancel_before_the_copy_ends_a_silent_import_and_sends_nothing_after_it() {
    with_schema(|schema| async move {
        let ended = silent_append(&schema, SEARCH_PATH, Some(Duration::from_millis(300))).await;
        assert!(
            matches!(&ended.outcome, Outcome::Aborted(p) if p.message == CANCELLED),
            "{:?}",
            ended.outcome
        );
        assert!(ended.took < Duration::from_secs(6), "{:?}", ended.took);
        assert!(ended.session_closed);
        assert_eq!(ended.rows_stored, Value::Int64("0".into()));
        sent_nothing_else(&ended, SEARCH_PATH);
    })
    .await
}

/// Cancel after the COPY, while the settings and the recheck before COMMIT run on a
/// silent connection, ends the import within seconds, not at the 120-second bound of each
/// of those statements. The rows already sent are rolled back by the server when the
/// connection closes; the rollback is not claimed, and COMMIT is never sent.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn cancel_after_the_copy_ends_a_silent_import_and_sends_nothing_after_it() {
    with_schema(|schema| async move {
        let ended = silent_append_after(
            &schema,
            Some(COPY_START),
            AFTER_COPY,
            Some(Duration::from_millis(300)),
        )
        .await;
        assert!(
            matches!(&ended.outcome, Outcome::Aborted(p) if p.message == CANCELLED),
            "{:?}",
            ended.outcome
        );
        assert!(ended.took < Duration::from_secs(8), "{:?}", ended.took);
        assert!(ended.session_closed);
        assert_eq!(ended.rows_stored, Value::Int64("0".into()));
        sent_nothing_else(&ended, AFTER_COPY);
    })
    .await
}

/// Control on an answering connection: Cancel while the append waits for the table's
/// lock, before the COPY, reaches the server at once instead of after the 3-second lock
/// timeout, and the rollback is confirmed.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn cancel_while_waiting_for_the_tables_lock_confirms_the_rollback() {
    with_schema(|schema| async move {
        let mut tab = session().await;
        let q = format!("{schema}.locked");
        rows(
            &mut tab,
            &format!("CREATE TABLE {q} (id bigint PRIMARY KEY)"),
        )
        .await;
        let table = Table::describe(&mut tab, &schema, "locked").await.unwrap();
        let mut job = session().await;
        let target = Target::inspect(&mut job, &table).await.unwrap();
        let prepared = target
            .prepare(&decode(ExportFormat::Csv, b"id\n1").unwrap(), &[Some(1)])
            .unwrap();
        let mut blocker = session().await;
        rows(&mut blocker, "BEGIN").await;
        rows(
            &mut blocker,
            &format!("LOCK TABLE {q} IN ACCESS EXCLUSIVE MODE"),
        )
        .await;
        let started = Instant::now();
        let outcome = import::append(&mut job, &target, &prepared, |_| {
            ready(started.elapsed() < Duration::from_millis(500))
        })
        .await;
        let took = started.elapsed();
        rows(&mut blocker, "ROLLBACK").await;
        println!("cancelled while locked: ended after {took:?} with {outcome:?}");
        assert!(
            matches!(&outcome, Outcome::RolledBack(p) if p.message == CANCELLED),
            "{outcome:?}"
        );
        assert!(took < Duration::from_secs(2), "{took:?}");
        assert_eq!(job.transaction_status(), TransactionStatus::Idle);
        assert!(job.operation().is_ok());
        assert_eq!(
            rows(&mut tab, &format!("SELECT count(*) FROM {q}")).await,
            [vec![Value::Int64("0".into())]]
        );
    })
    .await
}

/// Identifying the job's session, before its transaction, has its own bound too.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn identifying_the_import_session_ends_on_a_silent_connection() {
    let proxy = Silent::start(fixture_port()).await;
    let mut job = Session::connect_loopback_fixture(config(proxy.port))
        .await
        .unwrap();
    proxy.silence();
    let started = Instant::now();
    let identified = tokio::time::timeout(LONGEST, Original::capture(&mut job))
        .await
        .unwrap_or_else(|_| panic!("the identification did not end within {LONGEST:?}"));
    let took = started.elapsed();
    println!("identification ended after {took:?}: {identified:?}");
    let problem = identified.unwrap_err();
    assert_eq!(
        problem.message,
        "PostgreSQL did not identify the import session within 30 seconds. No rows were sent."
    );
    assert!(took < Duration::from_secs(40), "{took:?}");
    assert!(job.operation().is_err());
}
