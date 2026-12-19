use super::*;
use std::{fs, path::PathBuf};
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    db: PathBuf,
    pq: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("Analytics O'Brien.duckdb");
        let pq = root.path().join("Samples [1].parquet");
        fs::create_dir(root.path().join("state")).unwrap();
        let engine = Engine::open(None).unwrap();
        engine.execute("LOAD parquet").unwrap();
        engine
            .execute(&format!(
                "ATTACH {} AS sample",
                literal(db.to_str().unwrap())
            ))
            .unwrap();
        engine.execute("CREATE TABLE sample.main.samples(id INTEGER, n BIGINT, d DECIMAL(30,8), note VARCHAR, payload BLOB, enabled BOOL);
            INSERT INTO sample.main.samples VALUES (1, 9007199254740993,123456789012345.12345678,NULL,from_hex('00FFAB'),true),
            (2,-9007199254740993,-0.00000001,'',''::BLOB,false);
            CREATE VIEW sample.main.sample_view AS SELECT * FROM sample.main.samples;
            CREATE SCHEMA sample.extra;
            CREATE TABLE sample.extra.other(i INTEGER)").unwrap();
        engine
            .execute(&format!(
                "COPY sample.main.samples TO {} (FORMAT PARQUET)",
                literal(pq.to_str().unwrap())
            ))
            .unwrap();
        drop(engine);
        Self { root, db, pq }
    }
    fn select(&self, kind: SourceKind) -> Selection {
        Selection::capture(
            if kind == SourceKind::Database {
                &self.db
            } else {
                &self.pq
            },
            &self.root.path().join("state"),
            kind,
        )
        .unwrap()
    }
}
#[test]
fn native_open_and_exact_bounded_preview_in_both_contexts() {
    let f = Fixture::new();
    let adjacent = f.root.path().join("adjacent.parquet");
    fs::copy(&f.pq, &adjacent).unwrap();
    for kind in [SourceKind::Database, SourceKind::Parquet] {
        let selection = f.select(kind);
        let original = fs::read(selection.path()).unwrap();
        let mut session = selection.open().unwrap();
        assert_eq!(session.version(), "1.4.2");
        let table = match kind {
            SourceKind::Database => {
                assert_eq!(session.database(), "Analytics O'Brien");
                assert_eq!(session.tables().len(), 1);
                let table = session.tables()[0].clone();
                assert_eq!(table.name, "samples");
                assert!(session.engine.execute("CREATE TABLE x(i INT)").is_err());
                Some(table)
            }
            SourceKind::Parquet => {
                assert_eq!(session.database(), "memory");
                assert!(session.tables().is_empty());
                assert!(
                    session
                        .engine
                        .execute("SET enable_external_access=true")
                        .is_err()
                );
                None
            }
        };
        let data = session.preview(table.as_ref()).unwrap();
        assert!(!data.limited);
        assert_eq!(data.columns[2].native_type, "DECIMAL(30,8)");
        assert_eq!(
            data.rows[0],
            vec![
                Value::Int64("1".into()),
                Value::Int64("9007199254740993".into()),
                Value::Decimal("123456789012345.12345678".into()),
                Value::Null,
                Value::Bytes(vec![0, 255, 171]),
                Value::Bool(true)
            ]
        );
        assert_eq!(data.rows[1][2], Value::Decimal("-0.00000001".into()));
        assert_eq!(data.rows[1][3], Value::Text(String::new()));
        assert_eq!(data.rows[1][4], Value::Bytes(vec![]));
        assert!(
            session
                .engine
                .execute(&format!(
                    "select * from {}",
                    preview::parquet(adjacent.to_str().unwrap())
                ))
                .is_err()
        );
        session.close();
        assert_eq!(fs::read(selection.path()).unwrap(), original);
    }
}
#[cfg(unix)]
#[test]
fn import_decodes_the_reviewed_snapshot_independently_of_the_picker_path() {
    let fixture = Fixture::new();
    let reviewed = fs::read(&fixture.pq).unwrap();
    let engine = Engine::open(None).unwrap();
    engine.execute("LOAD parquet").unwrap();
    fs::remove_file(&fixture.pq).unwrap();
    engine
        .execute(&format!(
            "COPY (SELECT 0::BIGINT AS replacement) TO {} (FORMAT PARQUET)",
            literal(fixture.pq.to_str().unwrap())
        ))
        .unwrap();

    let (fields, preview) = import::decode_snapshot(&reviewed).unwrap();
    assert_eq!(fields[1].name, "n");
    assert_eq!(preview.rows.len(), 2);
    assert_eq!(preview.rows[0][1], Value::Int64("9007199254740993".into()));
    let error = read_import_parquet(
        &fixture.pq,
        &fixture.root.path().join("state"),
        &reviewed,
        |_, _| -> std::result::Result<(), ()> { panic!("stale selection reached the importer") },
    )
    .unwrap_err();
    assert_eq!(error.kind, Kind::Changed);
}

