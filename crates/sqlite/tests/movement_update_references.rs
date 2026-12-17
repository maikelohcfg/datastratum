//! Keyed transfer writes must not rewrite other tables through foreign-key update actions.
use datastratum_core::{DiagramObjectRef, MovementRowDisposition, MovementWriteMode, Value};
use datastratum_sqlite::{Access, Intent, Selection, movement::Outcome};
use rusqlite::Connection;

#[test]
fn keyed_writes_refuse_columns_that_cascade_into_other_tables() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("dest.db");
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
         CREATE TABLE parent(id INTEGER PRIMARY KEY, code TEXT NOT NULL UNIQUE, note TEXT);
         CREATE TABLE child(id INTEGER PRIMARY KEY, parent_code TEXT REFERENCES Parent(CODE) ON UPDATE CASCADE);
         CREATE TABLE child2(id INTEGER PRIMARY KEY, parent_id INTEGER REFERENCES parent ON UPDATE SET NULL);
         CREATE TABLE audit(id INTEGER PRIMARY KEY, parent_code TEXT REFERENCES parent(code) ON UPDATE RESTRICT);
         INSERT INTO parent VALUES (1,'A','old');
         INSERT INTO child VALUES (10,'A');
         INSERT INTO child2 VALUES (20,1);",
    )
    .unwrap();
    let writer = Selection::capture(&file, &root.path().join("private"), Intent::Open)
        .unwrap()
        .open(Access::ReadWrite)
        .unwrap()
        .movement()
        .unwrap();
    let parent = writer
        .inspect(&DiagramObjectRef::new("main", "parent"))
        .unwrap()
        .unwrap();
    let references = parent
        .update_references
        .iter()
        .map(|reference| {
            (
                reference.table.as_str(),
                reference.action.as_str(),
                reference.columns.clone(),
            )
        })
        .collect::<Vec<_>>();
    // A missing parent column names the primary key. RESTRICT is not reported.
    assert_eq!(
        references,
        [
            ("child", "CASCADE", vec!["code".to_owned()]),
            ("child2", "SET NULL", vec!["id".to_owned()]),
        ]
    );
    let all = ["id".to_owned(), "code".into(), "note".into()];
    let row = vec![
        Value::Int64("1".into()),
        Value::Text("B".into()),
        Value::Text("new".into()),
    ];
    let id = ["id".to_owned()];
    for mode in [MovementWriteMode::Upsert, MovementWriteMode::UpdateOnly] {
        let error = writer
            .write_keyed(&parent, &id, &all, std::slice::from_ref(&row), mode)
            .err()
            .unwrap();
        assert!(
            error.contains("\"code\"") && error.contains("\"child\""),
            "{error}"
        );
    }
    let note = ["id".to_owned(), "note".into()];
    let (outcome, dispositions) = writer
        .write_keyed(
            &parent,
            &id,
            &note,
            &[vec![row[0].clone(), row[2].clone()]],
            MovementWriteMode::Upsert,
        )
        .unwrap();
    assert!(matches!(outcome, Outcome::Committed));
    assert_eq!(dispositions, [MovementRowDisposition::Updated]);
    let (_, dispositions) = writer
        .write_keyed(
            &parent,
            &id,
            &all,
            std::slice::from_ref(&row),
            MovementWriteMode::InsertMissing,
        )
        .unwrap();
    assert_eq!(dispositions, [MovementRowDisposition::Skipped]);
    let state: (String, String, String, Option<i64>) = db
        .query_row(
            "SELECT p.code, p.note, c.parent_code, d.parent_id FROM parent p, child c, child2 d",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(state, ("A".into(), "new".into(), "A".into(), Some(1)));

    // A foreign key added after review changes the reviewed revision.
    db.execute_batch(
        "CREATE TABLE late(id INTEGER PRIMARY KEY, code TEXT REFERENCES parent(code) ON UPDATE CASCADE)",
    )
    .unwrap();
    assert!(
        writer
            .write_keyed(
                &parent,
                &id,
                &note,
                &[vec![row[0].clone(), row[2].clone()]],
                MovementWriteMode::Upsert,
            )
            .is_err()
    );
}

#[test]
fn keyed_writes_refuse_base_columns_of_a_referenced_generated_column() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("generated.db");
    let db = Connection::open(&file).unwrap();
    // SQLite accepts a stored generated column with a unique index as a
    // parent key, and an update of `a` cascades through `b`.
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
         CREATE TABLE gp(id INTEGER PRIMARY KEY, a INTEGER, b INTEGER GENERATED ALWAYS AS (a*2) STORED UNIQUE, note TEXT);
         CREATE TABLE gc(id INTEGER PRIMARY KEY, b2 INTEGER REFERENCES gp(b) ON UPDATE CASCADE);
         INSERT INTO gp(id,a,note) VALUES (1,1,'old');
         INSERT INTO gc VALUES (10,2);
         UPDATE gp SET a=5 WHERE id=1;",
    )
    .unwrap();
    let cascaded: i64 = db
        .query_row("SELECT b2 FROM gc WHERE id=10", [], |row| row.get(0))
        .unwrap();
    assert_eq!(cascaded, 10);
    let writer = Selection::capture(&file, &root.path().join("private"), Intent::Open)
        .unwrap()
        .open(Access::ReadWrite)
        .unwrap()
        .movement()
        .unwrap();
    let parent = writer
        .inspect(&DiagramObjectRef::new("main", "gp"))
        .unwrap()
        .unwrap();
    assert_eq!(parent.update_references.len(), 1);
    assert_eq!(parent.update_references[0].columns, ["b"]);
    let id = ["id".to_owned()];
    let row = vec![Value::Int64("1".into()), Value::Text("new".into())];
    // Even a column that `b` does not use is refused: the rule cannot know
    // which columns feed the expression.
    for (mapped, mode) in [
        (["id".to_owned(), "a".into()], MovementWriteMode::Upsert),
        (
            ["id".to_owned(), "note".into()],
            MovementWriteMode::UpdateOnly,
        ),
    ] {
        let error = writer
            .write_keyed(&parent, &id, &mapped, std::slice::from_ref(&row), mode)
            .err()
            .unwrap();
        assert!(error.contains("generated column \"b\""), "{error}");
    }
    let (outcome, _) = writer
        .write_keyed(
            &parent,
            &id,
            &["id".to_owned(), "note".into()],
            &[vec![Value::Int64("2".into()), Value::Text("added".into())]],
            MovementWriteMode::InsertMissing,
        )
        .unwrap();
    assert!(matches!(outcome, Outcome::Committed));
}
