use super::*;
use crate::editor::{Cancel, Editor, Failure, QueryError, StreamEvent};
use datastratum_core::EditorScope;

fn run(e: &mut Editor, sql: &str) -> std::result::Result<Preview, QueryError> {
    let units = e.plan(sql, EditorScope::All, 0, 0)?;
    assert_eq!(units.len(), 1);
    e.run(&units[0], &Cancel::default(), || {})
}

#[test]
fn streaming_reads_typed_projection_once_beyond_preview_retention() {
    let fixture = Fixture::new();
    let writer = Engine::open(None).unwrap();
    writer
        .execute(&format!(
            "ATTACH {} AS sample",
            literal(fixture.db.to_str().unwrap())
        ))
        .unwrap();
    writer.execute("CREATE TABLE sample.main.stream_rows AS SELECT i, 1.2300 AS d, 'abc'::BLOB AS b FROM range(12000) r(i)").unwrap();
    drop(writer);
    let db = fixture.select(SourceKind::Database).open().unwrap();
    let mut editor = db
        .open_editor(db.tables().iter().find(|t| t.name == "stream_rows"))
        .unwrap();
    let units = editor
        .plan(
            "SELECT i, d, b FROM main.stream_rows ORDER BY i DESC",
            EditorScope::All,
            0,
            0,
        )
        .unwrap();
    let mut rows = 0;
    let mut dispatches = 0;
    let outcome = editor
        .run_streaming(
            &units[0],
            &Cancel::default(),
            || dispatches += 1,
            |event| {
                match event {
                    StreamEvent::Columns(columns) => {
                        assert_eq!(columns[1].native_type, "DECIMAL(5,4)")
                    }
                    StreamEvent::Row(row) => {
                        assert_eq!(
                            row,
                            vec![
                                Value::Int64((11999 - rows).to_string()),
                                Value::Decimal("1.2300".into()),
                                Value::Bytes(b"abc".to_vec())
                            ]
                        );
                        rows += 1;
                    }
                }
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(outcome.export_error, None);
    let preview = outcome.preview.unwrap();
    assert!(preview.limited && preview.rows.len() < rows);
    assert_eq!(rows, 12000);
    assert_eq!(dispatches, 1);

    let cancel = Cancel::default();
    let interrupted = editor.run_streaming(
        &units[0],
        &cancel,
        || panic!("the query was dispatched"),
        |event| {
            assert!(matches!(event, StreamEvent::Columns(_)));
            cancel.request();
            Ok(())
        },
    );
    assert!(matches!(interrupted, Err(error) if error.kind == Failure::Interrupted));
}

#[test]
fn analytics_preserve_values_types_and_relations_in_both_modes() {
    let fixture = Fixture::new();
    for source in [SourceKind::Database, SourceKind::Parquet] {
        let db = fixture.select(source).open().unwrap();
        let mut tab = db.open_editor(db.tables().first()).unwrap();
        let from = tab.relation().to_owned();
        let starter = tab.starter();
        let sample = run(&mut tab, &starter).unwrap();
        assert_eq!(sample.rows[0][1], Value::Int64("9007199254740993".into()));
        assert_eq!(sample.rows[1][3], Value::Text(String::new()));
        assert_eq!(sample.rows[0][3], Value::Null);
        let result = run(
            &mut tab,
            &format!(
                "SELECT COUNT(*) AS records, SUM(d) AS total_amount FROM {from} WHERE id >= 1"
            ),
        )
        .unwrap();
        assert_eq!(result.columns[1].native_type, "DECIMAL(38,8)");
        assert_eq!(
            result.rows[0],
            vec![
                Value::Int64("2".into()),
                Value::Decimal("123456789012345.12345677".into())
            ]
        );
        let duplicate = run(
            &mut tab,
            &format!("SELECT n AS repeated, id AS repeated FROM {from} ORDER BY id"),
        )
        .unwrap();
        assert_eq!(duplicate.columns[0].name, duplicate.columns[1].name);
        assert_eq!(
            duplicate.rows[1],
            vec![
                Value::Int64("-9007199254740993".into()),
                Value::Int64("2".into())
            ]
        );
        let constants = run(
            &mut tab,
            "SELECT 1e0 AS one, -0.0e0 AS zero, 1.2300 AS exact",
        )
        .unwrap();
        assert_eq!(constants.columns[0].native_type, "DOUBLE");
        assert_eq!(constants.columns[1].native_type, "DOUBLE");
        assert_eq!(constants.columns[2].native_type, "DECIMAL(5,4)");
        assert_eq!(
            constants.rows[0],
            vec![
                Value::Float("1.0".into()),
                Value::Float("-0.0".into()),
                Value::Decimal("1.2300".into())
            ]
        );
        let missing = run(&mut tab, &format!("SELECT absent_metric FROM {from}")).unwrap_err();
        assert_eq!(missing.kind, Failure::Native);
        assert_eq!(missing.native_type.as_deref(), Some("DUCKDB_ERROR_BINDER"));
        assert!(missing.message.contains("absent_metric"));
    }
}

#[test]
fn statements_format_and_selection_preserve_literals_comments_and_unicode() {
    let f = Fixture::new();
    let db = f.select(SourceKind::Database).open().unwrap();
    let mut e = db.open_editor(db.tables().first()).unwrap();
    let sql =
        "-- 🌿\nselect '🌿; value' as label;\nselect n, d from main.samples order by id limit 2;";
    let all = e.plan(sql, EditorScope::All, 0, 0).unwrap();
    assert_eq!(all.len(), 2);
    let caret = e
        .plan(
            sql,
            EditorScope::Statement,
            all[1].range.from + 2,
            all[1].range.from + 2,
        )
        .unwrap();
    assert_eq!(caret[0].range, all[1].range);
    let select = e
        .plan(
            sql,
            EditorScope::Selection,
            all[1].range.from,
            all[1].range.to,
        )
        .unwrap();
    assert_eq!(select[0].range, all[1].range);
    assert_eq!(
        e.plan(
            sql,
            EditorScope::Selection,
            all[1].range.from + 1,
            all[1].range.to
        )
        .unwrap_err()
        .kind,
        Failure::Invalid
    );
    assert_eq!(
        e.plan(sql, EditorScope::Statement, 4, 4).unwrap_err().kind,
        Failure::Invalid
    );
    assert_eq!(
        e.run(&all[0], &Cancel::default(), || {}).unwrap().rows[0][0],
        Value::Text("🌿; value".into())
    );
    let formatted = e.format(sql).unwrap();
    assert!(formatted.contains("-- 🌿\nSELECT '🌿; value' AS label;"));
    assert!(formatted.contains("\nFROM main.samples\nORDER BY id\nLIMIT 2;"));
    let select = e
        .plan("select $tag$a;b$tag$, 2; select 1;", EditorScope::All, 0, 0)
        .unwrap();
    assert_eq!(select.len(), 2);
}

#[test]
fn unrelated_operators_sources_functions_and_editor_handoffs_do_not_dispatch() {
    let f = Fixture::new();
    let db = f.select(SourceKind::Database).open().unwrap();
    let mut e = db.open_editor(db.tables().first()).unwrap();
    let mut other = db.open_editor(db.tables().first()).unwrap();
    for sql in [
        "CREATE TABLE x(i INT)",
        "SELECT * FROM extra.other",
        "SELECT * FROM main.sample_view",
        "SELECT * FROM read_parquet('unused.parquet')",
        "SELECT * FROM main.samples JOIN extra.other ON true",
        "SELECT current_setting('memory_limit') FROM main.samples",
        "WITH t AS (SELECT * FROM main.samples) SELECT * FROM t",
        "SELECT SUM((SELECT 1)) FROM main.samples",
        "SELECT * REPLACE (1 AS id) FROM main.samples",
        "SELECT n FROM main.samples ORDER BY (SELECT count(*) FROM extra.other)",
        "SELECT * FROM main.samples WHERE id IN (SELECT 1)",
    ] {
        let units = e.plan(sql, EditorScope::All, 0, 0).unwrap();
        let err = e
            .run(&units[0], &Cancel::default(), || panic!("dispatched {sql}"))
            .unwrap_err();
        assert_eq!(err.kind, Failure::Scope, "{sql}");
    }
    let first = e.plan("SELECT 1", EditorScope::All, 0, 0).unwrap();
    assert_eq!(
        other
            .run(&first[0], &Cancel::default(), || panic!("foreign unit"))
            .unwrap_err()
            .kind,
        Failure::Scope
    );
    let cancel = Cancel::default();
    cancel.request();
    assert_eq!(
        e.run(&first[0], &cancel, || panic!("cancelled unit"))
            .unwrap_err()
            .kind,
        Failure::Interrupted
    );
    assert_eq!(
        run(&mut e, "SELECT 2").unwrap().rows[0][0],
        Value::Int64("2".into())
    );
}

#[test]
fn bounded_output_excludes_generated_columns_and_detects_changed_sources() {
    let f = Fixture::new();
    let writer = Engine::open(None).unwrap();
    writer
        .execute(&format!(
            "ATTACH {} AS sample",
            literal(f.db.to_str().unwrap())
        ))
        .unwrap();
    writer.execute("CREATE TABLE sample.main.projected(i BIGINT, x VARCHAR, n AS (42), d INTEGER DEFAULT 12); INSERT INTO sample.main.projected(i,x) SELECT i, CASE WHEN i=259 THEN repeat('x',70000) ELSE 'a' END FROM range(10050) r(i)").unwrap();
    drop(writer);
    let db = f.select(SourceKind::Database).open().unwrap();
    let mut e = db
        .open_editor(db.tables().iter().find(|t| t.name == "projected"))
        .unwrap();
    let data = run(&mut e, "SELECT i FROM main.projected ORDER BY i").unwrap();
    assert_eq!(data.rows.len(), 10_000);
    assert!(data.limited);
    let data = run(&mut e, "SELECT x FROM main.projected WHERE i=259").unwrap();
    assert!(data.rows.is_empty() && data.limited);
    assert_eq!(
        run(&mut e, "SELECT n FROM main.projected")
            .unwrap_err()
            .native_type
            .as_deref(),
        Some("DUCKDB_ERROR_BINDER")
    );
    #[cfg(unix)]
    {
        let renamed = f.root.path().join("old.duckdb");
        fs::rename(&f.db, &renamed).unwrap();
        fs::write(&f.db, b"replacement").unwrap();
        assert_eq!(run(&mut e, "SELECT 1").unwrap_err().kind, Failure::Source);
    }
}

#[test]
fn real_native_interruption_is_confined_to_the_running_tab() {
    use std::{sync::mpsc, time::Duration};
    let f = Fixture::new();
    let writer = Engine::open(None).unwrap();
    writer
        .execute(&format!(
            "ATTACH {} AS sample",
            literal(f.db.to_str().unwrap())
        ))
        .unwrap();
    writer.execute("CREATE TABLE sample.main.long_read AS SELECT i, hash(i) AS metric FROM range(4000000) r(i)").unwrap();
    drop(writer);
    let session = f.select(SourceKind::Database).open().unwrap();
    let grant = session.tables().iter().find(|t| t.name == "long_read");
    let mut busy = session.open_editor(grant).unwrap();
    let mut independent = session.open_editor(grant).unwrap();
    let unit = busy
        .plan(
            "SELECT metric, COUNT(*) AS n FROM main.long_read GROUP BY metric ORDER BY n DESC",
            EditorScope::All,
            0,
            0,
        )
        .unwrap();
    let token = Cancel::default();
    let signal = token.clone();
    let (started, dispatch) = mpsc::channel();
    let (resume, ready) = mpsc::sync_channel(0);
    std::thread::scope(|scope| {
        let editor = &mut busy;
        let actual = scope.spawn(move || {
            editor.run(&unit[0], &token, || {
                started.send(()).unwrap();
                ready.recv_timeout(Duration::from_secs(5)).unwrap();
            })
        });
        dispatch.recv_timeout(Duration::from_secs(5)).unwrap();
        signal.request();
        resume.send(()).unwrap();
        assert_eq!(run(&mut independent, "SELECT 1").unwrap().rows.len(), 1);
        let err = actual.join().unwrap().unwrap_err();
        assert_eq!(err.kind, Failure::Interrupted);
        assert_eq!(err.native_type.as_deref(), Some("DUCKDB_ERROR_INTERRUPT"));
    });
    assert_eq!(run(&mut busy, "SELECT 2").unwrap().rows.len(), 1);
}
