//! Run against the project-owned, disposable PostgreSQL development fixture.
#![cfg(feature = "fixtures")]

use datastratum_postgres::table::{MovementIdentity, Table};
#[path = "support/table_fixture.rs"]
mod table_fixture;
use table_fixture::{rows, session, with_schema};

async fn identity(schema: &str, name: &str) -> MovementIdentity {
    let mut reader = session().await;
    let table = Table::describe(&mut reader, schema, name).await.unwrap();
    rows(
        &mut reader,
        "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY",
    )
    .await;
    let identity = table.movement_identity(&mut reader).await.unwrap();
    rows(&mut reader, "ROLLBACK").await;
    identity
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn movement_identity_reports_foreign_keys_that_rewrite_other_tables() {
    with_schema(|schema| async move {
        let mut owner = session().await;
        for statement in [
            "CREATE TABLE {s}.parent (id BIGINT PRIMARY KEY, code TEXT NOT NULL UNIQUE, region INT NOT NULL, part INT NOT NULL, UNIQUE (region, part))",
            "CREATE TABLE {s}.cascade_child (id BIGINT PRIMARY KEY, code TEXT CONSTRAINT follows_code REFERENCES {s}.parent(code) ON UPDATE CASCADE)",
            "CREATE TABLE {s}.cleared_child (id BIGINT PRIMARY KEY, region INT, part INT, CONSTRAINT clears_pair FOREIGN KEY (part, region) REFERENCES {s}.parent(part, region) ON UPDATE SET NULL)",
            "CREATE TABLE {s}.kept_child (id BIGINT PRIMARY KEY, parent BIGINT REFERENCES {s}.parent ON UPDATE RESTRICT ON DELETE CASCADE)",
        ] {
            rows(&mut owner, &statement.replace("{s}", &schema)).await;
        }
        let first = identity(&schema, "parent").await;
        let references = first
            .update_references
            .iter()
            .map(|reference| {
                (
                    reference.constraint.as_str(),
                    reference.table.as_str(),
                    reference.action,
                    reference.columns.clone(),
                )
            })
            .collect::<Vec<_>>();
        // Referenced columns keep the foreign key's order. NO ACTION and RESTRICT are omitted.
        assert_eq!(
            references,
            [
                (
                    "follows_code",
                    "cascade_child",
                    "CASCADE",
                    vec!["code".to_owned()]
                ),
                (
                    "clears_pair",
                    "cleared_child",
                    "SET NULL",
                    vec!["part".to_owned(), "region".into()]
                ),
            ]
        );
        assert!(
            first
                .update_references
                .iter()
                .all(|reference| reference.schema == schema)
        );
        assert!(identity(&schema, "kept_child").await.update_references.is_empty());

        // A change between review and apply changes the revision.
        rows(
            &mut owner,
            &format!("ALTER TABLE {schema}.cascade_child DROP CONSTRAINT follows_code"),
        )
        .await;
        let second = identity(&schema, "parent").await;
        assert_eq!(second.update_references.len(), 1);
        assert_eq!(second.physical, first.physical);
        assert_ne!(second.revision, first.revision);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn partition_clones_of_foreign_keys_are_listed_once_and_kept_per_referenced_partition() {
    with_schema(|schema| async move {
        let mut owner = session().await;
        for statement in [
            "CREATE TABLE {s}.parent (id BIGINT PRIMARY KEY, code TEXT NOT NULL UNIQUE)",
            "CREATE TABLE {s}.spread (id BIGINT, code TEXT CONSTRAINT spread_follows REFERENCES {s}.parent(code) ON UPDATE CASCADE) PARTITION BY RANGE (id)",
            "CREATE TABLE {s}.spread_a PARTITION OF {s}.spread FOR VALUES FROM (0) TO (100)",
            "CREATE TABLE {s}.spread_b PARTITION OF {s}.spread FOR VALUES FROM (100) TO (200)",
            "CREATE TABLE {s}.spread_c PARTITION OF {s}.spread FOR VALUES FROM (200) TO (300)",
            "CREATE TABLE {s}.ranged (id BIGINT PRIMARY KEY) PARTITION BY RANGE (id)",
            "CREATE TABLE {s}.ranged_low PARTITION OF {s}.ranged FOR VALUES FROM (0) TO (100)",
            "CREATE TABLE {s}.ranged_high PARTITION OF {s}.ranged FOR VALUES FROM (100) TO (200)",
            "CREATE TABLE {s}.pointer (id BIGINT PRIMARY KEY, ranged BIGINT CONSTRAINT pointer_follows REFERENCES {s}.ranged ON UPDATE SET NULL)",
        ] {
            rows(&mut owner, &statement.replace("{s}", &schema)).await;
        }
        // Each partition of the referencing table holds a clone of the key
        // with the same referenced table. Only the partitioned table counts.
        let parent = identity(&schema, "parent").await;
        let listed = parent
            .update_references
            .iter()
            .map(|reference| (reference.constraint.as_str(), reference.table.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(listed, [("spread_follows", "spread")]);
        // A key to a partitioned table is cloned for each referenced
        // partition. A partition as the target still finds the reference.
        for partition in ["ranged_low", "ranged_high"] {
            let target = identity(&schema, partition).await;
            let [reference] = target.update_references.as_slice() else {
                panic!("{partition}: {:?}", target.update_references.len());
            };
            assert_eq!(
                (
                    reference.table.as_str(),
                    reference.action,
                    reference.columns.as_slice()
                ),
                ("pointer", "SET NULL", ["id".to_owned()].as_slice()),
                "{partition}"
            );
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn foreign_keys_to_stored_generated_columns_are_reported_with_the_generated_column() {
    with_schema(|schema| async move {
        let mut owner = session().await;
        // PostgreSQL accepts a unique stored generated column as a referenced
        // key, and an update of `a` cascades through `b`.
        for statement in [
            "CREATE TABLE {s}.gp (id BIGINT PRIMARY KEY, a INT, b INT GENERATED ALWAYS AS (a*2) STORED UNIQUE)",
            "CREATE TABLE {s}.gc (id BIGINT PRIMARY KEY, b2 INT CONSTRAINT gc_follows REFERENCES {s}.gp(b) ON UPDATE CASCADE)",
            "INSERT INTO {s}.gp (id, a) VALUES (1, 1)",
            "INSERT INTO {s}.gc VALUES (10, 2)",
            "UPDATE {s}.gp SET a = 5",
        ] {
            rows(&mut owner, &statement.replace("{s}", &schema)).await;
        }
        let cascaded = rows(&mut owner, &format!("SELECT b2::text FROM {schema}.gc")).await;
        assert_eq!(format!("{cascaded:?}"), format!("{:?}", [vec![datastratum_core::Value::Text("10".into())]]));
        let mut reader = session().await;
        let table = Table::describe(&mut reader, &schema, "gp").await.unwrap();
        let generated = table
            .columns
            .iter()
            .map(|column| (column.name.as_str(), column.generated))
            .collect::<Vec<_>>();
        assert_eq!(generated, [("id", false), ("a", false), ("b", true)]);
        let found = identity(&schema, "gp").await;
        let [reference] = found.update_references.as_slice() else {
            panic!("{:?}", found.update_references.len());
        };
        assert_eq!(reference.columns, ["b"]);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn movement_identity_uses_the_restart_stable_system_identifier() {
    with_schema(|schema| async move {
        let mut owner = session().await;
        rows(
            &mut owner,
            &format!("CREATE TABLE {schema}.stable (id BIGINT PRIMARY KEY)"),
        )
        .await;
        let first = identity(&schema, "stable").await;
        assert!(
            first
                .physical
                .starts_with(datastratum_postgres::table::SYSTEM_IDENTITY)
        );
        assert_eq!(identity(&schema, "stable").await.physical, first.physical);
        // DS_RESTART_IDENTITY_FILE lets a fixture run compare the identity of a
        // fixed table across a server restart.
        if let Ok(path) = std::env::var("DS_RESTART_IDENTITY_FILE") {
            let mut owner = session().await;
            rows(
                &mut owner,
                "CREATE TABLE IF NOT EXISTS public.ds_restart_identity (id BIGINT PRIMARY KEY)",
            )
            .await;
            let current = identity("public", "ds_restart_identity").await.physical;
            match std::fs::read_to_string(&path) {
                Ok(saved) => assert_eq!(saved, current),
                Err(_) => std::fs::write(&path, current).unwrap(),
            }
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture; briefly revokes pg_control_system() from PUBLIC"]
async fn roles_that_may_not_read_the_system_identifier_get_a_marked_identity() {
    with_schema(|schema| async move {
        let role = format!("{schema}_limited");
        let mut owner = session().await;
        for statement in [
            format!("CREATE TABLE {schema}.limited (id BIGINT PRIMARY KEY)"),
            format!("CREATE ROLE {role} NOLOGIN"),
            format!("GRANT USAGE ON SCHEMA {schema} TO {role}"),
            format!("GRANT SELECT ON {schema}.limited TO {role}"),
        ] {
            rows(&mut owner, &statement).await;
        }
        let system = identity(&schema, "limited").await.physical;
        let mut reader = session().await;
        rows(
            &mut reader,
            "REVOKE EXECUTE ON FUNCTION pg_catalog.pg_control_system() FROM PUBLIC",
        )
        .await;
        rows(&mut reader, &format!("SET ROLE {role}")).await;
        let table = Table::describe(&mut reader, &schema, "limited")
            .await
            .unwrap();
        rows(
            &mut reader,
            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY",
        )
        .await;
        let limited = table.movement_identity(&mut reader).await;
        rows(&mut reader, "ROLLBACK").await;
        rows(&mut reader, "RESET ROLE").await;
        rows(
            &mut reader,
            "GRANT EXECUTE ON FUNCTION pg_catalog.pg_control_system() TO PUBLIC",
        )
        .await;
        rows(&mut reader, &format!("DROP OWNED BY {role}")).await;
        rows(&mut reader, &format!("DROP ROLE {role}")).await;
        let limited = limited.unwrap().physical;
        assert!(system.starts_with(datastratum_postgres::table::SYSTEM_IDENTITY));
        assert!(limited.starts_with(datastratum_postgres::table::START_IDENTITY));
        assert_ne!(limited, system);
    })
    .await;
}

/// PostgreSQL 18 sets attnotnull for a NOT VALID NOT NULL constraint although
/// earlier rows can still be NULL. The customer transfer must refuse such a
/// source instead of failing on a NULL part way. Older servers have no such
/// constraint and refuse the nullable column directly.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture; run on 16 and on 18"]
async fn customer_transfer_refuses_unvalidated_not_null_columns() {
    with_schema(|schema| async move {
        let mut owner = session().await;
        let version = match &rows(&mut owner, "SHOW server_version_num").await[0][0] {
            datastratum_core::Value::Text(text) => text.parse::<u32>().unwrap(),
            other => panic!("server version {other:?}"),
        };
        for table in ["checked", "unchecked"] {
            let name = if table == "checked" { "TEXT NOT NULL" } else { "TEXT" };
            rows(&mut owner, &format!(
                "CREATE TABLE {schema}.{table} (id BIGINT PRIMARY KEY, name {name}, email TEXT NOT NULL UNIQUE,
                   credit_limit NUMERIC(24,8) NOT NULL, joined_at TIMESTAMPTZ NOT NULL, notes TEXT, phone TEXT)"
            )).await;
        }
        rows(&mut owner, &format!(
            "INSERT INTO {schema}.unchecked VALUES (1,NULL,'a@example.test',1,'2026-01-01Z',NULL,NULL)"
        )).await;
        if version >= 180000 {
            rows(&mut owner, &format!(
                "ALTER TABLE {schema}.unchecked ADD CONSTRAINT name_present NOT NULL name NOT VALID"
            )).await;
        }
        for (table, accepted) in [("checked", true), ("unchecked", false)] {
            let oid = match &rows(
                &mut owner,
                &format!("SELECT '{schema}.{table}'::regclass::oid::text"),
            )
            .await[0][0]
            {
                datastratum_core::Value::Text(text) => text.parse::<u32>().unwrap(),
                other => panic!("oid {other:?}"),
            };
            let mut reader = session().await;
            let result = datastratum_postgres::transfer::begin(&mut reader, &schema, table, oid).await;
            match (accepted, result) {
                (true, Ok(_)) => (),
                (false, Err(error)) => assert!(
                    error.message.contains("column definitions"),
                    "{}", error.message
                ),
                (_, Ok(_)) => panic!("{table} was accepted"),
                (_, Err(error)) => panic!("{table}: {}", error.message),
            }
        }
    })
    .await;
}
