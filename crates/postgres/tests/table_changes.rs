//! Run against the project-owned, disposable PostgreSQL development fixture.
#![cfg(feature = "fixtures")]

use datastratum_core::{TableQuery, Value};
use datastratum_postgres::table::changes::{
    ApplyOutcome, Change, FieldEdit, GuardPoint, MAX_VALUE_BYTES, MutationError, MutationErrorKind,
    apply, prepare,
};
use datastratum_postgres::table::{RowIdentity, Table};
use datastratum_postgres::{Session, TransactionStatus};
use std::future::ready;
#[path = "support/table_fixture.rs"]
mod table_fixture;
use table_fixture::{config, fixture_port, rows, session, with_schema};
#[path = "support/commit_reply.rs"]
mod commit_reply;
use tokio::net::TcpListener;

fn field(column: &str, value: Option<&str>) -> FieldEdit {
    FieldEdit {
        column: column.into(),
        value: value.map(str::to_owned),
    }
}

fn insert(fields: Vec<FieldEdit>) -> Change {
    Change::Insert {
        fields,
        default_values: false,
    }
}
fn id_insert(value: &str) -> Change {
    insert(vec![field("id", Some(value))])
}

fn rollback_error(outcome: ApplyOutcome) -> MutationError {
    match outcome {
        ApplyOutcome::RolledBack(error) => error,
        other => panic!("expected a confirmed rollback, got {other:?}"),
    }
}