#[cfg(windows)]
#[test]
fn import_decodes_the_reviewed_snapshot_only_while_writers_are_excluded() {
    let fixture = Fixture::new();
    let reviewed = fs::read(&fixture.pq).unwrap();
    let state = fixture.root.path().join("state");
    let writer = fs::File::options().write(true).open(&fixture.pq).unwrap();
    let error = read_import_parquet(&fixture.pq, &state, &reviewed, |_, _| -> Result<()> {
        panic!("a writable source reached the importer")
    })
    .unwrap_err();
    assert_eq!(error.kind, Kind::Locked);
    assert_eq!(
        error.native_type.as_deref(),
        Some("ERROR_SHARING_VIOLATION")
    );
    drop(writer);

    let selection = fixture.select(SourceKind::Parquet);
    let guard = selection.file.lock_parquet_for_import().unwrap();
    let write_error = fs::File::options()
        .write(true)
        .open(&fixture.pq)
        .unwrap_err();
    assert_eq!(write_error.raw_os_error(), Some(32)); // ERROR_SHARING_VIOLATION
    drop(guard);
    let mut rows = Vec::new();
    read_import_parquet(&fixture.pq, &state, &reviewed, |_, row| {
        rows.extend(row);
        Ok::<(), ()>(())
    })
    .unwrap()
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][1], Value::Int64("9007199254740993".into()));
}

