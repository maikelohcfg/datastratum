use super::*;
use crate::{Intent, Selection};
use rusqlite::{Connection, params};
use std::path::PathBuf;
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    path: PathBuf,
}
impl Fixture {
    fn new(sql: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("table-fixture.sqlite");
        Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        Self { dir, path }
    }
    fn session(&self, access: Access) -> Session {
        Selection::capture(&self.path, &self.dir.path().join("private"), Intent::Open)
            .unwrap()
            .open(access)
            .unwrap()
    }
    fn db(&self) -> Connection {
        Connection::open(&self.path).unwrap()
    }
}
fn listed(s: &mut Session, name: &str) -> (i32, catalog::Object) {
    let page = s.catalog_objects(None, 0).unwrap();
    (
        page.version,
        page.items.into_iter().find(|o| o.name == name).unwrap(),
    )
}
fn table(s: &mut Session, name: &str) -> Table {
    let (v, obj) = listed(s, name);
    s.open_table(v, &obj).unwrap()
}
fn initial() -> Fixture {
    Fixture::new(
        "CREATE TABLE events(id INTEGER PRIMARY KEY, v, note TEXT, data BLOB); INSERT INTO events VALUES(42,9007199254740993,NULL,X''),(43,'00013','',X'00FF'),(44,1.25,CAST(X'FF00' AS TEXT),X'FF00');",
    )
}
#[test]
fn wide_table_projects_later_columns_and_keeps_the_native_key() {
    let columns = (1..=512)
        .map(|i| format!("c{i} INTEGER"))
        .collect::<Vec<_>>()
        .join(", ");
    let fixture = Fixture::new(&format!(
        "CREATE TABLE wide({columns}, note TEXT, id INTEGER PRIMARY KEY);
         INSERT INTO wide(c512,note,id) VALUES (7,'λ',9007199254740993),(8,'',9007199254740994);
         CREATE TABLE keyless({columns}, note TEXT);
         INSERT INTO keyless(note) VALUES ('a'),('b'),('b'),('excluded');"
    ));
    let mut session = fixture.session(Access::ReadWrite);
    let mut wide = table(&mut session, "wide");
    let page = wide.page(None).unwrap();
    assert_eq!(page.columns.len(), TABLE_GRID_COLUMN_LIMIT);
    assert_eq!(page.column_options.len(), 514);
    assert_eq!(page.key, [511]);
    assert_eq!(page.columns[511].name, "id");
    assert!(page.read_only.is_some() && !page.can_delete());
    assert!(page.review(0, 0, "9").is_err());

    let query = datastratum_core::TableQuery {
        limit: 1,
        ..Default::default()
    };
    let first = wide
        .page_with_columns(&query, &["c512".into(), "note".into()])
        .unwrap();
    assert_eq!(first.key, [2]);
    assert_eq!(
        first.rows[0],
        [
            Some(Value::Int64("7".into())),
            Some(Value::Text("λ".into())),
            Some(Value::Int64("9007199254740993".into()))
        ]
    );
    wide.validate().unwrap();
    let second = wide.page_with(&query, first.next.as_ref()).unwrap();
    assert_eq!(second.rows[0][0], Some(Value::Int64("8".into())));
    assert!(second.next.is_none());
    assert!(wide.page_with_columns(&query, &["unknown".into()]).is_err());
    assert_eq!(wide.page_with(&query, None).unwrap().columns, first.columns);

    let mut keyless = table(&mut session, "keyless");
    let query = datastratum_core::TableQuery {
        filters: vec![datastratum_core::TableFilter {
            column: 0,
            operator: datastratum_core::FilterOperator::Lt,
            value: Some(Value::Text("excluded".into())),
        }],
        order: vec![datastratum_core::TableSort {
            column: 0,
            descending: true,
            nulls_first: false,
        }],
        ..query
    };
    let first = keyless.page_with_columns(&query, &["note".into()]).unwrap();
    assert_eq!(first.rows, [vec![Some(Value::Text("b".into()))]]);
    assert!(
        first
            .read_only
            .as_deref()
            .unwrap()
            .contains("no declared primary key")
    );
    assert!(first.key.is_empty() && !first.can_delete() && !first.columns[0].insertable);
    assert!(first.review(0, 0, "9").is_err());
    let second = keyless.page_with(&query, first.next.as_ref()).unwrap();
    assert_eq!(second.rows, first.rows);
    let last = keyless.page_with(&query, second.next.as_ref()).unwrap();
    assert_eq!(last.rows, [vec![Some(Value::Text("a".into()))]]);
    assert!(last.next.is_none());
}

