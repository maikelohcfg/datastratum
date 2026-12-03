use super::*;
use crate::editor_commands::test_invoke;
use crate::workbench::snapshots::{self, Switch, store};
use datastratum_postgres::snapshot::CapturedSchema;
use serde_json::{Value, json};
use std::path::Path;
use tauri::{
    Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use tempfile::tempdir;

struct Desktop {
    app: tauri::App<MockRuntime>,
    window: WebviewWindow<MockRuntime>,
}
impl Desktop {
    fn open(root: &Path) -> Self {
        let app = mock_builder()
            .manage(Snapshots::open(root))
            .invoke_handler(tauri::generate_handler![
                snapshot_compare_page,
                snapshot_compare_detail,
                snapshots::physical_er::snapshot_er_page,
                snapshots::physical_er::snapshot_er_detail,
                snapshots::physical_er::snapshot_er_columns,
                migration::migration_plan_page,
                migration::migration_plan_sql,
                snapshots::snapshot_list,
                snapshots::snapshot_tables,
                snapshots::snapshot_definitions
            ])
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self { app, window }
    }
    fn save(&self, content: SnapshotContent, role: &str) -> String {
        let mut target = snapshots::tests::target();
        target.connection_name = format!("Profile {role}");
        target.database = format!("database_{role}");
        self.save_at(target, content, role)
    }
    fn save_at(
        &self,
        target: datastratum_core::WorkbenchTarget,
        content: SnapshotContent,
        role: &str,
    ) -> String {
        let capture = CapturedSchema {
            database: target.database.clone(),
            role: role.into(),
            server: "localhost".into(),
            server_version: "16.16".into(),
            schema_oid: 100,
            database_oid: 101,
            fingerprint: fingerprint(&content).unwrap(),
            content,
        };
        let s = self.app.state::<Snapshots>();
        block_on(s.local().unwrap().call(move |db| {
            store::publish(
                db,
                Uuid::new_v4(),
                &target,
                &capture,
                &Switch::default(),
                || Ok(()),
            )
        }))
        .unwrap()
        .id
    }
    fn invoke(&self, cmd: &str, args: Value) -> std::result::Result<Value, Value> {
        test_invoke(&self.window, cmd, args)
    }
    fn page(
        &self,
        l: &str,
        r: &str,
        filter: Value,
        offset: u32,
    ) -> std::result::Result<Value, Value> {
        self.invoke(
            "snapshot_compare_page",
            json!({"referenceId":l,"targetId":r,"filter":filter,"offset":offset}),
        )
    }
    fn detail(&self, l: &str, r: &str, object: &Value) -> std::result::Result<Value, Value> {
        self.invoke(
            "snapshot_compare_detail",
            json!({"referenceId":l,"targetId":r,"object":object}),
        )
    }
}

fn table(name: &str, columns: &[&str]) -> SnapshotTable {
    SnapshotTable {
        name: name.into(),
        columns: columns
            .iter()
            .map(|n| SnapshotColumn {
                name: (*n).into(),
                native_type: "text".into(),
                nullable: true,
                default_expression: None,
            })
            .collect(),
        keys: vec![],
        indexes: vec![],
    }
}
fn content(tables: Vec<SnapshotTable>, coverage: SnapshotCoverage) -> SnapshotContent {
    SnapshotContent {
        format_version: 1,
        schema: "Ops.".into(),
        coverage,
        tables,
        table_constraints: true,
    }
}

#[test]
fn offline_commands_keep_direction_exact_names_categories_and_incomplete_evidence() {
    let dir = tempdir().unwrap();
    let desktop = Desktop::open(dir.path());
    let mut a = table("T.1", &["a", "b", "c", "d", "New"]);
    a.keys.push(SnapshotKey {
        name: "a".into(),
        kind: SnapshotKeyKind::Foreign,
        definition: Some("FOREIGN KEY (a) REFERENCES x.y(id)".into()),
    });
    a.indexes.push(SnapshotIndex {
        name: "a".into(),
        definition: "CREATE INDEX a ON x.t(c DESC)".into(),
        replica_identity: None,
    });
    let mut b = a.clone();
    b.columns.swap(0, 2);
    b.columns[1].default_expression = Some("'<quoted>'::text".into());
    b.columns[4].name = "new".into();
    b.columns
        .insert(0, table("", &["before"]).columns.pop().unwrap());
    b.keys[0].definition = None;
    b.indexes[0].definition = "CREATE INDEX a ON x.t(c)".into();
    let reference = content(
        vec![a, table("one.sided", &["a"])],
        SnapshotCoverage::CapturedScope,
    );
    let target = content(vec![b], SnapshotCoverage::Limited);
    let l = desktop.save(reference.clone(), "full");
    let same = desktop.save(reference, "other_database");
    let r = desktop.save(target.clone(), "restricted");
    let limited_same = desktop.save(target, "restricted");
    drop(desktop);
    let offline = Desktop::open(dir.path());
    let page = offline.page(&l, &r, Value::Null, 0).unwrap();
    assert_eq!(
        page["counts"],
        json!({"changed":4,"referenceOnly":1,"targetOnly":2,"uncertain":2})
    );
    let items = page["items"].as_array().unwrap();
    let filtered = offline.page(&l, &r, json!("uncertain"), 0).unwrap();
    assert_eq!(filtered["counts"], page["counts"]);
    assert_eq!(filtered["items"].as_array().unwrap().len(), 2);
    assert!(items.iter().all(|i| i["object"]["name"] != "d"));
    let objects = |kind: &str, name: &str| {
        &items
            .iter()
            .find(|item| item["object"]["name"] == name && item["object"]["kind"] == kind)
            .unwrap()["object"]
    };
    let column = offline.detail(&l, &r, objects("column", "a")).unwrap();
    assert_eq!(column["reference"]["position"], 1);
    assert_eq!(column["target"]["position"], 4);
    let key = offline.detail(&l, &r, objects("key", "a")).unwrap();
    assert_eq!(key["target"]["key"]["definition"], Value::Null);
    let one = offline
        .detail(&l, &r, objects("table", "one.sided"))
        .unwrap();
    assert_eq!(one["reference"]["table"]["columnCount"], 1);
    assert_eq!(one["target"], Value::Null);
    assert_eq!(
        offline.page(&r, &l, Value::Null, 0).unwrap()["counts"],
        json!({"changed":4,"referenceOnly":2,"targetOnly":1,"uncertain":2})
    );
    assert!(
        offline.page(&l, &same, Value::Null, 0).unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        offline.page(&r, &limited_same, Value::Null, 0).unwrap()["counts"]["uncertain"],
        1
    );
    assert!(offline.detail(&l, &same, objects("column", "a")).is_err());
    assert!(offline.page(&l, &l, Value::Null, 0).is_err());
    assert!(
        offline
            .page(&l, &Uuid::new_v4().to_string(), Value::Null, 0)
            .is_err()
    );
}

#[test]
fn independent_storage_changes_invalidate_cached_results_and_incompatible_headers_are_listable() {
    let dir = tempdir().unwrap();
    let desktop = Desktop::open(dir.path());
    let baseline = content(vec![table("a", &["b"])], SnapshotCoverage::CapturedScope);
    let first = desktop.save(baseline.clone(), "first");
    let second = desktop.save(baseline.clone(), "second");
    let mut other_schema = baseline;
    other_schema.schema = "ops.".into();
    let other = desktop.save(other_schema, "third");
    assert_eq!(
        desktop.page(&first, &other, Value::Null, 0).unwrap_err()["kind"],
        "invalid"
    );
    assert_eq!(
        desktop.page(&first, &second, Value::Null, 0).unwrap()["items"],
        json!([])
    );
    let db = Connection::open(dir.path().join("snapshots.sqlite")).unwrap();
    db.execute(
        "UPDATE snapshot_entries SET body=json_set(body,'$.nativeType','bigint') WHERE capture=?1",
        [&first],
    )
    .unwrap();
    assert_eq!(
        desktop.page(&first, &second, Value::Null, 0).unwrap_err()["kind"],
        "storage"
    );
    db.execute(
        "UPDATE snapshot_entries SET body=json_set(body,'$.nativeType','text') WHERE capture=?1",
        [&first],
    )
    .unwrap();
    assert_eq!(
        desktop.page(&first, &second, Value::Null, 0).unwrap()["items"],
        json!([])
    );
    db.execute(
        "UPDATE captures SET receipt=json_set(receipt,'$.formatVersion',2) WHERE id=?1",
        [&other],
    )
    .unwrap();
    assert_eq!(
        desktop.page(&first, &other, Value::Null, 0).unwrap_err()["kind"],
        "invalid"
    );
    let listed = desktop
        .invoke(
            "snapshot_list",
            json!({"connectionId":null,"schema":null,"offset":0}),
        )
        .unwrap();
    assert_eq!(listed["items"][0]["formatVersion"], 2);
    assert_eq!(
        desktop
            .invoke("snapshot_tables", json!({"snapshotId":other,"offset":0}))
            .unwrap_err()["kind"],
        "invalid"
    );
    db.execute("DELETE FROM snapshot_entries WHERE capture=?1", [&first])
        .unwrap();
    assert_eq!(
        desktop.page(&first, &second, Value::Null, 0).unwrap_err()["kind"],
        "storage"
    );
    db.execute(
        "UPDATE captures SET receipt=json_set(receipt,'$.tableCount',501) WHERE id=?1",
        [&second],
    )
    .unwrap();
    assert_eq!(
        desktop.page(&second, &first, Value::Null, 0).unwrap_err()["kind"],
        "storage"
    );
}

#[test]
fn maximum_capture_counts_page_every_difference_and_exact_byte_budget_is_enforced() {
    let dir = tempdir().unwrap();
    let desktop = Desktop::open(dir.path());
    let mut tables: Vec<_> = (0..TABLE_LIMIT)
        .map(|i| {
            let mut t = table(&format!("t{i:03}"), &[]);
            t.columns = (0..20)
                .map(|j| SnapshotColumn {
                    name: format!("c{j:02}"),
                    native_type: "text".into(),
                    nullable: true,
                    default_expression: Some("x".repeat(730)),
                })
                .collect();
            t
        })
        .collect();
    let mut at_limit = content(std::mem::take(&mut tables), SnapshotCoverage::CapturedScope);
    // Spread the remaining bytes over the fields to hit exactly the same serialized
    // format-1 byte budget as the native collector, including every comma and quote.
    let mut extra = BYTE_LIMIT - serde_json::to_vec(&at_limit).unwrap().len();
    for col in at_limit.tables.iter_mut().flat_map(|t| &mut t.columns) {
        let value = col.default_expression.as_mut().unwrap();
        let add = extra.min(FIELD_LIMIT as usize - value.len());
        value.extend(std::iter::repeat_n('x', add));
        extra -= add;
        if extra == 0 {
            break;
        }
    }
    assert_eq!(extra, 0);
    assert_eq!(serde_json::to_vec(&at_limit).unwrap().len(), BYTE_LIMIT);
    let first = desktop.save(at_limit.clone(), "full");
    let mut target = at_limit.clone();
    for col in target.tables.iter_mut().flat_map(|t| &mut t.columns) {
        col.default_expression = Some("y".into());
    }
    let second = desktop.save(target, "other");
    let mut offset = 0;
    let mut total = 0;
    let mut unique = BTreeSet::new();
    loop {
        let p = desktop.page(&first, &second, Value::Null, offset).unwrap();
        assert_eq!(p["counts"]["changed"], ENTRY_LIMIT);
        assert!(serde_json::to_vec(&p).unwrap().len() < 32 * 1024);
        for o in p["items"].as_array().unwrap() {
            assert!(unique.insert((
                o["object"]["table"].as_str().unwrap().to_string(),
                o["object"]["name"].as_str().unwrap().to_string()
            )));
            total += 1;
        }
        let Some(next) = p["nextOffset"].as_u64() else {
            break;
        };
        assert!(next > u64::from(offset));
        offset = next as u32;
    }
    assert_eq!((total, unique.len()), (ENTRY_LIMIT, ENTRY_LIMIT));
    at_limit
        .tables
        .last_mut()
        .unwrap()
        .columns
        .last_mut()
        .unwrap()
        .default_expression
        .as_mut()
        .unwrap()
        .push('x');
    let over = desktop.save(at_limit, "oversized");
    assert_eq!(
        desktop.page(&first, &over, Value::Null, 0).unwrap_err()["kind"],
        "storage"
    );
}

#[test]
fn one_sided_child_pages_reverify_the_pair_and_reject_other_tables_and_sources() {
    let dir = tempdir().unwrap();
    let desktop = Desktop::open(dir.path());
    let base = content(
        vec![table("common", &["x"])],
        SnapshotCoverage::CapturedScope,
    );
    let mut more = base.clone();
    more.tables.push(table("only_here", &["visible"]));
    let only = desktop.save(more, "source");
    let other = desktop.save(base.clone(), "target");
    let unrelated = desktop.save(base, "another");
    let children = |id: &str, table: &str| {
        desktop.invoke(
            "snapshot_definitions",
            json!({
                "snapshotId":id,"table":table,"section":"columns","offset":0,
                "comparisonReferenceId":only,"comparisonTargetId":other
            }),
        )
    };
    assert_eq!(
        desktop.page(&only, &other, Value::Null, 0).unwrap()["items"][0]["classification"],
        "reference_only"
    );
    assert_eq!(
        children(&only, "only_here").unwrap()["columns"][0]["name"],
        "visible"
    );
    for (id, name) in [
        (&only, "common"),
        (&other, "only_here"),
        (&unrelated, "only_here"),
    ] {
        assert_eq!(children(id, name).unwrap_err()["kind"], "invalid");
    }
    // A separate writer changes the *other* input before the next child-page request.
    let db = Connection::open(dir.path().join("snapshots.sqlite")).unwrap();
    db.execute(
        "UPDATE snapshot_entries SET body=json_set(body,'$.name','altered') WHERE capture=?1",
        [&other],
    )
    .unwrap();
    assert_eq!(children(&only, "only_here").unwrap_err()["kind"], "storage");
}

#[path = "tests/migration.rs"]
mod plan_tests;

#[test]
fn offline_physical_diagram_revalidates_its_capture_on_graph_detail_and_column_reads() {
    let dir = tempdir().unwrap();
    let desktop = Desktop::open(dir.path());
    let mut t = table("dispatch", &["id"]);
    t.keys.push(SnapshotKey {
        name: "enforced".into(),
        kind: SnapshotKeyKind::Foreign,
        definition: Some(r#"FOREIGN KEY (id) REFERENCES "Ops.".dispatch(id)"#.into()),
    });
    let fixture = content(vec![t], SnapshotCoverage::CapturedScope);
    let hash = fingerprint(&fixture).unwrap();
    let id = desktop.save(fixture, "reader");
    let list = json!({"connectionId":null,"schema":null,"offset":0});
    let receipt = desktop.invoke("snapshot_list", list.clone()).unwrap();
    assert_eq!(receipt["items"][0]["serverVersion"], "16.16");
    assert_eq!(receipt["items"][0]["server"], "localhost");
    // Original format-1 receipts had the endpoint but did not record a version.
    let older = Connection::open(dir.path().join("snapshots.sqlite")).unwrap();
    older
        .execute(
            "UPDATE captures SET receipt=json_remove(receipt,'$.serverVersion') WHERE id=?1",
            [&id],
        )
        .unwrap();
    drop(older);
    // All reads are available after a restart with no database session.
    drop(desktop);
    let desktop = Desktop::open(dir.path());
    let receipt = desktop.invoke("snapshot_list", list).unwrap();
    assert!(receipt["items"][0].get("serverVersion").is_none());
    assert_eq!(receipt["items"][0]["fingerprint"], hash);
    let page =
        json!({"snapshotId":id,"fingerprint":hash,"focus":"dispatch","filter":"","offset":0});
    let detail = json!({"snapshotId":id,"fingerprint":hash,"focus":"dispatch","source":"dispatch","name":"enforced"});
    let columns = json!({"snapshotId":id,"fingerprint":hash,"table":"dispatch","offset":0});
    let graph = desktop.invoke("snapshot_er_page", page.clone()).unwrap();
    assert_eq!(graph["items"][0]["state"], "captured");
    assert_eq!(graph["graph"].as_array().unwrap().len(), 1);
    let key = desktop
        .invoke("snapshot_er_detail", detail.clone())
        .unwrap();
    assert_eq!(key["pairs"], json!([{"source":"id","target":"id"}]));
    let cols = desktop
        .invoke("snapshot_er_columns", columns.clone())
        .unwrap();
    assert_eq!(cols["columns"][0]["nativeType"], "text");
    let mut wrong = page.clone();
    wrong["fingerprint"] = json!("0".repeat(64));
    assert_eq!(
        desktop.invoke("snapshot_er_page", wrong).unwrap_err()["kind"],
        "stale"
    );
    let mut outside = columns.clone();
    outside["table"] = json!("private_other");
    assert_eq!(
        desktop.invoke("snapshot_er_columns", outside).unwrap_err()["kind"],
        "invalid"
    );
    let db = Connection::open(dir.path().join("snapshots.sqlite")).unwrap();
    db.execute("UPDATE snapshot_entries SET body=json_set(body,'$.nativeType','bigint') WHERE capture=?1 AND section='columns'",[&id]).unwrap();
    for (command, args) in [
        ("snapshot_er_detail", detail),
        ("snapshot_er_columns", columns),
        ("snapshot_er_page", page),
    ] {
        assert_eq!(
            desktop.invoke(command, args).unwrap_err()["kind"],
            "storage"
        );
    }
}

#[test]
fn external_result_hides_uncertain_names_and_refuses_partial_results() {
    let dir = tempdir().unwrap();
    let desktop = Desktop::open(dir.path());
    let disclose = |left: String, right: String| {
        block_on(
            desktop
                .app
                .state::<Snapshots>()
                .with_saved_pair(left, right, |pair, _| external::disclose(pair)),
        )
    };
    let full = SnapshotCoverage::CapturedScope;
    let uncertain = desktop.save(
        content(vec![table("private table", &["private column"])], full),
        "source",
    );
    let limited = desktop.save(content(vec![], SnapshotCoverage::Limited), "limited");
    let payload = disclose(uncertain, limited).unwrap();
    assert!(!payload.contains("private"));
    let value: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(value["uncertainCount"], 1);
    assert_eq!(value["observations"], json!([]));

    let empty = desktop.save(content(vec![], full), "target");
    for (n, prefix) in [(33, "t".to_string()), (32, "longname".repeat(7))] {
        let tables = (0..n)
            .map(|i| table(&format!("{prefix}{i:02}"), &["id"]))
            .collect();
        let left = desktop.save(content(tables, full), "source");
        assert_eq!(disclose(left, empty.clone()).unwrap_err().kind, Kind::Limit);
    }
}