#[test]
fn names_are_scoped_to_the_admitted_catalog_and_session() {
    let f = Fixture::new();
    let e = Engine::open(None).unwrap();
    e.execute(&format!("ATTACH {} AS x", literal(f.db.to_str().unwrap())))
        .unwrap();
    e.execute("CREATE TABLE x.main.\"odd'name\"(\"a\"\"b\" VARCHAR); INSERT INTO x.main.\"odd'name\" VALUES (concat('left',chr(0),'right'))").unwrap();
    drop(e);
    let selection = f.select(SourceKind::Database);
    let mut first = selection.open().unwrap();
    let granted = first
        .tables()
        .iter()
        .find(|t| t.name == "odd'name")
        .unwrap()
        .clone();
    let page = first.preview(Some(&granted)).unwrap();
    assert_eq!(page.rows[0][0], Value::Text("left\0right".into()));
    assert_eq!(page.columns[0].name, "a\"b");
    let mut forged = granted.clone();
    forged.name = "sample_view".into();
    assert_eq!(first.preview(Some(&forged)).unwrap_err().kind, Kind::Stale);
    first.close();
    let mut second = selection.open().unwrap();
    assert_eq!(
        second.preview(Some(&granted)).unwrap_err().kind,
        Kind::Stale
    );
}
#[test]
fn row_byte_and_column_limits_do_not_split_values() {
    let f = Fixture::new();
    let e = Engine::open(None).unwrap();
    e.execute(&format!("ATTACH {} AS x", literal(f.db.to_str().unwrap())))
        .unwrap();
    e.execute("CREATE TABLE x.main.many AS SELECT i FROM range(26) r(i);
              CREATE TABLE x.main.wide AS SELECT CASE WHEN i=0 THEN 'full' ELSE repeat('x',150000) END AS a FROM range(2) r(i);
              CREATE TABLE x.main.wire AS SELECT repeat(chr(1),70000) AS value;
              CREATE TABLE x.main.exact AS SELECT i FROM range(25) r(i)").unwrap();
    let fields = (0..65)
        .map(|i| format!("1 AS c{i}"))
        .collect::<Vec<_>>()
        .join(",");
    e.execute(&format!("CREATE TABLE x.main.cols AS SELECT {fields}"))
        .unwrap();
    drop(e);
    let mut session = f.select(SourceKind::Database).open().unwrap();
    let mut preview = |name| {
        let t = session
            .tables()
            .iter()
            .find(|t| t.name == name)
            .unwrap()
            .clone();
        session.preview(Some(&t)).unwrap()
    };
    let many = preview("many");
    assert!(many.limited);
    assert_eq!(many.rows.len(), 25);
    let exact = preview("exact");
    assert!(!exact.limited);
    assert_eq!(exact.rows.len(), 25);
    let wide = preview("wide");
    assert!(wide.limited);
    assert_eq!(wide.rows, vec![vec![Value::Text("full".into())]]);
    let wire = preview("wire");
    assert!(wire.limited);
    assert!(wire.rows.is_empty());
    let cols = preview("cols");
    assert!(cols.limited);
    assert_eq!(cols.columns.len(), 64);
}
#[test]
fn malformed_sources_private_files_sidecars_and_grants() {
    let f = Fixture::new();
    let state = f.root.path().join("state");
    for kind in [SourceKind::Database, SourceKind::Parquet] {
        let path = f.root.path().join("blocklist.duckdb");
        fs::write(&path, b"A text file which is neither DuckDB nor Parquet").unwrap();
        let selection = Selection::capture(&path, &state, kind).unwrap();
        assert_eq!(selection.open().err().unwrap().kind, Kind::Invalid);
    }
    let private = state.join("fixture.duckdb");
    fs::copy(&f.db, &private).unwrap();
    assert_eq!(
        Selection::capture(&private, &state, SourceKind::Database)
            .err()
            .unwrap()
            .kind,
        Kind::Protected
    );
    let outside = f.root.path().join("other.duckdb");
    fs::hard_link(&private, &outside).unwrap();
    assert_eq!(
        Selection::capture(&outside, &state, SourceKind::Database)
            .err()
            .unwrap()
            .kind,
        Kind::Protected
    );
    let selection = f.select(SourceKind::Database);
    fs::write(f.db.with_extension("duckdb.wal"), b"uncheckpointed").unwrap();
    assert_eq!(selection.open().err().unwrap().kind, Kind::Locked);
}
#[cfg(unix)]
#[test]
fn parent_name_replacement_withdraws_a_pinned_database_and_parquet() {
    let f = Fixture::new();
    for kind in [SourceKind::Parquet, SourceKind::Database] {
        let selection = f.select(kind);
        let mut session = selection.open().unwrap();
        let table = session.tables().first().cloned();
        let file = selection.path();
        let old = file.with_extension("old");
        fs::rename(file, &old).unwrap();
        assert_eq!(session.status().unwrap_err().kind, Kind::Missing);
        fs::copy(&old, file).unwrap();
        assert_eq!(
            session.preview(table.as_ref()).unwrap_err().kind,
            Kind::Changed
        );
        assert_eq!(selection.open().err().unwrap().kind, Kind::Changed);
    }
}
#[test]
#[ignore = "requires the generated project DuckDB fixtures"]
fn generated_duckdb_database_and_parquet_retain_the_same_exact_rows() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/.local/files-duckdb");
    let root = tempfile::tempdir().unwrap();
    let mut pages = vec![];
    for (kind, name) in [
        (SourceKind::Database, "analytics.duckdb"),
        (SourceKind::Parquet, "samples.parquet"),
    ] {
        let p = root.path().join(name);
        fs::copy(assets.join(name), &p).unwrap();
        let mut session = Selection::capture(&p, &root.path().join("state"), kind)
            .unwrap()
            .open()
            .unwrap();
        let t = session
            .tables()
            .iter()
            .find(|t| t.name == "type_samples")
            .cloned();
        pages.push(session.preview(t.as_ref()).unwrap());
    }
    assert_eq!(pages[0].rows, pages[1].rows);
    assert_eq!(pages[0].rows[0][2], Value::Int64("9007199254740993".into()));
    assert_eq!(
        pages[0].rows[0][3],
        Value::Decimal("123456789012345.12345678".into())
    );
    assert_eq!(pages[0].rows[0][4], Value::Null);
    assert_eq!(pages[0].rows[1][4], Value::Text("".into()));
}

