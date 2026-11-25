//! PostgreSQL and SQLite integration through the same workbench entry points as the native commands.
use super::*;
use datastratum_application::{connection::connect_from_environment, table::TableDataError};
use datastratum_core::{
    OperationState, Row, TableApplyState, TableEditRequest, TableFieldEdit, TableQuery,
};
use std::{collections::BTreeSet, future::Future, time::Duration};
use tokio::time::{sleep, timeout};

struct Fixture {
    host: Workbench,
    directory: tempfile::TempDir,
    catalog: Uuid,
    connection: Uuid,
}

impl Fixture {
    async fn open() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let host = Workbench::new(Some((
            ConnectionMode::LoopbackFixture,
            directory.path().into(),
        )));
        let WorkbenchContext::Connected { target } = host.context(false).await.unwrap() else {
            panic!("expected a connected fixture catalog");
        };
        assert_eq!(target.database, "datastratum_fixture");
        Self {
            host,
            directory,
            catalog: Uuid::parse_str(&target.session_id).unwrap(),
            connection: Uuid::parse_str(&target.connection_id).unwrap(),
        }
    }

    fn leases(&self) -> BTreeSet<Uuid> {
        fs::read_dir(self.directory.path().join("activity.sqlite.sessions"))
            .unwrap()
            .map(Result::unwrap)
            .filter_map(|entry| Uuid::parse_str(entry.file_name().to_str()?).ok())
            .collect()
    }

    async fn disconnect(&self) {
        self.host
            .disconnect(self.connection, self.catalog)
            .await
            .unwrap();
        assert!(self.leases().is_empty());
    }
}

#[tokio::test]
#[ignore = "requires the DataStratum development PostgreSQL fixture"]
async fn open_and_follow_redelivery_share_one_session_and_stay_closed() {
    let fixture = Fixture::open().await;
    let host = &fixture.host;
    let catalog = fixture.catalog;
    let abandoned = Uuid::new_v4();
    assert_eq!(
        host.close_table_request(catalog, abandoned).await.unwrap(),
        None
    );
    assert!(
        host.open_table(catalog, abandoned, "public", "orders")
            .await
            .is_err()
    );
    assert_eq!(fixture.leases(), BTreeSet::from([catalog]));
    let open_id = Uuid::new_v4();
    let (first, duplicate) = tokio::join!(
        host.open_table(catalog, open_id, "public", "orders"),
        host.open_table(catalog, open_id, "public", "orders"),
    );
    let source = first.unwrap();
    assert_eq!(duplicate.unwrap().tab_id, source.tab_id);
    let tab_id = Uuid::parse_str(&source.tab_id).unwrap();
    assert_eq!(fixture.leases(), BTreeSet::from([catalog, tab_id]));
    assert!(
        host.open_table(catalog, open_id, "public", "customers")
            .await
            .is_err()
    );

    let tab = host.table(catalog, tab_id).await.unwrap();
    let browse = TableQuery {
        limit: 1,
        ..TableQuery::default()
    };
    let first_page = tab
        .page(Uuid::new_v4(), browse.clone(), None)
        .await
        .unwrap();
    let row = Uuid::parse_str(&first_page.rows[0].row_id).unwrap();
    let cursor = Uuid::parse_str(first_page.next_cursor.as_ref().unwrap()).unwrap();
    let fk = source
        .foreign_keys
        .iter()
        .find(|f| f.target_table == "customers")
        .unwrap()
        .id;
    assert!(
        host.follow(catalog, open_id, tab_id, row, fk, 10)
            .await
            .is_err()
    );
    let follow_id = Uuid::new_v4();
    let (first, duplicate) = tokio::join!(
        host.follow(catalog, follow_id, tab_id, row, fk, 10),
        host.follow(catalog, follow_id, tab_id, row, fk, 10),
    );
    let destination = first.unwrap().unwrap();
    let duplicate = duplicate.unwrap().unwrap();
    assert_eq!(duplicate.table.tab_id, destination.table.tab_id);
    assert_eq!(duplicate.query, destination.query);
    let related_id = Uuid::parse_str(&destination.table.tab_id).unwrap();
    assert_eq!(
        fixture.leases(),
        BTreeSet::from([catalog, tab_id, related_id])
    );
    assert!(
        host.follow(catalog, follow_id, tab_id, row, fk, 3)
            .await
            .is_err()
    );
    assert!(
        host.open_table(catalog, follow_id, "public", "customers")
            .await
            .is_err()
    );

    // The first response has been lost. A fresh follow would now fail because paging evicts row IDs.
    tab.page(Uuid::new_v4(), browse, Some(cursor))
        .await
        .unwrap();
    assert!(tab.foreign_target(row, fk).await.is_err());
    let retry = host
        .follow(catalog, follow_id, tab_id, row, fk, 10)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retry.table.tab_id, destination.table.tab_id);
    assert_eq!(retry.query, destination.query);
    // A renderer that lost the reply can release the destination using only its request ID.
    assert_eq!(
        host.close_table_request(catalog, follow_id).await.unwrap(),
        None
    );
    assert!(host.table(catalog, related_id).await.is_err());
    assert!(
        host.follow(catalog, follow_id, tab_id, row, fk, 10)
            .await
            .is_err()
    );
    assert_eq!(host.close_table(catalog, tab_id).await.unwrap(), None);
    assert!(
        host.open_table(catalog, open_id, "public", "orders")
            .await
            .is_err()
    );
    assert_eq!(fixture.leases(), BTreeSet::from([catalog]));
    fixture.disconnect().await;
}