async fn identities(table: &Table, pg: &mut Session) -> Vec<RowIdentity> {
    table
        .page(pg, &TableQuery::default(), None)
        .await
        .unwrap()
        .rows
        .into_iter()
        .map(|row| row.identity.expect("native page row identity"))
        .collect()
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn exact_review_runs_quoted_composite_mutations_with_native_defaults_and_nulls() {
    with_schema(|schema| async move {
        let mut writer = session().await;
        let target = format!(r#"{schema}."Record ""set"" table""#);
        let create_table = format!(
            r#"CREATE TABLE {target} (
                tenant int,
                id bigint,
                "Item note" text DEFAULT 'retained default',
                amount numeric(20, 4),
                payload bytea,
                doc jsonb,
                local_day date,
                PRIMARY KEY (tenant, id)
            )"#
        );
        rows(&mut writer, &create_table).await;
        rows(
            &mut writer,
            &format!(r#"INSERT INTO {target} (tenant, id) VALUES (3, 7), (3, 8)"#),
        )
        .await;
        let table = Table::describe(&mut writer, &schema, r#"Record "set" table"#)
            .await
            .unwrap();
        let mut original_rows = identities(&table, &mut writer).await.into_iter();
        let note = "O'Reilly; 42 — bound";

        let changes = vec![
            insert(vec![
                field("tenant", Some("4")),
                field("id", Some("9007199254740993")),
                field("amount", Some("123456789012.3400")),
                field("payload", Some("\\x00ff")),
                field("doc", Some(r#"{"value":9007199254740993}"#)),
                field("local_day", Some("2026-11-25")),
            ]),
            Change::Update {
                original: original_rows.next().unwrap(),
                fields: vec![field("Item note", Some(note)), field("amount", None)],
            },
            Change::Delete {
                original: original_rows.next().unwrap(),
            },
        ];

        let prepared = prepare(&writer, &table, changes).unwrap();

        let update_statement = &prepared.statements()[1];
        assert!(
            update_statement
                .sql()
                .contains(r#""Item note" = $1::pg_catalog.text"#)
        );
        assert!(
            update_statement
                .sql()
                .contains("xmin OPERATOR(pg_catalog.=)")
        );
        assert!(!update_statement.sql().contains(note));
        assert_eq!(update_statement.parameters()[0].value(), Some(note));
        assert_eq!(update_statement.parameters()[1].value(), None);
        assert_eq!(update_statement.parameters()[2].label(), "original tenant");
        assert_eq!(update_statement.parameters()[2].value(), Some("3"));
        assert_eq!(update_statement.parameters()[3].value(), Some("7"));
        assert!(!format!("{:?}", update_statement.parameters()).contains(note));

        let mut guard_points = Vec::new();
        let outcome = apply(&mut writer, prepared, |point| {
            guard_points.push(point);
            ready(true)
        })
        .await;
        assert_eq!(
            outcome,
            ApplyOutcome::Committed {
                affected: vec![1, 1, 1]
            }
        );
        assert_eq!(
            guard_points,
            [
                GuardPoint::Admission,
                GuardPoint::BeforeRow(0),
                GuardPoint::BeforeRow(1),
                GuardPoint::BeforeRow(2),
                GuardPoint::BeforeCommit
            ]
        );

        let select_rows = format!(
            r#"SELECT id, "Item note", amount, payload, doc->>'value', local_day::text
               FROM {target}
               ORDER BY id"#
        );
        assert_eq!(
            rows(&mut writer, &select_rows).await,
            [
                vec![
                    Value::Int64("7".into()),
                    Value::Text(note.into()),
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    Value::Null
                ],
                vec![
                    Value::Int64("9007199254740993".into()),
                    Value::Text("retained default".into()),
                    Value::Decimal("123456789012.3400".into()),
                    Value::Bytes(vec![0, 255]),
                    Value::Text("9007199254740993".into()),
                    Value::Text("2026-11-25".into())
                ]
            ]
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn stale_row_conflicts_rollback_earlier_changes_and_refresh_only_on_request() {
    with_schema(|schema| async move {
        let mut writer = session().await;
        let mut other_session = session().await;
        let target = format!("{schema}.notes");
        rows(
            &mut writer,
            &format!("CREATE TABLE {target} (id int PRIMARY KEY, note text)"),
        )
        .await;
        rows(
            &mut writer,
            &format!("INSERT INTO {target} VALUES (1, 'first'), (2, 'before')"),
        )
        .await;
        let table = Table::describe(&mut writer, &schema, "notes")
            .await
            .unwrap();
        let original = identities(&table, &mut writer).await;

        let prepared = prepare(
            &writer,
            &table,
            vec![
                Change::Delete {
                    original: original[0].clone(),
                },
                Change::Update {
                    original: original[1].clone(),
                    fields: vec![field("note", Some("proposed"))],
                },
            ],
        )
        .unwrap();
        rows(
            &mut other_session,
            &format!("UPDATE {target} SET note = 'concurrent' WHERE id = 2"),
        )
        .await;
        let outcome = apply(&mut writer, prepared, |_| ready(true)).await;
        let error = rollback_error(outcome);
        assert!(error.is_conflict());
        assert_eq!(error.index, Some(1));
        assert_eq!(error.affected, Some(0));
        assert_eq!(
            rows(
                &mut other_session,
                &format!("SELECT note FROM {target} ORDER BY id")
            )
            .await,
            [
                vec![Value::Text("first".into())],
                vec![Value::Text("concurrent".into())]
            ]
        );

        let refreshed = table
            .current_row(&mut writer, &original[1])
            .await
            .unwrap()
            .unwrap();
        assert_ne!(refreshed.identity.unwrap().xmin, original[1].xmin);
        assert_eq!(refreshed.values[1], Value::Text("concurrent".into()));
        rows(
            &mut other_session,
            &format!("DELETE FROM {target} WHERE id = 2"),
        )
        .await;
        assert!(
            table
                .current_row(&mut writer, &original[1])
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(writer.transaction_status(), TransactionStatus::Idle);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn constraints_and_invalid_native_inputs_rollback_with_redacted_sqlstate() {
    with_schema(|schema| async move {
        let mut writer = session().await;
        let target = format!("{schema}.limited");
        let create_table = format!(
            "CREATE TABLE {target} (
                id int PRIMARY KEY,
                marker text UNIQUE DEFERRABLE INITIALLY DEFERRED,
                short varchar(3)
            )"
        );
        rows(&mut writer, &create_table).await;
        let table = Table::describe(&mut writer, &schema, "limited")
            .await
            .unwrap();
        let marker = "synthetic-private-marker";
        for (second_insert, expected_state, expected_index) in [
            (
                insert(vec![field("id", Some("2")), field("marker", Some(marker))]),
                "23505",
                None,
            ),
            (insert(vec![field("id", Some(marker))]), "22P02", Some(1)),
            (
                insert(vec![field("id", Some("2")), field("short", Some(marker))]),
                "22001",
                Some(1),
            ),
        ] {
            let first_insert = insert(vec![field("id", Some("1")), field("marker", Some(marker))]);
            let prepared = prepare(&writer, &table, vec![first_insert, second_insert]).unwrap();
            let ApplyOutcome::RolledBack(error) =
                apply(&mut writer, prepared, |_| ready(true)).await
            else {
                panic!("expected confirmed rollback")
            };
            assert_eq!(error.sqlstate.as_deref(), Some(expected_state));
            assert_eq!(error.index, expected_index);
            assert!(!format!("{error:?}/{error}").contains(marker));
            assert_eq!(
                rows(&mut writer, &format!("SELECT count(*) FROM {target}")).await,
                [vec![Value::Int64("0".into())]]
            );
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn explicit_default_insert_validation_and_ambiguous_relations() {
    with_schema(|schema| async move {
        let mut writer = session().await;
        let target = format!("{schema}.generated");
        let create_table = format!(
            "CREATE TABLE {target} (
                id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
                note text DEFAULT 'initial',
                computed integer GENERATED ALWAYS AS (length(note)) STORED
            )"
        );
        rows(&mut writer, &create_table).await;
        let table = Table::describe(&mut writer, &schema, "generated")
            .await
            .unwrap();
        for (change, expected_error) in [
            (insert(vec![]), MutationErrorKind::InvalidChange),
            (
                Change::Insert {
                    fields: vec![field("note", Some("with default"))],
                    default_values: true,
                },
                MutationErrorKind::InvalidChange,
            ),
            (
                insert(vec![field("id", Some("1"))]),
                MutationErrorKind::InvalidChange,
            ),
            (
                insert(vec![field("computed", Some("1"))]),
                MutationErrorKind::InvalidChange,
            ),
            (
                insert(vec![field("no such column", Some("1"))]),
                MutationErrorKind::InvalidChange,
            ),
            (
                insert(vec![field("note", Some("a")), field("note", Some("b"))]),
                MutationErrorKind::InvalidChange,
            ),
            (
                insert(vec![FieldEdit {
                    column: "note".into(),
                    value: Some("a".repeat(MAX_VALUE_BYTES + 1)),
                }]),
                MutationErrorKind::Limits,
            ),
        ] {
            assert_eq!(
                prepare(&writer, &table, vec![change]).err().unwrap().kind,
                expected_error
            );
        }
        let default_insert = Change::Insert {
            fields: vec![],
            default_values: true,
        };
        let plan = prepare(&writer, &table, vec![default_insert]).unwrap();
        assert!(
            plan.statements()[0]
                .sql()
                .contains(" DEFAULT VALUES RETURNING ")
        );
        assert!(plan.statements()[0].parameters().is_empty());
        assert_eq!(
            apply(&mut writer, plan, |_| ready(true)).await,
            ApplyOutcome::Committed { affected: vec![1] }
        );
        assert_eq!(
            rows(&mut writer, &format!("SELECT * FROM {target}")).await,
            [vec![
                Value::Int64("1".into()),
                Value::Text("initial".into()),
                Value::Int64("7".into())
            ]]
        );
        for (table_name, ddl) in [
            ("no_key", format!("CREATE TABLE {schema}.no_key (id int)")),
            (
                "nullable_key",
                format!("CREATE TABLE {schema}.nullable_key (id int UNIQUE)"),
            ),
            (
                "editable_view",
                format!("CREATE VIEW {schema}.editable_view AS SELECT id FROM {target}"),
            ),
            (
                "partial_key",
                format!("CREATE TABLE {schema}.partial_key (id int NOT NULL)"),
            ),
        ] {
            rows(&mut writer, &ddl).await;
            if table_name == "partial_key" {
                let create_index = format!(
                    "CREATE UNIQUE INDEX partial_positive ON {schema}.partial_key (id)
                     WHERE id > 0"
                );
                rows(&mut writer, &create_index).await;
            }
            let relation = Table::describe(&mut writer, &schema, table_name)
                .await
                .unwrap();
            assert_eq!(
                prepare(&writer, &relation, vec![id_insert("1")])
                    .err()
                    .unwrap()
                    .kind,
                MutationErrorKind::Unsupported
            );
        }
        rows(
            &mut writer,
            &format!("CREATE DOMAIN {schema}.label AS text"),
        )
        .await;
        rows(
            &mut writer,
            &format!("CREATE TABLE {schema}.custom (id int PRIMARY KEY, label {schema}.label)"),
        )
        .await;
        let domain_table = Table::describe(&mut writer, &schema, "custom")
            .await
            .unwrap();
        assert_eq!(
            prepare(
                &writer,
                &domain_table,
                vec![insert(vec![field("label", Some("text"))])]
            )
            .err()
            .unwrap()
            .kind,
            MutationErrorKind::Unsupported
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn session_identity_schema_drift_and_veto_cannot_commit() {
    with_schema(|schema| async move {
        let mut writer = session().await;
        let mut other_session = session().await;
        let target = format!("{schema}.pinned");
        rows(
            &mut writer,
            &format!("CREATE TABLE {target} (id int PRIMARY KEY, note text)"),
        )
        .await;
        rows(
            &mut writer,
            &format!("INSERT INTO {target} VALUES (1, 'retained')"),
        )
        .await;
        let table = Table::describe(&mut writer, &schema, "pinned")
            .await
            .unwrap();
        let other_table = Table::describe(&mut other_session, &schema, "pinned")
            .await
            .unwrap();
        let other_identity = identities(&other_table, &mut other_session).await.remove(0);
        assert_eq!(
            prepare(
                &writer,
                &table,
                vec![Change::Delete {
                    original: other_identity
                }]
            )
            .err()
            .unwrap()
            .kind,
            MutationErrorKind::InvalidIdentity
        );
        assert_eq!(
            prepare(&other_session, &table, vec![id_insert("2")])
                .err()
                .unwrap()
                .kind,
            MutationErrorKind::TargetChanged
        );
        let plan = prepare(&writer, &table, vec![id_insert("2")]).unwrap();
        let outcome = apply(&mut other_session, plan, |_| ready(true)).await;
        let ApplyOutcome::Rejected(error) = outcome else {
            panic!("expected the reviewed connection to be rejected, got {outcome:?}");
        };
        assert_eq!(error.kind, MutationErrorKind::TargetChanged);
        for veto in [
            GuardPoint::Admission,
            GuardPoint::BeforeRow(1),
            GuardPoint::BeforeCommit,
        ] {
            let plan = prepare(&writer, &table, vec![id_insert("2"), id_insert("3")]).unwrap();
            let outcome = apply(&mut writer, plan, |point| ready(point != veto)).await;
            let error = match outcome {
                ApplyOutcome::Rejected(error) | ApplyOutcome::RolledBack(error) => error,
                other => panic!("expected the guard to stop the batch, got {other:?}"),
            };
            assert_eq!(error.kind, MutationErrorKind::GuardRejected);
            assert_eq!(
                rows(&mut other_session, &format!("SELECT id FROM {target}")).await,
                [vec![Value::Int64("1".into())]]
            );
        }
        let plan = prepare(&writer, &table, vec![id_insert("2")]).unwrap();
        rows(
            &mut other_session,
            &format!("ALTER TABLE {target} ADD COLUMN changed boolean"),
        )
        .await;
        let outcome = apply(&mut writer, plan, |_| ready(true)).await;
        assert_eq!(
            rollback_error(outcome).kind,
            MutationErrorKind::TargetChanged
        );
        assert_eq!(
            rows(&mut other_session, &format!("SELECT id FROM {target}")).await,
            [vec![Value::Int64("1".into())]]
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn column_grants_revocation_and_row_level_policy_are_enforced() {
    with_schema(|schema| async move {
        let mut admin = session().await;
        let target = format!("{schema}.guarded");
        for sql in [
            format!("CREATE TABLE {target} (id int PRIMARY KEY, note text, restricted text)"),
            format!("INSERT INTO {target} VALUES (1, 'original', 'fixed')"),
            format!("GRANT USAGE ON SCHEMA {schema} TO ds_writer"),
            format!("GRANT SELECT, INSERT (id, note), UPDATE (note) ON {target} TO ds_writer"),
        ] {
            rows(&mut admin, &sql).await;
        }
        let mut writer = session().await;
        rows(&mut writer, "SET ROLE ds_writer").await;
        let table = Table::describe(&mut writer, &schema, "guarded")
            .await
            .unwrap();
        let original = identities(&table, &mut writer).await.remove(0);
        for change in [
            Change::Update {
                original: original.clone(),
                fields: vec![field("restricted", Some("forbidden"))],
            },
            Change::Delete {
                original: original.clone(),
            },
        ] {
            assert_eq!(
                prepare(&writer, &table, vec![change]).err().unwrap().kind,
                MutationErrorKind::PermissionDenied
            );
        }

        let reviewed_changes = prepare(
            &writer,
            &table,
            vec![Change::Update {
                original,
                fields: vec![field("note", Some("column grant"))],
            }],
        )
        .unwrap();
        assert_eq!(
            apply(&mut writer, reviewed_changes, |_| ready(true)).await,
            ApplyOutcome::Committed { affected: vec![1] }
        );

        let reviewed_changes = prepare(&writer, &table, vec![id_insert("2")]).unwrap();
        rows(
            &mut admin,
            &format!("REVOKE INSERT (id, note) ON {target} FROM ds_writer"),
        )
        .await;
        let outcome = apply(&mut writer, reviewed_changes, |_| ready(true)).await;
        assert!(matches!(
            rollback_error(outcome).kind,
            MutationErrorKind::TargetChanged | MutationErrorKind::PermissionDenied
        ));
        for sql in [
            format!("GRANT INSERT (id, note) ON {target} TO ds_writer"),
            format!("ALTER TABLE {target} ENABLE ROW LEVEL SECURITY"),
            format!("CREATE POLICY can_view ON {target} FOR SELECT TO ds_writer USING (true)"),
            format!(
                "CREATE POLICY can_insert ON {target} FOR INSERT TO ds_writer WITH CHECK (id < 10)"
            ),
        ] {
            rows(&mut admin, &sql).await;
        }
        let table = Table::describe(&mut writer, &schema, "guarded")
            .await
            .unwrap();
        let reviewed_changes =
            prepare(&writer, &table, vec![id_insert("2"), id_insert("11")]).unwrap();
        let outcome = apply(&mut writer, reviewed_changes, |_| ready(true)).await;
        let error = rollback_error(outcome);
        assert_eq!(error.kind, MutationErrorKind::PermissionDenied);
        assert_eq!(error.sqlstate.as_deref(), Some("42501"));
        assert_eq!(error.index, Some(1));
        assert_eq!(
            rows(
                &mut admin,
                &format!("SELECT id, note, restricted FROM {target}")
            )
            .await,
            [vec![
                Value::Int64("1".into()),
                Value::Text("column grant".into()),
                Value::Text("fixed".into())
            ]]
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn mid_batch_acl_change_vetoes_commit_and_dropped_writer_aborts_before_commit() {
    with_schema(|schema| async move {
        let mut admin = session().await;
        let target = format!("{schema}.interrupted");
        for sql in [
            format!("CREATE TABLE {target} (id int PRIMARY KEY, note text)"),
            format!("GRANT USAGE ON SCHEMA {schema} TO ds_writer"),
            format!("GRANT SELECT, INSERT, UPDATE (note) ON {target} TO ds_writer"),
        ] {
            rows(&mut admin, &sql).await;
        }
        let mut writer = session().await;
        rows(&mut writer, "SET ROLE ds_writer").await;
        let table = Table::describe(&mut writer, &schema, "interrupted")
            .await
            .unwrap();

        let revoke_access = format!("REVOKE UPDATE (note) ON {target} FROM ds_writer");

        let observer = tokio::sync::Mutex::new(admin);
        let plan = prepare(&writer, &table, vec![id_insert("1"), id_insert("2")]).unwrap();
        let outcome = apply(&mut writer, plan, |point| {
            let (observer, revoke_access) = (&observer, &revoke_access);
            async move {
                if point == GuardPoint::BeforeRow(1) {
                    rows(&mut *observer.lock().await, revoke_access).await;
                }
                true
            }
        })
        .await;
        assert_eq!(
            rollback_error(outcome).kind,
            MutationErrorKind::TargetChanged
        );
        let table = Table::describe(&mut writer, &schema, "interrupted")
            .await
            .unwrap();

        let backend_rows = rows(&mut writer, "SELECT pg_backend_pid()").await;
        let [Value::Int64(backend_pid)] = backend_rows[0].as_slice() else {
            panic!("fixture writer PID");
        };
        let terminate_writer = format!(
            "SELECT pg_terminate_backend({}, 3000)",
            backend_pid.parse::<i32>().unwrap()
        );
        let plan = prepare(&writer, &table, vec![id_insert("1"), id_insert("2")]).unwrap();
        let outcome = apply(&mut writer, plan, |point| {
            let (observer, terminate_writer) = (&observer, &terminate_writer);
            async move {
                if point == GuardPoint::BeforeRow(1) {
                    rows(&mut *observer.lock().await, terminate_writer).await;
                }
                true
            }
        })
        .await;
        assert!(matches!(outcome, ApplyOutcome::Aborted(_)));
        assert_eq!(writer.transaction_status(), TransactionStatus::Unknown);
        assert_eq!(
            rows(
                &mut observer.into_inner(),
                &format!("SELECT count(*) FROM {target}")
            )
            .await,
            [vec![Value::Int64("0".into())]]
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn renamed_schema_cannot_dispatch_a_reviewed_insert_into_another_table() {
    with_schema(|reviewed_schema| async move {
        with_schema(|alternate_schema| async move {
            let mut writer = session().await;
            let mut admin = session().await;
            for schema in [&reviewed_schema, &alternate_schema] {
                let create_table = format!(
                    "CREATE TABLE {schema}.items (
                        id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY
                    )"
                );
                rows(&mut admin, &create_table).await;
            }
            let table = Table::describe(&mut writer, &reviewed_schema, "items")
                .await
                .unwrap();
            let plan = prepare(
                &writer,
                &table,
                vec![
                    id_insert("10"),
                    Change::Insert {
                        fields: vec![],
                        default_values: true,
                    },
                ],
            )
            .unwrap();
            let swap_schema_names = [
                "BEGIN".to_owned(),
                format!("ALTER SCHEMA {reviewed_schema} RENAME TO {reviewed_schema}_park"),
                format!("ALTER SCHEMA {alternate_schema} RENAME TO {reviewed_schema}"),
                format!("ALTER SCHEMA {reviewed_schema}_park RENAME TO {alternate_schema}"),
                "COMMIT".to_owned(),
            ];
            let observer = tokio::sync::Mutex::new(admin);
            let outcome = apply(&mut writer, plan, |point| {
                let (observer, swap_schema_names) = (&observer, &swap_schema_names);
                async move {
                    if point == GuardPoint::BeforeRow(1) {
                        let mut admin = observer.lock().await;
                        for sql in swap_schema_names {
                            rows(&mut admin, sql).await;
                        }
                    }
                    true
                }
            })
            .await;
            let error = rollback_error(outcome);
            assert_eq!(error.kind, MutationErrorKind::TargetChanged);
            assert_eq!(error.index, Some(1));
            let mut admin = observer.into_inner();
            for schema in [&reviewed_schema, &alternate_schema] {
                assert_eq!(
                    rows(&mut admin, &format!("SELECT count(*) FROM {schema}.items")).await,
                    [vec![Value::Int64("0".into())]]
                );
                // A PostgreSQL sequence does not roll back. Remaining unused proves
                // the default was never evaluated on the substituted destination.
                assert_eq!(
                    rows(
                        &mut admin,
                        &format!("SELECT is_called FROM {schema}.items_id_seq")
                    )
                    .await,
                    [vec![Value::Bool(false)]]
                );
            }
        })
        .await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn lost_commit_acknowledgement_retires_session_and_verifies_once_separately() {
    with_schema(|schema| async move {
        let mut observer = session().await;
        let target = format!("{schema}.durable");
        rows(
            &mut observer,
            &format!("CREATE TABLE {target} (id int PRIMARY KEY)"),
        )
        .await;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let proxy = tokio::spawn(commit_reply::drop_commit_reply(listener, fixture_port()));
        let mut writer = Session::connect_loopback_fixture(config(port))
            .await
            .unwrap();
        let table = Table::describe(&mut writer, &schema, "durable")
            .await
            .unwrap();
        let plan = prepare(&writer, &table, vec![id_insert("9")]).unwrap();
        let outcome = apply(&mut writer, plan, |_| ready(true)).await;
        proxy.await.unwrap().unwrap();
        let ApplyOutcome::CommitUnknown(error) = outcome else {
            panic!("expected an unknown commit outcome, got {outcome:?}");
        };
        assert_eq!(error.kind, MutationErrorKind::CommitUnknown);
        assert_eq!(writer.transaction_status(), TransactionStatus::Unknown);
        assert!(writer.operation().is_err());
        assert_eq!(
            rows(&mut observer, &format!("SELECT id FROM {target}")).await,
            [vec![Value::Int64("9".into())]]
        );
    })
    .await;
}

async fn backend(session: &mut Session) -> String {
    match rows(session, "SELECT pg_catalog.pg_backend_pid()").await[0].as_slice() {
        [Value::Int64(pid)] => pid.clone(),
        other => panic!("backend pid: {other:?}"),
    }
}

async fn waits_on_a_lock(watch: &mut Session, pid: &str) -> bool {
    rows(
        watch,
        &format!(
            "SELECT count(*) FROM pg_catalog.pg_stat_activity
             WHERE pid = {pid} AND state = 'active' AND wait_event_type = 'Lock'"
        ),
    )
    .await
        == [vec![Value::Int64("1".into())]]
}

/// Sixth pass. The settle of an abandoned statement asks the server to cancel it only for
/// a Data tab read. A Data tab's session also runs the staged-edit Apply, so both are
/// abandoned here on a session that has just read a page.
///
/// The Apply is abandoned while its `INSERT` waits on another transaction. No cancel
/// reaches it: its backend goes on waiting. When the other transaction ends, the settle
/// rolls the abandoned transaction back and the close is confirmed. Nothing is committed.
///
/// The page read is abandoned while it waits on a table lock. The cancel reaches it: the
/// session ends and its close is confirmed while the lock is still held.
#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn an_abandoned_apply_gets_no_cancel_and_an_abandoned_page_read_gets_one() {
    use std::time::{Duration, Instant};
    with_schema(|schema| async move {
        let mut observer = session().await;
        let mut watch = session().await;
        let target = format!("{schema}.kept");
        rows(
            &mut observer,
            &format!("CREATE TABLE {target} (id int PRIMARY KEY)"),
        )
        .await;

        let mut writer = session().await;
        let pid = backend(&mut writer).await;
        let table = Table::describe(&mut writer, &schema, "kept").await.unwrap();
        table
            .page(&mut writer, &TableQuery::default(), None)
            .await
            .unwrap();
        rows(&mut observer, "BEGIN").await;
        rows(&mut observer, &format!("INSERT INTO {target} VALUES (9)")).await;
        let plan = prepare(&writer, &table, vec![id_insert("9")]).unwrap();
        let abandoned = tokio::time::timeout(
            Duration::from_millis(500),
            apply(&mut writer, plan, |_| ready(true)),
        )
        .await;
        assert!(abandoned.is_err(), "the Apply did not wait: {abandoned:?}");
        assert!(writer.operation().is_err(), "the session was not retired");
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(
                waits_on_a_lock(&mut watch, &pid).await,
                "the abandoned Apply was cancelled or its session ended"
            );
        }
        rows(&mut observer, "ROLLBACK").await;
        writer.close().await.unwrap();
        assert!(
            rows(&mut watch, &format!("SELECT id FROM {target}"))
                .await
                .is_empty(),
            "the abandoned Apply committed"
        );

        let mut reader = session().await;
        let pid = backend(&mut reader).await;
        let table = Table::describe(&mut reader, &schema, "kept").await.unwrap();
        rows(&mut observer, "BEGIN").await;
        rows(
            &mut observer,
            &format!("LOCK TABLE {target} IN ACCESS EXCLUSIVE MODE"),
        )
        .await;
        let abandoned = tokio::time::timeout(
            Duration::from_millis(500),
            table.page(&mut reader, &TableQuery::default(), None),
        )
        .await;
        assert!(abandoned.is_err(), "the page read did not wait");
        let asked = Instant::now();
        reader.close().await.unwrap();
        assert!(
            asked.elapsed() < Duration::from_secs(1),
            "the close waited {:?}",
            asked.elapsed()
        );
        assert!(
            !waits_on_a_lock(&mut watch, &pid).await,
            "the abandoned page read still waits on the lock"
        );
        rows(&mut observer, "ROLLBACK").await;
        observer.close().await.unwrap();
        watch.close().await.unwrap();
    })
    .await;
}