#[test]
fn generated_expressions_are_excluded_but_ordinary_defaults_remain_visible() {
    let f = Fixture::new();
    let e = Engine::open(None).unwrap();
    e.execute(&format!("ATTACH {} AS x", literal(f.db.to_str().unwrap())))
        .unwrap();
    e.execute("CREATE TABLE x.main.device (a INT DEFAULT 3, b AS (a+100), note VARCHAR DEFAULT 'GENERATED ALWAYS AS(1)', final INT);
        INSERT INTO x.main.device(final) VALUES (97)").unwrap();
    drop(e);
    let mut s = f.select(SourceKind::Database).open().unwrap();
    let t = s
        .tables()
        .iter()
        .find(|t| t.name == "device")
        .unwrap()
        .clone();
    let data = s.preview(Some(&t)).unwrap();
    assert!(data.limited);
    assert_eq!(
        data.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["a", "note", "final"]
    );
    assert_eq!(
        data.rows[0],
        vec![
            Value::Int64("3".into()),
            Value::Text("GENERATED ALWAYS AS(1)".into()),
            Value::Int64("97".into())
        ]
    );
}

#[test]
fn query_deadline_interrupts_native_work_and_the_connection_recovers() {
    let e = Engine::open(None).unwrap();
    let error = e
        .timed_for(std::time::Duration::from_millis(50), || {
            e.execute("SELECT sum(i::DOUBLE * sin(i)) FROM range(1000000000) AS r(i)")
        })
        .unwrap_err();
    assert_eq!(error.kind, Kind::Limit);
    e.execute("SELECT 1").unwrap();
}

#[test]
fn writer_lock_is_retryable_and_a_read_session_holds_the_file() {
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Child, Command, Stdio},
    };
    const CHILD: &str = "DATASTRATUM_TEST_DUCKDB_LOCK_PATH";
    if let Some(path) = std::env::var_os(CHILD) {
        let engine = Engine::open(None).unwrap();
        match engine.execute(&format!(
            "ATTACH {} AS writer",
            literal(path.to_str().unwrap())
        )) {
            Ok(()) => {
                println!("WRITER_LOCKED");
                std::io::stdout().flush().unwrap();
                let mut release = String::new();
                std::io::stdin().read_line(&mut release).unwrap();
            }
            Err(e) => {
                assert_eq!(e.native_type.as_deref(), Some("DUCKDB_ERROR_IO"));
                println!("WRITER_BUSY");
            }
        }
        return;
    }
    fn writer(path: &Path) -> (Child, String) {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::writer_lock_is_retryable_and_a_read_session_holds_the_file",
                "--nocapture",
            ])
            .env(CHILD, path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.as_mut().unwrap();
        let receipt = BufReader::new(stdout)
            .lines()
            .map(|s| s.unwrap())
            .find(|s| s.starts_with("WRITER_"))
            .expect("child reported the native lock result");
        (child, receipt)
    }
    let f = Fixture::new();
    let selection = f.select(SourceKind::Database);
    let (mut other, receipt) = writer(&f.db);
    assert_eq!(receipt, "WRITER_LOCKED");
    assert_eq!(selection.open().err().unwrap().kind, Kind::Locked);
    drop(other.stdin.take());
    assert!(other.wait().unwrap().success());
    let mut session = selection.open().unwrap();
    let t = session.tables()[0].clone();
    session.preview(Some(&t)).unwrap();
    let mut first = session.open_editor(Some(&t)).unwrap();
    let second = session.open_editor(Some(&t)).unwrap();
    drop(second);
    let (mut contender, receipt) = writer(&f.db);
    drop(contender.stdin.take());
    assert!(contender.wait().unwrap().success());
    assert_eq!(receipt, "WRITER_BUSY");
    session.close();
    let unit = first
        .plan(
            "SELECT COUNT(*) FROM main.samples",
            datastratum_core::EditorScope::All,
            0,
            0,
        )
        .unwrap();
    assert_eq!(
        first
            .run(&unit[0], &crate::editor::Cancel::default(), || {})
            .unwrap()
            .rows[0][0],
        Value::Int64("2".into())
    );
    let (mut other, receipt) = writer(&f.db);
    drop(other.stdin.take());
    assert!(other.wait().unwrap().success());
    assert_eq!(receipt, "WRITER_BUSY");
    drop(first);
    let (mut released, receipt) = writer(&f.db);
    drop(released.stdin.take());
    assert!(released.wait().unwrap().success());
    assert_eq!(receipt, "WRITER_LOCKED");
}

mod analytics;
// The measurements read peak memory with getrusage, which only Unix has.
#[cfg(unix)]
mod big_fixture;
mod browse;
mod editor;
mod interrupt;

#[test]
fn table_data_filters_and_sorts_exact_bound_values_in_database_and_parquet() {
    use datastratum_core::{FilterOperator, TableFilter, TableQuery, TableSort};
    let f = Fixture::new();
    for kind in [SourceKind::Database, SourceKind::Parquet] {
        let source = f.select(kind).open().unwrap();
        let tab = source.open_data(source.tables().first()).unwrap();
        let mut query = TableQuery {
            limit: 1,
            filters: vec![],
            order: vec![TableSort {
                column: 1,
                descending: true,
                nulls_first: false,
            }],
        };
        let first = tab.read(&query, 0).unwrap();
        assert_eq!(first.rows[0][1], Value::Int64("9007199254740993".into()));
        assert!(first.has_next);
        assert_eq!(
            tab.read(&query, 1).unwrap().rows[0][1],
            Value::Int64("-9007199254740993".into())
        );
        query.filters.push(TableFilter {
            column: 2,
            operator: FilterOperator::Eq,
            value: Some(Value::Decimal("123456789012345.12345678".into())),
        });
        let exact = tab.read(&query, 0).unwrap();
        assert_eq!(exact.rows.len(), 1);
        assert_eq!(exact.rows[0][1], Value::Int64("9007199254740993".into()));
        assert!(!exact.has_next);
        assert_eq!(tab.count(&query, None, &Default::default()).unwrap(), 1);
        query.filters = vec![TableFilter {
            column: 3,
            operator: FilterOperator::Eq,
            value: Some(Value::Text("' OR 1=1 --".into())),
        }];
        assert!(tab.read(&query, 0).unwrap().rows.is_empty());
        assert_eq!(tab.count(&query, None, &Default::default()).unwrap(), 0);
    }
}

