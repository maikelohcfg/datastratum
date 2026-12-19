//! Native application entry points with project-owned PostgreSQL and a private activity journal.

use super::*;
use crate::connection::{ConnectionMode, connect_from_environment};
use datastratum_activity::Journal;
use datastratum_core::{Row, TableEditRequest, TableFieldEdit, Value};
use datastratum_postgres::{Config, Event, PageLimits};
use std::future::{Future, ready};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::net::TcpListener;

#[path = "../../../postgres/tests/support/commit_reply.rs"]
mod commit_reply;

struct Fixture {
    schema: String,
    connection: Uuid,
    directory: tempfile::TempDir,
    activity: Activity,
}

async fn direct() -> Session {
    connect_from_environment(ConnectionMode::LoopbackFixture)
        .await
        .unwrap()
        .0
}

async fn rows(session: &mut Session, sql: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    session
        .operation()
        .unwrap()
        .run(sql, &[], PageLimits::default(), |event| {
            if let Event::Page(page) = event {
                rows.extend(page.rows);
            }
            ready(Ok(()))
        })
        .await
        .unwrap();
    rows
}

async fn fixture<Fut: Future<Output = ()> + Send + 'static>(case: impl FnOnce(Fixture) -> Fut) {
    let mut owner = direct().await;
    assert_eq!(
        rows(&mut owner, "SELECT target FROM ds_fixture_control.identity").await,
        [vec![Value::Text("development".into())]]
    );
    let schema = format!("ds_app_change_{}", Uuid::new_v4().simple());
    rows(&mut owner, &format!("CREATE SCHEMA {schema}")).await;
    let directory = tempfile::tempdir().unwrap();
    let activity = Activity::new(Journal::open(&directory.path().join("activity.sqlite")).unwrap());
    let result = tokio::spawn(case(Fixture {
        schema: schema.clone(),
        connection: Uuid::new_v4(),
        directory,
        activity,
    }))
    .await;
    rows(&mut owner, &format!("DROP SCHEMA {schema} CASCADE")).await;
    if let Err(error) = result {
        std::panic::resume_unwind(error.into_panic());
    }
}

impl Fixture {
    fn owner(&self, revision: u32, guard: Option<EditorGuard>) -> TableOwner {
        TableOwner {
            connection: self.connection,
            revision,
            activity: self.activity.clone(),
            actor: Actor::Desktop,
            guard,
        }
    }

    async fn tab(&self, name: &str) -> Arc<TableTab> {
        TableTab::open(direct().await, self.owner(7, None), &self.schema, name)
            .await
            .unwrap()
    }

    fn events(&self, id: Uuid) -> Vec<OperationState> {
        Journal::open(&self.directory.path().join("activity.sqlite"))
            .unwrap()
            .events(id)
            .unwrap()
            .into_iter()
            .map(|event| event.state)
            .collect()
    }
}

fn fields(edits: &[(i16, Option<&str>)]) -> Vec<TableFieldEdit> {
    edits
        .iter()
        .map(|(column, value)| TableFieldEdit {
            column: *column,
            value: value.map(str::to_owned),
        })
        .collect()
}

fn insert(edits: &[(i16, Option<&str>)]) -> TableEditRequest {
    TableEditRequest::Insert {
        change_id: Uuid::new_v4().to_string(),
        fields: fields(edits),
        default_values: false,
    }
}

fn defaults() -> TableEditRequest {
    TableEditRequest::Insert {
        change_id: Uuid::new_v4().to_string(),
        fields: vec![],
        default_values: true,
    }
}

async fn wait_for(tab: &TableTab, id: Uuid, state: TableApplyState) -> TableApplyReceipt {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(receipt) = tab.receipt(id)
                && receipt.state == state
            {
                return receipt;
            }
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
    })
    .await
    .expect("native terminal receipt")
}

