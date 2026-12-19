//! Table Data reads in both directions, by key, by rowid and without a budget.
use super::*;
use crate::{Intent, Selection};
use datastratum_core::{FilterOperator, TableFilter, TableQuery, TableSort};
use rusqlite::Connection;
use std::sync::atomic::AtomicBool;
use tempfile::TempDir;

type Rows = Vec<Vec<Option<Value>>>;

fn session(sql: &str) -> (TempDir, Session) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reads.sqlite");
    Connection::open(&path).unwrap().execute_batch(sql).unwrap();
    let session = Selection::capture(&path, &dir.path().join("private"), Intent::Open)
        .unwrap()
        .open(Access::ReadOnly)
        .unwrap();
    (dir, session)
}

fn open(s: &mut Session, name: &str) -> Table {
    let page = s.catalog_objects(None, 0).unwrap();
    let object = page.items.into_iter().find(|o| o.name == name).unwrap();
    s.open_table(page.version, &object).unwrap()
}

fn query(limit: u16, order: &[(i16, bool, bool)], filters: Vec<TableFilter>) -> TableQuery {
    TableQuery {
        limit,
        order: order
            .iter()
            .map(|&(column, descending, nulls_first)| TableSort {
                column,
                descending,
                nulls_first,
            })
            .collect(),
        filters,
    }
}

fn read(t: &mut Table, q: &TableQuery, r: Read<'_>) -> Page {
    t.read(q, r, q.limit.into(), Some(Default::default()))
        .unwrap()
}

fn forward(t: &mut Table, q: &TableQuery) -> Rows {
    let mut page = read(t, q, Read::First);
    assert!(page.previous.is_none());
    let mut rows = page.rows.clone();
    while let Some(next) = page.next.clone() {
        page = read(t, q, Read::After(&next));
        assert!(page.previous.is_some());
        rows.extend(page.rows.clone());
    }
    rows
}

fn backward(t: &mut Table, q: &TableQuery) -> Rows {
    let mut page = read(t, q, Read::Last);
    assert!(page.next.is_none());
    let mut pages = vec![page.rows.clone()];
    while let Some(previous) = page.previous.clone() {
        page = read(t, q, Read::Before(&previous));
        assert!(page.next.is_some());
        pages.push(page.rows.clone());
    }
    pages.into_iter().rev().flatten().collect()
}

const SHAPES: &str = "
    CREATE TABLE numbered(id INTEGER PRIMARY KEY, v INTEGER, s TEXT NOT NULL);
    WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<1037)
      INSERT INTO numbered SELECT x, CASE WHEN x%7=0 THEN NULL ELSE x%13 END, 's'||(x%5) FROM n;
    CREATE TABLE uuids(id TEXT PRIMARY KEY NOT NULL, n INTEGER NOT NULL);
    INSERT INTO uuids SELECT lower(hex(randomblob(4))||'-'||hex(randomblob(2))||'-4'||substr(hex(randomblob(2)),2)||'-a'||substr(hex(randomblob(2)),2)||'-'||hex(randomblob(6))), id FROM numbered WHERE id<=433;
    CREATE TABLE pairs(a INTEGER NOT NULL, b TEXT NOT NULL, c INTEGER, PRIMARY KEY(a, b)) WITHOUT ROWID;
    INSERT INTO pairs SELECT id/7, substr('bAaézZä', id%7+1, 1), CASE WHEN id%9=0 THEN NULL ELSE id%4 END FROM numbered WHERE id<=600;
    CREATE TABLE loose(v INTEGER, t TEXT NOT NULL);
    INSERT INTO loose SELECT CASE WHEN id%11=0 THEN NULL ELSE id%17 END, 't'||(id%3) FROM numbered WHERE id<=523;
    CREATE VIEW seen AS SELECT v, t FROM loose;
    CREATE TABLE nullkeys(a TEXT COLLATE NOCASE, b INTEGER, c INTEGER, PRIMARY KEY(a, b));
    INSERT INTO nullkeys SELECT CASE WHEN id%10=0 THEN NULL ELSE substr('xXyYz', id%5+1, 1)||(id%3) END,
      CASE WHEN id%13=0 THEN NULL ELSE id END, id%4 FROM numbered WHERE id<=310;
