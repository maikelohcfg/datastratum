//! Keyset browsing: both directions, Last, go to key, cancellation and spill.
use super::*;
use crate::data::{Page, Window};
use datastratum_core::{FilterOperator, TableFilter, TableQuery, TableSort};
use std::sync::atomic::AtomicBool;

fn fixture() -> (TempDir, Selection) {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("browse.duckdb");
    fs::create_dir(root.path().join("state")).unwrap();
    let engine = Engine::open(None).unwrap();
    engine
        .execute(&format!("ATTACH {} AS b", literal(db.to_str().unwrap())))
        .unwrap();
    // 101 rows: duplicates in every sort column, NULLs, and a gap in the numeric key.
    engine
        .execute(
            "CREATE TABLE b.main.numeric_key(id BIGINT PRIMARY KEY, grp INTEGER, note VARCHAR, score DOUBLE);
             INSERT INTO b.main.numeric_key SELECT i * 2, i % 5, CASE WHEN i % 4 = 0 THEN NULL ELSE 'n' || (i % 3) END,
                CASE WHEN i % 6 = 0 THEN NULL ELSE (i % 7) / 3.0 END FROM range(1, 102) t(i);
             CREATE TABLE b.main.uuid_key(id UUID PRIMARY KEY, grp INTEGER, note VARCHAR);
             INSERT INTO b.main.uuid_key SELECT md5(i::VARCHAR)::UUID, i % 5, CASE WHEN i % 4 = 0 THEN NULL ELSE 'n' || (i % 3) END FROM range(1, 102) t(i);
             CREATE TABLE b.main.composite_key(tenant INTEGER, seq BIGINT, note VARCHAR, PRIMARY KEY(tenant, seq));
             INSERT INTO b.main.composite_key SELECT i % 4, i // 4, CASE WHEN i % 4 = 0 THEN NULL ELSE 'n' || (i % 3) END FROM range(1, 102) t(i);
             CREATE TABLE b.main.no_key(n INTEGER, grp INTEGER, note VARCHAR);
             INSERT INTO b.main.no_key SELECT i % 9, i % 5, CASE WHEN i % 4 = 0 THEN NULL ELSE 'n' || (i % 3) END FROM range(1, 102) t(i);
             INSERT INTO b.main.no_key SELECT 1, 1, 'n1' FROM range(1, 4);",
        )
        .unwrap();
    drop(engine);
    let selection =
        Selection::capture(&db, &root.path().join("state"), SourceKind::Database).unwrap();
    (root, selection)
}

fn read(data: &data::Data, query: &TableQuery, window: &Window) -> Page {
    data.read_page(query, window, None, &AtomicBool::new(false))
        .unwrap_or_else(|e| panic!("{window:?}: {e:?}"))
}

/// Pages forward from First and backward from Last; both must match one full ordered read.
fn walk(data: &data::Data, query: &TableQuery) {
    let full = read(
        data,
        &TableQuery {
            limit: 1000,
            ..query.clone()
        },
        &Window::Offset(0),
    )
    .rows;
    assert!(!full.is_empty());
    let mut forward = Vec::new();
    let mut page = read(data, query, &Window::Offset(0));
    assert!(page.keyset && !page.has_previous);
    loop {
        forward.extend(page.rows.clone());
        if !page.has_next {
            break;
        }
        page = read(data, query, &Window::After(page.last.clone().unwrap()));
        assert!(page.has_previous);
    }
    assert_eq!(forward, full, "forward pages");
    let mut backward = Vec::new();
    let mut page = read(data, query, &Window::Last);
    assert!(!page.has_next);
    loop {
        backward.splice(0..0, page.rows.clone());
        if !page.has_previous {
            break;
        }
        page = read(data, query, &Window::Before(page.first.clone().unwrap()));
        assert!(page.has_next);
    }
    assert_eq!(backward, full, "backward pages");
    // Deep offsets stay available and agree with the keyset order.
    let deep = read(data, query, &Window::Offset(full.len() as u64 - 3));
    assert_eq!(deep.rows, full[full.len() - 3..]);
}

