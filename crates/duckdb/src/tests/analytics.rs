use super::*;
use crate::analytics::{JoinSpec, Workspace};
use std::sync::atomic::{AtomicBool, Ordering};

fn setup(f: &Fixture, sql: &str) {
    let writer = Engine::open(None).unwrap();
    writer.execute("SET memory_limit='2GB'").unwrap();
    writer
        .execute(&format!(
            "ATTACH {} AS sample",
            literal(f.db.to_str().unwrap())
        ))
        .unwrap();
    writer.execute(sql).unwrap();
}
fn copy(
    ws: &mut Workspace,
    s: &Session,
    table: Option<&Table>,
    alias: &str,
) -> Result<crate::analytics::Dataset> {
    let schema = s.analytics_columns(table)?;
    ws.copy(s, table, alias, &schema, &AtomicBool::new(false))
}
fn spec(group: &str, measure: &str) -> JoinSpec {
    JoinSpec {
        left_key: "id".into(),
        right_key: "id".into(),
        group: group.into(),
        measure: measure.into(),
    }
}
#[test]
fn typed_chunks_survive_source_release_and_native_totals_reconcile() {
    let f = Fixture::new();
    setup(
        &f,
        "CREATE TABLE sample.main.regions(id INTEGER, region VARCHAR); INSERT INTO sample.main.regions VALUES (1,'north'),(2,'south')",
    );
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let db_before = fs::read(&f.db).unwrap();
    let pq_before = fs::read(&f.pq).unwrap();
    let mut ws = Workspace::new().unwrap();
    let right = copy(
        &mut ws,
        &db,
        db.tables().iter().find(|t| t.name == "regions"),
        "regions",
    )
    .unwrap();
    let left = copy(&mut ws, &pq, None, "samples").unwrap();
    assert_eq!((left.rows, right.rows), (2, 2));
    // A workspace held in memory reports no stored size.
    assert_eq!((left.stored_bytes, right.stored_bytes), (None, None));
    db.close();
    pq.close();
    assert_eq!(fs::read(&f.db).unwrap(), db_before);
    assert_eq!(fs::read(&f.pq).unwrap(), pq_before);
    fs::remove_file(&f.db).unwrap();
    fs::remove_file(&f.pq).unwrap();
    let cancel = AtomicBool::new(false);
    let result = ws.join(&spec("region", "n"), &cancel).unwrap();
    assert_eq!(result.joined.columns[2].name, "region");
    assert_eq!(
        result.joined.rows[0][1],
        Value::Int64("9007199254740993".into())
    );
    assert_eq!(result.joined.rows[0][4], Value::Null);
    assert_eq!(result.joined.rows[1][4], Value::Text("".into()));
    assert_eq!(result.joined.rows[0][5], Value::Bytes(vec![0, 255, 171]));
    assert_eq!(result.chart.columns[1].native_type, "HUGEINT");
    assert_eq!(
        result.chart.rows[1],
        vec![
            Value::Text("south".into()),
            Value::NativeText("-9007199254740993".into())
        ]
    );
    let decimal = ws.join(&spec("region", "d"), &cancel).unwrap();
    assert_eq!(decimal.chart.columns[1].native_type, "DECIMAL(38,8)");
    assert_eq!(
        decimal.chart.rows[0][1],
        Value::Decimal("123456789012345.12345678".into())
    );
    assert_eq!(
        decimal.chart.rows[1][1],
        Value::Decimal("-0.00000001".into())
    );
    let mut mismatch = spec("region", "n");
    mismatch.right_key = "region".into();
    assert_eq!(ws.join(&mismatch, &cancel).unwrap_err().kind, Kind::Invalid);
    mismatch.left_key = "note".into();
    assert!(ws.join(&mismatch, &cancel).unwrap().joined.rows.is_empty());
}