";

#[test]
fn every_shape_reads_the_same_rows_in_both_directions() {
    let (_dir, mut s) = session(SHAPES);
    let above = TableFilter {
        column: 1,
        operator: FilterOperator::Gt,
        value: Some(Value::Int64("3".into())),
    };
    let cases = [
        ("numbered", query(100, &[], vec![]), Some(1037)),
        (
            "numbered",
            query(7, &[(1, true, false)], vec![]),
            Some(1037),
        ),
        (
            "numbered",
            query(50, &[(1, false, true)], vec![]),
            Some(1037),
        ),
        (
            "numbered",
            query(64, &[(2, false, false), (1, true, true)], vec![]),
            Some(1037),
        ),
        (
            "numbered",
            query(33, &[(1, true, false)], vec![above.clone()]),
            None,
        ),
        ("uuids", query(40, &[], vec![]), Some(433)),
        ("uuids", query(40, &[(1, true, false)], vec![]), Some(433)),
        (
            "pairs",
            query(25, &[(2, true, true), (1, false, false)], vec![]),
            Some(600),
        ),
        ("pairs", query(25, &[], vec![]), Some(600)),
        ("pairs", query(25, &[], vec![above.clone()]), None),
        ("nullkeys", query(20, &[], vec![]), Some(310)),
        (
            "nullkeys",
            query(20, &[(2, false, false)], vec![]),
            Some(310),
        ),
        ("loose", query(30, &[], vec![]), Some(523)),
        ("loose", query(30, &[(0, true, false)], vec![]), Some(523)),
        ("seen", query(30, &[], vec![]), Some(523)),
        ("seen", query(30, &[(0, true, true)], vec![]), Some(523)),
    ];
    for (name, q, expected) in cases {
        let mut t = open(&mut s, name);
        let ahead = forward(&mut t, &q);
        assert_eq!(ahead, backward(&mut t, &q), "{name} {q:?}");
        let count = t.count(&q, Some(Default::default())).unwrap();
        assert_eq!(ahead.len() as u64, count, "{name}");
        if let Some(expected) = expected {
            assert_eq!(ahead.len(), expected, "{name}");
        }
        let skip = ahead.len() / 2;
        let page = read(&mut t, &q, Read::Seek(skip));
        let end = (skip + usize::from(q.limit)).min(ahead.len());
        assert_eq!(page.rows, ahead[skip..end], "{name} seek");
        let before = read(&mut t, &q, Read::Before(page.previous.as_ref().unwrap()));
        let from = skip.saturating_sub(usize::from(q.limit));
        assert_eq!(before.rows, ahead[from..skip], "{name} before seek");
    }
}

#[test]
fn a_table_without_a_declared_key_pages_by_rowid() {
    let (_dir, mut s) = session(
        "CREATE TABLE loose(v INTEGER);
         WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<60)
           INSERT INTO loose SELECT x % 3 FROM n;
         CREATE TABLE shadowed(rowid TEXT, v INTEGER);
         INSERT INTO shadowed VALUES ('x', 1), ('y', 2);",
    );
    let mut t = open(&mut s, "loose");
    let q = query(10, &[(0, false, false)], vec![]);
    let first = read(&mut t, &q, Read::First);
    let next = first.next.clone().unwrap();
    assert!(
        next.offset.is_none() && next.values.len() == 2,
        "a rowid keyset"
    );
    // Go to rowid 30: v = 0, the 11th row of the v = 0 group.
    let page = read(&mut t, &q, Read::Key(&[Value::Int64("30".into())]));
    let all = forward(&mut t, &q);
    assert_eq!(page.rows, all[10..20]);
    assert!(page.previous.is_some());
    // A column named rowid hides that alias; _rowid_ still orders the rows.
    let mut t = open(&mut s, "shadowed");
    let page = read(&mut t, &query(1, &[], vec![]), Read::Last);
    assert_eq!(page.rows[0][0], Some(Value::Text("y".into())));
    assert!(page.next.is_none() && page.previous.is_some());
}