#[test]
fn keyset_pages_match_full_order_in_both_directions_for_every_shape() {
    let (_root, selection) = fixture();
    let source = selection.open().unwrap();
    let sorts = [
        vec![],
        vec![TableSort {
            column: 1,
            descending: true,
            nulls_first: false,
        }],
        vec![
            TableSort {
                column: 2,
                descending: false,
                nulls_first: true,
            },
            TableSort {
                column: 1,
                descending: true,
                nulls_first: false,
            },
        ],
        vec![TableSort {
            column: 2,
            descending: true,
            nulls_first: false,
        }],
    ];
    for name in ["numeric_key", "uuid_key", "composite_key", "no_key"] {
        let table = source
            .data_tables()
            .iter()
            .find(|t| t.name == name)
            .unwrap();
        let data = source.open_data(Some(table)).unwrap();
        for order in &sorts {
            for filters in [
                vec![],
                vec![TableFilter {
                    column: 1,
                    operator: FilterOperator::Ne,
                    value: Some(Value::Int64("3".into())),
                }],
            ] {
                let query = TableQuery {
                    limit: 7,
                    order: order.clone(),
                    filters,
                };
                walk(&data, &query);
            }
        }
    }
}

#[test]
fn go_to_key_with_and_without_custom_sort() {
    let (_root, selection) = fixture();
    let source = selection.open().unwrap();
    let table = source
        .data_tables()
        .iter()
        .find(|t| t.name == "numeric_key")
        .unwrap();
    let data = source.open_data(Some(table)).unwrap();
    let query = TableQuery {
        limit: 5,
        ..Default::default()
    };
    // Keys are even: 101 has no row, so the page starts at the next key.
    let page = read(
        &data,
        &query,
        &Window::Key(vec![Value::Int64("101".into())]),
    );
    assert_eq!(page.rows[0][0], Value::Int64("102".into()));
    assert!(page.has_previous && page.has_next);
    let sorted = TableQuery {
        limit: 5,
        order: vec![TableSort {
            column: 2,
            descending: true,
            nulls_first: true,
        }],
        ..Default::default()
    };
    let full = read(
        &data,
        &TableQuery {
            limit: 1000,
            ..sorted.clone()
        },
        &Window::Offset(0),
    )
    .rows;
    let at = full
        .iter()
        .position(|row| row[0] == Value::Int64("80".into()))
        .unwrap();
    let page = read(
        &data,
        &sorted,
        &Window::Key(vec![Value::Int64("80".into())]),
    );
    assert_eq!(page.rows, full[at..(at + 5).min(full.len())]);
    let Err(missing) = data.read_page(
        &sorted,
        &Window::Key(vec![Value::Int64("81".into())]),
        None,
        &AtomicBool::new(false),
    ) else {
        panic!("a missing key was found");
    };
    assert_eq!(missing.native_type.as_deref(), Some(data::KEY_NOT_FOUND));
    // A table without a primary key has no key to go to.
    let no_key = source
        .data_tables()
        .iter()
        .find(|t| t.name == "no_key")
        .unwrap();
    let data = source.open_data(Some(no_key)).unwrap();
    assert!(
        data.read_page(
            &query,
            &Window::Key(vec![Value::Int64("1".into())]),
            None,
            &AtomicBool::new(false)
        )
        .is_err()
    );
}

#[test]
fn estimate_and_cancelled_reads() {
    let (_root, selection) = fixture();
    let source = selection.open().unwrap();
    let table = source
        .data_tables()
        .iter()
        .find(|t| t.name == "numeric_key")
        .unwrap();
    let data = source.open_data(Some(table)).unwrap();
    assert_eq!(data.estimate().unwrap(), Some(101));
    let cancel = AtomicBool::new(true);
    let query = TableQuery::default();
    let read = data.read_page(&query, &Window::Last, None, &cancel);
    assert!(read.is_err());
    assert!(data.count(&query, None, &cancel).is_err());
    // The connection is usable after an interrupted read.
    assert_eq!(read_ok(&data).rows.len(), 100);
}

fn read_ok(data: &data::Data) -> Page {
    read(data, &TableQuery::default(), &Window::Offset(0))
}

