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

/// Copies 10 million rows from the large fixture's table and its Parquet file into an
/// on-disk analytics workspace, joins them, cancels a copy, and checks that every
/// workspace file is removed. Prints one line per step.
#[test]
#[ignore = "needs the large fixture; run through scripts/fixtures/big/duckdb.py analytics"]
fn big_analytics_measure() {
    use crate::analytics::{JoinSpec, Workspace};
    use crate::resources::{Analytics, folder_bytes};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::{Duration, Instant};
    let dir =
        std::path::PathBuf::from(std::env::var("DS_BIG_DUCKDB_DIR").expect("DS_BIG_DUCKDB_DIR"));
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    // The values the desktop configures at startup.
    let settings = Analytics {
        root: state.join("analytics-workspaces"),
        memory_bytes: crate::resources::machine_memory_bytes()
            .map_or(1 << 30, |m| (m / 8).clamp(512 << 20, 4 << 30)),
        threads: std::thread::available_parallelism()
            .map_or(1, |n| (n.get() / 2).clamp(1, 8) as u32),
        disk_budget_bytes: 64 << 30,
    };
    println!(
        "memory limit {} MiB, {} threads, disk budget {} GiB",
        settings.memory_bytes >> 20,
        settings.threads,
        settings.disk_budget_bytes >> 30
    );
    let peak = || {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        let raw = usage.ru_maxrss as u64;
        if cfg!(target_os = "macos") {
            raw >> 20
        } else {
            raw >> 10
        }
    };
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
    let never = AtomicBool::new(false);
    let db = Selection::capture(&dir.join("big.duckdb"), &state, SourceKind::Database)
        .unwrap()
        .open()
        .unwrap();
    let pq = Selection::capture(&dir.join("big.parquet"), &state, SourceKind::Parquet)
        .unwrap()
        .open()
        .unwrap();
    let table = db
        .tables()
        .iter()
        .find(|t| t.name == "numeric_key")
        .cloned();
    step("estimate · DuckDB table", &mut || {
        format!("{:?}", db.analytics_size(table.as_ref()).unwrap())
    });
    step("estimate · Parquet file", &mut || {
        format!("{:?}", pq.analytics_size(None).unwrap())
    });
    let mut ws = Workspace::on_disk(&settings).unwrap();
    let folder = ws.folder().unwrap().to_path_buf();
    let db_columns = db.analytics_columns(table.as_ref()).unwrap();
    let pq_columns = pq.analytics_columns(None).unwrap();
    step("copy · DuckDB table numeric_key", &mut || {
        let d = ws
            .copy(&db, table.as_ref(), "regions", &db_columns, &never)
            .unwrap();
        format!("{} rows, {:?} bytes stored", d.rows, d.stored_bytes)
    });
    step("copy · Parquet file", &mut || {
        let d = ws.copy(&pq, None, "samples", &pq_columns, &never).unwrap();
        format!("{} rows, {:?} bytes stored", d.rows, d.stored_bytes)
    });
    println!(
        "workspace folder after both copies: {} MiB",
        folder_bytes(&folder) >> 20
    );
    let spec = JoinSpec {
        left_key: "id".into(),
        right_key: "id".into(),
        group: "note".into(),
        // The Parquet file's `amount` is a DOUBLE, which is not an exact measure.
        measure: "id".into(),
    };
    step("join · id = id, sum id by note", &mut || {
        let j = ws.join(&spec, &never).unwrap();
        format!(
            "{} matched, {} rows shown, {} groups",
            j.matched,
            j.joined.rows.len(),
            j.chart.rows.len()
        )
    });
    println!(
        "workspace folder after the join: {} MiB",
        folder_bytes(&folder) >> 20
    );
    // Cancel a copy one second in, in a second workspace.
    let mut other = Workspace::on_disk(&settings).unwrap();
    let other_folder = other.folder().unwrap().to_path_buf();
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = cancel.clone();
    let copied = other.copied_rows();
    let timer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(1));
        signal.store(true, Ordering::Release);
        Instant::now()
    });
    let outcome = other.copy(&pq, None, "samples", &pq_columns, &cancel);
    let stopped = Instant::now();
    let requested = timer.join().unwrap();
    println!(
        "| cancel a Parquet copy after 1 s | stopped {} ms after the request | {} MiB | {} rows appended before the stop, {:?}, folder {} MiB |",
        stopped.saturating_duration_since(requested).as_millis(),
        peak(),
        copied.load(Ordering::Acquire),
        outcome.map(|_| ()).unwrap_err().native_type,
        folder_bytes(&other_folder) >> 20
    );
    drop(other);
    drop(ws);
    println!(
        "workspace folders left: {} (cancelled one exists: {}, main one exists: {})",
        std::fs::read_dir(&settings.root)
            .map(|d| d.count())
            .unwrap_or(0),
        other_folder.exists(),
        folder.exists()
    );
}