#[test]
fn goes_to_a_declared_key() {
    let (_dir, mut s) = session(SHAPES);
    let mut t = open(&mut s, "numbered");
    let q = query(20, &[(1, true, false)], vec![]);
    let all = forward(&mut t, &q);
    let target = Value::Int64("500".into());
    let at = all
        .iter()
        .position(|r| r[0].as_ref() == Some(&target))
        .unwrap();
    let page = read(&mut t, &q, Read::Key(std::slice::from_ref(&target)));
    assert_eq!(page.rows, all[at..at + 20]);
    let before = read(&mut t, &q, Read::Before(page.previous.as_ref().unwrap()));
    assert_eq!(before.rows, all[at - 20..at]);
    let first = all[0][0].clone().unwrap();
    let page = read(&mut t, &q, Read::Key(std::slice::from_ref(&first)));
    assert!(page.previous.is_none());
    let missing = read(&mut t, &q, Read::Key(&[Value::Int64("999999".into())]));
    assert!(missing.rows.is_empty() && missing.next.is_none());
    // A text key compares as text; a mistyped value is refused.
    let mut t = open(&mut s, "pairs");
    let q = query(10, &[(2, false, true)], vec![]);
    let all = forward(&mut t, &q);
    let key = [Value::Int64("40".into()), Value::Text("é".into())];
    let at = all
        .iter()
        .position(|r| r[0].as_ref() == Some(&key[0]) && r[1].as_ref() == Some(&key[1]))
        .unwrap();
    assert_eq!(
        read(&mut t, &q, Read::Key(&key)).rows,
        all[at..(at + 10).min(all.len())]
    );
    let wrong = [Value::Text("40".into()), Value::Text("é".into())];
    assert!(
        t.read(&q, Read::Key(&wrong), 10, Some(Default::default()))
            .is_err()
    );
    // A view has no key.
    let mut t = open(&mut s, "seen");
    let refused = t.read(&q, Read::Key(&key), 10, Some(Default::default()));
    assert!(matches!(refused, Err(e) if e.kind == Failure::Invalid));
}

#[test]
fn cancellable_reads_and_counts_have_no_budget_and_stop_when_cancelled() {
    // Four million rows of a view: far beyond the old 1,000,000-step budget.
    let (_dir, mut s) = session(
        "CREATE TABLE side(n INTEGER PRIMARY KEY);
         WITH RECURSIVE k(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM k WHERE x<2000)
           INSERT INTO side SELECT x FROM k;
         CREATE VIEW grid AS SELECT a.n AS a, b.n AS b FROM side a CROSS JOIN side b;
         CREATE VIEW wide AS SELECT a, b, printf('%0100d', a * b) AS w FROM grid;
         CREATE TABLE stat(id INTEGER PRIMARY KEY, v INTEGER);
         CREATE INDEX stat_v ON stat(v);
         INSERT INTO stat SELECT n, n % 10 FROM side;
         CREATE TABLE pairs(a INTEGER, b INTEGER, PRIMARY KEY(a, b)) WITHOUT ROWID;
         INSERT INTO pairs SELECT n, n FROM side;
         ANALYZE;",
    );
    let mut t = open(&mut s, "grid");
    let q = query(10, &[], vec![]);
    assert_eq!(t.count(&q, Some(Default::default())).unwrap(), 4_000_000);
    // Without a cancel flag, the same count keeps the Data read budget.
    assert_eq!(t.count(&q, None).unwrap_err().kind, Failure::Limit);
    let page = read(&mut t, &q, Read::Last);
    assert_eq!(page.rows.len(), 10);
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        flag.store(true, Ordering::Release);
    });
    let sorted = query(10, &[(1, true, false)], vec![]);
    let started = Instant::now();
    let error = match t.read(&sorted, Read::Seek(3_999_000), 10, Some(cancel)) {
        Err(error) => error,
        Ok(_) => panic!("the read finished before the cancel"),
    };
    stopper.join().unwrap();
    assert_eq!(
        error.code.map(|code| code & 255),
        Some(ffi::SQLITE_INTERRUPT)
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    // A deep page in an unindexed order of 100-byte values keeps about four
    // million rows in the in-memory sorter and stops at the memory bound. This
    // thread's bound is 128 MiB, so other tests keep the product bound.
    let mut wide = open(&mut s, "wide");
    let by_text = query(10, &[(2, true, false)], vec![]);
    super::TEST_READ_MEMORY.with(|bound| bound.set(Some(128 * 1024 * 1024)));
    let read_wide = wide.read(
        &by_text,
        Read::Seek(3_999_000),
        10,
        Some(Default::default()),
    );
    super::TEST_READ_MEMORY.with(|bound| bound.set(None));
    let error = match read_wide {
        Err(error) => error,
        Ok(_) => panic!("the sort stayed within the memory bound"),
    };
    assert_eq!(error.kind, Failure::Limit);
    assert!(
        error
            .to_string()
            .starts_with("SQLite memory in the whole desktop process passed 512 MiB")
    );
    // The table stays usable, and the estimate comes from sqlite_stat1.
    assert_eq!(read(&mut t, &q, Read::First).rows.len(), 10);
    assert_eq!(t.estimate().unwrap(), None);
    assert_eq!(open(&mut s, "stat").estimate().unwrap(), Some(2000));
    assert_eq!(open(&mut s, "side").estimate().unwrap(), Some(2000));
    // A WITHOUT ROWID table's statistics are named after the table itself.
    assert_eq!(open(&mut s, "pairs").estimate().unwrap(), Some(2000));
}