#[test]
fn parquet_pages_by_offset_and_counts_from_its_footer() {
    let root = tempfile::tempdir().unwrap();
    let pq = root.path().join("rows.parquet");
    fs::create_dir(root.path().join("state")).unwrap();
    let engine = Engine::open(None).unwrap();
    engine.execute("LOAD parquet").unwrap();
    engine
        .execute(&format!(
            "COPY (SELECT i AS id, i % 3 AS g FROM range(0, 25) t(i)) TO {} (FORMAT PARQUET)",
            literal(pq.to_str().unwrap())
        ))
        .unwrap();
    drop(engine);
    let selection =
        Selection::capture(&pq, &root.path().join("state"), SourceKind::Parquet).unwrap();
    let source = selection.open().unwrap();
    let data = source.open_data(None).unwrap();
    assert_eq!(data.estimate().unwrap(), Some(25));
    assert!(data.estimate_is_exact());
    assert_eq!(
        data.count(&TableQuery::default(), None, &AtomicBool::new(false))
            .unwrap(),
        25
    );
    let query = TableQuery {
        limit: 10,
        ..Default::default()
    };
    let page = read(&data, &query, &Window::Offset(20));
    assert!(!page.keyset && page.has_previous && !page.has_next && page.rows.len() == 5);
    assert!(
        data.read_page(&query, &Window::Last, None, &AtomicBool::new(false))
            .is_err()
    );
}

#[test]
fn configured_sources_spill_within_their_budget_and_remove_the_folder() {
    let (root, selection) = fixture();
    let spill = root.path().join("spill");
    crate::resources::configure_browsing(crate::resources::Resources {
        memory_bytes: 64 * 1024 * 1024,
        threads: 2,
        spill: Some(crate::resources::Spill {
            root: spill.clone(),
            budget_bytes: 1 << 30,
        }),
    });
    let source = selection.open().unwrap();
    crate::resources::configure_browsing(Default::default());
    // Other tests may open sources meanwhile; follow this source's own folder.
    let folder = source.engine.folder().unwrap().to_path_buf();
    assert!(folder.is_dir() && folder.starts_with(&spill));
    let table = source
        .data_tables()
        .iter()
        .find(|t| t.name == "numeric_key")
        .unwrap();
    let data = source.open_data(Some(table)).unwrap();
    walk(
        &data,
        &TableQuery {
            limit: 9,
            ..Default::default()
        },
    );
    drop(data);
    // A window over 4 million strings needs a sort far larger than 64 MiB, so DuckDB
    // writes it to the folder. Watch the folder while it runs.
    let done = std::sync::atomic::AtomicBool::new(false);
    let largest = std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            let mut largest = 0;
            while !done.load(std::sync::atomic::Ordering::Acquire) {
                let bytes: u64 = fs::read_dir(&folder)
                    .map(|entries| {
                        entries
                            .flatten()
                            .filter_map(|e| e.metadata().ok())
                            .map(|m| m.len())
                            .sum()
                    })
                    .unwrap_or(0);
                largest = largest.max(bytes);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            largest
        });
        source
            .engine
            .execute(
                "SELECT max(r) FROM (SELECT row_number() OVER (ORDER BY s) AS r \
                 FROM (SELECT md5(range::VARCHAR) || md5((range * 7)::VARCHAR) AS s \
                 FROM range(4000000)))",
            )
            .unwrap();
        done.store(true, std::sync::atomic::Ordering::Release);
        watcher.join().unwrap()
    });
    assert!(largest > 1 << 20, "spilled {largest} bytes");
    drop(source);
    assert!(!folder.exists());
    // A folder whose owner lock can be taken has no owner left, whatever its name says:
    // here one with this process's own id, as after a crash and a reused process id.
    let reused = spill.join(format!("duckdb-spill-{}-left", std::process::id()));
    fs::create_dir(&reused).unwrap();
    fs::write(reused.join("owner.lock"), b"").unwrap();
    // A folder without a lock was made by an earlier version, or is being made now. It
    // is removed only on Unix, and only when the process named in it has ended.
    let old = spill.join(format!("duckdb-spill-{}-0", i32::MAX));
    let starting = spill.join(format!("duckdb-spill-{}-starting", std::process::id()));
    fs::create_dir(&old).unwrap();
    fs::create_dir(&starting).unwrap();
    // A folder in use stays, also in this same process.
    let (live, _) = crate::resources::Spill {
        root: spill.clone(),
        budget_bytes: 1 << 30,
    }
    .reserve()
    .unwrap();
    let live_path = live.path().to_path_buf();
    fs::create_dir(spill.join("unrelated")).unwrap();
    // Folders of other tests' open sources are locked too, so the count is exact.
    assert_eq!(
        crate::resources::remove_leftover_spill(&spill),
        if cfg!(unix) { 2 } else { 1 }
    );
    assert!(!reused.exists());
    assert_eq!(old.exists(), !cfg!(unix));
    assert!(starting.exists() && live_path.join("owner.lock").exists());
    assert!(spill.join("unrelated").exists());
    drop(live);
    assert!(!live_path.exists());
}

