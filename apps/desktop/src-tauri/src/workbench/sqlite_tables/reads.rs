//! A Table Data tab opens without rows and reads them with a read token, as the
//! window does after `sqlite_table_open`, so a slow first read has no budget and
//! Cancel stops it.
use super::*;
use datastratum_core::SqliteObjectKind;
use datastratum_sqlite::{Access, Intent, Selection};
use std::time::{Duration, Instant};

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_first_read_runs_past_the_old_budget_and_cancel_stops_it() {
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join("slow.sqlite");
    {
        // Four million rows, and a view of 32 million that the first page
        // orders in full: SQLite visits every row to find the first 100.
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE n (x INTEGER PRIMARY KEY, m INTEGER NOT NULL);
             INSERT INTO n
               WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 4000000)
               SELECT x, (x * 7919) % 1000003 FROM c;
             CREATE VIEW v AS SELECT a.m AS m, b.x AS y FROM n AS a CROSS JOIN n AS b WHERE b.x <= 8;",
        )
        .unwrap();
    }
    let mut session = Selection::capture(&path, &state.path().join("private"), Intent::Open)
        .unwrap()
        .open(Access::ReadOnly)
        .unwrap();
    let listed = session.catalog_objects(None, 0).unwrap();
    let object = listed.items.iter().find(|o| o.name == "v").unwrap();
    let client = session.open_table(listed.version, object).unwrap();
    let activity = journal(state.path().into()).await.unwrap();
    let selection = Uuid::new_v4();
    let audit = ReadActivity::open(activity, selection, 1).await.unwrap();
    let mut snapshot = super::big::snapshot("v", listed.version);
    snapshot.object_kind = SqliteObjectKind::View;
    let mut data = Data::new(snapshot, client, audit, selection);
    assert!(data.snapshot.needs_read && data.snapshot.rows.is_empty());
    // The first read sorts the view. Cancel it after 1.5 s, twice the budget
    // a read without a token had.
    let cancel = Arc::new(AtomicBool::new(false));
    let began = Instant::now();
    let (read, ()) = tokio::join!(
        data.read_query(Direction::Refresh, None, Some(cancel.clone())),
        async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            cancel.store(true, Ordering::Release);
        }
    );
    let error = read.expect_err("the read was still running when cancelled");
    assert_eq!(error.message, "The read was cancelled.");
    assert!(began.elapsed() >= Duration::from_millis(1500));
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "{:?}",
        began.elapsed()
    );
    // The tab still needs its rows and can read them again.
    assert!(data.snapshot.needs_read && data.snapshot.rows.is_empty());
    assert!(data.snapshot.read_error.is_none());
    let began = Instant::now();
    data.read_query(
        Direction::Refresh,
        None,
        Some(Arc::new(AtomicBool::new(false))),
    )
    .await
    .unwrap();
    let took = began.elapsed();
    println!("first read without Cancel: {took:?}");
    assert!(!data.snapshot.needs_read);
    assert_eq!(data.snapshot.rows.len(), 100);
    assert!(
        took > Duration::from_millis(750),
        "the read finished in {took:?}, within the old budget"
    );
}