#[test]
fn copies_have_no_row_limit_and_joins_preview_the_first_rows() {
    let f = Fixture::new();
    setup(&f,"CREATE TABLE sample.main.large AS SELECT i::INTEGER AS id FROM range(100001) n(i);
      CREATE TABLE sample.main.wide AS SELECT i AS id, repeat('x',20000) AS v FROM range(900) n(i);
      CREATE TABLE sample.main.big_cell AS SELECT repeat('z',70000) AS v;
      CREATE TABLE sample.main.big_join AS SELECT 1::INTEGER AS id,'north' AS region FROM range(1001)");
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    // Inputs past the former 100,000-row, 16 MiB and 64 KiB-cell limits copy in full.
    for (name, rows) in [("large", 100_001), ("wide", 900), ("big_cell", 1)] {
        let mut ws = Workspace::new().unwrap();
        let table = db.tables().iter().find(|t| t.name == name);
        let copied = copy(&mut ws, &db, table, "reusable").unwrap();
        assert_eq!(copied.rows, rows, "{name}");
        assert_eq!(ws.copied_rows().load(Ordering::Acquire), rows, "{name}");
    }
    let mut ws = Workspace::new().unwrap();
    copy(&mut ws, &pq, None, "samples").unwrap();
    let table = db.tables().iter().find(|t| t.name == "big_join");
    let mut changed = db.analytics_columns(table).unwrap();
    changed[0].native_type = "BIGINT".into();
    assert_eq!(
        ws.copy(&db, table, "reusable", &changed, &AtomicBool::new(false))
            .unwrap_err()
            .kind,
        Kind::Stale
    );
    assert_eq!(
        copy(&mut ws, &db, table, "Samples").unwrap_err().kind,
        Kind::Invalid
    );
    assert_eq!(
        copy(&mut ws, &db, table, "not a SQL name")
            .unwrap_err()
            .kind,
        Kind::Invalid
    );
    copy(&mut ws, &db, table, "reusable").unwrap();
    // 1,001 matches: the first 1,000 are shown and the count covers all of them.
    let joined = ws
        .join(&spec("region", "n"), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(joined.matched, 1001);
    assert_eq!(joined.joined.rows.len(), 1000);
    assert!(joined.joined.limited);
    assert_eq!(joined.chart.rows.len(), 1);
    // Select an incompatible value with the same type, yielding an empty result.
    let mut no_rows = spec("region", "n");
    no_rows.left_key = "note".into();
    no_rows.right_key = "region".into();
    let empty = ws.join(&no_rows, &AtomicBool::new(false)).unwrap();
    assert!(empty.chart.rows.is_empty());
    assert_eq!(empty.matched, 0);
}

#[test]
fn input_review_binds_native_grant_and_explicit_complete_scalar_schema() {
    let f = Fixture::new();
    setup(
        &f,
        "CREATE TABLE sample.main.derived(i INTEGER, plus AS (i+1)); CREATE TABLE sample.main.nested(i INTEGER, items INTEGER[])",
    );
    let a = f.select(SourceKind::Database).open().unwrap();
    let b = f.select(SourceKind::Database).open().unwrap();
    let owned = a.tables().iter().find(|t| t.name == "samples").unwrap();
    assert_eq!(
        b.analytics_columns(Some(owned)).unwrap_err().kind,
        Kind::Stale
    );
    assert_eq!(a.analytics_columns(None).unwrap_err().kind, Kind::Stale);
    for name in ["derived", "nested"] {
        assert_eq!(
            a.analytics_columns(a.tables().iter().find(|t| t.name == name))
                .unwrap_err()
                .kind,
            Kind::Limit
        );
    }
    let mut ws = Workspace::new().unwrap();
    assert_eq!(
        ws.copy(
            &a,
            Some(owned),
            "a",
            &a.analytics_columns(Some(owned)).unwrap(),
            &AtomicBool::new(true)
        )
        .unwrap_err()
        .native_type
        .as_deref(),
        Some("DUCKDB_ERROR_INTERRUPT")
    );
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let cols = pq.analytics_columns(None).unwrap();
    drop(b);
    drop(a);
    #[cfg(unix)]
    {
        let old = f.root.path().join("original.parquet");
        fs::rename(&f.pq, &old).unwrap();
        fs::copy(old, &f.pq).unwrap();
        assert_eq!(
            ws.copy(&pq, None, "p", &cols, &AtomicBool::new(false))
                .unwrap_err()
                .kind,
            Kind::Changed
        );
    }
    #[cfg(not(unix))]
    assert_eq!(cols.len(), 6);
}

#[test]
fn cancellation_after_native_append_rolls_back_and_does_not_revoke_a_completed_copy() {
    use std::sync::Arc;
    let f = Fixture::new();
    setup(
        &f,
        "CREATE TABLE sample.main.long_input AS SELECT i::INTEGER AS id, 'region' AS region FROM range(1,8001) r(i)",
    );
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let table = db.tables().iter().find(|t| t.name == "long_input");
    let schema = db.analytics_columns(table).unwrap();
    let mut ws = Workspace::new().unwrap();
    copy(&mut ws, &pq, None, "samples").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    ws.after_chunk = Some(Box::new(move || signal.store(true, Ordering::Release)));
    let err = ws.copy(&db, table, "regions", &schema, &stop).unwrap_err();
    assert_eq!(err.native_type.as_deref(), Some("DUCKDB_ERROR_INTERRUPT"));
    ws.after_chunk = None;
    stop.store(false, Ordering::Release);
    assert_eq!(
        ws.copy(&db, table, "regions", &schema, &stop).unwrap().rows,
        8000
    );
    stop.store(true, Ordering::Release);
    assert_eq!(
        ws.join(&spec("region", "n"), &stop)
            .unwrap_err()
            .native_type
            .as_deref(),
        Some("DUCKDB_ERROR_INTERRUPT")
    );
    let result = ws
        .join(&spec("region", "n"), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(result.joined.rows.len(), 2);
    assert_eq!(result.chart.rows[0][1], Value::NativeText("0".into()));
}

#[cfg(unix)]
#[test]
fn replacing_source_after_native_append_discards_only_the_unpublished_input() {
    let f = Fixture::new();
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let mut ws = Workspace::new().unwrap();
    copy(&mut ws, &db, db.tables().first(), "regions").unwrap();
    let schema = pq.analytics_columns(None).unwrap();
    let path = f.pq.clone();
    ws.after_chunk = Some(Box::new(move || {
        let old = path.with_extension("before");
        fs::rename(&path, &old).unwrap();
        fs::copy(old, &path).unwrap();
    }));
    assert_eq!(
        ws.copy(&pq, None, "samples", &schema, &AtomicBool::new(false))
            .unwrap_err()
            .kind,
        Kind::Changed
    );
    ws.after_chunk = None;
    drop(pq);
    let fresh = f.select(SourceKind::Parquet).open().unwrap();
    copy(&mut ws, &fresh, None, "samples").unwrap();
    assert_eq!(
        ws.join(&spec("note", "n"), &AtomicBool::new(false))
            .unwrap()
            .joined
            .rows
            .len(),
        2
    );
}

#[test]
fn duplicate_and_null_keys_group_in_duckdb_and_bytes_bound_the_join_preview() {
    let f = Fixture::new();
    setup(&f,"CREATE TABLE sample.main.repeated(id INTEGER,region VARCHAR);
      INSERT INTO sample.main.repeated VALUES (1,NULL),(1,NULL),(NULL,'excluded'),(2,'south');
      CREATE TABLE sample.main.long_labels AS SELECT 1::INTEGER AS id, repeat('g',30000) AS region FROM range(20);");
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let mut ws = Workspace::new().unwrap();
    copy(
        &mut ws,
        &db,
        db.tables().iter().find(|t| t.name == "repeated"),
        "r",
    )
    .unwrap();
    copy(&mut ws, &pq, None, "s").unwrap();
    let result = ws
        .join(&spec("region", "n"), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(result.joined.rows.len(), 3);
    assert_eq!(
        result.chart.rows[1],
        vec![Value::Null, Value::NativeText("18014398509481986".into())]
    );
    let mut other = Workspace::new().unwrap();
    copy(&mut other, &pq, None, "source").unwrap();
    copy(
        &mut other,
        &db,
        db.tables().iter().find(|t| t.name == "long_labels"),
        "lookup",
    )
    .unwrap();
    // 20 joined rows of 30,000-byte labels pass the 512 KiB preview budget. The preview
    // stops early and says so; the count and the one-group chart cover every row.
    let long = other
        .join(&spec("region", "n"), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(long.matched, 20);
    assert!(long.joined.limited);
    assert!(long.joined.rows.len() < 20);
    assert_eq!(long.chart.rows.len(), 1);
}

#[test]
fn scalar_copy_preserves_native_precision_and_binary_content() {
    let f = Fixture::new();
    setup(
        &f,
        "CREATE TABLE sample.main.scalars AS SELECT 1::INTEGER AS id,
      'a'||chr(0)||'b' AS embedded, '2026-01-01 12:23:34.000000123'::TIMESTAMP_NS AS moment,
      '18446744073709551615'::UBIGINT AS u, CAST('-0.0' AS DOUBLE) AS signed_zero,
      '00000000-0000-0000-0000-000000000001'::UUID AS guid, '101'::BIT AS bits, '[244, 9]'::JSON AS doc,
      '171798691840000000000.00000000000001'::DECIMAL(38,14) AS exact",
    );
    let db = f.select(SourceKind::Database).open().unwrap();
    let mut ws = Workspace::new().unwrap();
    let table = db.tables().iter().find(|t| t.name == "scalars");
    let native = copy(&mut ws, &db, table, "typed").unwrap();
    assert_eq!(native.rows, 1);
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    copy(&mut ws, &pq, None, "p").unwrap();
    for (name, expected) in [
        ("embedded", Value::Text("a\0b".into())),
        (
            "moment",
            Value::Temporal("2026-01-01 12:23:34.000000123".into()),
        ),
        ("u", Value::UInt64("18446744073709551615".into())),
        ("signed_zero", Value::Float("-0.0".into())),
        (
            "guid",
            Value::Uuid("00000000-0000-0000-0000-000000000001".into()),
        ),
        ("bits", Value::NativeText("101".into())),
        ("doc", Value::Json("[244, 9]".into())),
        (
            "exact",
            Value::Decimal("171798691840000000000.00000000000001".into()),
        ),
    ] {
        let result = ws.join(&spec(name, "n"), &AtomicBool::new(false)).unwrap();
        assert_eq!(result.joined.rows[0][2], expected, "{name}");
    }
}

#[test]
#[ignore = "requires the generated project DuckDB fixtures"]
fn exported_parquet_matches_the_approved_analytics_example() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/.local/files-duckdb");
    let root = tempfile::tempdir().unwrap();
    let mut ws = Workspace::new().unwrap();
    for (kind, name, alias) in [
        (SourceKind::Database, "analytics.duckdb", "regions"),
        (SourceKind::Parquet, "samples.parquet", "samples"),
    ] {
        let source = root.path().join(name);
        fs::copy(assets.join(name), &source).unwrap();
        let reader = Selection::capture(&source, &root.path().join("state"), kind)
            .unwrap()
            .open()
            .unwrap();
        let table = reader
            .tables()
            .iter()
            .find(|t| t.name == "materialized_customers");
        copy(&mut ws, &reader, table, alias).unwrap();
        drop(reader);
        fs::remove_file(source).unwrap();
    }
    let a = ws
        .join(&spec("region", "amount"), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        a.joined.rows[0],
        vec![
            Value::Int64("1".into()),
            Value::Text("customer-1".into()),
            Value::Text("north".into()),
            Value::Int64("9007199254740993".into()),
            Value::Decimal("123456789012345.12345678".into()),
            Value::Null
        ]
    );
    assert_eq!(
        a.chart.rows,
        vec![
            vec![
                Value::Text("north".into()),
                Value::Decimal("123456789012345.12345678".into())
            ],
            vec![
                Value::Text("south".into()),
                Value::Decimal("-0.00000001".into())
            ]
        ]
    );
}

#[test]
fn full_width_parquet_joins_all_64_columns_and_the_group() {
    let f = Fixture::new();
    let writer = Engine::open(None).unwrap();
    writer.execute("LOAD parquet").unwrap();
    let extra = (1..64)
        .map(|i| format!("{i}::INTEGER AS v{i}"))
        .collect::<Vec<_>>();
    let projection = format!("1::INTEGER AS id, {}", extra.join(", "));
    writer
        .execute(&format!(
            "COPY (SELECT {projection}) TO {} (FORMAT PARQUET)",
            literal(f.pq.to_str().unwrap())
        ))
        .unwrap();
    let oversized = f.root.path().join("over-width.parquet");
    writer
        .execute(&format!(
            "COPY (SELECT {projection}, 65 AS too_wide) TO {} (FORMAT PARQUET)",
            literal(oversized.to_str().unwrap())
        ))
        .unwrap();
    drop(writer);
    let state = f.root.path().join("state");
    let over = Selection::capture(&oversized, &state, SourceKind::Parquet)
        .unwrap()
        .open()
        .unwrap();
    assert_eq!(over.analytics_columns(None).unwrap_err().kind, Kind::Limit);
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let db = f.select(SourceKind::Database).open().unwrap();
    let mut ws = Workspace::new().unwrap();
    assert_eq!(copy(&mut ws, &pq, None, "wide").unwrap().columns.len(), 64);
    copy(&mut ws, &db, db.tables().first(), "lookup").unwrap();
    let result = ws
        .join(&spec("note", "v63"), &AtomicBool::new(false))
        .unwrap();
    let row = &result.joined.rows[0];
    assert_eq!((result.joined.columns.len(), row.len()), (65, 65));
    assert_eq!(result.joined.columns[2].name, "note");
    assert_eq!(row[2], Value::Null);
    assert_eq!(result.joined.columns[64].name, "v63");
    assert_eq!(row[64], Value::Int64("63".into()));
    assert_eq!(
        result.chart.rows,
        vec![vec![Value::Null, Value::NativeText("63".into())]]
    );
}

#[test]
fn longest_group_name_uses_unique_bounded_alias_for_both_outputs() {
    let f = Fixture::new();
    let long_name = format!("{}Zz", "é".repeat(2047));
    assert_eq!(long_name.len(), 4096);
    let left_name = long_name.to_ascii_lowercase();
    let writer = Engine::open(None).unwrap();
    writer.execute("LOAD parquet").unwrap();
    writer.execute(&format!(
        "COPY (SELECT 1::INTEGER AS id, 7 AS {}, 8 AS MATCHED_GROUP_1, 9 AS Matched_Group_2) TO {} (FORMAT PARQUET)",
        identifier(&left_name),literal(f.pq.to_str().unwrap())
    )).unwrap();
    drop(writer);
    setup(
        &f,
        &format!(
            "CREATE TABLE sample.main.labels AS SELECT 1::INTEGER AS id, 'north' AS {}",
            identifier(&long_name)
        ),
    );
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let db = f.select(SourceKind::Database).open().unwrap();
    let mut ws = Workspace::new().unwrap();
    copy(&mut ws, &pq, None, "samples").unwrap();
    copy(
        &mut ws,
        &db,
        db.tables().iter().find(|t| t.name == "labels"),
        "regions",
    )
    .unwrap();
    let output = ws
        .join(&spec(&long_name, &left_name), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(output.joined.columns[2].name, "matched_group_3");
    assert_eq!(output.chart.columns[0], output.joined.columns[2]);
    assert!(output.joined.columns.iter().all(|c| c.name.len() <= 4096));
    assert_eq!(output.joined.rows[0][2], Value::Text("north".into()));
    assert_eq!(
        output.chart.rows[0],
        vec![Value::Text("north".into()), Value::NativeText("7".into())]
    );
}

#[test]
fn on_disk_workspace_stays_in_its_budget_and_leaves_nothing_behind() {
    use crate::resources::{Analytics, remove_leftover_spill};
    let f = Fixture::new();
    setup(
        &f,
        "CREATE TABLE sample.main.numbers AS SELECT i::BIGINT AS id, (hash(i) % 1000000000000)::BIGINT AS n FROM range(2000000) r(i)",
    );
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let table = db.tables().iter().find(|t| t.name == "numbers");
    let root = f.root.path().join("analytics");
    let settings = |disk_budget_bytes, memory_bytes| Analytics {
        root: root.clone(),
        memory_bytes,
        threads: 1,
        disk_budget_bytes,
    };

    // At the next start, a workspace whose owner lock can be taken is removed, on every
    // platform, also one with this process's id, as after a crash and a reused id. A
    // folder without a lock is removed on Unix when the process named in it has ended.
    std::fs::create_dir_all(root.join("analytics-999999999-0")).unwrap();
    let reused = root.join(format!("analytics-{}-0", std::process::id()));
    std::fs::create_dir_all(&reused).unwrap();
    fs::write(reused.join("workspace.duckdb"), b"left by a crash").unwrap();
    fs::write(reused.join("owner.lock"), b"").unwrap();
    let open = Workspace::on_disk(&settings(4 << 30, 256 << 20)).unwrap();
    let size = db.analytics_size(table).unwrap();
    assert_eq!(size.rows, Some(2_000_000));
    assert!(size.bytes.is_some_and(|b| b > 0), "{size:?}");
    assert_eq!(pq.analytics_size(None).unwrap().rows, Some(2));

    #[cfg(unix)]
    assert_eq!(remove_leftover_spill(&root), 2);
    #[cfg(not(unix))]
    assert_eq!(remove_leftover_spill(&root), 1);
    assert!(!reused.exists());
    // An open workspace keeps its folder, in this process too.
    assert!(open.folder().unwrap().join("workspace.duckdb").is_file());
    drop(open);
    // Each workspace gets a new folder with a random part; none opens an existing one.
    let mut ws = Workspace::on_disk(&settings(4 << 30, 256 << 20)).unwrap();
    let other = Workspace::on_disk(&settings(4 << 30, 256 << 20)).unwrap();
    let folder = ws.folder().unwrap().to_path_buf();
    assert_ne!(other.folder().unwrap(), folder);
    let name = folder.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with(&format!("analytics-{}-", std::process::id())),
        "{name}"
    );
    assert!(name.len() > format!("analytics-{}-", std::process::id()).len() + 8);
    drop(other);
    assert!(folder.join("workspace.duckdb").is_file());
    assert!(folder.join("owner.lock").is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&folder).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    let copied = copy(&mut ws, &db, table, "numbers").unwrap();
    assert_eq!(copied.rows, 2_000_000);
    assert!(
        copied.stored_bytes.is_some_and(|b| b > 1 << 20),
        "{copied:?}"
    );
    let space = ws.space().unwrap();
    assert!(space.used >= copied.stored_bytes.unwrap());
    assert!(space.available() <= space.budget - space.used);
    drop(ws);
    assert!(!folder.exists(), "the workspace folder is removed on close");

    // A copy stops while the folder plus what DuckDB holds in memory, which it may still
    // write at COMMIT, would pass the budget, and rolls back. The copy above keeps
    // 10 MiB; DuckDB writes full row groups compressed, so it holds little in memory.
    // DuckDB keeps the discarded blocks in the file, so the workspace then refuses
    // further copies until it closes.
    let budget = 8 << 20;
    let mut small = Workspace::on_disk(&settings(budget, 16 << 20)).unwrap();
    let folder = small.folder().unwrap().to_path_buf();
    assert_eq!(copy(&mut small, &pq, None, "samples").unwrap().rows, 2);
    let (copied, largest) = largest_while(&folder, || copy(&mut small, &db, table, "numbers"));
    assert_eq!(copied.unwrap_err().kind, Kind::Limit);
    assert!(largest <= budget, "the folder reached {largest} bytes");
    assert_eq!(small.refusal(), Some(crate::analytics::Refusal::Budget));
    let space = small.space().unwrap();
    assert!(space.used <= space.budget, "{space:?}");
    assert_eq!(
        copy(&mut small, &db, table, "numbers").unwrap_err().kind,
        Kind::Limit
    );
    drop(small);
    assert!(!folder.exists());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}

fn disk(root: &Path, disk_budget_bytes: u64, memory_bytes: u64) -> crate::resources::Analytics {
    crate::resources::Analytics {
        root: root.to_path_buf(),
        memory_bytes,
        threads: 1,
        disk_budget_bytes,
    }
}

/// The largest the folder got while `run` ran, sampled every 2 ms.
fn largest_while<T>(folder: &Path, run: impl FnOnce() -> T) -> (T, u64) {
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            let mut largest = 0;
            while !done.load(Ordering::Acquire) {
                largest = largest.max(crate::resources::folder_bytes(folder));
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            largest
        });
        let result = run();
        done.store(true, Ordering::Release);
        (result, watcher.join().unwrap())
    })
}

#[test]
fn wide_rows_stop_within_the_budget() {
    // About 400 MiB before compression, in rows of 2 KiB and of 8 KiB. DuckDB writes a
    // row group of 122,880 rows (240 MiB or more here) into the file in one step, from
    // memory and the spill folder. A check before every chunk that holds back the memory
    // limit and the spilled bytes stops the copy before that step passes the budget.
    let f = Fixture::new();
    setup(
        &f,
        "CREATE TABLE sample.main.wide AS SELECT i::BIGINT AS id, repeat(md5(i::VARCHAR), 64) AS v FROM range(200000) r(i);
        CREATE TABLE sample.main.wider AS SELECT i::BIGINT AS id, repeat(md5(i::VARCHAR), 256) AS v FROM range(50000) r(i)",
    );
    let db = f.select(SourceKind::Database).open().unwrap();
    for name in ["wide", "wider"] {
        let table = db.tables().iter().find(|t| t.name == name);
        let budget = 160 << 20;
        let mut ws =
            Workspace::on_disk(&disk(&f.root.path().join("analytics"), budget, 64 << 20)).unwrap();
        let folder = ws.folder().unwrap().to_path_buf();
        let (copied, largest) = largest_while(&folder, || copy(&mut ws, &db, table, "wide"));
        let error = copied.unwrap_err();
        assert_eq!(error.kind, Kind::Limit, "{name}: {error:?}");
        assert_eq!(
            ws.refusal(),
            Some(crate::analytics::Refusal::Budget),
            "{name}: {error:?}"
        );
        assert!(
            largest <= budget,
            "{name}: the folder reached {largest} bytes"
        );
    }
}

#[test]
fn a_join_that_spills_keeps_to_the_space_left() {
    let f = Fixture::new();
    // Two million rows on each side, joined on a key: the hash join does not fit in
    // 32 MiB of memory, so DuckDB writes temporary files.
    let writer = Engine::open(None).unwrap();
    writer.execute("LOAD parquet").unwrap();
    writer
        .execute(&format!(
            "COPY (SELECT i::BIGINT AS id, (i % 997)::BIGINT AS n, md5(i::VARCHAR) AS note FROM range(2000000) r(i)) TO {} (FORMAT PARQUET)",
            literal(f.pq.to_str().unwrap())
        ))
        .unwrap();
    drop(writer);
    setup(
        &f,
        "CREATE TABLE sample.main.regions AS SELECT i::BIGINT AS id, 'r' || (i % 500)::VARCHAR AS region, md5((i * 7)::VARCHAR) AS tag FROM range(2000000) r(i)",
    );
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let table = db.tables().iter().find(|t| t.name == "regions");
    let root = f.root.path().join("analytics");
    let join = |ws: &mut Workspace| {
        let folder = ws.folder().unwrap().to_path_buf();
        largest_while(&folder, || {
            ws.join(&spec("region", "n"), &AtomicBool::new(false))
        })
    };

    // With room, the join spills and completes.
    let mut roomy = Workspace::on_disk(&disk(&root, 4 << 30, 32 << 20)).unwrap();
    copy(&mut roomy, &pq, None, "samples").unwrap();
    copy(&mut roomy, &db, table, "regions").unwrap();
    let stored = roomy.space().unwrap().used;
    let (joined, largest) = join(&mut roomy);
    assert_eq!(joined.unwrap().matched, 2_000_000);
    let spilled = largest.saturating_sub(stored);
    assert!(spilled > 4 << 20, "the join spilled {spilled} bytes");
    drop(roomy);

    // With less room left than the join spills, DuckDB stops at the space left.
    let budget = stored + (32 << 20) + (2 << 20);
    let mut tight = Workspace::on_disk(&disk(&root, budget, 32 << 20)).unwrap();
    copy(&mut tight, &pq, None, "samples").unwrap();
    copy(&mut tight, &db, table, "regions").unwrap();
    let space = tight.space().unwrap();
    assert!(space.left() < spilled, "{space:?}, spilled {spilled}");
    let (joined, largest) = join(&mut tight);
    let error = joined.unwrap_err();
    assert_eq!(error.kind, Kind::Limit, "{error:?}");
    assert!(
        largest <= budget,
        "the folder reached {largest} of {budget} bytes"
    );
}

#[test]
fn a_failed_checkpoint_keeps_the_committed_copy() {
    let f = Fixture::new();
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let table = db.tables().iter().find(|t| t.name == "samples");
    let mut ws =
        Workspace::on_disk(&disk(&f.root.path().join("analytics"), 1 << 30, 64 << 20)).unwrap();
    // The checkpoint after COMMIT fails; the copy is committed and stays registered.
    ws.checkpoint = "CHECKPOINT missing_database";
    let copied = copy(&mut ws, &pq, None, "samples").unwrap();
    assert_eq!(copied.rows, 2);
    assert!(copied.stored_bytes.is_some());
    ws.checkpoint = "CHECKPOINT";
    copy(&mut ws, &db, table, "regions").unwrap();
    // Both copies are listed: the alias is taken and a join reads both.
    assert_eq!(
        copy(&mut ws, &pq, None, "samples").unwrap_err().kind,
        Kind::Invalid
    );
    let joined = ws
        .join(&spec("note", "n"), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(joined.matched, 2);
}

#[test]
fn on_disk_copies_keep_typed_values_and_a_70_kb_value() {
    let f = Fixture::new();
    setup(
        &f,
        "CREATE TABLE sample.main.scalars AS SELECT 1::INTEGER AS id,
      'a'||chr(0)||'b' AS embedded, '2026-01-01 12:23:34.000000123'::TIMESTAMP_NS AS moment,
      '18446744073709551615'::UBIGINT AS u, CAST('-0.0' AS DOUBLE) AS signed_zero,
      '00000000-0000-0000-0000-000000000001'::UUID AS guid, '101'::BIT AS bits, '[244, 9]'::JSON AS doc,
      '171798691840000000000.00000000000001'::DECIMAL(38,14) AS exact,
      repeat('z', 69999) || 'y' AS big",
    );
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let table = db.tables().iter().find(|t| t.name == "scalars");
    let mut ws =
        Workspace::on_disk(&disk(&f.root.path().join("analytics"), 1 << 30, 64 << 20)).unwrap();
    assert_eq!(copy(&mut ws, &db, table, "typed").unwrap().rows, 1);
    copy(&mut ws, &pq, None, "p").unwrap();
    for (name, expected) in [
        ("embedded", Value::Text("a\0b".into())),
        (
            "moment",
            Value::Temporal("2026-01-01 12:23:34.000000123".into()),
        ),
        ("u", Value::UInt64("18446744073709551615".into())),
        ("signed_zero", Value::Float("-0.0".into())),
        (
            "guid",
            Value::Uuid("00000000-0000-0000-0000-000000000001".into()),
        ),
        ("bits", Value::NativeText("101".into())),
        ("doc", Value::Json("[244, 9]".into())),
        (
            "exact",
            Value::Decimal("171798691840000000000.00000000000001".into()),
        ),
    ] {
        let result = ws.join(&spec(name, "n"), &AtomicBool::new(false)).unwrap();
        assert_eq!(result.joined.rows[0][2], expected, "{name}");
    }
    // The 70 KB value is stored whole; the joined rows cannot show it and say why.
    let (rows, _) = ws
        .engine()
        .strings(
            "SELECT (strlen(big) = 70000 AND big = repeat('z', 69999) || 'y')::VARCHAR FROM main.typed",
            1,
            1,
            16,
        )
        .unwrap();
    assert_eq!(rows[0][0].as_deref(), Some("true"));
    let result = ws.join(&spec("big", "n"), &AtomicBool::new(false));
    assert_eq!(result.unwrap_err().kind, Kind::Limit);
    assert_eq!(ws.refusal(), Some(crate::analytics::Refusal::ChartValue));
}

/// N1: a small copy is not refused for a memory limit it never uses. With less free disk
/// than the reserve plus the memory limit, the old rule refused every copy; the review
/// figure and the copy now follow the same rule.
#[test]
fn a_small_copy_fits_with_little_free_disk() {
    let f = Fixture::new();
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let table = db.tables().iter().find(|t| t.name == "samples");
    let root = f.root.path().join("analytics");
    let memory = 512 << 20;
    // 100 MiB above the reserve: far less than the reserve plus the memory limit.
    let mut ws = Workspace::on_disk(&disk(&root, 4 << 30, memory)).unwrap();
    ws.free_disk = Some(crate::analytics::DISK_RESERVE_BYTES + (100 << 20));
    let space = ws.space().unwrap();
    assert!(space.available() > 1 << 20, "{space:?}");
    assert!(space.available() < 100 << 20, "{space:?}");
    copy(&mut ws, &pq, None, "samples").unwrap();
    copy(&mut ws, &db, table, "numbers").unwrap();
    assert_eq!(ws.refusal(), None);

    // Under the reserve, the refusal names free disk and what the copy needed.
    let mut short = Workspace::on_disk(&disk(&root, 4 << 30, memory)).unwrap();
    short.free_disk = Some(crate::analytics::DISK_RESERVE_BYTES - 1);
    assert_eq!(short.space().unwrap().available(), 0);
    assert_eq!(
        copy(&mut short, &pq, None, "samples").unwrap_err().kind,
        Kind::Limit
    );
    assert!(
        matches!(
            short.refusal(),
            Some(crate::analytics::Refusal::FreeDisk { needed }) if needed >= crate::analytics::DISK_RESERVE_BYTES
        ),
        "{:?}",
        short.refusal()
    );
}

/// N3: a copy that ends just under the budget. Everything stays in memory and the spill
/// folder until COMMIT, which writes it, and the checkpoint after it writes it again
/// before the log is truncated. The folder is sampled through COMMIT and CHECKPOINT; its
/// peak must stay within the most the copy's own checks reserved.
#[test]
fn the_end_of_a_copy_stays_within_what_its_checks_reserved() {
    let f = Fixture::new();
    // About 100 MiB in 100,000 rows of 1 KiB: under one row group, so nothing reaches
    // the file before COMMIT.
    setup(
        &f,
        "CREATE TABLE sample.main.tail AS SELECT i::BIGINT AS id,
            (SELECT string_agg(md5((i * 64 + j)::VARCHAR), '') FROM range(32) s(j)) AS v FROM range(100000) r(i)",
    );
    let db = f.select(SourceKind::Database).open().unwrap();
    let table = db.tables().iter().find(|t| t.name == "tail");
    let root = f.root.path().join("analytics");
    let mut most = 0;
    for checkpoint in ["SELECT 1", "CHECKPOINT"] {
        let mut ws = Workspace::on_disk(&disk(&root, 4 << 30, 64 << 20)).unwrap();
        let folder = ws.folder().unwrap().to_path_buf();
        ws.record_reserved = true;
        ws.checkpoint = checkpoint;
        let (copied, largest) = largest_while(&folder, || copy(&mut ws, &db, table, "tail"));
        copied.unwrap();
        // The checkpoint's own check covers its peak; the copy's checks cover the rest.
        let reserved = if checkpoint == "CHECKPOINT" {
            ws.reserved.get().max(ws.checkpoint_reserved.get())
        } else {
            ws.reserved.get()
        };
        let after = ws.space().unwrap().used;
        assert!(
            after <= reserved,
            "{checkpoint}: {after} after, {reserved} reserved"
        );
        eprintln!(
            "N3 {checkpoint}: peak {largest}, copy reserved {}, checkpoint reserved {}, after {:?}",
            ws.reserved.get(),
            ws.checkpoint_reserved.get(),
            ws.space()
        );
        assert!(
            largest <= reserved,
            "{checkpoint}: the folder reached {largest} bytes, past the {reserved} the checks reserved"
        );
        most = most.max(ws.reserved.get());
    }

    // Just under the budget: the copy's checks pass, and the checkpoint, which needs
    // the log's size again, does not fit, so the copy stays in the log. The folder stays
    // within the budget through COMMIT, and the copy can be read.
    let budget = most + (8 << 20);
    let mut ws = Workspace::on_disk(&disk(&root, budget, 64 << 20)).unwrap();
    let folder = ws.folder().unwrap().to_path_buf();
    ws.record_reserved = true;
    let (copied, largest) = largest_while(&folder, || copy(&mut ws, &db, table, "tail"));
    let copied = copied.unwrap();
    eprintln!(
        "N3 budget {budget}: peak {largest}, checkpoint needed {}, after {:?}",
        ws.checkpoint_reserved.get(),
        ws.space()
    );
    assert!(ws.checkpoint_reserved.get() > budget);
    assert!(
        largest <= budget,
        "the folder reached {largest} of {budget} bytes"
    );
    assert!(ws.space().unwrap().used <= budget);
    assert_eq!(copied.rows, 100_000);
    let (rows, _) = ws
        .engine
        .strings("SELECT count(*)::VARCHAR FROM \"tail\"", 1, 1, 32)
        .unwrap();
    assert_eq!(rows[0][0].as_deref(), Some("100000"));
    eprintln!(
        "N3 kept in the log: duckdb_memory {} bytes, memory limit {}",
        ws.buffered().unwrap(),
        64 << 20
    );
    // Closing does not write the kept copy into the file: the folder stays within the
    // budget until it is removed.
    let (_, closing) = largest_while(&folder, || drop(ws));
    eprintln!("N3 close: peak {closing} of {budget} bytes");
    assert!(
        closing <= budget,
        "closing reached {closing} of {budget} bytes"
    );
}

/// N5: a COMMIT that fails and ends the transaction itself reports its own error, not
/// the ROLLBACK's "no transaction is active".
#[test]
fn a_failed_commit_reports_its_own_error() {
    let f = Fixture::new();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let mut ws =
        Workspace::on_disk(&disk(&f.root.path().join("analytics"), 4 << 30, 64 << 20)).unwrap();
    // DuckDB ends the transaction, then the statement fails, as on a full disk.
    ws.commit = "ROLLBACK; SELECT error('the commit failed')";
    let error = copy(&mut ws, &pq, None, "samples").unwrap_err();
    assert_eq!(
        error.native_type.as_deref(),
        Some("DUCKDB_ERROR_INVALID_INPUT"),
        "{error:?}"
    );
    // Nothing was kept: the same source copies again under the same name.
    ws.commit = "COMMIT";
    copy(&mut ws, &pq, None, "samples").unwrap();
}

/// N2: where the file system does not support locks, a source still gets its spill
/// folder. It has no owner lock and is named by this process, so startup cleanup keeps
/// it while this process runs.
#[test]
fn a_folder_without_lock_support_is_kept_by_its_process_id() {
    let root = tempfile::tempdir().unwrap();
    let folder =
        crate::resources::Folder::create_with(root.path(), crate::resources::PREFIX, |_| {
            Err(std::fs::TryLockError::Error(std::io::Error::from(
                std::io::ErrorKind::Unsupported,
            )))
        })
        .unwrap();
    let path = folder.path().to_path_buf();
    assert!(path.is_dir());
    assert!(!path.join("owner.lock").exists());
    assert!(!path.join("owner.claiming").exists());
    assert!(
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(&format!(
                "{}{}-",
                crate::resources::PREFIX,
                std::process::id()
            ))
    );
    assert_eq!(crate::resources::remove_leftover_spill(root.path()), 0);
    assert!(path.is_dir());
    drop(folder);
    assert!(!path.exists());

    // A lock refused once, as by a briefly unreachable lock daemon, is tried again.
    let refused = std::cell::Cell::new(false);
    let folder =
        crate::resources::Folder::create_with(root.path(), crate::resources::PREFIX, |file| {
            if refused.replace(true) {
                file.try_lock()
            } else {
                Err(std::fs::TryLockError::Error(std::io::Error::other(
                    "no locks available",
                )))
            }
        })
        .unwrap();
    assert!(folder.path().join("owner.lock").is_file());
}

/// A copy left in the log holds memory that the next copy's checks count, so the review
/// counts it too: review and copy agree. Once the checkpoint fits, it runs before the
/// next copy and corrects the stored size of the copy it writes into the file.
#[test]
fn review_and_copy_agree_after_a_copy_left_in_the_log() {
    let f = Fixture::new();
    setup(
        &f,
        "CREATE TABLE sample.main.tail AS SELECT i::BIGINT AS id,
            (SELECT string_agg(md5((i * 64 + j)::VARCHAR), '') FROM range(32) s(j)) AS v FROM range(100000) r(i)",
    );
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let table = db.tables().iter().find(|t| t.name == "tail");
    let reserve = crate::analytics::DISK_RESERVE_BYTES;
    let mut ws =
        Workspace::on_disk(&disk(&f.root.path().join("analytics"), 4 << 30, 512 << 20)).unwrap();
    // The first copy stays in the log, as when its checkpoint does not fit.
    ws.checkpoint = "SELECT 1";
    let first = copy(&mut ws, &db, table, "tail").unwrap();
    let logged = first.stored_bytes.unwrap();
    let space = ws.space().unwrap();
    eprintln!("B2 kept in the log: {logged} bytes, {space:?}");
    assert!(space.held > 50 << 20, "{space:?}");

    // Little free disk: the review shows no room for even a tiny copy, and the copy is
    // refused. Before the fix the review showed about 53 MiB.
    ws.checkpoint = "CHECKPOINT";
    ws.free_disk = Some(reserve + (60 << 20));
    let space = ws.space().unwrap();
    let fits = space.available() > 0;
    let copied = copy(&mut ws, &pq, None, "samples");
    eprintln!(
        "B2 tight: available {}, copied {:?}",
        space.available(),
        copied.as_ref().map(|d| d.rows)
    );
    assert_eq!(fits, copied.is_ok(), "{space:?} {:?}", copied.err());
    assert!(!fits);

    // Room again: the deferred checkpoint runs before the copy, which then goes through,
    // and the first copy's stored size becomes its size in the file.
    ws.free_disk = Some(reserve + (2 << 30));
    let space = ws.space().unwrap();
    assert!(space.available() > 1 << 20, "{space:?}");
    copy(&mut ws, &pq, None, "samples").unwrap();
    let stored = ws.datasets()[0].stored_bytes.unwrap();
    eprintln!("B2 after the deferred checkpoint: first copy {stored} bytes (was {logged})");
    assert!(stored < logged, "{stored} of {logged}");
    // DuckDB keeps the written blocks cached, and the checks count them: cautious, and
    // the review counts the same figure.
    eprintln!("B2 held after the checkpoint: {}", ws.space().unwrap().held);
}