/// The table whose reads this test build slows, through the hook it installs.
const SLOW: &str = "slow_reads";

/// The slow-read hook of these tests: reads of `SLOW` always.
fn slow_reads(table: &str, _filtered: bool) -> bool {
    table == SLOW
}

/// A table whose reads take minutes: see `data::install_slow_read`.
fn slow_table() -> (TempDir, data::Data) {
    data::install_slow_read(slow_reads);
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("slow.duckdb");
    fs::create_dir(root.path().join("state")).unwrap();
    let engine = Engine::open(None).unwrap();
    engine
        .execute(&format!(
            "ATTACH {} AS s; CREATE TABLE s.main.{}(x BIGINT); INSERT INTO s.main.{1} VALUES (1)",
            literal(db.to_str().unwrap()),
            SLOW
        ))
        .unwrap();
    drop(engine);
    let selection =
        Selection::capture(&db, &root.path().join("state"), SourceKind::Database).unwrap();
    let source = selection.open().unwrap();
    let table = source
        .data_tables()
        .iter()
        .find(|t| t.name == SLOW)
        .unwrap()
        .clone();
    let data = source.open_data(Some(&table)).unwrap();
    (root, data)
}

/// A read with a token has no deadline: it is still running past the 5 s bound and
/// ends when the person cancels it.
#[test]
fn a_cancellable_read_runs_past_the_bound_until_cancelled() {
    let (_root, data) = slow_table();
    let cancel = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let past = data::UNCANCELLABLE_READ + std::time::Duration::from_secs(1);
    let read = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(past);
            cancel.store(true, std::sync::atomic::Ordering::Release);
        });
        data.read_page_until(
            &TableQuery::default(),
            &Window::Offset(0),
            None,
            data::Stop::Cancel(&cancel),
        )
    });
    let Err(error) = read else {
        panic!("the slow view returned a page")
    };
    assert_eq!(error.kind, crate::Kind::Limit, "{error}");
    assert!(started.elapsed() >= past, "{:?}", started.elapsed());
    assert!(cancel.load(std::sync::atomic::Ordering::Acquire));
}

/// A read nobody can cancel keeps the 5 s bound it had before reads took a token.
#[test]
fn a_read_without_a_token_ends_at_its_bound() {
    let (_root, data) = slow_table();
    let started = std::time::Instant::now();
    let Err(error) = data.read_page_until(
        &TableQuery::default(),
        &Window::Offset(0),
        None,
        data::Stop::After(data::UNCANCELLABLE_READ),
    ) else {
        panic!("the slow view returned a page")
    };
    let elapsed = started.elapsed();
    assert_eq!(error.kind, crate::Kind::Limit, "{error}");
    assert!(elapsed >= data::UNCANCELLABLE_READ, "{elapsed:?}");
    assert!(elapsed < data::UNCANCELLABLE_READ * 3, "{elapsed:?}");
    // The bounded count stops the same way.
    let started = std::time::Instant::now();
    assert!(
        data.count_until(
            &TableQuery::default(),
            None,
            data::Stop::After(std::time::Duration::from_millis(300))
        )
        .is_err()
    );
    assert!(started.elapsed() < data::UNCANCELLABLE_READ);
}
