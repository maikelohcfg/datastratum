use super::*;

impl Desktop {
    fn plan(&self, l: &str, r: &str, section: &str, offset: u32) -> Value {
        self.invoke(
            "migration_plan_page",
            json!({"referenceId":l,"targetId":r,"section":section,"offset":offset}),
        )
        .unwrap()
    }
    fn sql(
        &self,
        l: &str,
        r: &str,
        fingerprint: &Value,
        offset: u32,
    ) -> std::result::Result<Value, Value> {
        self.invoke(
            "migration_plan_sql",
            json!({"referenceId":l,"targetId":r,"planFingerprint":fingerprint,"offset":offset}),
        )
    }
}

fn stages() -> (SnapshotContent, SnapshotContent) {
    let mut common = table("Order Lines", &["quantity", "packing_slot"]);
    common.columns[0].native_type = "integer".into();
    common.columns[0].default_expression = Some("1".into());
    common.columns[1].native_type = "smallint".into();
    common.indexes.push(SnapshotIndex{
        name: "Packing slot lookup".into(),
        definition: r#"CREATE INDEX "Packing slot lookup" ON dispatch."Order Lines" USING btree (packing_slot)"#.into(),
        replica_identity: None,
    });
    let foreign = SnapshotKey {
        name: "order_fkey".into(),
        kind: SnapshotKeyKind::Foreign,
        definition: Some("FOREIGN KEY (quantity) REFERENCES orders(id)".into()),
    };
    common.keys.push(foreign);
    let mut target = common.clone();
    target.columns[0].default_expression = Some("2".into());
    target.columns[1].name = "tracking_note".into();
    target.indexes.clear();
    target.keys[0]
        .definition
        .as_mut()
        .unwrap()
        .push_str(" ON DELETE CASCADE");
    let mut left = content(vec![common], SnapshotCoverage::CapturedScope);
    let mut right = content(vec![target], SnapshotCoverage::CapturedScope);
    left.schema = "dispatch".into();
    right.schema = "dispatch".into();
    (left, right)
}

#[test]
fn migration_commands_bind_order_dependencies_exact_sql_and_foreign_key_evidence() {
    let dir = tempdir().unwrap();
    let desktop = Desktop::open(dir.path());
    let (reference, target) = stages();
    let l = desktop.save(reference.clone(), "dev");
    let r = desktop.save(target, "stage");
    let duplicate = desktop.save(reference, "dev");
    drop(desktop);
    let offline = Desktop::open(dir.path());
    let page = offline.plan(&l, &r, "steps", 0);
    assert_eq!(page["state"], "ready");
    assert_eq!(page["stepCount"], 4);
    assert_eq!(page["omissionCount"], 1);
    // The target-only column is dropped only after an explicit confirmation of step 1.
    assert_eq!(page["steps"][0]["kind"], "drop_column");
    assert_eq!(page["destructiveSteps"], json!([1]));
    assert_eq!(page["transactionCount"], 1);
    assert_eq!(page["steps"][1]["kind"], "add_column");
    assert_eq!(page["steps"][2]["kind"], "set_default");
    assert_eq!(page["steps"][3]["kind"], "create_index");
    assert_eq!(page["steps"][3]["dependsOn"], json!([2]));
    let omitted = offline.plan(&l, &r, "omissions", 0);
    assert_eq!(omitted["steps"], json!([]));
    assert_eq!(omitted["omissions"][0]["keyKind"], "foreign");
    assert_eq!(omitted["omissions"].as_array().unwrap().len(), 1);
    let hash = &page["planFingerprint"];
    assert_eq!(hash.as_str().unwrap().len(), 64);
    assert_ne!(
        hash,
        &offline.plan(&duplicate, &r, "steps", 0)["planFingerprint"]
    );
    assert_ne!(hash, &offline.plan(&r, &l, "steps", 0)["planFingerprint"]);
    assert!(offline.sql(&r, &l, hash, 0).is_err());
    assert!(offline.sql(&duplicate, &r, hash, 0).is_err());
    assert_eq!(
        offline.plan(&l, &duplicate, "steps", 0)["state"],
        "matching"
    );
    assert!(offline.sql(&l, &duplicate, hash, 0).is_err());
    let batch = offline.sql(&l, &r, hash, 0).unwrap();
    assert_eq!(
        batch["text"],
        concat!(
            "BEGIN;\n\n",
            "ALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  DROP COLUMN \"tracking_note\";\n\n",
            "ALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  ADD COLUMN \"packing_slot\" pg_catalog.int2;\n\n",
            "ALTER TABLE ONLY \"dispatch\".\"Order Lines\"\n  ALTER COLUMN \"quantity\" SET DEFAULT 1;\n\n",
            "CREATE INDEX \"Packing slot lookup\"\n  ON \"dispatch\".\"Order Lines\" USING btree (\"packing_slot\");\n\nCOMMIT;"
        )
    );
    assert_eq!(batch["nextOffset"], Value::Null);
}