#[test]
fn wide_duckdb_and_parquet_table_data_can_read_late_fields() {
    use datastratum_core::TableQuery;
    let f = Fixture::new();
    let path = f.root.path().join("wide.parquet");
    let attachment = literal(f.db.to_str().unwrap());
    let engine = Engine::open(None).unwrap();
    engine.execute("LOAD parquet").unwrap();
    engine
        .execute(&format!("ATTACH {attachment} AS wide"))
        .unwrap();
    let fields = (0..299)
        .map(|i| format!("c{i} INTEGER"))
        .collect::<Vec<_>>()
        .join(", ");
    engine
        .execute(&format!(
            "CREATE TABLE wide.main.projected({fields}, id BIGINT PRIMARY KEY);
         INSERT INTO wide.main.projected(c298,id) VALUES(18,9007199254740993),(19,9007199254740994);
         CREATE TABLE wide.main.compact(id BIGINT PRIMARY KEY);
         INSERT INTO wide.main.compact SELECT i FROM range(1,1106) AS n(i);
         COPY wide.main.projected TO {} (FORMAT PARQUET)",
            literal(path.to_str().unwrap())
        ))
        .unwrap();
    drop(engine);
    let query = TableQuery {
        limit: 1,
        ..Default::default()
    };
    let database = f.select(SourceKind::Database).open().unwrap();
    let table = database
        .tables()
        .iter()
        .find(|table| table.name == "projected")
        .unwrap();
    let data = database.open_data_for(Some(table), true).unwrap();
    let first = data.read(&query, 0).unwrap();
    assert_eq!(first.column_options.len(), 300);
    assert_eq!(first.columns.len(), 300);
    assert_eq!(first.key_columns, [299]);
    assert!(first.can_write && first.has_next);
    let selected = ["c298".into()];
    let page = data.read_projected(&query, 1, Some(&selected)).unwrap();
    assert_eq!(
        page.rows,
        [vec![
            Value::Int64("19".into()),
            Value::Int64("9007199254740994".into())
        ]]
    );
    assert!(!page.can_write);

    let compact = database
        .tables()
        .iter()
        .find(|t| t.name == "compact")
        .unwrap();
    let data = database.open_data(Some(compact)).unwrap();
    for limit in [25, 50, 100, 250, 500, 1000] {
        let query = TableQuery {
            limit,
            ..Default::default()
        };
        let first = data.read(&query, 0).unwrap();
        assert_eq!(first.rows.len(), usize::from(limit));
        assert!(first.has_next);
        assert_eq!(
            data.read(&query, first.rows.len()).unwrap().rows[0][0],
            Value::Int64((limit + 1).to_string())
        );
    }

    let parquet = Selection::capture(&path, &f.root.path().join("state"), SourceKind::Parquet)
        .unwrap()
        .open()
        .unwrap();
    let data = parquet.open_data(None).unwrap();
    let full = data.read(&query, 0).unwrap();
    assert_eq!(full.columns.len(), 300);
    assert_eq!(full.rows[0][298], Value::Int64("18".into()));
    assert!(!full.can_write && full.has_next);
    let page = data.read_projected(&query, 0, Some(&selected)).unwrap();
    assert_eq!(page.column_options.len(), 300);
    assert_eq!(page.rows, [vec![Value::Int64("18".into())]]);
    assert!(page.key_columns.is_empty() && !page.can_write);
}