#[tokio::test]
#[ignore = "requires the DataStratum development PostgreSQL fixture"]
async fn a_failed_close_retains_the_observed_terminal_outcome_until_cleanup_succeeds() {
    let fixture = Fixture::open().await;
    let opened = fixture
        .host
        .open_table(fixture.catalog, Uuid::new_v4(), "public", "orders")
        .await
        .unwrap();
    let id = Uuid::parse_str(&opened.tab_id).unwrap();
    let db = fixture.directory.path().join("activity.sqlite");
    let journal = Journal::open(&db).unwrap();
    let fault = rusqlite::Connection::open(&db).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER fixture_miss_terminal BEFORE UPDATE OF state ON operation
        WHEN OLD.action = 'table_browse' AND NEW.state = 'completed'
        BEGIN SELECT RAISE(ABORT, 'private fixture fault'); END",
        )
        .unwrap();
    let request = Uuid::new_v4();
    let page = {
        let tab = fixture.host.table(fixture.catalog, id).await.unwrap();
        tab.page(
            request,
            TableQuery {
                limit: 1,
                ..TableQuery::default()
            },
            None,
        )
        .await
    };
    assert!(matches!(page, Err(TableDataError::Audit)));
    assert_eq!(
        journal.current(request).unwrap(),
        Some(OperationState::Running)
    );
    assert!(fixture.host.close_table(fixture.catalog, id).await.is_err());
    assert!(fixture.leases().contains(&id));

    // Now the outcome can be recorded but the session lease registry is temporarily busy.
    fault
        .execute_batch("DROP TRIGGER fixture_miss_terminal")
        .unwrap();
    let registry = fs::File::options()
        .read(true)
        .write(true)
        .open(
            fixture
                .directory
                .path()
                .join("activity.sqlite.sessions/registry.lock"),
        )
        .unwrap();
    registry.try_lock().unwrap();
    assert!(fixture.host.close_table(fixture.catalog, id).await.is_err());
    assert_eq!(
        journal.current(request).unwrap(),
        Some(OperationState::Completed)
    );
    assert!(fixture.leases().contains(&id));
    drop(registry);

    assert_eq!(
        fixture.host.close_table(fixture.catalog, id).await.unwrap(),
        None
    );
    assert!(!fixture.leases().contains(&id));
    assert!(fixture.host.table(fixture.catalog, id).await.is_err());
    assert_eq!(
        journal
            .events(request)
            .unwrap()
            .into_iter()
            .map(|e| e.state)
            .collect::<Vec<_>>(),
        [
            OperationState::Queued,
            OperationState::Running,
            OperationState::Completed
        ]
    );
    fixture.disconnect().await;
}

async fn sql(session: &mut Session, query: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    session
        .operation()
        .unwrap()
        .run(query, &[], PageLimits::default(), |event| {
            if let Event::Page(page) = event {
                rows.extend(page.rows);
            }
            ready(Ok(()))
        })
        .await
        .unwrap();
    rows
}

