use super::*;
use crate::analytics::{JoinSpec, Workspace};
use std::sync::atomic::AtomicBool;

fn setup(f: &Fixture, sql: &str) {
    let writer = Engine::open(None).unwrap();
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
    assert!(left.encoded_bytes > right.encoded_bytes);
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
fn oversized_or_changed_inputs_leave_existing_copy_and_alias_available() {
    let f = Fixture::new();
    setup(&f,"CREATE TABLE sample.main.large AS SELECT i::INTEGER AS id FROM range(100001) n(i);
      CREATE TABLE sample.main.wide AS SELECT i AS id, repeat('x',20000) AS v FROM range(900) n(i);
      CREATE TABLE sample.main.big_cell AS SELECT repeat('z',70000) AS v;
      CREATE TABLE sample.main.big_join AS SELECT 1::INTEGER AS id,'north' AS region FROM range(1001)");
    let db = f.select(SourceKind::Database).open().unwrap();
    let pq = f.select(SourceKind::Parquet).open().unwrap();
    let mut ws = Workspace::new().unwrap();
    copy(&mut ws, &pq, None, "samples").unwrap();
    for name in ["large", "wide", "big_cell"] {
        assert_eq!(
            copy(
                &mut ws,
                &db,
                db.tables().iter().find(|t| t.name == name),
                "reusable"
            )
            .unwrap_err()
            .kind,
            Kind::Limit,
            "{name}"
        );
    }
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
    assert_eq!(
        ws.join(&spec("region", "n"), &AtomicBool::new(false))
            .unwrap_err()
            .kind,
        Kind::Limit
    );
    // Select an incompatible value with the same type, yielding a bounded, empty result.
    let mut no_rows = spec("region", "n");
    no_rows.left_key = "note".into();
    no_rows.right_key = "region".into();
    assert!(
        ws.join(&no_rows, &AtomicBool::new(false))
            .unwrap()
            .chart
            .rows
            .is_empty()
    );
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
    use std::sync::{Arc, atomic::Ordering};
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
fn duplicate_and_null_keys_group_in_duckdb_and_full_join_bytes_bound_chart() {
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
    assert_eq!(
        other
            .join(&spec("region", "n"), &AtomicBool::new(false))
            .unwrap_err()
            .kind,
        Kind::Limit
    );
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
