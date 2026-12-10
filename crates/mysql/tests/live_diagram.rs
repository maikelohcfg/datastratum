//! Run against an explicitly provisioned project-owned MySQL or MariaDB fixture.
use datastratum_core::{
    DiagramChange, DiagramColumnType, DiagramEngine, DiagramForeignKeyDefinition, DiagramObjectRef,
    DiagramPage, DiagramReferentialAction, DiagramSchemaOutcomeKind, DiagramSchemaPair,
    DiagramSchemaPlan, compile_diagram_change, diagram_foreign_key_effect,
};
use datastratum_mysql::{Family, MysqlConnection, Packets};
use std::{env, fs, path::PathBuf};

#[tokio::test]
#[ignore = "run crates/mysql/tests/live_diagram_fixture.py with a disposable TLS database"]
async fn live_diagram_pages_order_native_keys_and_reviewed_ddl_is_applied_once() {
    let root = PathBuf::from(env::var_os("DS_DIAGRAM_FIXTURE_ROOT").expect("explicit fixture"));
    let family = match env::var("DS_DIAGRAM_FIXTURE_ENGINE").as_deref() {
        Ok("mysql") => Family::Mysql,
        Ok("mariadb") => Family::Mariadb,
        _ => panic!("expected explicit fixture engine"),
    };
    let port = env::var("DS_DIAGRAM_FIXTURE_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let password = fs::read_to_string(root.join("reader")).unwrap();
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let database = "datastratum_fixture";
    let open = async || {
        MysqlConnection::connect_via(
            family,
            "127.0.0.1",
            port,
            database,
            "ds_profile_reader",
            password.trim_end().as_bytes(),
            Some(&ca),
            None,
            Packets::Session,
        )
        .await
        .unwrap()
    };
    let mut connection = open().await;
    println!(
        "{} {} {}",
        connection.report().version,
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let page = DiagramPage {
        search: "diagram_".into(),
        ..Default::default()
    };
    let first = connection.live_diagram(&page).await.unwrap();
    assert_eq!(first.objects.len(), 128);
    let second = connection
        .live_diagram(&DiagramPage {
            after: first.next_after.clone(),
            ..page.clone()
        })
        .await
        .unwrap();
    assert_eq!(second.objects.len(), 5);
    assert!(second.next_after.is_none());
    let edges = first
        .relationships
        .iter()
        .chain(second.relationships.iter())
        .collect::<Vec<_>>();
    let composite = edges
        .iter()
        .find(|edge| edge.name == "fixture_pairs")
        .unwrap();
    assert_eq!(composite.target.as_ref().unwrap().name, "diagram_parent");
    let pairs = composite
        .pairs
        .iter()
        .map(|pair| (pair.source.as_deref(), pair.target.as_deref()))
        .collect::<Vec<_>>();
    assert_eq!(pairs, [(Some("v"), Some("a")), (Some("u"), Some("b"))]);
    for related_to in [composite.source.clone(), composite.target.clone().unwrap()] {
        let related = connection
            .live_diagram(&DiagramPage {
                related_to: Some(related_to),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(related.objects.len(), 2);
        assert_eq!(related.relationships, [(*composite).clone()]);
    }
    let lookup = connection
        .live_diagram(&DiagramPage {
            search: "diagram_isolated".into(),
            names_only: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(lookup.objects[0].name, "diagram_isolated");
    assert!(lookup.objects[0].columns.is_empty());
    let only = connection
        .live_diagram(&DiagramPage {
            search: "diagram_isolated".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(only.objects[0].columns[0].native_type, "varchar(37)");
    assert!(only.relationships.is_empty());

    let plan = async |client: &mut MysqlConnection, change: DiagramChange| {
        let state = client.read_diagram_schema(&change).await.unwrap();
        assert_eq!(state.objects[0].name, change.table().name);
        let sql = compile_diagram_change(first.engine, &change, &state).unwrap();
        DiagramSchemaPlan {
            change,
            sql,
            baseline: state.fingerprint,
        }
    };
    assert_eq!(
        first.engine,
        if family == Family::Mysql {
            DiagramEngine::Mysql
        } else {
            DiagramEngine::Mariadb
        }
    );
    let table = DiagramObjectRef::new(database, "diagram_isolated");
    let column = |name: &str| DiagramChange::AddColumn {
        table: table.clone(),
        column: name.into(),
        native_type: DiagramColumnType::BigInteger,
        nullable: true,
    };
    let stale = plan(&mut connection, column("stale_draft")).await;
    let add = plan(&mut connection, column("new_value")).await;
    let mut writer = open().await;
    let denied = writer
        .apply_diagram_schema_guarded(&add, async || false)
        .await;
    assert_eq!(denied.state, DiagramSchemaOutcomeKind::Drifted);
    assert_eq!(
        writer
            .read_diagram_schema(&add.change)
            .await
            .unwrap()
            .fingerprint,
        add.baseline
    );
    let outcome = writer.apply_diagram_schema(&add).await;
    assert_eq!(
        outcome.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        outcome.message
    );
    assert_eq!(
        writer.apply_diagram_schema(&stale).await.state,
        DiagramSchemaOutcomeKind::Drifted
    );
    assert_eq!(
        writer.apply_diagram_schema(&add).await.state,
        DiagramSchemaOutcomeKind::Drifted
    );

    let rename = plan(
        &mut connection,
        DiagramChange::RenameColumn {
            table: table.clone(),
            column: "new_value".into(),
            name: "renamed".into(),
        },
    )
    .await;
    let outcome = writer.apply_diagram_schema(&rename).await;
    assert_eq!(
        outcome.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        outcome.message
    );
    let add_key = plan(
        &mut connection,
        DiagramChange::AddForeignKey {
            table: DiagramObjectRef::new(database, "diagram_another"),
            name: "fixture_diagram_add".into(),
            target: DiagramObjectRef::new(database, "diagram_parent"),
            pairs: vec![
                DiagramSchemaPair {
                    source: "v".into(),
                    target: "a".into(),
                },
                DiagramSchemaPair {
                    source: "u".into(),
                    target: "b".into(),
                },
            ],
            on_update: DiagramReferentialAction::Cascade,
            on_delete: DiagramReferentialAction::SetNull,
        },
    )
    .await;
    let outcome = writer.apply_diagram_schema(&add_key).await;
    assert_eq!(
        outcome.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        outcome.message
    );
    let child = add_key.change.table().clone();
    let next = connection
        .read_diagram_schema(&add_key.change)
        .await
        .unwrap();
    let original = next.relationships[0].clone();
    let mut drop = DiagramChange::DropForeignKey {
        table: child.clone(),
        existing: original.clone(),
    };
    let previous = plan(&mut connection, drop.clone()).await;
    let replacement = DiagramChange::ReplaceForeignKey {
        table: child,
        existing: original.clone(),
        replacement: DiagramForeignKeyDefinition {
            name: "fixture_diagram_replaced".into(),
            target: original.target.clone().unwrap(),
            pairs: original
                .pairs
                .iter()
                .map(|pair| DiagramSchemaPair {
                    source: pair.source.clone().unwrap(),
                    target: pair.target.clone().unwrap(),
                })
                .collect(),
            on_update: DiagramReferentialAction::Cascade,
            on_delete: DiagramReferentialAction::NoAction,
        },
    };
    if first.engine == DiagramEngine::Mariadb {
        let reviewed = plan(&mut connection, replacement.clone()).await;
        assert_eq!(reviewed.sql.len(), 1);
        let outcome = writer.apply_diagram_schema(&reviewed).await;
        assert_eq!(
            outcome.state,
            DiagramSchemaOutcomeKind::Applied,
            "{}",
            outcome.message
        );
        assert_eq!(
            writer.apply_diagram_schema(&previous).await.state,
            DiagramSchemaOutcomeKind::Drifted
        );
        let after = connection.read_diagram_schema(&replacement).await.unwrap();
        assert!(diagram_foreign_key_effect(
            first.engine,
            &replacement,
            &after
        ));
        let DiagramChange::DropForeignKey { existing, .. } = &mut drop else {
            unreachable!()
        };
        *existing = after.relationships[0].clone();
    } else {
        assert!(compile_diagram_change(first.engine, &replacement, &next).is_err());
    }
    let reviewed = plan(&mut connection, drop.clone()).await;
    let outcome = writer.apply_diagram_schema(&reviewed).await;
    assert_eq!(
        outcome.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        outcome.message
    );
    let after = connection.read_diagram_schema(&drop).await.unwrap();
    assert!(diagram_foreign_key_effect(first.engine, &drop, &after));

    let rename = plan(
        &mut connection,
        DiagramChange::RenameTable {
            table,
            name: "diagram_renamed".into(),
        },
    )
    .await;
    let outcome = writer.apply_diagram_schema(&rename).await;
    assert_eq!(
        outcome.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        outcome.message
    );
    writer.close().await.unwrap();
    connection.close().await.unwrap();
}
