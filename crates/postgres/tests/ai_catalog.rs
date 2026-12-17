#![cfg(feature = "fixtures")]

use datastratum_postgres::{Config, Session, administration, ai_context};
use serde_json::Value;
use std::{env, fs, time::Duration};

fn fixture_config() -> Config {
    let password = fs::read_to_string(env::var_os("DS_AI_READER_FILE").unwrap()).unwrap();
    let mut config = Config::new();
    config
        .host("127.0.0.1")
        .port(env::var("DS_AI_PG_PORT").unwrap().parse().unwrap())
        .dbname("catalog_fixture")
        .user("catalog_login")
        .password(password.trim_end())
        .connect_timeout(Duration::from_secs(5));
    config
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL AI catalog fixture"]
async fn metadata_role_and_saved_login_must_both_authorize_each_column() {
    let mut client = Session::connect_loopback_fixture(fixture_config())
        .await
        .unwrap();
    let identity = administration::identity(&mut client).await.unwrap();
    let names = ai_context::catalog::list(&mut client, &identity, "public", "", None, None, 10)
        .await
        .unwrap();
    assert_eq!(names, ["CatalogChild", "CatalogParent"]);
    let table = ai_context::observe_guided(&mut client, &identity, "public", "CatalogChild")
        .await
        .unwrap();
    assert_eq!(
        table
            .columns
            .iter()
            .map(|column| column.name.as_str())
            .collect::<Vec<_>>(),
        ["id", "parent_id"]
    );
    let indexes = ai_context::catalog::indexes(&mut client, &identity, "public", "CatalogChild")
        .await
        .unwrap();
    assert!(indexes.iter().any(|item| item["column"] == "parent_id"));
    assert!(
        !serde_json::to_string(&indexes)
            .unwrap()
            .contains("private_column")
    );
    let usage = ai_context::catalog::index_usage(&mut client, &identity, "public", "CatalogChild")
        .await
        .unwrap();
    for rows in [&indexes, &usage] {
        for private in [
            "private_idx",
            "mixed_private_idx",
            "expression_private_idx",
            "partial_private_idx",
            "include_private_idx",
        ] {
            assert!(
                rows.iter().all(|item| item["name"] != private),
                "disclosed {private}"
            );
        }
    }
    assert_eq!(
        usage.iter().map(|item| &item["name"]).collect::<Vec<_>>(),
        indexes.iter().map(|item| &item["name"]).collect::<Vec<_>>()
    );
    assert!(usage.iter().any(|item| item["name"] == "child_parent_idx"));
    for item in &usage {
        assert_eq!(item.as_object().unwrap().len(), 4);
        for field in ["scans", "tuplesRead", "tuplesFetched"] {
            assert!(item[field].as_str().unwrap().parse::<u64>().is_ok());
        }
    }
    let parent_indexes =
        ai_context::catalog::indexes(&mut client, &identity, "public", "CatalogParent")
            .await
            .unwrap();
    let expression = parent_indexes
        .iter()
        .find(|item| item["name"] == "parent_expression_idx")
        .unwrap();
    assert_eq!(expression.get("column"), Some(&Value::Null));
    let partial = parent_indexes
        .iter()
        .find(|item| item["name"] == "parent_partial_idx")
        .unwrap();
    assert_eq!(partial["partial"], true);
    assert_eq!(partial["column"], "id");
    let parent_usage =
        ai_context::catalog::index_usage(&mut client, &identity, "public", "CatalogParent")
            .await
            .unwrap();
    assert!(
        parent_usage
            .iter()
            .any(|item| item["name"] == "parent_expression_idx")
    );
    assert!(
        parent_usage
            .iter()
            .any(|item| item["name"] == "parent_partial_idx")
    );
    for rows in [&parent_indexes, &parent_usage] {
        let serialized = serde_json::to_string(rows).unwrap();
        assert!(!serialized.contains("31841"));
        assert!(!serialized.contains("31842"));
    }
    for locks in [false, true] {
        assert_eq!(
            ai_context::catalog::activity(&mut client, &identity, locks)
                .await
                .unwrap_err(),
            "The PostgreSQL metadata reader lacks access to activity counters."
        );
    }
    assert_eq!(
        ai_context::catalog::statistics(&mut client, &identity, "public", "CatalogChild", true)
            .await
            .unwrap()["health"]["source"],
        "pg_stat_user_tables"
    );
    let edges = ai_context::explore::keys(
        &mut client,
        &identity,
        "public",
        "CatalogChild",
        &["CatalogChild".into(), "CatalogParent".into()],
    )
    .await
    .unwrap();
    assert_eq!(edges.keys.len(), 1);
    assert_eq!(edges.keys[0].to, "CatalogParent");
    let same_schema =
        ai_context::explore::key_page(&mut client, &identity, "public", "CatalogChild", None, 0, 1)
            .await
            .unwrap();
    assert_eq!(same_schema.keys, edges.keys);
    let restricted = ["CatalogChild".to_owned()];
    let hidden_endpoint = ai_context::explore::key_page(
        &mut client,
        &identity,
        "public",
        "CatalogChild",
        Some(&restricted),
        0,
        1,
    )
    .await
    .unwrap();
    assert!(hidden_endpoint.keys.is_empty());
    assert_eq!(hidden_endpoint.outside, 0);
    client.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL AI catalog fixture with pg_read_all_stats"]
async fn authorized_activity_reports_lock_counters_without_session_details() {
    let config = fixture_config();
    let (holder, holder_connection) = config.connect(tokio_postgres::NoTls).await.unwrap();
    let (waiter, waiter_connection) = config.connect(tokio_postgres::NoTls).await.unwrap();
    let holder_connection = tokio::spawn(holder_connection);
    let waiter_connection = tokio::spawn(waiter_connection);
    let mut observer = Session::connect_loopback_fixture(config).await.unwrap();
    let identity = administration::identity(&mut observer).await.unwrap();
    let lock = 316528411_i64;
    holder
        .query_one("SELECT pg_catalog.pg_advisory_lock($1)", &[&lock])
        .await
        .unwrap();
    let waiter = tokio::spawn(async move {
        waiter
            .query_one(
                "/* fixture-private-query-text */ SELECT pg_catalog.pg_advisory_lock($1)",
                &[&lock],
            )
            .await
    });

    let waiting = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let rows = ai_context::catalog::activity(&mut observer, &identity, true)
                .await
                .unwrap();
            if !rows.is_empty() {
                break rows;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("same-login fixture query must be waiting for a lock");
    let active = ai_context::catalog::activity(&mut observer, &identity, false)
        .await
        .unwrap();
    for (rows, expected_blockers) in [(&waiting, Value::from(1)), (&active, Value::Null)] {
        assert_eq!(rows.len(), 1);
        let item = &rows[0];
        assert_eq!(item.as_object().unwrap().len(), 4);
        assert_eq!(item["state"], "active");
        assert_eq!(item["waitType"], "Lock");
        assert!(
            item["elapsedSeconds"]
                .as_str()
                .unwrap()
                .parse::<u64>()
                .is_ok()
        );
        assert_eq!(item.get("blockingCount"), Some(&expected_blockers));
        assert!(!item.to_string().contains("fixture-private-query-text"));
    }

    assert!(
        holder
            .query_one("SELECT pg_catalog.pg_advisory_unlock($1)", &[&lock])
            .await
            .unwrap()
            .get::<_, bool>(0)
    );
    tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(holder);
    holder_connection.await.unwrap().unwrap();
    waiter_connection.await.unwrap().unwrap();
    observer.close().await.unwrap();
}
