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
mod editor;
