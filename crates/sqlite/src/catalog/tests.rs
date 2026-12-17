use super::*;
use crate::{Access, Intent, Selection};
use std::{fs, path::PathBuf};
use tempfile::{TempDir, tempdir};

struct Files {
    directory: TempDir,
    path: PathBuf,
    writer: Connection,
}
impl Files {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite3");
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("VACUUM").unwrap();
        Self {
            directory: dir,
            path,
            writer,
        }
    }
    fn session(&self, access: Access) -> Session {
        Selection::capture(
            &self.path,
            &self.directory.path().join("private"),
            Intent::Open,
        )
        .unwrap()
        .open(access)
        .unwrap()
    }
}

#[test]
fn native_flags_kinds_shadow_names_and_undeclared_types() {
    let f = Files::new();
    f.writer.execute_batch("CREATE TABLE stock(warehouse TEXT,sku TEXT,held INTEGER,\n available INTEGER GENERATED ALWAYS AS (held-1) VIRTUAL, label TEXT GENERATED ALWAYS AS (sku||warehouse) STORED, PRIMARY KEY(warehouse,sku)) STRICT, WITHOUT ROWID;\n CREATE TABLE shipments(id INTEGER PRIMARY KEY AUTOINCREMENT,payload);\n CREATE VIEW current_stock AS SELECT sku,sum(held) AS total FROM stock GROUP BY sku;\n CREATE VIRTUAL TABLE search USING fts5(description);").unwrap();
    let before = fs::read(&f.path).unwrap();
    let mut s = f.session(Access::ReadOnly);
    let p = s.catalog_objects(None, 0).unwrap();
    assert!(!p.has_more);
    assert_eq!(
        p.items.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(),
        ["current_stock", "search", "shipments", "stock"]
    );
    assert_eq!(p.items[0].kind, ObjectKind::View);
    assert_eq!(p.items[1].kind, ObjectKind::Virtual);
    assert_eq!(p.items[1].column_count, 3);
    assert!(p.items[3].strict && p.items[3].without_rowid);
    let stock = s.catalog_columns(p.version, "stock", 0).unwrap().items;
    assert_eq!(
        stock.iter().map(|c| c.pk_position).collect::<Vec<_>>(),
        [1, 2, 0, 0, 0]
    );
    assert_eq!(stock[3].kind, ColumnKind::GeneratedVirtual);
    assert_eq!(stock[4].kind, ColumnKind::GeneratedStored);
    let shipping = s.catalog_columns(p.version, "shipments", 0).unwrap().items;
    assert_eq!((shipping[0].pk_position, shipping[0].not_null), (1, false));
    assert_eq!(shipping[1].declared_type, "");
    let view = s
        .catalog_columns(p.version, "current_stock", 0)
        .unwrap()
        .items;
    assert_eq!(
        (view[1].name.as_str(), view[1].declared_type.as_str()),
        ("total", "")
    );
    assert_eq!(
        s.catalog_columns(p.version, "search", 0)
            .unwrap()
            .items
            .iter()
            .map(|c| c.kind)
            .collect::<Vec<_>>(),
        [ColumnKind::Ordinary, ColumnKind::Hidden, ColumnKind::Hidden]
    );
    for name in ["search_data", "sqlite_sequence"] {
        assert_eq!(
            s.catalog_columns(p.version, name, 0),
            Err(Error::SchemaChanged)
        );
    }
    s.close().unwrap();
    assert_eq!(fs::read(&f.path).unwrap(), before);
}

