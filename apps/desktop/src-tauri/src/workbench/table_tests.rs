use super::*;
use datastratum_core::{FilterOperator, TableEditRequest, TableQuery};

#[tokio::test]
#[ignore = "requires the restricted DataStratum PostgreSQL fixture reader"]
async fn selected_table_pages_and_follows_the_real_fk_in_an_independent_tab() {
    let directory = tempfile::tempdir().unwrap();
    let workbench = Workbench::new(Some((
        ConnectionMode::LoopbackFixture,
        directory.path().into(),
    )));
    let WorkbenchContext::Connected { target } = workbench.context(false).await.unwrap() else {
        panic!("expected connected PostgreSQL fixture");
    };
    let catalog = Uuid::parse_str(&target.session_id).unwrap();
    assert_eq!(target.database, "datastratum_fixture");
    let catalog_page = workbench
        .objects(&target.session_id, "public", None, 500, false)
        .await
        .unwrap();
    let selected = catalog_page
        .objects
        .iter()
        .find(|obj| obj.name == "orders")
        .unwrap();
    assert!(
        workbench
            .open_table(Uuid::new_v4(), Uuid::new_v4(), "public", &selected.name)
            .await
            .is_err()
    );
    assert!(
        workbench
            .open_table(catalog, Uuid::new_v4(), "public", "missing; SELECT 1")
            .await
            .is_err()
    );
    let source = workbench
        .open_table(
            catalog,
            Uuid::new_v4(),
            &catalog_page.schema,
            &selected.name,
        )
        .await
        .unwrap();
    let source_id = Uuid::parse_str(&source.tab_id).unwrap();
    assert_ne!(source_id, catalog);
    assert_eq!(source.connection_id, target.connection_id);
    assert_eq!(source.connection_revision, target.connection_revision);
    assert_eq!(source.role, "ds_reader");
    assert!(!source.can_insert && !source.can_update && !source.can_delete);
    assert!(source.read_only_reason.is_some());
    let fk = source
        .foreign_keys
        .iter()
        .find(|fk| fk.target_schema == "public" && fk.target_table == "customers")
        .unwrap();
    let source_fk = source
        .columns
        .iter()
        .position(|col| col.number == fk.columns[0])
        .unwrap();
    let tab = workbench.table(catalog, source_id).await.unwrap();
    let browse = TableQuery {
        limit: 1,
        ..TableQuery::default()
    };
    let first = tab
        .page(Uuid::new_v4(), browse.clone(), None)
        .await
        .unwrap();
    assert_eq!(first.rows.len(), 1);
    assert!(first.has_more);
    let source_row = Uuid::parse_str(&first.rows[0].row_id).unwrap();
    let referenced = first.rows[0].values[source_fk].clone();
    let next = Uuid::parse_str(first.next_cursor.as_ref().unwrap()).unwrap();
    assert!(
        workbench
            .follow(
                Uuid::new_v4(),
                Uuid::new_v4(),
                source_id,
                source_row,
                fk.id,
                10
            )
            .await
            .is_err()
    );
    assert!(
        workbench
            .follow(
                catalog,
                Uuid::new_v4(),
                source_id,
                Uuid::new_v4(),
                fk.id,
                10
            )
            .await
            .is_err()
    );
    assert!(
        tab.stage(
            0,
            TableEditRequest::Delete {
                row_id: source_row.to_string()
            }
        )
        .await
        .is_err()
    );
    let relation = workbench
        .follow(catalog, Uuid::new_v4(), source_id, source_row, fk.id, 10)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(relation.table.name, "customers");
    assert_eq!(relation.table.role, "ds_reader");
    assert_eq!(relation.table.connection_id, target.connection_id);
    let destination_id = Uuid::parse_str(&relation.table.tab_id).unwrap();
    assert_ne!(destination_id, source_id);
    assert_ne!(destination_id, catalog);
    assert_eq!(relation.query.filters.len(), 1);
    assert_eq!(relation.query.filters[0].operator, FilterOperator::Eq);
    assert_eq!(relation.query.filters[0].value.as_ref(), Some(&referenced));
    let destination = workbench.table(catalog, destination_id).await.unwrap();
    assert!(
        destination
            .page(Uuid::new_v4(), browse.clone(), Some(next))
            .await
            .is_err()
    );
    let second = tab.page(Uuid::new_v4(), browse, Some(next)).await.unwrap();
    assert_ne!(first.rows[0].values[0], second.rows[0].values[0]);
    let leases = directory.path().join("activity.sqlite.sessions");
    assert!(leases.join(&source.tab_id).is_file());
    assert!(leases.join(&relation.table.tab_id).is_file());
    workbench.close_table(catalog, source_id).await.unwrap();
    assert!(!leases.join(&source.tab_id).exists());
    assert!(workbench.table(catalog, source_id).await.is_err());
    assert!(
        tab.page(Uuid::new_v4(), TableQuery::default(), None)
            .await
            .is_err()
    );
    // Closing the original physical session leaves the followed table's real
    // connection usable. Its bound lookup matches the selected source FK.
    let actual = destination
        .page(Uuid::new_v4(), relation.query, None)
        .await
        .unwrap();
    assert_eq!(actual.rows.len(), 1);
    assert_eq!(actual.rows[0].values[0], referenced);
    assert!(!actual.has_more);
    workbench
        .disconnect(Uuid::parse_str(&target.connection_id).unwrap(), catalog)
        .await
        .unwrap();
    assert!(workbench.table(catalog, destination_id).await.is_err());
    assert!(
        destination
            .page(Uuid::new_v4(), TableQuery::default(), None)
            .await
            .is_err()
    );
    assert!(!leases.join(&relation.table.tab_id).exists());
    assert!(!leases.join(catalog.to_string()).exists());
    assert_eq!(
        workbench.context(false).await.unwrap(),
        WorkbenchContext::Disconnected
    );
}
