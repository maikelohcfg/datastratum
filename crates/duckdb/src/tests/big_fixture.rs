//! Generates the large DuckDB browsing fixture. Run through `scripts/fixtures/big/duckdb.py`.
use super::*;

const SHAPE: &str = "'row-' || lpad(i::VARCHAR, 12, '0') AS label,
    (i % 100000)::DECIMAL(12,2) / 100 AS amount,
    TIMESTAMP '2020-01-01' + to_seconds(i % 157680000) AS created,
    i % 3 = 0 AS flag,
    CASE WHEN i % 7 = 0 THEN NULL ELSE 'n' || (i % 997)::VARCHAR END AS note";

#[test]
#[ignore = "writes several GiB; run through scripts/fixtures/big/duckdb.py"]
fn big_browsing_fixture() {
    let dir = std::env::var("DS_BIG_DUCKDB_DIR").expect("DS_BIG_DUCKDB_DIR");
    let rows: u64 = std::env::var("DS_BIG_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000_000);
    let dir = std::path::Path::new(&dir);
    let db = dir.join("big.duckdb");
    let pq = dir.join("big.parquet");
    let spill = dir.join("spill");
    std::fs::create_dir_all(&spill).unwrap();
    let engine = Engine::open(None).unwrap();
    for sql in [
        "SET memory_limit='4GB'".to_owned(),
        "SET threads=4".to_owned(),
        format!("SET temp_directory={}", literal(spill.to_str().unwrap())),
        "LOAD parquet".to_owned(),
        format!("ATTACH {} AS big", literal(db.to_str().unwrap())),
        "CREATE TABLE big.main.numeric_key(id BIGINT PRIMARY KEY, label VARCHAR, amount DECIMAL(12,2), created TIMESTAMP, flag BOOLEAN, note VARCHAR)".to_owned(),
        format!(
            "INSERT INTO big.main.numeric_key SELECT i AS id, {SHAPE} FROM range(1, {rows} + 1) t(i)"
        ),
        "CREATE TABLE big.main.uuid_key(id UUID PRIMARY KEY, label VARCHAR, amount DECIMAL(12,2), created TIMESTAMP, flag BOOLEAN, note VARCHAR)".to_owned(),
        format!(
            "INSERT INTO big.main.uuid_key SELECT md5(i::VARCHAR)::UUID AS id, {SHAPE} FROM range(1, {rows} + 1) t(i)"
        ),
        "CREATE TABLE big.main.composite_key(tenant INTEGER, seq BIGINT, label VARCHAR, amount DECIMAL(12,2), created TIMESTAMP, flag BOOLEAN, note VARCHAR, PRIMARY KEY(tenant, seq))".to_owned(),
        format!(
            "INSERT INTO big.main.composite_key SELECT (i % 1000)::INTEGER AS tenant, i // 1000 AS seq, {SHAPE} FROM range(1, {rows} + 1) t(i)"
        ),
        "CREATE TABLE big.main.no_key(id BIGINT, label VARCHAR, amount DECIMAL(12,2), created TIMESTAMP, flag BOOLEAN, note VARCHAR)".to_owned(),
        format!(
            "INSERT INTO big.main.no_key SELECT i AS id, {SHAPE} FROM range(1, {rows} + 1) t(i)"
        ),
        "CHECKPOINT big".to_owned(),
        format!(
            "COPY (SELECT i AS id, {SHAPE} FROM range(1, {rows} + 1) t(i)) TO {} (FORMAT PARQUET)",
            literal(pq.to_str().unwrap())
        ),
        "DETACH big".to_owned(),
    ] {
        engine
            .execute(&sql)
            .unwrap_or_else(|e| panic!("{e:?}: {sql}"));
    }
    drop(engine);
    std::fs::remove_dir_all(&spill).ok();
}

/// Times every browsing step on the large fixture. Prints one line per step.
#[test]
#[ignore = "needs the large fixture; run through scripts/fixtures/big/duckdb.py measure"]
fn big_browsing_measure() {
    use crate::data::Window;
    use datastratum_core::{FilterOperator, TableFilter, TableQuery, TableSort};
    use std::sync::{Arc, atomic::AtomicBool};
    use std::time::{Duration, Instant};
    let dir =
        std::path::PathBuf::from(std::env::var("DS_BIG_DUCKDB_DIR").expect("DS_BIG_DUCKDB_DIR"));
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let total = 16u64 << 30;
    crate::resources::configure_browsing(crate::resources::Resources {
        memory_bytes: (crate::resources::machine_memory_bytes().unwrap_or(total) / 16)
            .clamp(256 << 20, 2 << 30),
        threads: std::thread::available_parallelism()
            .map_or(1, |n| (n.get() / 4).clamp(1, 4) as u32),
        spill: Some(crate::resources::Spill {
            root: state.join("spill"),
            budget_bytes: 8 << 30,
        }),
    });
    let peak = || {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        // macOS reports bytes, Linux kibibytes.
        let raw = usage.ru_maxrss as u64;
        if cfg!(target_os = "macos") {
            raw >> 20
        } else {
            raw >> 10
        }
    };
    let never = AtomicBool::new(false);
    let step = |label: &str, run: &mut dyn FnMut() -> String| {
        let started = Instant::now();
        let detail = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
            .unwrap_or_else(|_| "FAILED".into());
        println!(
            "| {label} | {} ms | {} MiB | {detail} |",
            started.elapsed().as_millis(),
            peak()
        );
    };
    let db = Selection::capture(&dir.join("big.duckdb"), &state, SourceKind::Database).unwrap();
    let source = db.open().unwrap();
    for name in ["numeric_key", "uuid_key", "composite_key", "no_key"] {
        let table = source
            .data_tables()
            .iter()
            .find(|t| t.name == name)
            .unwrap();
        let data = source.open_data(Some(table)).unwrap();
        for (shape, query) in [
            (
                "key order",
                TableQuery {
                    limit: 100,
                    ..Default::default()
                },
            ),
            (
                "sort label desc",
                TableQuery {
                    limit: 100,
                    order: vec![TableSort {
                        column: if name == "composite_key" { 2 } else { 1 },
                        descending: true,
                        nulls_first: false,
                    }],
                    ..Default::default()
                },
            ),
            (
                "filter flag",
                TableQuery {
                    limit: 100,
                    filters: vec![TableFilter {
                        column: if name == "composite_key" { 5 } else { 4 },
                        operator: FilterOperator::Eq,
                        value: Some(Value::Bool(true)),
                    }],
                    ..Default::default()
                },
            ),
        ] {
            let label = format!("{name} · {shape}");
            let mut first = None;
            step(&format!("{label} · first page"), &mut || {
                let page = data
                    .read_page(&query, &Window::Offset(0), None, &never)
                    .unwrap_or_else(|e| panic!("{e:?}"));
                first = Some(page.rows.len());
                format!("{} rows", page.rows.len())
            });
            let mut last = None;
            step(&format!("{label} · Last"), &mut || {
                let page = data
                    .read_page(&query, &Window::Last, None, &never)
                    .unwrap_or_else(|e| panic!("{e:?}"));
                let n = page.rows.len();
                last = page.first.clone();
                format!("{n} rows")
            });
            step(&format!("{label} · Previous from the end"), &mut || {
                let page = data
                    .read_page(&query, &Window::Before(last.clone().unwrap()), None, &never)
                    .unwrap_or_else(|e| panic!("{e:?}"));
                format!("{} rows", page.rows.len())
            });
            let mut deep = None;
            step(&format!("{label} · offset 5,000,000"), &mut || {
                let page = data
                    .read_page(
                        &query,
                        &Window::Offset(if shape == "filter flag" {
                            2_000_000
                        } else {
                            5_000_000
                        }),
                        None,
                        &never,
                    )
                    .unwrap_or_else(|e| panic!("{e:?}"));
                deep = page.last.clone();
                format!("{} rows", page.rows.len())
            });
            step(&format!("{label} · Next at 5,000,000"), &mut || {
                let page = data
                    .read_page(&query, &Window::After(deep.clone().unwrap()), None, &never)
                    .unwrap_or_else(|e| panic!("{e:?}"));
                format!("{} rows", page.rows.len())
            });
            if name != "no_key" && shape == "key order" {
                let key = match name {
                    "numeric_key" => vec![Value::Int64("7500000".into())],
                    "uuid_key" => vec![Value::Text("8f14e45f-ceea-467a-9575-2e6f2c4f2a1b".into())],
                    _ => vec![Value::Int64("500".into()), Value::Int64("7500".into())],
                };
                step(&format!("{label} · go to key"), &mut || {
                    let page = data
                        .read_page(&query, &Window::Key(key.clone()), None, &never)
                        .unwrap_or_else(|e| panic!("{e:?}"));
                    format!("{} rows", page.rows.len())
                });
            }
            step(&format!("{label} · exact count"), &mut || {
                format!("{}", data.count(&query, None, &never).unwrap())
            });
        }
        step(&format!("{name} · estimate"), &mut || {
            format!("{:?}", data.estimate().unwrap())
        });
        // Cancel a deep sorted read after 200 ms.
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let timer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            signal.store(true, std::sync::atomic::Ordering::Release);
        });
        let sorted = TableQuery {
            limit: 100,
            order: vec![TableSort {
                column: if name == "composite_key" { 6 } else { 5 },
                descending: false,
                nulls_first: true,
            }],
            ..Default::default()
        };
        step(
            &format!("{name} · cancel deep sorted read after 200 ms"),
            &mut || match data.read_page(&sorted, &Window::Offset(9_000_000), None, &cancel) {
                Ok(_) => "finished before cancel".into(),
                Err(e) => format!("{:?}", e.native_type),
            },
        );
        timer.join().unwrap();
    }
    drop(source);
    let pq = Selection::capture(&dir.join("big.parquet"), &state, SourceKind::Parquet).unwrap();
    let source = pq.open().unwrap();
    let data = source.open_data(None).unwrap();
    let query = TableQuery {
        limit: 100,
        ..Default::default()
    };
    step("parquet · first page", &mut || {
        format!(
            "{} rows",
            data.read_page(&query, &Window::Offset(0), None, &never)
                .unwrap()
                .rows
                .len()
        )
    });
    step("parquet · exact rows from footer", &mut || {
        format!("{:?}", data.estimate().unwrap())
    });
    step("parquet · last page by offset 9,999,900", &mut || {
        format!(
            "{} rows",
            data.read_page(&query, &Window::Offset(9_999_900), None, &never)
                .unwrap()
                .rows
                .len()
        )
    });
    step("parquet · offset 5,000,000", &mut || {
        format!(
            "{} rows",
            data.read_page(&query, &Window::Offset(5_000_000), None, &never)
                .unwrap()
                .rows
                .len()
        )
    });
    let sorted = TableQuery {
        limit: 100,
        order: vec![TableSort {
            column: 1,
            descending: true,
            nulls_first: false,
        }],
        ..Default::default()
    };
    step("parquet · sort label desc, offset 5,000,000", &mut || {
        format!(
            "{} rows",
            data.read_page(&sorted, &Window::Offset(5_000_000), None, &never)
                .unwrap()
                .rows
                .len()
        )
    });
    let filtered = TableQuery {
        limit: 100,
        filters: vec![TableFilter {
            column: 4,
            operator: FilterOperator::Eq,
            value: Some(Value::Bool(true)),
        }],
        ..Default::default()
    };
    step("parquet · filter flag, count", &mut || {
        format!("{}", data.count(&filtered, None, &never).unwrap())
    });
    let spill = state.join("spill");
    drop(data);
    drop(source);
    println!(
        "spill folders left: {}",
        std::fs::read_dir(&spill).map(|d| d.count()).unwrap_or(0)
    );
}