async fn with_lost_reply() -> (Session, tokio::task::JoinHandle<std::io::Result<()>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let fixture_port = std::env::var("PGPORT").unwrap().parse().unwrap();
    let fault = tokio::spawn(commit_reply::drop_commit_reply(listener, fixture_port));
    let mut config = Config::new();
    config
        .host("127.0.0.1")
        .port(port)
        .dbname("datastratum_fixture")
        .user(std::env::var("PGUSER").unwrap())
        .password(std::env::var("PGPASSWORD").unwrap())
        .connect_timeout(Duration::from_secs(3));
    (
        Session::connect_loopback_fixture(config).await.unwrap(),
        fault,
    )
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn stale_versions_and_concurrent_or_dropped_callers_issue_one_approved_batch() {
    fixture(|fixture| async move {
        let target = format!("{}.notes", fixture.schema);
        let mut observer = direct().await;
        let create_table = format!(
            "CREATE TABLE {target} (
                id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
                note text DEFAULT 'preset'
            )"
        );
        rows(&mut observer, &create_table).await;

        let tab = fixture.tab("notes").await;

        let defaults_draft = tab.stage(0, defaults()).await.unwrap();

        let old_review_id =
            Uuid::parse_str(&tab.review(defaults_draft.version).await.unwrap().id).unwrap();
        assert!(matches!(
            tab.stage(0, insert(&[(1, Some("22"))])).await,
            Err(TableDataError::Stale)
        ));
        let complete_draft = tab
            .stage(
                defaults_draft.version,
                insert(&[(1, Some("22")), (2, None)]),
            )
            .await
            .unwrap();
        assert!(matches!(
            tab.apply(old_review_id).await,
            Err(TableDataError::Stale)
        ));
        let review = tab.review(complete_draft.version).await.unwrap();
        assert_eq!(
            review.id,
            tab.review(complete_draft.version).await.unwrap().id
        );
        assert!(
            review.statements[0]
                .sql
                .contains(" DEFAULT VALUES RETURNING ")
        );
        assert_eq!(review.statements[1].parameters[1].value, None);
        let review_id = Uuid::parse_str(&review.id).unwrap();

        rows(&mut observer, "BEGIN").await;
        rows(
            &mut observer,
            &format!("LOCK TABLE {target} IN ACCESS EXCLUSIVE MODE"),
        )
        .await;
        let first_caller = tokio::spawn({
            let tab = tab.clone();
            async move { tab.apply(review_id).await }
        });
        wait_for(&tab, review_id, TableApplyState::Applying).await;
        let duplicate_receipt = tokio::time::timeout(Duration::from_secs(2), tab.apply(review_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(duplicate_receipt.state, TableApplyState::Applying);
        first_caller.abort();
        assert!(first_caller.await.is_err());
        rows(&mut observer, "ROLLBACK").await;

        let terminal_receipt = wait_for(&tab, review_id, TableApplyState::Committed).await;
        assert_eq!(terminal_receipt.affected_rows, ["1", "1"]);
        assert!(terminal_receipt.audit_recorded);
        assert_eq!(
            tab.apply(review_id).await.unwrap().state,
            TableApplyState::Committed
        );
        assert_eq!(
            rows(
                &mut observer,
                &format!("SELECT id, note FROM {target} ORDER BY id")
            )
            .await,
            [
                vec![Value::Int64("1".into()), Value::Text("preset".into())],
                vec![Value::Int64("22".into()), Value::Null]
            ]
        );
        assert!(tab.draft().await.changes.is_empty());
        assert_eq!(
            fixture.events(review_id),
            [
                OperationState::Queued,
                OperationState::Running,
                OperationState::Completed
            ]
        );
        assert!(fixture.events(old_review_id).is_empty());
        tab.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn originals_are_tab_bound_and_conflict_rebase_requires_another_review() {
    fixture(|fixture| async move {
        let target = format!("{}.notes", fixture.schema);
        let mut observer = direct().await;
        rows(
            &mut observer,
            &format!("CREATE TABLE {target} (id int PRIMARY KEY, note text)"),
        )
        .await;
        rows(
            &mut observer,
            &format!("INSERT INTO {target} VALUES (1, 'before')"),
        )
        .await;

        let tab = fixture.tab("notes").await;
        let other_tab = fixture.tab("notes").await;
        let row_id = tab
            .page(Uuid::new_v4(), TableQuery::default(), None)
            .await
            .unwrap()
            .rows
            .remove(0)
            .row_id;
        assert!(matches!(
            other_tab
                .stage(
                    0,
                    TableEditRequest::Delete {
                        row_id: row_id.clone()
                    }
                )
                .await,
            Err(TableDataError::Stale)
        ));

        let original_draft = tab
            .stage(
                0,
                TableEditRequest::Update {
                    row_id: row_id.clone(),
                    fields: fields(&[(2, Some("reviewed"))]),
                },
            )
            .await
            .unwrap();
        let conflicted_review_id =
            Uuid::parse_str(&tab.review(original_draft.version).await.unwrap().id).unwrap();
        rows(
            &mut observer,
            &format!("UPDATE {target} SET note = 'concurrent' WHERE id = 1"),
        )
        .await;
        let receipt = tab.apply(conflicted_review_id).await.unwrap();
        assert_eq!(receipt.state, TableApplyState::Conflict);
        assert!(receipt.audit_recorded && receipt.current_read);
        assert_eq!(receipt.change_id.as_deref(), Some(row_id.as_str()));
        assert_eq!(
            receipt.current_row.unwrap()[1],
            Value::Text("concurrent".into())
        );
        assert!(receipt.current_version.is_some());
        assert!(matches!(
            tab.rebase(original_draft.version, Uuid::new_v4()).await,
            Err(TableDataError::Stale)
        ));
        let rebased_draft = tab
            .rebase(original_draft.version, conflicted_review_id)
            .await
            .unwrap();
        assert!(rebased_draft.version > original_draft.version);
        assert_eq!(
            rebased_draft.changes[0].original.as_ref().unwrap()[1],
            Value::Text("concurrent".into())
        );
        assert_eq!(
            tab.apply(conflicted_review_id).await.unwrap().state,
            TableApplyState::Conflict
        );
        let replacement_review_id =
            Uuid::parse_str(&tab.review(rebased_draft.version).await.unwrap().id).unwrap();
        assert_ne!(replacement_review_id, conflicted_review_id);
        assert_eq!(
            tab.apply(replacement_review_id).await.unwrap().state,
            TableApplyState::Committed
        );
        assert_eq!(
            rows(&mut observer, &format!("SELECT note FROM {target}")).await,
            [vec![Value::Text("reviewed".into())]]
        );
        assert_eq!(
            fixture.events(conflicted_review_id).last(),
            Some(&OperationState::Failed)
        );
        assert_eq!(
            fixture.events(replacement_review_id).last(),
            Some(&OperationState::Completed)
        );
        tab.close().await.unwrap();
        other_tab.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn changed_connection_revision_between_write_and_commit_rolls_back_and_is_journaled() {
    fixture(|fixture| async move {
        let target = format!("{}.notes", fixture.schema);
        let mut observer = direct().await;
        rows(
            &mut observer,
            &format!("CREATE TABLE {target} (id int PRIMARY KEY)"),
        )
        .await;
        let revision_check_armed = Arc::new(AtomicBool::new(false));
        let guard_checks = Arc::new(AtomicUsize::new(0));
        let guard: EditorGuard = Arc::new({
            let (revision_check_armed, guard_checks) =
                (revision_check_armed.clone(), guard_checks.clone());
            move || {
                let revoked = revision_check_armed.load(Ordering::Acquire)
                    && guard_checks.fetch_add(1, Ordering::AcqRel) >= 2;
                Box::pin(async move {
                    if revoked {
                        Err("revision changed".into())
                    } else {
                        Ok(())
                    }
                })
            }
        });
        let tab = TableTab::open(
            direct().await,
            fixture.owner(7, Some(guard)),
            &fixture.schema,
            "notes",
        )
        .await
        .unwrap();
        let draft = tab.stage(0, insert(&[(1, Some("10"))])).await.unwrap();
        let review_id = Uuid::parse_str(&tab.review(draft.version).await.unwrap().id).unwrap();
        revision_check_armed.store(true, Ordering::Release);
        let receipt = tab.apply(review_id).await.unwrap();
        assert_eq!(receipt.state, TableApplyState::RolledBack);
        assert!(receipt.audit_recorded);
        assert_eq!(guard_checks.load(Ordering::Acquire), 3);
        assert!(
            rows(&mut observer, &format!("SELECT id FROM {target}"))
                .await
                .is_empty()
        );
        assert_eq!(
            fixture.events(review_id).last(),
            Some(&OperationState::Failed)
        );
        tab.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn lost_commit_ack_uses_fresh_tab_to_observe_old_new_explicit_and_unspecified_keys() {
    fixture(|fixture| async move {
        let target = format!("{}.notes", fixture.schema);
        let mut observer = direct().await;
        let create_table = format!(
            "CREATE TABLE {target} (
                id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
                note text DEFAULT 'default'
            )"
        );
        rows(&mut observer, &create_table).await;
        rows(
            &mut observer,
            &format!("INSERT INTO {target} VALUES (20, 'original')"),
        )
        .await;

        let (native, proxy) = with_lost_reply().await;
        let source_tab = TableTab::open(native, fixture.owner(7, None), &fixture.schema, "notes")
            .await
            .unwrap();
        let original_row_id = source_tab
            .page(Uuid::new_v4(), TableQuery::default(), None)
            .await
            .unwrap()
            .rows
            .remove(0)
            .row_id;

        let updated_draft = source_tab
            .stage(
                0,
                TableEditRequest::Update {
                    row_id: original_row_id.clone(),
                    fields: fields(&[(1, Some("21")), (2, Some("changed"))]),
                },
            )
            .await
            .unwrap();
        let explicit_insert_draft = source_tab
            .stage(
                updated_draft.version,
                insert(&[(1, Some("30")), (2, Some("separate"))]),
            )
            .await
            .unwrap();

        let final_draft = source_tab
            .stage(explicit_insert_draft.version, defaults())
            .await
            .unwrap();
        let review_id =
            Uuid::parse_str(&source_tab.review(final_draft.version).await.unwrap().id).unwrap();
        assert_eq!(
            source_tab.apply(review_id).await.unwrap().state,
            TableApplyState::CommitUnknown
        );
        proxy.await.unwrap().unwrap();
        assert_eq!(
            fixture.events(review_id),
            [
                OperationState::Queued,
                OperationState::Running,
                OperationState::OutcomeUnknown
            ]
        );
        assert!(source_tab.verify(review_id, &source_tab).await.is_err());

        let other_revision_tab = TableTab::open(
            direct().await,
            fixture.owner(8, None),
            &fixture.schema,
            "notes",
        )
        .await
        .unwrap();
        assert!(
            source_tab
                .verify(review_id, &other_revision_tab)
                .await
                .is_err()
        );
        let fresh_tab = fixture.tab("notes").await;
        let verification = source_tab.verify(review_id, &fresh_tab).await.unwrap();
        assert_eq!(verification.review_id, review_id.to_string());
        assert_eq!(verification.session_id, fresh_tab.id().to_string());
        let observations = verification.observations;
        assert_eq!(observations.len(), 4);
        assert_eq!(observations[0].change_id, original_row_id);
        assert!(observations[0].checked && observations[0].current.is_none());
        assert_eq!(
            observations[1].current.as_ref().unwrap(),
            &[Value::Int64("21".into()), Value::Text("changed".into())]
        );
        assert_eq!(
            observations[2].current.as_ref().unwrap(),
            &[Value::Int64("30".into()), Value::Text("separate".into())]
        );
        assert!(!observations[3].checked && observations[3].current.is_none());
        assert_eq!(
            source_tab.apply(review_id).await.unwrap().state,
            TableApplyState::CommitUnknown
        );
        assert!(source_tab.review(final_draft.version).await.is_err());
        assert_eq!(
            rows(
                &mut observer,
                &format!("SELECT id FROM {target} ORDER BY id")
            )
            .await,
            [
                vec![Value::Int64("1".into())],
                vec![Value::Int64("21".into())],
                vec![Value::Int64("30".into())]
            ]
        );
        assert_eq!(
            fixture.events(review_id).last(),
            Some(&OperationState::OutcomeUnknown)
        );
        other_revision_tab.close().await.unwrap();
        fresh_tab.close().await.unwrap();
        source_tab.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn unspecified_key_verification_still_requires_the_exact_fresh_relation() {
    fixture(|fixture| async move {
        let mut observer = direct().await;
        for name in ["first", "second"] {
            rows(
                &mut observer,
                &format!(
                    "CREATE TABLE {}.{name}(id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY)",
                    fixture.schema
                ),
            )
            .await;
        }

        let (native, fault) = with_lost_reply().await;
        let source = TableTab::open(native, fixture.owner(7, None), &fixture.schema, "first")
            .await
            .unwrap();
        let draft = source.stage(0, defaults()).await.unwrap();
        let review_id = Uuid::parse_str(&source.review(draft.version).await.unwrap().id).unwrap();
        assert_eq!(
            source.apply(review_id).await.unwrap().state,
            TableApplyState::CommitUnknown
        );
        fault.await.unwrap().unwrap();
        let unrelated = fixture.tab("second").await;
        assert!(source.verify(review_id, &unrelated).await.is_err());
        let matching_tab = fixture.tab("first").await;
        let verification = source.verify(review_id, &matching_tab).await.unwrap();
        assert_eq!(verification.observations.len(), 1);
        assert!(!verification.observations[0].checked);
        assert_eq!(
            rows(
                &mut observer,
                &format!("SELECT id FROM {}.second", fixture.schema)
            )
            .await,
            Vec::<Row>::new()
        );
        assert_eq!(
            rows(
                &mut observer,
                &format!("SELECT count(*) FROM {}.first", fixture.schema)
            )
            .await,
            [vec![Value::Int64("1".into())]]
        );
        unrelated.close().await.unwrap();
        matching_tab.close().await.unwrap();
        source.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn dropping_a_blocked_verification_caller_preserves_its_terminal_read_audit() {
    fixture(|fixture| async move {
        let target = format!("{}.notes", fixture.schema);
        let mut observer = direct().await;
        rows(
            &mut observer,
            &format!("CREATE TABLE {target} (id int PRIMARY KEY)"),
        )
        .await;

        let (native, fault) = with_lost_reply().await;
        let source = TableTab::open(native, fixture.owner(7, None), &fixture.schema, "notes")
            .await
            .unwrap();
        let draft = source.stage(0, insert(&[(1, Some("9"))])).await.unwrap();
        let review_id = Uuid::parse_str(&source.review(draft.version).await.unwrap().id).unwrap();
        assert_eq!(
            source.apply(review_id).await.unwrap().state,
            TableApplyState::CommitUnknown
        );
        fault.await.unwrap().unwrap();

        let fresh = fixture.tab("notes").await;
        rows(&mut observer, "BEGIN").await;
        rows(
            &mut observer,
            &format!("LOCK TABLE {target} IN ACCESS EXCLUSIVE MODE"),
        )
        .await;
        let caller = tokio::spawn({
            let (source, fresh) = (source.clone(), fresh.clone());
            async move { source.verify(review_id, &fresh).await }
        });

        let read_id = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let read_id = fresh
                    .progress
                    .lock()
                    .expect("fresh read progress")
                    .active_id();
                if let Some(read_id) = read_id
                    && fixture.events(read_id).last() == Some(&OperationState::Running)
                {
                    break read_id;
                }
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
        })
        .await
        .expect("journaled fresh verification blocked on table");
        caller.abort();
        assert!(caller.await.is_err());
        rows(&mut observer, "ROLLBACK").await;
        tokio::time::timeout(Duration::from_secs(8), async {
            while fixture.events(read_id).last() != Some(&OperationState::Completed) {
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
        })
        .await
        .expect("detached verify completed after the lock released");
        assert_eq!(
            fixture.events(read_id),
            [
                OperationState::Queued,
                OperationState::Running,
                OperationState::Completed
            ]
        );
        assert_eq!(
            fixture.events(review_id).last(),
            Some(&OperationState::OutcomeUnknown)
        );
        assert_eq!(
            rows(&mut observer, &format!("SELECT id FROM {target}")).await,
            [vec![Value::Int64("9".into())]]
        );
        fresh.close().await.unwrap();
        source.close().await.unwrap();
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn a_count_waiting_on_a_lock_ends_soon_after_cancel_and_retires_its_session() {
    fixture(|fixture| async move {
        let target = format!("{}.notes", fixture.schema);
        let mut observer = direct().await;
        rows(
            &mut observer,
            &format!("CREATE TABLE {target} (id int PRIMARY KEY)"),
        )
        .await;
        let tab = fixture.tab("notes").await;
        // Another session holds a lock that the count must wait for.
        rows(&mut observer, "BEGIN").await;
        rows(
            &mut observer,
            &format!("LOCK TABLE {target} IN ACCESS EXCLUSIVE MODE"),
        )
        .await;
        let request = Uuid::new_v4();
        let counting = tokio::spawn({
            let tab = tab.clone();
            async move {
                let query = TableQuery {
                    limit: 100,
                    ..TableQuery::default()
                };
                tab.count(request, query).await
            }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            !counting.is_finished(),
            "the count did not wait for the lock"
        );
        let sent = tokio::time::Instant::now();
        tab.cancel(request).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(20), counting)
            .await
            .expect("the count returned after Cancel")
            .unwrap();
        let waited = sent.elapsed();
        assert!(
            matches!(result, Err(TableDataError::Interrupted)),
            "{:?}",
            result.err().map(|error| error.to_string())
        );
        assert!(waited < Duration::from_secs(15), "{waited:?}");
        // The abandoned session is never reused.
        assert!(!tab.available().await);
        rows(&mut observer, "ROLLBACK").await;
        observer.close().await.unwrap();
    })
    .await;
}