#[cfg(target_os = "linux")]
#[test]
fn wide_duckdb_grid_verifies_late_edits_and_retains_actual_page_offsets() {
    use data::write::{Applied, Change};
    use datastratum_core::{TableEditAction, TableFieldEdit, TableQuery};

    let (root, path) = writable_fixture();
    let selected =
        Selection::capture(&path, &root.path().join("state"), SourceKind::Database).unwrap();
    let seed = selected.open_writer().unwrap();
    let fields = (2..=299)
        .map(|i| format!("c{i} INTEGER"))
        .collect::<Vec<_>>()
        .join(", ");
    seed.engine
        .execute(&format!(
            "CREATE TABLE main.wide_edit(c1 BLOB, {fields}, id BIGINT PRIMARY KEY);
        INSERT INTO main.wide_edit(c299,id) SELECT i,i FROM range(1,451) AS n(i);
        INSERT INTO main.wide_edit(c1,id) VALUES (repeat('x',40000)::BLOB,451);"
        ))
        .unwrap();
    drop(seed);
    let source = selected.open().unwrap();
    let wide = source
        .data_tables()
        .iter()
        .find(|t| t.name == "wide_edit")
        .unwrap();
    let data = source.open_data_for(Some(wide), true).unwrap();
    let query = TableQuery {
        limit: 1000,
        ..Default::default()
    };
    let first = data.read(&query, 0).unwrap();
    assert!(first.can_write && first.has_next && first.rows.len() < 450);
    let next = data.read(&query, first.rows.len()).unwrap();
    assert_eq!(
        next.rows[0][299],
        Value::Int64((first.rows.len() + 1).to_string())
    );
    let jump = data
        .read_page(
            &TableQuery {
                limit: 1,
                ..query.clone()
            },
            &data::Window::After(first.last.clone().unwrap()),
            None,
            &Default::default(),
        )
        .unwrap();
    assert_eq!(jump.rows[0], next.rows[0]);
    assert_eq!(jump.rows.len(), 1);
    assert_eq!(data.count(&query, None, &Default::default()).unwrap(), 451);
    let oversized = data.read(&query, 450).unwrap();
    assert!(oversized.limited && oversized.rows.is_empty());
    let (plan, _) = source
        .review_grid_relation(
            "main",
            "wide_edit",
            &[Change {
                id: "wide-edit".into(),
                action: TableEditAction::Update,
                original: Some(first.rows[0].clone()),
                fields: vec![TableFieldEdit {
                    column: 298,
                    value: Some("999".into()),
                }],
            }],
        )
        .unwrap();
    drop(data);
    drop(source);
    let writer = selected.open_writer().unwrap();
    let applied = writer.apply_grid(&plan).unwrap();
    assert!(
        matches!(applied, Applied::Committed),
        "{}",
        serde_json::to_string(&applied).unwrap()
    );
    drop(writer);
    let source = selected.open().unwrap();
    let wide = source
        .data_tables()
        .iter()
        .find(|t| t.name == "wide_edit")
        .unwrap();
    let rows = source
        .open_data(Some(wide))
        .unwrap()
        .read(&TableQuery::default(), 0)
        .unwrap()
        .rows;
    assert_eq!(rows[0][298], Value::Int64("999".into()));
}

#[test]
fn keyless_database_and_parquet_filter_sort_and_page_duplicate_rows() {
    use datastratum_core::{FilterOperator, TableFilter, TableQuery, TableSort};

    let fixture = Fixture::new();
    let path = fixture.root.path().join("keyless.parquet");
    let attachment = literal(fixture.db.to_str().unwrap());
    let engine = Engine::open(None).unwrap();
    engine.execute("LOAD parquet").unwrap();
    engine
        .execute(&format!(
            "ATTACH {attachment} AS keyless;
         CREATE TABLE keyless.main.events (score INTEGER, note VARCHAR);
         INSERT INTO keyless.main.events VALUES (1,'%_'),(2,'%_'),(2,'%_'),(3,'%_'),(9,'excluded');
         COPY keyless.main.events TO {} (FORMAT PARQUET)",
            literal(path.to_str().unwrap())
        ))
        .unwrap();
    drop(engine);

    let db = fixture.select(SourceKind::Database).open().unwrap();
    let table = db
        .tables()
        .iter()
        .find(|table| table.name == "events")
        .unwrap();
    let parquet = Selection::capture(
        &path,
        &fixture.root.path().join("state"),
        SourceKind::Parquet,
    )
    .unwrap()
    .open()
    .unwrap();
    let query = TableQuery {
        filters: vec![TableFilter {
            column: 1,
            operator: FilterOperator::Contains,
            value: Some(Value::Text("%_".into())),
        }],
        order: vec![TableSort {
            column: 0,
            descending: true,
            nulls_first: false,
        }],
        limit: 2,
    };
    for data in [
        db.open_data_for(Some(table), true).unwrap(),
        parquet.open_data(None).unwrap(),
    ] {
        let first = data.read(&query, 0).unwrap();
        let second = data.read(&query, first.rows.len()).unwrap();
        let score = |page: &data::Page| {
            page.rows
                .iter()
                .map(|row| row[0].clone())
                .collect::<Vec<_>>()
        };
        let n = |n: i64| Value::Int64(n.to_string());
        assert_eq!(score(&first), [n(3), n(2)]);
        assert_eq!(score(&second), [n(2), n(1)]);
        assert!(first.has_next && !second.has_next);
        assert_eq!(data.read(&query, 0).unwrap().rows, first.rows);
        assert!(first.key_columns.is_empty() && !first.can_write);
        assert!(
            first
                .columns
                .iter()
                .all(|column| !column.updatable && !column.insertable)
        );
    }
}

#[cfg(target_os = "linux")]
fn writable_fixture() -> (TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let database = root.path().join("review.duckdb");
    let engine = Engine::open_mode(Some(database.to_str().unwrap()), true).unwrap();
    engine
        .execute(
            "CREATE TABLE review(i BIGINT PRIMARY KEY, status VARCHAR, amount DECIMAL(32,8));
        INSERT INTO review VALUES (1, 'open', 123456789012345.12345678), (2, '', NULL);",
        )
        .unwrap();
    drop(engine);
    (root, database)
}