#[test]
fn live_diagram_reads_isolated_tables_and_implicit_composite_targets() {
    use datastratum_core::{DiagramEngine, DiagramObjectRef, DiagramPage};

    let f = Files::new();
    f.writer.execute_batch(r#"
        CREATE TABLE "Orders" (id INTEGER, "Region ID" TEXT, PRIMARY KEY ("Region ID", id)) WITHOUT ROWID;
        CREATE TABLE "Line Item" (order_id INTEGER, region TEXT,
            FOREIGN KEY (region, order_id) REFERENCES "ORDERS" ON DELETE CASCADE);
        CREATE TABLE inventory (on_hand INTEGER);
        CREATE VIEW summary AS SELECT on_hand FROM inventory;
    "#).unwrap();
    let before = fs::read(&f.path).unwrap();
    let mut session = f.session(Access::ReadOnly);
    let database = "catalog.sqlite3".to_owned();
    let diagram = session
        .live_diagram(database.clone(), &DiagramPage::default())
        .unwrap();
    assert_eq!(
        (diagram.engine, &diagram.database),
        (DiagramEngine::Sqlite, &database)
    );
    assert_eq!(
        diagram
            .objects
            .iter()
            .map(|table| (table.schema.as_str(), table.name.as_str()))
            .collect::<Vec<_>>(),
        [
            ("main", "Line Item"),
            ("main", "Orders"),
            ("main", "inventory"),
        ]
    );
    assert!(diagram.next_after.is_none());
    let [key] = diagram.relationships.as_slice() else {
        panic!("expected one foreign key: {:?}", diagram.relationships);
    };
    let parent = DiagramObjectRef::new("main", "Orders");
    assert_eq!(key.source, DiagramObjectRef::new("main", "Line Item"));
    assert_eq!(key.target.as_ref(), Some(&parent));
    assert_eq!(key.on_delete.as_deref(), Some("CASCADE"));
    assert_eq!(
        key.pairs
            .iter()
            .map(|pair| (pair.source.as_deref(), pair.target.as_deref()))
            .collect::<Vec<_>>(),
        [
            (Some("region"), Some("Region ID")),
            (Some("order_id"), Some("id")),
        ]
    );

    let exact = session
        .live_diagram(
            database.clone(),
            &DiagramPage {
                exact: Some(parent.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    let [table] = exact.objects.as_slice() else {
        panic!("expected one qualified table: {:?}", exact.objects);
    };
    assert_eq!(
        table
            .columns
            .iter()
            .map(|column| (
                column.name.as_str(),
                column.native_type.as_str(),
                column.primary_key_position
            ))
            .collect::<Vec<_>>(),
        [("id", "INTEGER", Some(2)), ("Region ID", "TEXT", Some(1)),]
    );
    for related_to in [parent, key.source.clone()] {
        let neighbors = session
            .live_diagram(
                database.clone(),
                &DiagramPage {
                    related_to: Some(related_to),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(neighbors.objects.as_slice(), &diagram.objects[..2]);
        assert_eq!(neighbors.relationships, diagram.relationships);
    }
    let lookup = session
        .live_diagram(
            database.clone(),
            &DiagramPage {
                search: "main.inventory".into(),
                names_only: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(lookup.objects[0].name, "inventory");
    assert!(lookup.objects[0].columns.is_empty());
    let search = session
        .live_diagram(
            database,
            &DiagramPage {
                search: "MAIN.INVENTORY".into(),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(search.objects.as_slice(), &diagram.objects[2..]);
    assert!(search.relationships.is_empty());
    session.close().unwrap();
    assert_eq!(fs::read(&f.path).unwrap(), before);
}

#[test]
fn qualified_metadata_and_bound_identifiers_are_independent_of_main_names() {
    let f = Files::new();
    f.writer.execute_batch("CREATE TABLE pragma_table_list(dummy); CREATE TABLE pragma_table_xinfo(dummy); CREATE TABLE \"tickets ' / ?\"(\"quote \"\"day\" TEXT); CREATE VIEW daily AS SELECT dummy FROM pragma_table_list;").unwrap();
    let mut s = f.session(Access::ReadWrite);
    let p = s.catalog_objects(None, 0).unwrap();
    assert_eq!(p.items.len(), 4);
    assert_eq!(
        s.catalog_columns(p.version, "tickets ' / ?", 0)
            .unwrap()
            .items[0]
            .name,
        "quote \"day"
    );
    assert_eq!(
        s.catalog_columns(p.version, "daily", 0).unwrap().items[0].name,
        "dummy"
    );
    assert_eq!(
        s.catalog_columns(p.version, "Daily", 0),
        Err(Error::SchemaChanged)
    );
}

#[test]
fn ordinary_paging_uses_binary_order_and_full_pages() {
    let mut f = Files::new();
    let tx = f.writer.transaction().unwrap();
    for i in 0..52 {
        tx.execute_batch(&format!("CREATE TABLE page_{i:02}(a)"))
            .unwrap();
    }
    let cols = (0..103)
        .map(|i| format!("c{i:03} TEXT"))
        .collect::<Vec<_>>()
        .join(",");
    tx.execute_batch(&format!("CREATE TABLE wide({cols})"))
        .unwrap();
    tx.commit().unwrap();
    let mut s = f.session(Access::ReadOnly);
    let first = s.catalog_objects(None, 0).unwrap();
    let second = s.catalog_objects(Some(first.version), 25).unwrap();
    let last = s.catalog_objects(Some(first.version), 50).unwrap();
    assert_eq!(
        (first.items.len(), second.items.len(), last.items.len()),
        (25, 25, 3)
    );
    assert!(first.has_more && second.has_more && !last.has_more);
    assert_eq!(
        (
            first.items[24].name.as_str(),
            second.items[0].name.as_str(),
            last.items[2].name.as_str()
        ),
        ("page_24", "page_25", "wide")
    );
    let a = s.catalog_columns(first.version, "wide", 0).unwrap();
    let b = s.catalog_columns(first.version, "wide", 50).unwrap();
    let c = s.catalog_columns(first.version, "wide", 100).unwrap();
    assert_eq!((a.items.len(), b.items.len(), c.items.len()), (50, 50, 3));
    assert!(a.has_more && b.has_more && !c.has_more);
    assert_eq!(c.items[2].cid, 102);
}

#[test]
fn signed_versions_snapshot_wal_changes_and_no_idle_transaction() {
    let f = Files::new();
    f.writer
        .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE item(v); PRAGMA schema_version=-12;")
        .unwrap();
    let mut s = f.session(Access::ReadOnly);
    let old = s.catalog_objects(None, 0).unwrap();
    assert_eq!(old.version, -12);
    let column_count = s
        .catalog_read(Some(old.version), |tx, _| {
            f.writer
                .execute_batch("ALTER TABLE item ADD COLUMN arrival TEXT")
                .unwrap();
            Ok(tx.query_row(
                "SELECT count(*) FROM temp.pragma_table_xinfo('item','main')",
                [],
                |r| r.get::<_, i32>(0),
            )?)
        })
        .unwrap();
    assert_eq!(column_count, 1);
    assert_eq!(
        s.catalog_columns(old.version, "item", 0),
        Err(Error::SchemaChanged)
    );
    assert_eq!(
        s.catalog_objects(Some(old.version), 25),
        Err(Error::SchemaChanged)
    );
    let fresh = s.catalog_objects(None, 0).unwrap();
    assert_ne!(fresh.version, old.version);
    assert_eq!(fresh.items[0].column_count, 2);
    let busy: i32 = f
        .writer
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
        .unwrap();
    assert_eq!(busy, 0);
}

#[test]
fn busy_retains_sqlite_code_and_releases_read_transaction() {
    let f = Files::new();
    f.writer.execute_batch("CREATE TABLE item(v)").unwrap();
    let mut s = f.session(Access::ReadOnly);
    let p = s.catalog_objects(None, 0).unwrap();
    f.writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
    assert_eq!(
        s.catalog_columns(p.version, "item", 0),
        Err(Error::Busy(ffi::SQLITE_BUSY))
    );
    f.writer.execute_batch("ROLLBACK").unwrap();
    assert_eq!(
        s.catalog_columns(p.version, "item", 0).unwrap().items.len(),
        1
    );
    f.writer
        .execute_batch("BEGIN EXCLUSIVE; ROLLBACK;")
        .unwrap();
}

#[test]
fn column_and_page_byte_limits_return_a_recoverable_diagnostic() {
    let f = Files::new();
    let column = "n".repeat(FIELD_BYTES + 1);
    f.writer
        .execute_batch(&format!("CREATE TABLE huge({column} TEXT)"))
        .unwrap();
    let wide = (0..50)
        .map(|i| format!("c{i:02}{} TEXT", "s".repeat(1500)))
        .collect::<Vec<_>>()
        .join(",");
    f.writer
        .execute_batch(&format!("CREATE TABLE wide({wide})"))
        .unwrap();
    f.writer.execute_batch("CREATE TABLE normal(c); ").unwrap();
    let mut s = f.session(Access::ReadOnly);
    let p = s.catalog_objects(None, 0).unwrap();
    for name in ["wide", "huge"] {
        assert_eq!(s.catalog_columns(p.version, name, 0), Err(Error::Limit));
    }
    assert_eq!(
        s.catalog_columns(p.version, "normal", 0)
            .unwrap()
            .items
            .len(),
        1
    );
}

#[test]
fn unavailable_module_does_not_prevent_inspection_of_ordinary_tables() {
    let f = Files::new();
    f.writer
        .execute_batch("CREATE VIRTUAL TABLE page_info USING dbstat; CREATE TABLE ordinary(v)")
        .unwrap();
    let mut s = f.session(Access::ReadOnly);
    let p = s.catalog_objects(None, 0).unwrap();
    assert_eq!(
        p.items.iter().find(|o| o.name == "page_info").unwrap().kind,
        ObjectKind::Virtual
    );
    assert_eq!(
        s.catalog_columns(p.version, "page_info", 0),
        Err(Error::ModuleUnavailable(ffi::SQLITE_ERROR))
    );
    assert_eq!(
        s.catalog_columns(p.version, "ordinary", 0).unwrap().items[0].name,
        "v"
    );
}

#[cfg(unix)]
#[test]
fn replaced_file_with_same_schema_version_invalidates_reads() {
    let f = Files::new();
    f.writer
        .execute_batch("CREATE TABLE sample(value)")
        .unwrap();
    let mut s = f.session(Access::ReadOnly);
    let before = s.catalog_objects(None, 0).unwrap();
    fs::rename(&f.path, f.path.with_extension("original")).unwrap();
    let replacement = Connection::open(&f.path).unwrap();
    replacement
        .execute_batch("VACUUM;CREATE TABLE sample(value)")
        .unwrap();
    assert!(matches!(
        s.catalog_columns(before.version, "sample", 0),
        Err(Error::File(_))
    ));
}

#[test]
fn exhausted_vm_budget_rolls_back_and_next_catalog_read_succeeds() {
    let f = Files::new();
    let mut s = f.session(Access::ReadOnly);
    const SERIES: &str = "WITH RECURSIVE numbers(x) AS (
        VALUES(0) UNION ALL SELECT x + 1 FROM numbers WHERE x < 1000000)
        SELECT sum(x) FROM numbers";
    let result = s.catalog_read(None, |tx, _| {
        Ok(tx.query_row(SERIES, [], |r| r.get::<_, i64>(0))?)
    });
    assert_eq!(result, Err(Error::Limit));
    f.writer
        .execute_batch("BEGIN EXCLUSIVE; CREATE TABLE recovered(v); COMMIT")
        .unwrap();
    assert_eq!(
        s.catalog_objects(None, 0).unwrap().items[0].name,
        "recovered"
    );
}

#[test]
#[ignore = "requires the generated local SQLite fixture"]
fn generated_project_fixture_metadata_is_read_from_a_disposable_copy() {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/.local/files-sqlite/ecommerce.sqlite3");
    let directory = tempdir().unwrap();
    let path = directory.path().join("copy.sqlite3");
    fs::copy(fixture, &path).unwrap();
    let original = fs::read(&path).unwrap();
    let mut session = Selection::capture(&path, &directory.path().join("private"), Intent::Open)
        .unwrap()
        .open(Access::ReadOnly)
        .unwrap();
    let page = session.catalog_objects(None, 0).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].name, "type_samples");
    assert!(page.items[0].strict);
    let columns = session
        .catalog_columns(page.version, "type_samples", 0)
        .unwrap();
    assert_eq!(
        columns
            .items
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["id", "customer", "exact_integer", "decimal_text", "notes"]
    );
    session.close().unwrap();
    assert_eq!(original, fs::read(path).unwrap());
}

#[test]
fn unfinished_read_rollback_retires_handle_and_close_releases_lock() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization, TransactionOperation};
    let f = Files::new();
    f.writer.execute_batch("CREATE TABLE samples(c)").unwrap();
    let mut s = f.session(Access::ReadOnly);
    s.db.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Transaction {
            operation: TransactionOperation::Rollback,
        } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .unwrap();
    let error = s
        .catalog_read::<()>(None, |_tx, _| Err(Error::Limit))
        .unwrap_err();
    assert_eq!(error, Error::File(crate::Failure::Unavailable.into()));
    s.close().unwrap();
    f.writer.execute_batch("BEGIN EXCLUSIVE; ROLLBACK").unwrap();
}

#[test]
fn ai_catalog_uses_read_only_handle_and_native_structure_without_literals() {
    let file = Files::new();
    file.writer.execute_batch(r#"
        CREATE TABLE "Exact Parent" (id INTEGER PRIMARY KEY, sample TEXT DEFAULT 'private-literal');
        CREATE TABLE "Child Table" (id INTEGER, parent_id INTEGER,
            FOREIGN KEY(parent_id) REFERENCES "EXACT PARENT"(id));
        CREATE INDEX "Filtered" ON "Child Table"(parent_id) WHERE id <> 'private-literal';
        CREATE INDEX "Full Table" ON "Child Table"(id);
        CREATE VIEW exposed_columns AS SELECT sample FROM "Exact Parent" WHERE sample <> 'private-view';
        INSERT INTO "Exact Parent"(id) VALUES (1);
        INSERT INTO "Child Table" VALUES (2,1);
        ANALYZE;
    "#).unwrap();
    let active = file.session(Access::ReadWrite);
    let mut reader = active.open_ai_catalog().unwrap();
    assert_eq!(reader.access(), Access::ReadOnly);
    let page = reader
        .ai_catalog_objects("", Some("Child Table"), None)
        .unwrap();
    assert_eq!(page.items[0].name, "Child Table");
    assert!(
        reader
            .ai_catalog_objects("", Some("child table"), None)
            .unwrap()
            .items
            .is_empty()
    );
    let indexes = reader
        .ai_catalog_indexes("Child Table", page.version)
        .unwrap();
    assert_eq!(indexes[0]["column"], "parent_id");
    assert_eq!(indexes[0]["partial"], true);
    assert!(
        !serde_json::to_string(&indexes)
            .unwrap()
            .contains("private-literal")
    );
    let references = reader
        .ai_catalog_relationships("Child Table", page.version)
        .unwrap();
    assert_eq!(references[0]["to"]["name"], "Exact Parent");
    assert_eq!(references[0]["toColumn"], "id");
    assert_eq!(
        reader
            .ai_catalog_statistics("Child Table", page.version)
            .unwrap()["estimatedRows"],
        "1"
    );
    reader.close().unwrap();
}