#[test]
fn migration_reads_recheck_same_physical_target_across_coverage_and_external_changes() {
    let dir = tempdir().unwrap();
    let desktop = Desktop::open(dir.path());
    let (reference, target) = stages();
    let l = desktop.save(reference, "dev");
    let origin = snapshots::tests::target();
    let r = desktop.save_at(origin.clone(), target.clone(), "same_role");
    let hash = desktop.plan(&l, &r, "steps", 0)["planFingerprint"].clone();
    let mut limited = target.clone();
    limited.coverage = SnapshotCoverage::Limited;
    let external = Desktop::open(dir.path());
    let mut elsewhere = origin.clone();
    elsewhere.connection_revision += 1;
    external.save_at(elsewhere, limited.clone(), "same_role");
    let mut elsewhere = origin.clone();
    elsewhere.host = "other".into();
    external.save_at(elsewhere, limited.clone(), "same_role");
    external.save_at(origin.clone(), limited.clone(), "another_role");
    let identical = external.save_at(origin.clone(), target.clone(), "same_role");
    assert_eq!(desktop.plan(&l, &r, "steps", 0)["planFingerprint"], hash);
    assert_ne!(
        desktop.plan(&l, &identical, "steps", 0)["planFingerprint"],
        hash
    );
    let latest = external.save_at(origin.clone(), limited.clone(), "same_role");
    let stale = desktop.plan(&l, &r, "steps", 0);
    assert_eq!(stale["state"], "stale");
    assert_eq!(stale["newerTarget"]["id"], latest);
    assert_eq!(stale["steps"], json!([]));
    assert_eq!(stale["planFingerprint"], Value::Null);
    assert!(desktop.sql(&l, &r, &hash, 0).is_err());
    assert_eq!(desktop.plan(&l, &latest, "steps", 0)["state"], "limited");
    assert!(desktop.sql(&l, &latest, &hash, 0).is_err());
    external.save_at(origin.clone(), target, "same_role");
    assert_eq!(desktop.plan(&l, &r, "steps", 0)["planFingerprint"], hash);
    assert!(desktop.sql(&l, &r, &hash, 0).is_ok());
    let latest = external.save_at(origin, limited, "same_role");
    let db = Connection::open(dir.path().join("snapshots.sqlite")).unwrap();
    db.execute("DELETE FROM snapshot_entries WHERE capture=?1", [latest])
        .unwrap();
    assert_eq!(
        desktop
            .invoke(
                "migration_plan_page",
                json!({"referenceId":l,"targetId":r,"section":"steps","offset":0})
            )
            .unwrap_err()["kind"],
        "storage"
    );
}

#[test]
fn migration_page_bounds_reassemble_utf8_and_resolve_cross_page_dependencies() {
    let dir = tempdir().unwrap();
    let desktop = Desktop::open(dir.path());
    let base = table("Cité", &["first"]);
    let mut bigger = base.clone();
    for i in 0..420 {
        bigger.columns.push(SnapshotColumn {
            name: format!("entrée {i} 測試"),
            native_type: "integer".into(),
            nullable: true,
            default_expression: None,
        });
    }
    let l = desktop.save(
        content(vec![bigger], SnapshotCoverage::CapturedScope),
        "source",
    );
    let r = desktop.save(
        content(vec![base], SnapshotCoverage::CapturedScope),
        "target",
    );
    let page = desktop.plan(&l, &r, "steps", 0);
    assert_eq!(page["stepCount"], 420);
    assert_eq!(page["nextOffset"], 32);
    let hash = &page["planFingerprint"];
    let mut seen = vec![];
    let mut offset = 0;
    loop {
        let page = desktop.plan(&l, &r, "steps", offset);
        assert!(serde_json::to_vec(&page).unwrap().len() < 64 * 1024);
        let rows = page["steps"].as_array().unwrap();
        for row in rows {
            let n = row["number"].as_u64().unwrap();
            if n > 1 {
                assert_eq!(row["dependsOn"], json!([n - 1]));
            }
            seen.push(row["sql"].as_str().unwrap().to_owned());
        }
        if let Some(next) = page["nextOffset"].as_u64() {
            offset = next as u32;
        } else {
            break;
        }
    }
    assert_eq!(seen.len(), 420);
    let mut sql = String::new();
    loop {
        let page = desktop.sql(&l, &r, hash, sql.len() as u32).unwrap();
        let text = page["text"].as_str().unwrap();
        assert!(text.len() <= 32768);
        sql.push_str(text);
        if page["nextOffset"].is_null() {
            break;
        }
        assert_eq!(page["nextOffset"].as_u64(), Some(sql.len() as u64));
    }
    assert_eq!(sql, format!("BEGIN;\n\n{}\n\nCOMMIT;", seen.join("\n\n")));
    assert!(sql.len() > 32768);
    let bad_offset = sql.find('é').unwrap() + 1;
    assert!(desktop.sql(&l, &r, hash, bad_offset as u32).is_err());
}