async fn in_development_schema<Fut: Future<Output = ()> + Send + 'static>(
    case: impl FnOnce(String) -> Fut,
) {
    let (mut admin, _) = connect_from_environment(ConnectionMode::LoopbackFixture)
        .await
        .unwrap();
    assert_eq!(
        sql(
            &mut admin,
            "SELECT current_database()::text, target FROM ds_fixture_control.identity"
        )
        .await,
        [vec![
            Value::Text("datastratum_fixture".into()),
            Value::Text("development".into())
        ]]
    );
    let schema = format!("ds_table_lifecycle_{}", Uuid::new_v4().simple());
    sql(&mut admin, &format!("CREATE SCHEMA {schema}")).await;
    let result = tokio::spawn(case(schema.clone())).await;
    // The schema is unique to this test. Clean it even if an assertion inside the case failed.
    sql(&mut admin, &format!("DROP SCHEMA {schema} CASCADE")).await;
    if let Err(error) = result {
        std::panic::resume_unwind(error.into_panic());
    }
}

#[tokio::test]
#[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
async fn a_confirmed_open_failure_can_retry_the_same_request_after_the_table_appears() {
    in_development_schema(|schema| async move {
        let fixture = Fixture::open().await;
        let host = &fixture.host;
        let catalog = fixture.catalog;
        let request = Uuid::new_v4();
        assert!(
            host.open_table(catalog, request, &schema, "notes")
                .await
                .is_err()
        );
        // A failed request still binds its original payload. 'orders' already exists.
        assert!(
            host.open_table(catalog, request, "public", "orders")
                .await
                .is_err()
        );
        assert_eq!(fixture.leases(), BTreeSet::from([catalog]));

        let (mut owner, _) = connect_from_environment(ConnectionMode::LoopbackFixture)
            .await
            .unwrap();
        sql(
            &mut owner,
            &format!("CREATE TABLE {schema}.notes(id integer PRIMARY KEY)"),
        )
        .await;
        sql(
            &mut owner,
            &format!("INSERT INTO {schema}.notes(id) VALUES (19)"),
        )
        .await;
        let opened = host
            .open_table(catalog, request, &schema, "notes")
            .await
            .unwrap();
        assert_eq!((&opened.schema, opened.name.as_str()), (&schema, "notes"));
        let tab = Uuid::parse_str(&opened.tab_id).unwrap();
        let page = host
            .table(catalog, tab)
            .await
            .unwrap()
            .page(Uuid::new_v4(), TableQuery::default(), None)
            .await
            .unwrap();
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].values, [Value::Int64("19".into())]);
        let replay = host
            .open_table(catalog, request, &schema, "notes")
            .await
            .unwrap();
        assert_eq!(replay.tab_id, opened.tab_id);
        assert_eq!(fixture.leases(), BTreeSet::from([catalog, tab]));
        assert_eq!(
            host.close_table_request(catalog, request).await.unwrap(),
            None
        );
        fixture.disconnect().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
async fn a_lost_database_connection_preserves_its_close_warning_on_redelivery() {
    in_development_schema(|schema| async move {
        let (mut observer, _) = connect_from_environment(ConnectionMode::LoopbackFixture)
            .await
            .unwrap();
        sql(
            &mut observer,
            &format!(
                "CREATE VIEW {schema}.who_am_i AS SELECT pg_catalog.pg_backend_pid() AS backend"
            ),
        )
        .await;
        let fixture = Fixture::open().await;
        let request = Uuid::new_v4();
        let opened = fixture
            .host
            .open_table(fixture.catalog, request, &schema, "who_am_i")
            .await
            .unwrap();
        let id = Uuid::parse_str(&opened.tab_id).unwrap();
        let tab = fixture.host.table(fixture.catalog, id).await.unwrap();
        let read = Uuid::new_v4();
        let page = tab.page(read, TableQuery::default(), None).await.unwrap();
        assert_eq!(page.rows.len(), 1);
        let [Value::Int64(pid)] = page.rows[0].values.as_slice() else {
            panic!("expected a single backend PID");
        };
        let pid: i32 = pid.parse().unwrap();
        // The PID was returned by this tab through its unique view. Terminate only that one
        // development-fixture connection, constrained to this database and role.
        let terminated = sql(
            &mut observer,
            &format!(
                "SELECT pg_catalog.pg_terminate_backend(pid, 5000)
            FROM pg_catalog.pg_stat_activity WHERE pid={pid} AND pid<>pg_catalog.pg_backend_pid()
            AND datname=pg_catalog.current_database() AND usename=current_user"
            ),
        )
        .await;
        assert_eq!(terminated, [vec![Value::Bool(true)]]);
        let warning = fixture
            .host
            .close_table(fixture.catalog, id)
            .await
            .unwrap()
            .expect("the vanished PostgreSQL session could not acknowledge the close");
        assert!(!warning.is_empty());
        assert!(!fixture.leases().contains(&id));
        assert_eq!(
            fixture
                .host
                .close_table(fixture.catalog, id)
                .await
                .unwrap()
                .as_ref(),
            Some(&warning)
        );
        assert_eq!(
            fixture
                .host
                .close_table_request(fixture.catalog, request)
                .await
                .unwrap()
                .as_ref(),
            Some(&warning)
        );
        assert!(
            fixture
                .host
                .open_table(fixture.catalog, request, &schema, "who_am_i")
                .await
                .is_err()
        );
        let journal = Journal::open(&fixture.directory.path().join("activity.sqlite")).unwrap();
        assert_eq!(
            journal.current(read).unwrap(),
            Some(OperationState::Completed)
        );
        fixture.disconnect().await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
async fn a_review_prepared_before_a_retired_read_cannot_dispatch() {
    in_development_schema(retire_with_review).await;
}

async fn retire_with_review(schema: String) {
    let (mut observer, _) = connect_from_environment(ConnectionMode::LoopbackFixture)
        .await
        .unwrap();
    let name = format!("{schema}.notes");
    sql(
        &mut observer,
        &format!("CREATE TABLE {name}(id integer PRIMARY KEY)"),
    )
    .await;
    let fixture = Fixture::open().await;
    let opened = fixture
        .host
        .open_table(fixture.catalog, Uuid::new_v4(), &schema, "notes")
        .await
        .unwrap();
    let id = Uuid::parse_str(&opened.tab_id).unwrap();
    let tab = fixture.host.table(fixture.catalog, id).await.unwrap();
    let draft = tab
        .stage(
            0,
            TableEditRequest::Insert {
                change_id: Uuid::new_v4().to_string(),
                fields: vec![TableFieldEdit {
                    column: 1,
                    value: Some("71".into()),
                }],
                default_values: false,
            },
        )
        .await
        .unwrap();
    let review = Uuid::parse_str(&tab.review(draft.version).await.unwrap().id).unwrap();
    let journal = Journal::open(&fixture.directory.path().join("activity.sqlite")).unwrap();
    sql(&mut observer, "BEGIN").await;
    sql(
        &mut observer,
        &format!("LOCK TABLE {name} IN ACCESS EXCLUSIVE MODE"),
    )
    .await;
    let read = Uuid::new_v4();
    let reading = tokio::spawn({
        let tab = tab.clone();
        async move { tab.page(read, TableQuery::default(), None).await }
    });
    let waiter = format!(
        "SELECT EXISTS(SELECT FROM pg_catalog.pg_locks
        WHERE relation = '{name}'::regclass AND mode = 'AccessShareLock' AND NOT granted)"
    );
    timeout(Duration::from_secs(8), async {
        while sql(&mut observer, &waiter).await != [vec![Value::Bool(true)]] {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("read actually reached the locked PostgreSQL table");
    assert_eq!(
        journal.current(read).unwrap(),
        Some(OperationState::Running)
    );
    fixture
        .host
        .attached_table(fixture.catalog, id)
        .unwrap()
        .cancel(read)
        .unwrap();
    let interrupted = timeout(Duration::from_secs(8), reading)
        .await
        .expect("cancelled read finished")
        .unwrap();
    assert!(matches!(interrupted, Err(TableDataError::Interrupted)));
    sql(&mut observer, "ROLLBACK").await;
    assert_eq!(
        journal.current(read).unwrap(),
        Some(OperationState::Cancelled)
    );

    let outcome = tab.apply(review).await;
    assert!(
        match outcome {
            Err(TableDataError::Closed | TableDataError::Stale) => true,
            Ok(receipt) => receipt.state == TableApplyState::Rejected,
            Err(_) => false,
        },
        "a retired session must reject an old review before dispatch"
    );
    assert!(
        tab.receipt(review)
            .is_none_or(|r| r.state == TableApplyState::Rejected)
    );
    assert_eq!(
        sql(&mut observer, &format!("SELECT count(*) FROM {name}")).await,
        [vec![Value::Int64("0".into())]]
    );
    assert_eq!(tab.draft().await.changes.len(), 1);
    assert_eq!(
        fixture.host.close_table(fixture.catalog, id).await.unwrap(),
        None
    );
    fixture.disconnect().await;
}