#[test]
fn wide_full_rows_are_editable_and_byte_limited_pages_keep_the_late_key() {
    use datastratum_core::TableQuery;
    let mut sql = "CREATE TABLE ordinary(id INTEGER PRIMARY KEY, value INTEGER);\n         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1105)\n         INSERT INTO ordinary SELECT i,i FROM n;".to_owned();
    for width in [69, 150, 300] {
        let fields = (1..width)
            .map(|i| format!("c{i} INTEGER"))
            .collect::<Vec<_>>()
            .join(", ");
        sql.push_str(&format!("CREATE TABLE wide_{width}({fields}, id INTEGER PRIMARY KEY);\n             WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<150)\n             INSERT INTO wide_{width}(c{},id) SELECT i,i FROM n;", width - 1));
    }
    let blobs = (1..=8)
        .map(|i| format!("blob{i} BLOB"))
        .collect::<Vec<_>>()
        .join(", ");
    let values = ["zeroblob(65000)"; 8].join(", ");
    sql.push_str(&format!("CREATE TABLE large_row({blobs}, id INTEGER PRIMARY KEY);\n                           INSERT INTO large_row VALUES({values},1),({values},2);"));
    let fixture = Fixture::new(&sql);
    let mut session = fixture.session(Access::ReadWrite);
    let mut ordinary = table(&mut session, "ordinary");
    let id = |number: usize| Some(Value::Int64(number.to_string()));
    for limit in [25, 50, 100, 250, 500, 1000] {
        let query = TableQuery {
            limit,
            ..Default::default()
        };
        let first = ordinary.page_with(&query, None).unwrap();
        assert_eq!(first.rows.len(), usize::from(limit));
        let next = ordinary.page_with(&query, first.next.as_ref()).unwrap();
        assert_eq!(next.rows[0][0], id(usize::from(limit) + 1));
    }
    let query = TableQuery {
        limit: 1000,
        ..Default::default()
    };
    for width in [69, 150, 300] {
        let mut wide = table(&mut session, &format!("wide_{width}"));
        let first = wide.page_with(&query, None).unwrap();
        assert_eq!(first.columns.len(), width);
        assert_eq!(first.key, [width - 1]);
        assert!(first.read_only.is_none());
        let late = width - 2;
        assert!(first.columns[late].editable);
        let review = first.review(0, late, "999").unwrap();
        assert!(matches!(wide.apply(&review).unwrap(), Apply::Committed));
        assert_eq!(
            session.verify_table(&review).unwrap().unwrap()[late],
            Value::Int64("999".into())
        );
        if let Some(cursor) = &first.next {
            let next = wide.page_with(&query, Some(cursor)).unwrap();
            assert_eq!(next.rows[0][width - 1], id(first.rows.len() + 1));
        }
    }
    let mut large = table(&mut session, "large_row");
    let first = large.page_with(&query, None).unwrap();
    assert!(first.limited);
    assert!(first.rows[0][..8].iter().any(Option::is_none));
    assert_eq!(first.rows[0][8], id(1));
    let next = large.page_with(&query, first.next.as_ref()).unwrap();
    assert_eq!(next.rows[0][8], id(2));
}

