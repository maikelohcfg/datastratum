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
