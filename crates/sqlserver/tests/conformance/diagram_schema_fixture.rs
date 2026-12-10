use super::{fixture, read_fixture, run};
use datastratum_core::{
    DiagramChange, DiagramColumnType, DiagramEngine, DiagramForeignKeyDefinition,
    DiagramForeignKeyEnforcement, DiagramObjectRef, DiagramReferentialAction,
    DiagramSchemaOutcomeKind, DiagramSchemaPair, DiagramSchemaPlan, compile_diagram_change,
    diagram_foreign_key_effect,
};
use datastratum_sqlserver::Session;

async fn review(session: &mut Session, change: DiagramChange) -> DiagramSchemaPlan {
    let state = session.read_diagram_schema(&change).await.unwrap();
    let sql = compile_diagram_change(DiagramEngine::Sqlserver, &change, &state).unwrap();
    DiagramSchemaPlan {
        change,
        sql,
        baseline: state.fingerprint,
    }
}

#[tokio::test]
#[ignore = "requires the project-owned TLS SQL Server fixture"]
async fn diagram_schema_reviews_exact_ddl_and_observes_composite_foreign_keys() {
    let mut editor = Session::connect(fixture()).await.unwrap();
    let mut designer = Session::connect(fixture()).await.unwrap();
    let spid = editor.identity().spid;
    let parent = DiagramObjectRef::new("dbo", format!("diagram_parent_{spid}"));
    let child = DiagramObjectRef::new("dbo", format!("diagram_child_{spid}"));
    let foreign_key = format!("diagram_fk_{spid}");
    run(&mut editor, &format!("CREATE TABLE dbo.[{}](a int NOT NULL,b int NOT NULL,PRIMARY KEY (b,a));
        CREATE TABLE dbo.[{}](child_id int NOT NULL PRIMARY KEY,to_a int NOT NULL,to_b int NOT NULL);",
        parent.name, child.name)).await;

    let change = DiagramChange::AddColumn {
        table: child.clone(),
        column: "amount".into(),
        native_type: DiagramColumnType::Decimal {
            precision: 38,
            scale: 4,
        },
        nullable: true,
    };
    let stale = review(&mut designer, change.clone()).await;
    run(
        &mut editor,
        &format!("ALTER TABLE dbo.[{}] ADD drift bit NULL;", child.name),
    )
    .await;
    assert_eq!(
        designer.apply_diagram_schema(&stale).await.state,
        DiagramSchemaOutcomeKind::Drifted
    );
    let reviewed = review(&mut designer, change).await;
    if let Some(config) = read_fixture() {
        let mut reader = Session::connect(config).await.unwrap();
        assert!(reader.read_diagram_schema(&reviewed.change).await.is_err());
        assert_eq!(
            reader.apply_diagram_schema(&reviewed).await.state,
            DiagramSchemaOutcomeKind::Failed
        );
    }
    assert!(reviewed.sql[0].contains("DECIMAL(38,4) NULL"));
    let mut supplied = reviewed.clone();
    supplied.sql[0] = "SELECT 1;".into();
    assert_eq!(
        designer.apply_diagram_schema(&supplied).await.state,
        DiagramSchemaOutcomeKind::Drifted
    );
    let applied = designer.apply_diagram_schema(&reviewed).await;
    assert_eq!(
        applied.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        applied.message
    );
    let rename_column = review(
        &mut designer,
        DiagramChange::RenameColumn {
            table: child.clone(),
            column: "amount".into(),
            name: "precise amount".into(),
        },
    )
    .await;
    let applied = designer.apply_diagram_schema(&rename_column).await;
    assert_eq!(
        applied.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        applied.message
    );

    let foreign = review(
        &mut designer,
        DiagramChange::AddForeignKey {
            table: child.clone(),
            name: foreign_key.clone(),
            target: parent.clone(),
            pairs: vec![
                DiagramSchemaPair {
                    source: "to_b".into(),
                    target: "b".into(),
                },
                DiagramSchemaPair {
                    source: "to_a".into(),
                    target: "a".into(),
                },
            ],
            on_update: DiagramReferentialAction::NoAction,
            on_delete: DiagramReferentialAction::Cascade,
        },
    )
    .await;
    assert!(foreign.sql[0].contains("FOREIGN KEY ([to_b], [to_a])"));
    let applied = designer.apply_diagram_schema(&foreign).await;
    assert_eq!(
        applied.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        applied.message
    );
    let state = designer.read_diagram_schema(&foreign.change).await.unwrap();
    let child_observed = state
        .objects
        .iter()
        .find(|table| table.name == child.name)
        .unwrap();
    assert!(
        child_observed
            .columns
            .iter()
            .any(|column| column.name == "precise amount" && column.native_type == "decimal(38,4)")
    );
    let key = state
        .relationships
        .iter()
        .find(|key| key.name == foreign_key)
        .unwrap();
    assert_eq!(
        key.pairs
            .iter()
            .map(|pair| (
                pair.source.as_deref().unwrap(),
                pair.target.as_deref().unwrap()
            ))
            .collect::<Vec<_>>(),
        vec![("to_b", "b"), ("to_a", "a")]
    );
    assert_eq!(key.on_delete.as_deref(), Some("CASCADE"));

    let renamed = format!("diagram renamed_{spid}");
    let rename_table = review(
        &mut designer,
        DiagramChange::RenameTable {
            table: child,
            name: renamed.clone(),
        },
    )
    .await;
    let applied = designer.apply_diagram_schema(&rename_table).await;
    assert_eq!(
        applied.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        applied.message
    );
    let state = designer
        .read_diagram_schema(&DiagramChange::AddColumn {
            table: DiagramObjectRef::new("dbo", renamed.clone()),
            column: "fresh".into(),
            native_type: DiagramColumnType::Integer,
            nullable: true,
        })
        .await
        .unwrap();
    assert_eq!(state.objects[0].name, renamed);
    assert_eq!(state.relationships[0].target, Some(parent.clone()));
    let table = DiagramObjectRef::new("dbo", &renamed);
    let original = state.relationships[0].clone();
    assert_eq!(original.enforcement, DiagramForeignKeyEnforcement::Enforced);
    let mut replace = DiagramChange::ReplaceForeignKey {
        table: table.clone(),
        existing: original.clone(),
        replacement: DiagramForeignKeyDefinition {
            name: foreign_key,
            target: parent.clone(),
            pairs: original
                .pairs
                .iter()
                .map(|pair| DiagramSchemaPair {
                    source: pair.source.clone().unwrap(),
                    target: pair.target.clone().unwrap(),
                })
                .collect(),
            on_update: DiagramReferentialAction::NoAction,
            on_delete: DiagramReferentialAction::NoAction,
        },
    };
    let stale = review(&mut designer, replace.clone()).await;
    run(
        &mut editor,
        &format!(
            "ALTER TABLE dbo.[{renamed}] NOCHECK CONSTRAINT [{}];",
            original.name
        ),
    )
    .await;
    assert_eq!(
        designer.apply_diagram_schema(&stale).await.state,
        DiagramSchemaOutcomeKind::Drifted
    );
    let disabled = editor.read_diagram_schema(&replace).await.unwrap();
    assert_eq!(
        disabled.relationships[0].enforcement,
        DiagramForeignKeyEnforcement::Disabled
    );
    run(
        &mut editor,
        &format!(
            "ALTER TABLE dbo.[{renamed}] WITH CHECK CHECK CONSTRAINT [{}];",
            original.name
        ),
    )
    .await;
    let state = editor.read_diagram_schema(&replace).await.unwrap();
    let DiagramChange::ReplaceForeignKey { existing, .. } = &mut replace else {
        unreachable!()
    };
    *existing = state.relationships[0].clone();
    let reviewed = review(&mut designer, replace.clone()).await;
    assert_eq!(reviewed.sql.len(), 2);
    let applied = designer.apply_diagram_schema(&reviewed).await;
    assert_eq!(
        applied.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        applied.message
    );
    let state = editor.read_diagram_schema(&replace).await.unwrap();
    assert!(diagram_foreign_key_effect(
        DiagramEngine::Sqlserver,
        &replace,
        &state
    ));
    let drop = DiagramChange::DropForeignKey {
        table,
        existing: state.relationships[0].clone(),
    };
    let reviewed = review(&mut designer, drop.clone()).await;
    let applied = designer.apply_diagram_schema(&reviewed).await;
    assert_eq!(
        applied.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        applied.message
    );
    let state = editor.read_diagram_schema(&drop).await.unwrap();
    assert!(diagram_foreign_key_effect(
        DiagramEngine::Sqlserver,
        &drop,
        &state
    ));
    run(
        &mut editor,
        &format!("DROP TABLE dbo.[{renamed}],dbo.[{}];", parent.name),
    )
    .await;
}
