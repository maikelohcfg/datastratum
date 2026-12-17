use datastratum_mysql::{CatalogFailure, Family, MysqlConnection};
use std::{env, fs, path::PathBuf};

#[tokio::test]
#[ignore = "requires a verified-TLS MySQL or MariaDB fixture with the AI catalog tables"]
async fn metadata_reads_use_exact_visible_objects_and_structural_data() {
    let root = PathBuf::from(env::var_os("DS_TABLE_ROOT").unwrap());
    let port = env::var("DS_TABLE_PORT").unwrap().parse().unwrap();
    let family = match env::var("DS_TABLE_FAMILY").unwrap().as_str() {
        "mysql" => Family::Mysql,
        "mariadb" => Family::Mariadb,
        other => panic!("unsupported fixture family {other}"),
    };
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let secret = fs::read_to_string(root.join("reader")).unwrap();
    let mut client = MysqlConnection::connect_for_editor(
        family,
        "127.0.0.1",
        port,
        "datastratum_fixture",
        "ds_profile_reader",
        secret.trim_end().as_bytes(),
        Some(&ca),
    )
    .await
    .unwrap();
    let original = client.ai_catalog_authority().unwrap().clone();
    assert!(original.account().starts_with("ds_profile_reader@"));
    client.start_ai_catalog_read().await.unwrap();
    let table = client
        .ai_catalog_object("CatalogChild")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(table.name, "CatalogChild");
    assert!(
        client
            .ai_catalog_object("catalogchild")
            .await
            .unwrap()
            .is_none()
    );
    let indexes = client.ai_catalog_indexes(&table.name).await.unwrap();
    assert!(indexes.iter().any(|item| item["column"] == "parent_id"));
    assert_eq!(
        client
            .ai_catalog_index_page(&table.name, 1, 1)
            .await
            .unwrap(),
        indexes[1..2]
    );
    let edges = client.ai_catalog_relationships(&table.name).await.unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0]["to"]["name"], "CatalogParent");
    assert_eq!(edges[0]["fromColumn"], "parent_id");
    let restricted = vec![table.name.clone()];
    assert!(
        client
            .ai_catalog_relationship_page(&table.name, Some(&restricted), 0, 1)
            .await
            .unwrap()
            .is_empty()
    );
    let allowed = vec![table.name.clone(), "CatalogParent".to_owned()];
    assert_eq!(
        client
            .ai_catalog_relationship_page(&table.name, Some(&allowed), 0, 1)
            .await
            .unwrap(),
        edges
    );
    assert_eq!(
        client.ai_catalog_statistics(&table.name).await.unwrap()["source"],
        "information_schema.tables"
    );
    assert_eq!(
        client
            .ai_catalog_activity(&original)
            .await
            .unwrap_err()
            .kind,
        CatalogFailure::Gone
    );
    let mut dedicated = MysqlConnection::connect_for_editor(
        family,
        "127.0.0.1",
        port,
        "datastratum_fixture",
        "ds_profile_reader",
        secret.trim_end().as_bytes(),
        Some(&ca),
    )
    .await
    .unwrap();
    assert!(
        dedicated
            .ai_catalog_authority()
            .unwrap()
            .same_reader(&original)
    );
    assert!(
        dedicated
            .ai_catalog_activity(&original)
            .await
            .unwrap()
            .is_empty()
    );
    match dedicated.ai_catalog_lock_waits().await {
        Ok(value) => {
            assert_eq!(value["scope"], "selected_database");
            assert_eq!(value["waitEdges"], "0");
        }
        Err(error) => assert!(matches!(
            error.kind,
            CatalogFailure::Denied | CatalogFailure::Unavailable
        )),
    }
    client
        .confirm_ai_catalog_authority(&original)
        .await
        .unwrap();
    let projection = serde_json::to_string(&(indexes, edges)).unwrap();
    assert!(!projection.contains("private-default"));
    client.close().await.unwrap();
    dedicated.close().await.unwrap();
}