#[cfg(target_os = "linux")]
#[test]
fn duckdb_grid_writable_fixture_checks_every_original_and_rolls_back_the_batch() {
    use data::write::{Applied, Change};
    use datastratum_core::{TableEditAction as Action, TableFieldEdit, TableQuery};
    let (root, path) = writable_fixture();
    let selection =
        Selection::capture(&path, &root.path().join("state"), SourceKind::Database).unwrap();
    let reader = selection.open().unwrap();
    let tab = reader.open_data_for(reader.tables().first(), true).unwrap();
    let page = tab.read(&TableQuery::default(), 0).unwrap();
    assert!(page.can_write);
    assert_eq!(page.key_columns, vec![0]);
    let changes = vec![
        Change {
            id: "first".into(),
            action: Action::Update,
            original: Some(page.rows[0].clone()),
            fields: vec![TableFieldEdit {
                column: 2,
                value: Some("123456789012345.12345679".into()),
            }],
        },
        Change {
            id: "second".into(),
            action: Action::Delete,
            original: Some(page.rows[1].clone()),
            fields: vec![],
        },
        Change {
            id: "third".into(),
            action: Action::Insert,
            original: None,
            fields: vec![
                TableFieldEdit {
                    column: 0,
                    value: Some("3".into()),
                },
                TableFieldEdit {
                    column: 1,
                    value: Some(String::new()),
                },
            ],
        },
    ];
    let (plan, statements) = reader.review_grid("review", &changes).unwrap();
    assert!(statements[0].sql.contains("CAST(? AS DECIMAL(32,8))"));
    assert_eq!(
        statements[0].parameters[0].value.as_deref(),
        Some("123456789012345.12345679")
    );
    drop(tab);
    drop(reader);
    let writer = selection.open_writer().unwrap();
    writer
        .engine
        .execute("UPDATE review SET status='concurrent' WHERE i=2")
        .unwrap();
    let conflict = writer.apply_grid(&plan).unwrap();
    assert!(matches!(
        conflict,
        Applied::Conflict {
            index: 1,
            current: Some(_)
        }
    ));
    let observed = writer.verify_grid(&plan).unwrap();
    assert_eq!(observed[0], plan.changes[0].original);
    assert_eq!(observed[2], None);
    writer
        .engine
        .execute("UPDATE review SET status='' WHERE i=2")
        .unwrap();
    assert!(matches!(
        writer.apply_grid(&plan).unwrap(),
        Applied::Committed
    ));
    drop(writer);
    let fresh = selection.open().unwrap();
    let observed = fresh.verify_grid(&plan).unwrap();
    assert_eq!(
        observed[0].as_ref().unwrap()[2],
        Value::Decimal("123456789012345.12345679".into())
    );
    assert_eq!(observed[1], None);
    assert_eq!(observed[2].as_ref().unwrap()[1], Value::Text(String::new()));
}

#[cfg(target_os = "linux")]
#[test]
fn duckdb_isolated_lock_child() {
    use std::io::Read;
    let Some(root) = std::env::var_os("DS_DUCK_TEST_LOCK_FIXTURE").map(PathBuf::from) else {
        return;
    };
    let selected = Selection::capture(
        &root.join("review.duckdb"),
        &root.join("state"),
        SourceKind::Database,
    )
    .unwrap();
    let writer = selected.open_writer().unwrap();
    writer
        .engine
        .execute("UPDATE review SET status='committed inside helper' WHERE i=1")
        .unwrap();
    fs::write(root.join("ready"), b"ready").unwrap();
    let _ = std::io::stdin().read(&mut [0u8; 1]);
    drop(writer);
}

