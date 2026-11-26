use super::*;
use datastratum_application::editor::Editor;
use datastratum_core::{
    BuilderAggregate, BuilderField, BuilderFilter, BuilderJoin, BuilderJoinKind, BuilderProjection,
    BuilderQuery, BuilderRelationInfo, BuilderSide, BuilderSort, DraftTicketKind, EditorScope,
    EditorState, EditorTransaction, FilterOperator, Row,
};
use std::time::Duration;

fn field(relation: &BuilderRelationInfo, side: BuilderSide, name: &str) -> BuilderField {
    let column = relation.columns.iter().find(|c| c.name == name).unwrap();
    BuilderField {
        side,
        column: column.number,
    }
}

async fn ticket(host: &Workbench, catalog: Uuid) -> Uuid {
    host.draft_ticket(catalog, DraftTicketKind::Builder)
        .await
        .unwrap()
}

async fn execute(editor: &Editor, sql: String) -> Uuid {
    let previous = editor.peek().batch.map(|b| Uuid::parse_str(&b.id).unwrap());
    let request = Uuid::new_v4();
    editor
        .start(previous, request, sql, 0, 0, EditorScope::All)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let batch = editor.peek().batch.unwrap();
            if !batch.active {
                assert_eq!(batch.statements.len(), 1);
                assert_eq!(batch.statements[0].state, EditorState::Completed);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    request
}

async fn run(editor: &Editor, sql: String) -> Vec<Row> {
    let request = execute(editor, sql).await;
    let mut rows = Vec::new();
    for index in 0..editor.peek().batch.unwrap().statements[0].pages {
        rows.extend(editor.page(request, 0, index).await.unwrap().page.rows);
    }
    rows
}

#[tokio::test]
#[ignore = "requires the restricted DataStratum PostgreSQL fixture reader"]
async fn provisional_editor_release_replays_a_confirmed_close_with_its_cleanup_warning() {
    let directory = tempfile::tempdir().unwrap();
    let host = Workbench::new(Some((
        ConnectionMode::LoopbackFixture,
        directory.path().into(),
    )));
    let WorkbenchContext::Connected { target } = host.context(false).await.unwrap() else {
        panic!("expected the PostgreSQL fixture");
    };
    let catalog = Uuid::parse_str(&target.session_id).unwrap();
    let table = host
        .open_table(catalog, Uuid::new_v4(), "public", "orders")
        .await
        .unwrap();
    let tab = Uuid::parse_str(&table.tab_id).unwrap();
    let metadata = host
        .table(catalog, tab)
        .await
        .unwrap()
        .builder_metadata(None, false)
        .await
        .unwrap();
    let descriptor = Uuid::parse_str(&metadata.catalog_id).unwrap();
    let query = BuilderQuery {
        join: None,
        projections: vec![BuilderProjection {
            field: Some(field(&metadata.source, BuilderSide::Source, "id")),
            aggregate: BuilderAggregate::Field,
            alias: None,
        }],
        filters: vec![],
        order: vec![],
        grouped: false,
        limit: 1,
    };
    let request = ticket(&host, catalog).await;
    let opened = host
        .open_builder_editor(catalog, request, tab, descriptor, query.clone())
        .await
        .unwrap();
    let editor = Uuid::parse_str(&opened.editor.editor_id).unwrap();
    assert_eq!(host.editor_adopted(catalog, editor), Some(false));

    // Fail only the local fixture journal's end-session checkpoint. Closing
    // the physical editor still removes its handle and releases its native slot.
    let gate = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(
            directory
                .path()
                .join("activity.sqlite.sessions")
                .join("registry.lock"),
        )
        .unwrap();
    gate.try_lock().unwrap();
    let warning = host
        .release_builder_editor(catalog, request)
        .await
        .unwrap()
        .expect("a confirmed close must retain the audit warning");
    drop(gate);

    assert!(!warning.is_empty());
    assert!(host.attached_editor(catalog, editor).is_err());
    assert_eq!(
        host.release_builder_editor(catalog, request).await.unwrap(),
        Some(warning)
    );
    assert!(
        host.adopt_builder_editor(catalog, request, editor)
            .await
            .is_err()
    );
    assert!(
        host.open_builder_editor(catalog, request, tab, descriptor, query)
            .await
            .is_err()
    );
    host.close_table(catalog, tab).await.unwrap();
    host.disconnect(Uuid::parse_str(&target.connection_id).unwrap(), catalog)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires the restricted DataStratum PostgreSQL fixture reader"]
async fn handoff_verifies_the_destination_and_only_explicit_editor_run_executes_sql() {
    let state = tempfile::tempdir().unwrap();
    let host = Workbench::new(Some((ConnectionMode::LoopbackFixture, state.path().into())));
    let WorkbenchContext::Connected { target } = host.context(false).await.unwrap() else {
        panic!("expected the PostgreSQL fixture");
    };
    let catalog = Uuid::parse_str(&target.session_id).unwrap();
    let source = host
        .open_table(catalog, Uuid::new_v4(), "public", "orders")
        .await
        .unwrap();
    let tab_id = Uuid::parse_str(&source.tab_id).unwrap();
    let tab = host.table(catalog, tab_id).await.unwrap();
    let initial = tab.builder_metadata(None, false).await.unwrap();
    assert!(initial.target.is_none());
    let fk = initial
        .relationships
        .iter()
        .find(|fk| fk.target_table == "customers")
        .unwrap();
    assert_eq!(fk.columns.len(), 1);
    assert_eq!(fk.columns[0].source_name, "customer_id");
    assert_eq!(fk.columns[0].target_name, "id");
    let joined = tab.builder_metadata(Some(fk.id), false).await.unwrap();
    assert_eq!(joined.connection_id, target.connection_id);
    assert_eq!(joined.connection_revision, target.connection_revision);
    assert_eq!(joined.database, "datastratum_fixture");
    assert_eq!(joined.role, "ds_reader");
    assert_eq!(joined.source_tab_id, source.tab_id);
    assert_eq!(joined.foreign_key, Some(fk.id));
    let joined_id = Uuid::parse_str(&joined.catalog_id).unwrap();
    let total = field(&joined.source, BuilderSide::Source, "total");
    let total_info = joined
        .source
        .columns
        .iter()
        .find(|c| c.number == total.column)
        .unwrap();
    assert!(total_info.aggregates.contains(&BuilderAggregate::Sum));
    let name = field(joined.target.as_ref().unwrap(), BuilderSide::Target, "name");
    let query = BuilderQuery {
        join: Some(BuilderJoin {
            foreign_key: fk.id,
            kind: BuilderJoinKind::Inner,
        }),
        projections: vec![
            BuilderProjection {
                aggregate: BuilderAggregate::Field,
                field: Some(field(
                    joined.target.as_ref().unwrap(),
                    BuilderSide::Target,
                    "id",
                )),
                alias: Some("customer_id".into()),
            },
            BuilderProjection {
                aggregate: BuilderAggregate::Field,
                field: Some(name),
                alias: Some("customer_name".into()),
            },
            BuilderProjection {
                aggregate: BuilderAggregate::CountRows,
                field: None,
                alias: Some("order_count".into()),
            },
            BuilderProjection {
                aggregate: BuilderAggregate::Sum,
                field: Some(total),
                alias: Some("paid_total".into()),
            },
        ],
        filters: vec![BuilderFilter {
            field: field(&joined.source, BuilderSide::Source, "status"),
            operator: FilterOperator::Eq,
            value: Some(Value::Text("paid".into())),
        }],
        order: vec![
            BuilderSort {
                projection: 4,
                descending: true,
                nulls_first: false,
            },
            BuilderSort {
                projection: 1,
                descending: false,
                nulls_first: false,
            },
        ],
        grouped: true,
        limit: 100,
    };
    let preview = tab.builder_preview(joined_id, query.clone()).await.unwrap();

    // A descriptor from the same relation and role still belongs to exactly one Data tab.
    let sibling = host
        .open_table(catalog, Uuid::new_v4(), "public", "orders")
        .await
        .unwrap();
    let sibling_id = Uuid::parse_str(&sibling.tab_id).unwrap();
    assert!(
        host.open_builder_editor(
            catalog,
            ticket(&host, catalog).await,
            sibling_id,
            joined_id,
            query.clone()
        )
        .await
        .is_err()
    );
    assert!(
        host.open_builder_editor(
            Uuid::new_v4(),
            ticket(&host, catalog).await,
            tab_id,
            joined_id,
            query.clone()
        )
        .await
        .is_err()
    );
    assert!(
        tab.builder_preview(Uuid::parse_str(&initial.catalog_id).unwrap(), query.clone())
            .await
            .is_err()
    );

    let abandoned = ticket(&host, catalog).await;
    host.release_builder_editor(catalog, abandoned)
        .await
        .unwrap();
    assert!(
        host.open_builder_editor(catalog, abandoned, tab_id, joined_id, query.clone())
            .await
            .is_err()
    );
    let request = ticket(&host, catalog).await;
    let (draft, recovered) = tokio::join!(
        host.open_builder_editor(catalog, request, tab_id, joined_id, query.clone()),
        host.open_builder_editor(catalog, request, tab_id, joined_id, query.clone()),
    );
    let draft = draft.unwrap();
    let recovered = recovered.unwrap();
    assert_eq!(draft.editor.editor_id, recovered.editor.editor_id);
    assert_eq!(draft.sql, recovered.sql);
    let mut different = query.clone();
    different.limit = 2;
    assert!(
        host.open_builder_editor(catalog, request, tab_id, joined_id, different)
            .await
            .is_err()
    );
    assert_eq!(draft.sql, preview.sql);
    let labels: Vec<_> = preview
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.native_type.as_str()))
        .collect();
    assert_eq!(
        labels,
        [
            ("customer_id", "bigint"),
            ("customer_name", "text"),
            ("order_count", "bigint"),
            ("paid_total", "numeric")
        ]
    );
    assert_eq!(draft.editor.connection_id, target.connection_id);
    assert_eq!(draft.editor.connection_revision, target.connection_revision);
    assert!(draft.editor.batch.is_none());
    let editor_id = Uuid::parse_str(&draft.editor.editor_id).unwrap();
    assert_ne!(editor_id, tab_id);
    assert!(host.editor(catalog, editor_id).await.is_err());
    assert!(
        host.adopt_builder_editor(catalog, Uuid::new_v4(), editor_id)
            .await
            .is_err()
    );
    let second = ticket(&host, catalog).await;
    let extra = host
        .open_builder_editor(catalog, second, tab_id, joined_id, query.clone())
        .await
        .unwrap();
    host.release_builder_editor(catalog, second).await.unwrap();
    host.release_builder_editor(catalog, second).await.unwrap();
    assert!(
        host.attached_editor(catalog, Uuid::parse_str(&extra.editor.editor_id).unwrap())
            .is_err()
    );
    assert!(
        host.open_builder_editor(catalog, second, tab_id, joined_id, query.clone())
            .await
            .is_err()
    );
    let journal = rusqlite::Connection::open_with_flags(
        state.path().join("activity.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let sql_ops = || {
        journal
            .query_row(
                "SELECT count(*) FROM operation WHERE action='sql'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    assert_eq!(sql_ops(), 0);

    for _ in 0..4 {
        tab.builder_metadata(None, true).await.unwrap();
    }
    assert!(tab.builder_preview(joined_id, query.clone()).await.is_err());
    host.close_table(catalog, tab_id).await.unwrap();
    assert!(tab.builder_preview(joined_id, query.clone()).await.is_err());
    let late = host
        .open_builder_editor(catalog, request, tab_id, joined_id, query)
        .await
        .unwrap();
    assert_eq!(late.editor.editor_id, draft.editor.editor_id);
    assert_eq!(late.sql, draft.sql);
    host.adopt_builder_editor(catalog, request, editor_id)
        .await
        .unwrap();
    host.adopt_builder_editor(catalog, request, editor_id)
        .await
        .unwrap();
    let editor = host.editor(catalog, editor_id).await.unwrap();
    assert_eq!(sql_ops(), 0);
    // The editable SQL draft outlives its originating Data tab.
    let edited = format!("-- Paid order summary\n{}", draft.sql);
    let rows = run(&editor, edited).await;
    assert_eq!(sql_ops(), 1);
    assert_eq!(rows.len(), 100);
    assert!(matches!(
        rows[0].as_slice(),
        [
            Value::Int64(_),
            Value::Text(_),
            Value::Int64(_),
            Value::Decimal(_)
        ]
    ));
    let manual = "SELECT c.id, c.name, count(*), sum(o.total) FROM public.orders o
                  JOIN public.customers c ON o.customer_id = c.id WHERE o.status = 'paid'
                  GROUP BY c.id, c.name ORDER BY 4 DESC NULLS LAST, 1 ASC NULLS LAST LIMIT 100";
    assert_eq!(rows, run(&editor, manual.into()).await);
    execute(&editor, "BEGIN".into()).await;
    host.release_builder_editor(catalog, request).await.unwrap();
    assert_eq!(
        host.editor(catalog, editor_id)
            .await
            .unwrap()
            .peek()
            .transaction,
        EditorTransaction::Active
    );
    execute(&editor, "ROLLBACK".into()).await;
    host.close_editor(catalog, editor_id).await.unwrap();
    host.disconnect(Uuid::parse_str(&target.connection_id).unwrap(), catalog)
        .await
        .unwrap();
}