#[test]
fn keyless_initial_page_has_a_read_only_continuation() {
    let fixture = Fixture::new(
        "CREATE TABLE events(value INTEGER);
         WITH RECURSIVE events(n) AS (VALUES (1) UNION ALL SELECT n+1 FROM events WHERE n<26)
         INSERT INTO events SELECT n FROM events;",
    );
    let mut session = fixture.session(Access::ReadWrite);
    let mut table = table(&mut session, "events");
    let first = table.page(None).unwrap();
    assert_eq!(first.rows.len(), 25);
    assert!(first.key.is_empty() && first.read_only.is_some() && !first.can_delete());
    let last = table.page(first.next.as_ref()).unwrap();
    assert_eq!(last.rows, [vec![Some(Value::Int64("26".into()))]]);
    assert!(last.next.is_none());
}
#[test]
fn mixed_storage_classes_and_whole_row_verification() {
    let f = initial();
    let mut s = f.session(Access::ReadWrite);
    let mut t = table(&mut s, "events");
    let p = t.page(None).unwrap();
    assert_eq!(p.key, [0]);
    assert!(p.read_only.is_none());
    assert_eq!(
        p.rows[0],
        vec![
            Some(Value::Int64("42".into())),
            Some(Value::Int64("9007199254740993".into())),
            Some(Value::Null),
            Some(Value::Bytes(vec![]))
        ]
    );
    assert_eq!(p.rows[1][1], Some(Value::Text("00013".into())));
    assert_eq!(p.rows[2][1], Some(Value::Float("1.25".into())));
    assert_eq!(p.rows[2][2], Some(Value::NativeBinary(vec![255, 0])));
    assert_eq!(p.rows[2][3], Some(Value::Bytes(vec![255, 0])));
    for bad in [
        "",
        " ",
        "+2",
        " 2",
        "009007199254740994",
        "1.0",
        "9223372036854775808",
        "-9223372036854775809",
        "9007199254740993",
    ] {
        assert!(p.review(0, 1, bad).is_err(), "{bad}");
    }
    for (r, c) in [(0, 0), (1, 1), (2, 1), (0, 2), (0, 3)] {
        assert!(p.review(r, c, "3").is_err());
    }
    let review = p.review(0, 1, "9007199254740994").unwrap();
    assert_eq!(
        review.bindings(),
        [
            Value::Int64("9007199254740994".into()),
            Value::Int64("42".into())
        ]
    );
    assert_eq!(
        review.sql(),
        "UPDATE OR ABORT main.\"events\" SET \"v\" = ? WHERE (\"id\" COLLATE BINARY) = (?)"
    );
    assert!(matches!(t.apply(&review).unwrap(), Apply::Committed));
    assert_eq!(
        s.verify_table(&review).unwrap().as_deref(),
        Some(review.proposed())
    );
    t.close().unwrap();
}
#[test]
fn different_storage_class_competes_on_an_untouched_field_and_requires_new_base() {
    let f = initial();
    let mut s = f.session(Access::ReadWrite);
    let mut t = table(&mut s, "events");
    let r = t
        .page(None)
        .unwrap()
        .review(0, 1, "-9223372036854775808")
        .unwrap();
    f.db()
        .execute_batch("UPDATE events SET note='' WHERE id=42;")
        .unwrap();
    let Apply::Conflict(Some(now)) = t.apply(&r).unwrap() else {
        panic!("whole row comparison expected")
    };
    assert_eq!(now[2], Value::Text("".into()));
    assert_eq!(now[1], r.original()[1]);
    let r = r.rebase(now).unwrap();
    assert!(matches!(t.apply(&r).unwrap(), Apply::Committed));
    f.db()
        .execute_batch("UPDATE events SET note=CAST(X'FF' AS TEXT) WHERE id=42")
        .unwrap();
    let r = t.page(None).unwrap().review(0, 1, "2").unwrap();
    f.db()
        .execute_batch("UPDATE events SET note=X'FF' WHERE id=42")
        .unwrap();
    assert!(matches!(t.apply(&r).unwrap(), Apply::Conflict(Some(_))));
    f.db()
        .execute_batch("DELETE FROM events WHERE id=42")
        .unwrap();
    assert!(matches!(t.apply(&r).unwrap(), Apply::Conflict(None)));
    assert!(s.verify_table(&r).unwrap().is_none());
}
#[test]
fn composite_keyset_uses_ordered_binary_parts_and_the_owning_tab() {
    let f=Fixture::new("CREATE TABLE devices(site TEXT COLLATE NOCASE, device INTEGER, pulses INTEGER, PRIMARY KEY(site COLLATE BINARY,device)) WITHOUT ROWID;
      WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<27) INSERT INTO devices SELECT 'a',x,7 FROM n;
      INSERT INTO devices VALUES('A',1,10);");
    let mut s = f.session(Access::ReadWrite);
    let mut t = table(&mut s, "devices");
    let p = t.page(None).unwrap();
    assert_eq!(p.key, [0, 1]);
    assert_eq!(p.rows.len(), 25);
    assert_eq!(p.rows[0][0], Some(Value::Text("A".into())));
    let cursor = p.next.as_ref().unwrap();
    assert!(cursor.byte_len() > 0);
    let next = t.page(Some(cursor)).unwrap();
    assert_eq!(next.rows.len(), 3);
    assert_eq!(next.rows[0][1], Some(Value::Int64("25".into())));
    let mut other = table(&mut s, "devices");
    assert!(matches!(other.page(Some(cursor)),Err(e) if e.kind==Failure::Invalid));
    let r = p.review(0, 2, "11").unwrap();
    assert!(matches!(other.apply(&r),Err(e) if e.kind==Failure::Invalid));
    assert!(
        matches!(f.session(Access::ReadOnly).verify_table(&r),Err(e) if e.kind==Failure::Invalid)
    );
    assert!(matches!(t.apply(&r).unwrap(), Apply::Committed));
    let now: i64 = f
        .db()
        .query_row(
            "SELECT pulses FROM devices WHERE site COLLATE BINARY='a' AND device=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(now, 7);
}

#[test]
fn unsupported_shapes_offer_reads_and_primary_key_alias_is_metadata_verified() {
    let f=Fixture::new("CREATE TABLE shadowed(rowid TEXT,_rowid_ TEXT,oid TEXT,v INTEGER);
      CREATE TABLE nullable(id TEXT PRIMARY KEY,v INTEGER); CREATE TABLE descending(id INTEGER PRIMARY KEY DESC,v INTEGER);
      CREATE TABLE nocase(id TEXT COLLATE NOCASE NOT NULL PRIMARY KEY,v INTEGER);
      CREATE TABLE generated(id INTEGER PRIMARY KEY,v INTEGER, total AS (v+1)); INSERT INTO generated(id,v) VALUES(1,9);
      CREATE TABLE triggered(id INTEGER PRIMARY KEY,v INTEGER); CREATE TRIGGER update_hook AFTER UPDATE ON triggered BEGIN SELECT 1; END;
      CREATE VIEW report AS SELECT * FROM generated; CREATE VIRTUAL TABLE search USING fts5(q);
      CREATE TABLE strict_key(id TEXT PRIMARY KEY,v INTEGER) STRICT; INSERT INTO strict_key VALUES('x',1);
      CREATE TABLE wide(id INTEGER PRIMARY KEY,v INTEGER,b BLOB); INSERT INTO wide VALUES(1,1,zeroblob(65537));");
    let mut s = f.session(Access::ReadWrite);
    for name in [
        "shadowed",
        "nullable",
        "descending",
        "nocase",
        "generated",
        "triggered",
        "report",
    ] {
        let mut t = table(&mut s, name);
        let p = t.page(None).unwrap();
        assert!(p.read_only.is_some(), "{name}");
        assert!(p.next.is_none());
        assert!(p.review(0, 1, "9").is_err());
    }
    let (v, o) = listed(&mut s, "search");
    assert!(matches!(s.open_table(v,&o),Err(e) if e.kind==Failure::Denied));
    let mut t = table(&mut s, "strict_key");
    let p = t.page(None).unwrap();
    assert!(p.review(0, 1, "4").is_ok());
    let mut t = table(&mut s, "wide");
    let p = t.page(None).unwrap();
    assert!(p.limited && p.rows[0][2].is_none());
    assert!(p.row_reason(0).is_some());
    assert!(p.review(0, 1, "2").is_err());
    let mut ro = f.session(Access::ReadOnly);
    let mut t = table(&mut ro, "strict_key");
    let p = t.page(None).unwrap();
    assert!(p.read_only.is_some());
    assert!(p.review(0, 1, "4").is_err());
}

#[test]
fn rejects_expanding_foreign_key_updates_and_replacement_of_another_row() {
    let f=Fixture::new("CREATE TABLE parent(id INTEGER PRIMARY KEY,v INTEGER UNIQUE ON CONFLICT REPLACE,ref INTEGER UNIQUE,q INTEGER);
       CREATE TABLE child(id INTEGER PRIMARY KEY, parent INTEGER REFERENCES parent(ref) ON UPDATE CASCADE);
       INSERT INTO parent VALUES(1,10,100,1),(2,20,200,1); INSERT INTO child VALUES(3,100);");
    let mut s = f.session(Access::ReadWrite);
    let mut t = table(&mut s, "parent");
    let p = t.page(None).unwrap();
    assert!(!p.columns[2].editable);
    assert!(p.review(0, 2, "101").is_err());
    let conflict = p.review(0, 1, "20").unwrap();
    assert!(
        matches!(t.apply(&conflict).unwrap(),Apply::RolledBack(e) if e.code==Some(ffi::SQLITE_CONSTRAINT_UNIQUE))
    );
    assert_eq!(
        s.verify_table(&conflict).unwrap().as_deref(),
        Some(conflict.original())
    );
    assert_eq!(
        f.db()
            .query_row("SELECT count(*) FROM parent", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        2
    );
    let permitted = p.review(0, 3, "2").unwrap();
    assert!(matches!(t.apply(&permitted).unwrap(), Apply::Committed));
}

#[test]
fn busy_commit_rolls_back_and_a_lost_acknowledgement_is_verified_on_a_fresh_handle() {
    let f = initial();
    let mut s = f.session(Access::ReadWrite);
    let mut t = table(&mut s, "events");
    let r = t.page(None).unwrap().review(0, 1, "16").unwrap();
    let reader = f.db();
    reader
        .execute_batch("BEGIN; SELECT * FROM events;")
        .unwrap();
    assert!(
        matches!(t.apply(&r).unwrap(),Apply::RolledBack(e) if e.kind==Failure::Busy && e.code==Some(5))
    );
    assert_eq!(s.verify_table(&r).unwrap().as_deref(), Some(r.original()));
    reader.execute_batch("ROLLBACK").unwrap();
    let result = t
        .apply_with(&r, |db| {
            db.execute_batch("COMMIT")?;
            Err(Failure::Unavailable.into())
        })
        .unwrap();
    assert!(matches!(result, Apply::Unknown(_)));
    assert!(t.apply(&r).is_err());
    assert!(t.page(None).is_err());
    t.close().unwrap();
    assert_eq!(s.verify_table(&r).unwrap().as_deref(), Some(r.proposed()));
    f.db()
        .execute_batch("UPDATE events SET v=18 WHERE id=42;")
        .unwrap();
    assert_ne!(s.verify_table(&r).unwrap().as_deref(), Some(r.proposed()));
}
#[test]
fn schema_file_and_session_are_rechecked_before_commit_and_verification() {
    let f = initial();
    let mut s = f.session(Access::ReadWrite);
    let mut t = table(&mut s, "events");
    let r = t.page(None).unwrap().review(0, 1, "20").unwrap();
    f.db()
        .execute_batch("CREATE INDEX ix ON events(note)")
        .unwrap();
    assert!(matches!(t.page(None),Err(e) if e.kind==Failure::Changed));
    assert!(matches!(t.apply(&r).unwrap(),Apply::RolledBack(e) if e.kind==Failure::Changed));
    assert!(matches!(s.verify_table(&r),Err(e) if e.kind==Failure::Changed));
    #[cfg(unix)]
    {
        std::fs::rename(&f.path, f.path.with_extension("old")).unwrap();
        Connection::open(&f.path)
            .unwrap()
            .execute_batch("CREATE TABLE events(id INTEGER PRIMARY KEY,v)")
            .unwrap();
        assert!(matches!(s.verify_table(&r),Err(e) if e.kind==Failure::File));
        assert!(matches!(t.apply(&r),Err(e) if e.kind==Failure::File));
    }
}
#[test]
fn authorizes_quoted_identifiers_actual_key_types_and_invalid_text_key_bytes() {
    let f = Fixture::new(
        "CREATE TABLE \" table \"(\"Key\"\" \" TEXT NOT NULL PRIMARY KEY,\"count$\" INTEGER); INSERT INTO \" table \" VALUES(CAST(X'FF00' AS TEXT),9), (X'AA',10);",
    );
    let mut s = f.session(Access::ReadWrite);
    let mut t = table(&mut s, " table ");
    let p = t.page(None).unwrap();
    assert!(matches!(&p.rows[0][0],Some(Value::NativeBinary(b)) if b==&vec![255,0]));
    assert!(p.row_reason(1).is_some());
    assert!(p.review(1, 1, "17").is_err());
    let r = p.review(0, 1, "17").unwrap();
    assert!(matches!(t.apply(&r).unwrap(), Apply::Committed));
    assert_eq!(s.verify_table(&r).unwrap().as_deref(), Some(r.proposed()));
}
#[test]
fn utf16_keys_round_trip_and_malformed_native_text_withholds_edits() {
    let f = Fixture::new(
        "PRAGMA encoding='UTF-16be'; CREATE TABLE t(k TEXT PRIMARY KEY NOT NULL,v INTEGER,notes TEXT);",
    );
    f.db()
        .execute("INSERT INTO t VALUES(?,?,?)", params!["猫🌲", 1, "δ"])
        .unwrap();
    let mut s = f.session(Access::ReadWrite);
    let mut t = table(&mut s, "t");
    let p = t.page(None).unwrap();
    let r = p.review(0, 1, "44").unwrap();
    assert!(matches!(t.apply(&r).unwrap(), Apply::Committed));
    f.db()
        .execute_batch("UPDATE t SET notes=CAST(X'D800' AS TEXT)")
        .unwrap();
    let p = t.page(None).unwrap();
    assert!(p.rows[0][2].is_none());
    assert!(p.review(0, 1, "3").is_err());
}

#[test]
#[ignore = "requires the generated project SQLite fixture"]
fn project_fixture_copy_commits_and_verifies_exact_integer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("copy.sqlite");
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/.local/files-sqlite/ecommerce.sqlite3");
    std::fs::copy(&fixture, &path).unwrap();
    let fixture_bytes = std::fs::read(&fixture).unwrap();
    let f = Fixture { dir, path };
    let mut session = f.session(Access::ReadWrite);
    let mut table = table(&mut session, "type_samples");
    let page = table.page(None).unwrap();
    let value = page
        .columns
        .iter()
        .position(|c| c.name == "exact_integer")
        .unwrap();
    assert_eq!(
        page.rows[0][value],
        Some(Value::Int64("9007199254740993".into()))
    );
    let review = page.review(0, value, "9007199254740994").unwrap();
    assert!(matches!(table.apply(&review).unwrap(), Apply::Committed));
    assert_eq!(
        session.verify_table(&review).unwrap().as_deref(),
        Some(review.proposed())
    );
    assert_eq!(std::fs::read(&fixture).unwrap(), fixture_bytes);
}

#[test]
fn native_typed_grid_pager_and_multi_row_transaction_preserve_exact_values() {
    use datastratum_core::{
        FilterOperator, TableEditAction, TableFieldEdit, TableFilter, TableQuery, TableSort,
    };
    let fixture=Fixture::new("CREATE TABLE events(id INTEGER PRIMARY KEY,n INTEGER,note TEXT,payload BLOB);
        INSERT INTO events VALUES (1,9007199254740993,'same',X'00FF'), (2,2,'same',X''), (3,3,NULL,X'FF');");
    let mut session = fixture.session(Access::ReadWrite);
    let mut tab = table(&mut session, "events");
    let mut query = TableQuery {
        limit: 1,
        filters: vec![],
        order: vec![TableSort {
            column: 2,
            descending: true,
            nulls_first: true,
        }],
    };
    let first = tab.page_with(&query, None).unwrap();
    assert_eq!(first.rows[0][0], Some(Value::Int64("3".into())));
    let second = tab.page_with(&query, first.next.as_ref()).unwrap();
    assert_eq!(second.rows[0][0], Some(Value::Int64("1".into())));
    let third = tab.page_with(&query, second.next.as_ref()).unwrap();
    assert_eq!(third.rows[0][0], Some(Value::Int64("2".into())));
    assert_eq!(
        tab.page_window(&query, None, Some(1), 1).unwrap().rows,
        second.rows
    );
    query.limit = 25;
    query.filters.push(TableFilter {
        column: 2,
        operator: FilterOperator::Contains,
        value: Some(Value::Text("am".into())),
    });
    assert!(tab.page_with(&query, second.next.as_ref()).is_err());
    let page = tab.page_with(&query, None).unwrap();
    assert_eq!(page.rows.len(), 2);
    assert_eq!(tab.count(&query, Default::default()).unwrap(), 2);
    let changes = vec![
        page.change(
            Some(0),
            TableEditAction::Update,
            &[
                TableFieldEdit {
                    column: 1,
                    value: Some("9007199254740994".into()),
                },
                TableFieldEdit {
                    column: 3,
                    value: Some("\\xCAFE".into()),
                },
            ],
        )
        .unwrap(),
        page.change(Some(1), TableEditAction::Delete, &[]).unwrap(),
        page.change(
            None,
            TableEditAction::Insert,
            &[
                TableFieldEdit {
                    column: 0,
                    value: Some("4".into()),
                },
                TableFieldEdit {
                    column: 2,
                    value: Some(String::new()),
                },
            ],
        )
        .unwrap(),
    ];
    fixture
        .db()
        .execute("UPDATE events SET note='competing' WHERE id=2", [])
        .unwrap();
    assert!(matches!(
        tab.apply_batch(&changes).unwrap(),
        BatchApply::Conflict(1, Some(_))
    ));
    let f = session.verify_changes(&changes, &[]).unwrap();
    assert_eq!(
        f[0].as_ref().unwrap().as_ref().unwrap()[1],
        Value::Int64("9007199254740993".into())
    );
    assert_eq!(f[2], Some(None));
    fixture
        .db()
        .execute("UPDATE events SET note='same' WHERE id=2", [])
        .unwrap();
    assert!(matches!(
        tab.apply_batch(&changes).unwrap(),
        BatchApply::Committed
    ));
    let f = session.verify_changes(&changes, &[]).unwrap();
    assert_eq!(
        f[0].as_ref().unwrap().as_ref().unwrap()[1],
        Value::Int64("9007199254740994".into())
    );
    assert_eq!(
        f[0].as_ref().unwrap().as_ref().unwrap()[3],
        Value::Bytes(vec![0xca, 0xfe])
    );
    assert_eq!(f[1], Some(None));
    assert_eq!(
        f[2].as_ref().unwrap().as_ref().unwrap()[2],
        Value::Text(String::new())
    );
}
#[test]
fn numeric_affinity_edits_change_storage_class_exactly_and_keep_the_original_check() {
    use datastratum_core::{TableEditAction, TableFieldEdit, TableQuery};
    let fixture = Fixture::new(
        "CREATE TABLE prices(id INTEGER PRIMARY KEY, price DECIMAL(10,2), qty INTEGER);
         INSERT INTO prices VALUES (1, '3.00', 1), (2, 3.5, 2), (3, 7, 3);",
    );
    let mut session = fixture.session(Access::ReadWrite);
    let mut tab = table(&mut session, "prices");
    let query = TableQuery {
        limit: 25,
        ..Default::default()
    };
    let page = tab.page_with(&query, None).unwrap();
    assert_eq!(page.rows[0][1], Some(Value::Int64("3".into())));
    assert_eq!(page.rows[1][1], Some(Value::Float("3.5".into())));
    let edit = |row, column, value: &str| {
        page.change(
            Some(row),
            TableEditAction::Update,
            &[TableFieldEdit {
                column,
                value: Some(value.into()),
            }],
        )
    };
    let message = |row, column, value| edit(row, column, value).err().unwrap().to_string();
    assert_eq!(message(0, 1, "abc"), "Enter a number for this column.");
    assert!(message(0, 1, "3.141592653589793238").contains("cannot store this number exactly"));
    assert!(message(0, 1, "9007199254740993.5").contains("cannot store this number exactly"));
    assert_eq!(
        message(2, 2, "3.5"),
        "Enter a whole number for this INTEGER value."
    );
    // The same number in another spelling is not a change.
    assert!(edit(0, 1, "3.00").is_err());
    let changes = vec![
        edit(0, 1, "3.50").unwrap(),
        edit(1, 1, "4").unwrap(),
        edit(2, 1, "1e2").unwrap(),
    ];
    assert!(matches!(
        tab.apply_batch(&changes).unwrap(),
        BatchApply::Committed
    ));
    let stored: Vec<(String, String)> = fixture
        .db()
        .prepare("SELECT typeof(price), price FROM prices ORDER BY id")
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get::<_, rusqlite::types::Value>(1)
                    .map(|v| format!("{v:?}"))?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        stored,
        [
            ("real".into(), "Real(3.5)".into()),
            ("integer".into(), "Integer(4)".into()),
            ("integer".into(), "Integer(100)".into()),
        ]
    );
    // The optimistic check still compares the value the operator saw.
    let page = tab.page_with(&query, None).unwrap();
    let change = page
        .change(
            Some(0),
            TableEditAction::Update,
            &[TableFieldEdit {
                column: 1,
                value: Some("5".into()),
            }],
        )
        .unwrap();
    fixture
        .db()
        .execute("UPDATE prices SET price = 3.25 WHERE id = 1", [])
        .unwrap();
    assert!(matches!(
        tab.apply_batch(&[change]).unwrap(),
        BatchApply::Conflict(0, Some(_))
    ));
}
#[test]
fn strict_any_column_keeps_a_whole_real_as_real() {
    use datastratum_core::{TableEditAction, TableFieldEdit, TableQuery};
    let fixture = Fixture::new(
        "CREATE TABLE s(id INTEGER PRIMARY KEY, a ANY) STRICT; INSERT INTO s VALUES (1, 3.5);",
    );
    let mut session = fixture.session(Access::ReadWrite);
    let mut tab = table(&mut session, "s");
    let page = tab
        .page_with(
            &TableQuery {
                limit: 25,
                ..Default::default()
            },
            None,
        )
        .unwrap();
    assert_eq!(page.rows[0][1], Some(Value::Float("3.5".into())));
    let change = page
        .change(
            Some(0),
            TableEditAction::Update,
            &[TableFieldEdit {
                column: 1,
                value: Some("3".into()),
            }],
        )
        .unwrap();
    assert!(matches!(
        tab.apply_batch(&[change]).unwrap(),
        BatchApply::Committed
    ));
    let stored: (String, f64) = fixture
        .db()
        .query_row("SELECT typeof(a), a FROM s", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(stored, ("real".into(), 3.0));
}
#[test]
fn tests_get_a_longer_wall_clock_budget_than_the_product() {
    assert_eq!(PRODUCT_MAX_TIME, Duration::from_millis(750));
    assert!(MAX_TIME >= Duration::from_secs(10));
}