#[cfg(target_os = "linux")]
#[test]
fn isolated_duckdb_write_survives_parent_file_handles_and_recovers_adjacent_wal_after_crash() {
    use std::{
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    let (root, path) = writable_fixture();
    let selection =
        Selection::capture(&path, &root.path().join("state"), SourceKind::Database).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::duckdb_isolated_lock_child"])
        .env("DS_DUCK_TEST_LOCK_FIXTURE", root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let ready = root.path().join("ready");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready.exists() && Instant::now() < deadline && child.try_wait().unwrap().is_none() {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        ready.exists(),
        "the helper did not open the selected fixture"
    );
    drop(std::fs::File::open(&path).unwrap());
    let reader = Engine::open(Some(path.to_str().unwrap())).err().unwrap();
    assert_eq!(reader.kind, Kind::Locked);
    let second_writer = Engine::open_mode(Some(path.to_str().unwrap()), true)
        .err()
        .unwrap();
    assert_eq!(second_writer.kind, Kind::Locked);
    let wal = root.path().join("review.duckdb.wal");
    assert!(
        wal.is_file(),
        "the active WAL must live beside the selected file"
    );
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(
        wal.is_file(),
        "a killed writer must leave its recoverable WAL beside the file"
    );
    let wal_before = fs::read(&wal).unwrap();
    let verifier = selection.open_verifier().unwrap();
    let observed = verifier
        .engine
        .strings("SELECT status::VARCHAR FROM review WHERE i=1", 1, 1, 128)
        .unwrap()
        .0;
    assert_eq!(observed, vec![vec![Some("committed inside helper".into())]]);
    assert!(
        verifier
            .engine
            .execute("UPDATE review SET status='invalid verification' WHERE i=1")
            .is_err()
    );
    drop(verifier);
    assert_eq!(fs::read(&wal).unwrap(), wal_before);
    let recovered = selection.open_writer().unwrap();
    let observed = recovered
        .engine
        .strings("SELECT status::VARCHAR FROM review WHERE i=1", 1, 1, 128)
        .unwrap()
        .0;
    assert_eq!(observed, vec![vec![Some("committed inside helper".into())]]);
    drop(recovered);
    let held = root.path().join("original.duckdb");
    fs::rename(&path, &held).unwrap();
    fs::copy(&held, &path).unwrap();
    let moved = selection.open_writer().err().unwrap();
    assert_eq!(moved.kind, Kind::Changed);
}

#[cfg(target_os = "linux")]
#[test]
fn duckdb_table_data_keeps_duplicate_user_schema_tables_separate() {
    use data::write::{Applied, Change};
    use datastratum_core::{TableEditAction, TableFieldEdit, TableQuery};
    let (root, path) = writable_fixture();
    let selected =
        Selection::capture(&path, &root.path().join("state"), SourceKind::Database).unwrap();
    let seed = selected.open_writer().unwrap();
    seed.engine.execute("CREATE SCHEMA other; CREATE TABLE other.review(i BIGINT PRIMARY KEY,status VARCHAR,amount DECIMAL(32,8));
        INSERT INTO other.review SELECT * FROM main.review;").unwrap();
    drop(seed);
    let source = selected.open().unwrap();
    assert_eq!(source.tables().len(), 1);
    let main = source
        .data_tables()
        .iter()
        .find(|table| table.schema == "main" && table.name == "review")
        .unwrap();
    let other = source
        .data_tables()
        .iter()
        .find(|table| table.schema == "other" && table.name == "review")
        .unwrap();
    let read = |table: &Table| {
        source
            .open_data_for(Some(table), true)
            .unwrap()
            .read(&TableQuery::default(), 0)
            .unwrap()
            .rows
    };
    let captured = read(other);
    assert_eq!(captured, read(main));
    let changes = vec![Change {
        id: "qualified".into(),
        action: TableEditAction::Update,
        original: Some(captured[0].clone()),
        fields: vec![TableFieldEdit {
            column: 1,
            value: Some("only the selected schema".into()),
        }],
    }];
    let (plan, review) = source
        .review_grid_relation("other", "review", &changes)
        .unwrap();
    assert!(review[0].sql.contains("\"other\".\"review\""));
    drop(source);
    let writer = selected.open_writer().unwrap();
    assert!(matches!(
        writer.apply_grid(&plan).unwrap(),
        Applied::Committed
    ));
    drop(writer);
    let source = selected.open().unwrap();
    let observed = |schema: &str| {
        let table = source
            .data_tables()
            .iter()
            .find(|table| table.schema == schema && table.name == "review")
            .unwrap();
        source
            .open_data(Some(table))
            .unwrap()
            .read(&TableQuery::default(), 0)
            .unwrap()
            .rows
    };
    assert_eq!(observed("main"), captured);
    assert_eq!(
        observed("other")[0][1],
        Value::Text("only the selected schema".into())
    );
}

#[cfg(target_os = "linux")]
#[test]
fn worker_admission_retains_the_file_lease_through_a_sibling_data_tab() {
    let (root, path) = writable_fixture();
    let selected =
        Selection::capture(&path, &root.path().join("state"), SourceKind::Database).unwrap();
    let reader = selected.open().unwrap();
    let data = reader.open_data(reader.tables().first()).unwrap();
    drop(reader);
    drop(std::fs::File::open(&path).unwrap());
    assert!(matches!(selected.reserve_worker_write(),Err(error) if error.kind==Kind::Locked));
    drop(data);
    let reserved = selected.reserve_worker_write().unwrap();
    assert!(matches!(selected.open(),Err(error) if error.kind==Kind::Locked));
    drop(reserved);
    assert!(selected.open().is_ok());
}
