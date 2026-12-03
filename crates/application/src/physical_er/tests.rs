use super::*;
use datastratum_core::{SnapshotColumn, SnapshotCoverage};

const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn table(name: &str, columns: &[&str], keys: Vec<SnapshotKey>) -> SnapshotTable {
    SnapshotTable {
        name: name.into(),
        columns: columns
            .iter()
            .map(|s| SnapshotColumn {
                name: (*s).into(),
                native_type: "text".into(),
                nullable: false,
                default_expression: None,
            })
            .collect(),
        keys,
        indexes: vec![],
    }
}

fn fk(name: &str, definition: Option<&str>) -> SnapshotKey {
    SnapshotKey {
        name: name.into(),
        kind: SnapshotKeyKind::Foreign,
        definition: definition.map(str::to_owned),
    }
}

fn snapshot(tables: Vec<SnapshotTable>) -> SnapshotContent {
    SnapshotContent {
        format_version: 1,
        schema: "dispatch".into(),
        coverage: SnapshotCoverage::Limited,
        tables,
        table_constraints: false,
    }
}

fn edges(content: &SnapshotContent, focus: &str, filter: &str, offset: u32) -> Result<ErPage> {
    page("capture", HASH, content, Some(focus), filter, offset)
}

#[test]
fn maps_composite_tokens_and_primary_keys_with_exact_identifier_spelling() {
    let composite = r#"FOREIGN KEY (region, "customer""no") REFERENCES dispatch."Σ,Accounts"("Region", "Account, no")"#;
    let data = snapshot(vec![
        table(
            "Σ,Accounts",
            &["Region", "Account, no"],
            vec![SnapshotKey {
                name: "key".into(),
                kind: SnapshotKeyKind::Primary,
                definition: Some(r#"PRIMARY KEY ("Region", "Account, no")"#.into()),
            }],
        ),
        table(
            "orders",
            &["region", "customer\"no"],
            vec![fk("rel", Some(composite))],
        ),
        table("unrelated", &[], vec![]),
    ]);
    let p = edges(&data, "Σ,Accounts", "", 0).unwrap();
    assert_eq!(
        (p.total, p.mapped, p.filtered, p.graph.len(), p.nodes.len()),
        (1, 1, 1, 1, 2)
    );
    assert_eq!(p.graph[0].state, ErKeyState::Captured);
    assert_eq!(
        p.nodes
            .iter()
            .find(|n| n.name == "Σ,Accounts")
            .unwrap()
            .primary_key,
        ["Region", "Account, no"]
    );
    let d = detail("capture", HASH, &data, "Σ,Accounts", "orders", "rel").unwrap();
    assert_eq!(d.key.target_schema.as_deref(), Some("dispatch"));
    assert_eq!(d.key.target.as_deref(), Some("Σ,Accounts"));
    assert_eq!(d.definition.as_deref(), Some(composite));
    assert_eq!(
        d.pairs,
        vec![
            ErPair {
                source: "region".into(),
                target: "Region".into()
            },
            ErPair {
                source: "customer\"no".into(),
                target: "Account, no".into()
            },
        ]
    );
    assert!(detail("capture", HASH, &data, "unrelated", "orders", "rel").is_err());
}

#[test]
fn limited_unmappable_and_external_references_are_distinct() {
    let external = r#"FOREIGN KEY (id) REFERENCES "outside.space"."external""table"("key.1")"#;
    let visible_uncaptured = "FOREIGN KEY (id) REFERENCES dispatch.partitioned(id)";
    let native =
        "FOREIGN KEY (id) REFERENCES outside.secret(id) DEFERRABLE INITIALLY DEFERRED NOT VALID";
    let data = snapshot(vec![table(
        "orders",
        &["id"],
        vec![
            fk("a_external", Some(external)),
            fk("b_unobserved", Some(visible_uncaptured)),
            fk("c_private", None),
            fk("d_native", Some(native)),
            fk(
                "e_missing_source",
                Some("FOREIGN KEY (absent) REFERENCES outside.t(id)"),
            ),
            fk(
                "f_missing_dest",
                Some("FOREIGN KEY (id) REFERENCES dispatch.orders(absent)"),
            ),
            fk(
                "g_unqualified",
                Some("FOREIGN KEY (id) REFERENCES orders(id)"),
            ),
            fk(
                "h_arity",
                Some("FOREIGN KEY (id) REFERENCES outside.t(a, b)"),
            ),
        ],
    )]);
    let p = edges(&data, "orders", "", 0).unwrap();
    assert_eq!(
        (p.total, p.mapped, p.graph.len(), p.nodes.len()),
        (8, 2, 2, 1)
    );
    assert_eq!(p.graph[0].target_schema.as_deref(), Some("outside.space"));
    assert_eq!(p.graph[1].state, ErKeyState::External);
    let d = detail("capture", HASH, &data, "orders", "orders", "c_private").unwrap();
    assert_eq!(d.key.state, ErKeyState::Hidden);
    assert_eq!(
        (
            d.key.target,
            d.key.target_schema,
            d.definition,
            d.pairs.len()
        ),
        (None, None, None, 0)
    );
    for name in [
        "d_native",
        "e_missing_source",
        "f_missing_dest",
        "g_unqualified",
        "h_arity",
    ] {
        let d = detail("capture", HASH, &data, "orders", "orders", name).unwrap();
        assert_eq!(d.key.state, ErKeyState::DefinitionOnly);
        assert_eq!(
            (d.key.target, d.key.target_schema, d.pairs.len()),
            (None, None, 0)
        );
        assert!(d.definition.is_some());
    }
    assert_eq!(edges(&data, "orders", "secret", 0).unwrap().filtered, 0);
    assert_eq!(
        edges(&data, "orders", "OUTSIDE.SPACE", 0).unwrap().filtered,
        1
    );
    assert_eq!(edges(&data, "orders", "definition", 0).unwrap().filtered, 6);
}

#[test]
fn native_referential_actions_preserve_pair_order_but_unrecognized_suffixes_stay_inert() {
    let base = r#"FOREIGN KEY (a, "b 2") REFERENCES outside.parent("x ,", y)"#;
    for suffix in [
        " MATCH FULL ON UPDATE CASCADE ON DELETE RESTRICT",
        " ON DELETE CASCADE",
        r#" ON DELETE SET NULL ("b 2")"#,
        " ON UPDATE SET DEFAULT",
    ] {
        let data = snapshot(vec![table(
            "child",
            &["a", "b 2"],
            vec![fk("parent_key", Some(&format!("{base}{suffix}")))],
        )]);
        let d = detail("capture", HASH, &data, "child", "child", "parent_key").unwrap();
        assert_eq!(d.key.state, ErKeyState::External);
        assert_eq!(
            d.pairs
                .iter()
                .map(|p| p.target.as_str())
                .collect::<Vec<_>>(),
            ["x ,", "y"]
        );
        assert_eq!(d.definition.unwrap(), format!("{base}{suffix}"));
    }
    for suffix in [
        " ON DELETE SET NULL (other)",
        " ON UPDATE CASCADES",
        " ON DELETE CASCADE NOT VALID",
        "; SELECT 1",
    ] {
        assert!(grammar::foreign(&format!("{base}{suffix}")).is_none());
    }
}

#[test]
fn graph_budget_and_paging_preserve_parallel_self_and_reciprocal_constraint_identities() {
    let mut data = snapshot(vec![table(
        "hub",
        &["id"],
        vec![
            fk("loop", Some("FOREIGN KEY (id) REFERENCES dispatch.hub(id)")),
            fk(
                "parallel",
                Some("FOREIGN KEY (id) REFERENCES dispatch.in0(id)"),
            ),
            fk(
                "double",
                Some("FOREIGN KEY (id) REFERENCES dispatch.in0(id)"),
            ),
            fk(
                "external",
                Some("FOREIGN KEY (id) REFERENCES outside.in0(id)"),
            ),
        ],
    )]);
    for n in 0..8 {
        data.tables.push(table(
            &format!("in{n}"),
            &["id"],
            vec![fk(
                "parallel",
                Some("FOREIGN KEY (id) REFERENCES dispatch.hub(id)"),
            )],
        ));
    }
    let p = edges(&data, "hub", "", 0).unwrap();
    assert_eq!(
        (
            p.total,
            p.mapped,
            p.graph.len(),
            p.items.len(),
            p.next_offset
        ),
        (12, 12, 6, 4, Some(4))
    );
    assert_eq!(p.graph.iter().filter(|k| k.source == "hub").count(), 3);
    assert!(p.graph.iter().any(|k| k.name == "loop"));
    let captured = p
        .graph
        .iter()
        .filter(|k| k.source == "hub" && k.target.as_deref() == Some("in0"))
        .count();
    assert_eq!(captured, 2);
    assert_eq!(p.nodes.len(), 4);
    let mut seen = BTreeSet::new();
    for offset in [0, 4, 8] {
        let rows = edges(&data, "hub", "", offset).unwrap();
        assert_eq!(rows.next_offset, (offset < 8).then_some(offset + 4));
        for key in &rows.items {
            assert!(seen.insert((key.source.clone(), key.name.clone())));
            assert_eq!(
                detail("capture", HASH, &data, "hub", &key.source, &key.name)
                    .unwrap()
                    .key,
                *key
            );
        }
    }
    assert_eq!(seen.len(), 12);
    let filtered = edges(&data, "hub", "IN7", 0).unwrap();
    assert_eq!(
        (filtered.filtered, filtered.items[0].source.as_str()),
        (1, "in7")
    );
    assert_eq!(p.graph, filtered.graph);
    assert!(edges(&data, "hub", "IN7", 4).is_err());
    assert!(edges(&data, "hub", "", 1).is_err());
}

#[test]
fn first_empty_and_bounded_pages_do_not_invent_a_table_or_key() {
    let empty = snapshot(vec![]);
    let p = page("capture", HASH, &empty, None, "", 0).unwrap();
    assert_eq!(p.focus, None);
    assert!(p.tables.is_empty() && p.nodes.is_empty() && p.items.is_empty());
    assert!(edges(&empty, "absent", "", 0).is_err());
    let mut content = snapshot(vec![table("sample", &[], vec![])]);
    let p = page("capture", HASH, &content, None, "", 0).unwrap();
    assert_eq!(p.focus.as_deref(), Some("sample"));
    assert_eq!(p.nodes.len(), 1);
    assert_eq!(p.filtered, 0);
    assert!(edges(&content, "sample", &"x".repeat(257), 0).is_err());
    assert!(edges(&content, "sample", "", u32::MAX).is_err());
    assert!(page("capture", "bad", &content, None, "", 0).is_err());
    content.tables[0]
        .keys
        .push(fk("large", Some(&"x".repeat(FIELD_LIMIT as usize + 1))));
    assert!(edges(&content, "sample", "", 0).is_err());
    let mut too_many = empty;
    too_many.tables = (0..=TABLE_LIMIT)
        .map(|i| table(&format!("t{i}"), &[], vec![]))
        .collect();
    assert!(page("capture", HASH, &too_many, None, "", 0).is_err());
}