#[test]
fn keyless_pages_cut_by_bytes_keep_the_rows_next_to_the_boundary() {
    // Rows of 20–60 KB: 512 KiB holds far fewer than 25 of them, and the rows
    // a page keeps vary with their widths.
    let (_dir, mut s) = session(
        "CREATE TABLE w(n INTEGER PRIMARY KEY, body TEXT NOT NULL);
         WITH RECURSIVE k(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM k WHERE x<90)
           INSERT INTO w SELECT x, substr(replace(hex(zeroblob(32768)), '0', 'x'), 1, 20000 + (x * 7 % 5) * 10000) FROM k;
         CREATE VIEW v AS SELECT n, body FROM w;",
    );
    let mut t = open(&mut s, "v");
    let q = query(25, &[], vec![]);
    let numbers = |rows: &Rows| -> Vec<String> {
        rows.iter()
            .map(|row| match &row[0] {
                Some(Value::Int64(n)) => n.clone(),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    };
    let all: Vec<String> = (1..=90).map(|n| n.to_string()).collect();
    assert_eq!(numbers(&forward(&mut t, &q)), all);
    // Previous after walking forward: every page ends right before the page it
    // came from, so the walk back sees every row once.
    let mut page = read(&mut t, &q, Read::First);
    while let Some(next) = page.next.clone() {
        page = read(&mut t, &q, Read::After(&next));
    }
    let mut pages = vec![numbers(&page.rows)];
    while let Some(previous) = page.previous.clone() {
        let before = read(&mut t, &q, Read::Before(&previous));
        assert!(before.rows.len() < 25, "a byte-limited page");
        let first: usize = pages.last().unwrap()[0].parse().unwrap();
        let last: usize = numbers(&before.rows).last().unwrap().parse().unwrap();
        assert_eq!(last + 1, first, "the page ends next to the boundary");
        pages.push(numbers(&before.rows));
        page = before;
    }
    assert_eq!(pages.into_iter().rev().flatten().collect::<Vec<_>>(), all);
    // Next after walking back from Last: every page starts right after the
    // page it came from.
    let mut page = read(&mut t, &q, Read::Last);
    while let Some(previous) = page.previous.clone() {
        page = read(&mut t, &q, Read::Before(&previous));
    }
    let mut rows = numbers(&page.rows);
    while let Some(next) = page.next.clone() {
        let after = read(&mut t, &q, Read::After(&next));
        let first: usize = numbers(&after.rows)[0].parse().unwrap();
        let last: usize = rows.last().unwrap().parse().unwrap();
        assert_eq!(last + 1, first, "the page starts next to the boundary");
        rows.extend(numbers(&after.rows));
        page = after;
    }
    assert_eq!(rows, all);
}
