use super::*;
use crate::connection::{ConnectionMode, connect_from_environment};
use datastratum_activity::Journal;
use datastratum_core::{OperationState, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

struct Fixture {
    directory: tempfile::TempDir,
    activity: Activity,
    results: EditorResults,
    connection: Uuid,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let activity =
            Activity::new(Journal::open(&directory.path().join("activity.sqlite")).unwrap());
        let results = EditorResults::new(directory.path());
        Self {
            directory,
            activity,
            results,
            connection: Uuid::new_v4(),
        }
    }

    async fn editor(&self, guard: Option<EditorGuard>) -> Editor {
        let (native, _) = connect_from_environment(ConnectionMode::LoopbackFixture)
            .await
            .unwrap();
        Editor::create(
            native,
            self.connection,
            3,
            self.activity.clone(),
            self.results.clone(),
            guard,
        )
        .await
        .unwrap()
    }

    fn events(&self, id: Uuid) -> Vec<OperationState> {
        Journal::open(&self.directory.path().join("activity.sqlite"))
            .unwrap()
            .events(id)
            .unwrap()
            .into_iter()
            .map(|e| e.state)
            .collect()
    }
}

fn current(editor: &Editor) -> Option<Uuid> {
    editor.peek().batch.map(|b| Uuid::parse_str(&b.id).unwrap())
}

async fn wait(editor: &Editor, predicate: impl Fn(&EditorSnapshot) -> bool) -> EditorSnapshot {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let view = editor.peek();
            if predicate(&view) {
                return view;
            }
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
    })
    .await
    .expect("editor state observation")
}

async fn submit(editor: &Editor, text: &str) -> Uuid {
    let id = Uuid::new_v4();
    editor
        .start(
            current(editor),
            id,
            text.to_string(),
            0,
            0,
            EditorScope::All,
        )
        .await
        .unwrap();
    id
}

async fn finish(editor: &Editor) -> EditorSnapshot {
    wait(editor, |s| s.batch.as_ref().is_some_and(|b| !b.active)).await
}

async fn run(editor: &Editor, sql: &str) -> (Uuid, EditorSnapshot) {
    let id = submit(editor, sql).await;
    (id, finish(editor).await)
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn rollback_to_savepoint_in_failed_editor_preserves_earlier_work() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (_, failed) = run(&editor, "CREATE TEMP TABLE ds_editor_savepoint (id int); BEGIN; INSERT INTO ds_editor_savepoint VALUES (1); SAVEPOINT preserve_first; INSERT INTO ds_editor_savepoint VALUES (2); SELECT 1/0; INSERT INTO ds_editor_savepoint VALUES (3);").await;
    assert_eq!(failed.transaction, EditorTransaction::Failed);
    let initial = failed.batch.unwrap().statements;
    assert_eq!(initial[5].sqlstate.as_deref(), Some("22012"));
    assert_eq!(initial[6].state, EditorState::NotRun);

    let (_, recovered) = run(&editor, "ROLLBACK TO SAVEPOINT preserve_first;").await;
    assert_eq!(recovered.transaction, EditorTransaction::Active);
    let recovery = &recovered.batch.as_ref().unwrap().statements[0];
    assert_eq!(recovery.state, EditorState::Completed);
    assert_eq!(recovery.command_tag.as_deref(), Some("ROLLBACK"));
    assert_eq!(recovery.affected_rows, None);

    let (id, committed) = run(
        &editor,
        "RELEASE SAVEPOINT preserve_first; COMMIT; SELECT id FROM ds_editor_savepoint ORDER BY id;",
    )
    .await;
    assert_eq!(committed.transaction, EditorTransaction::Idle);
    let statements = committed.batch.unwrap().statements;
    assert_eq!(statements[1].command_tag.as_deref(), Some("COMMIT"));
    assert_eq!(statements[2].affected_rows, None);
    assert_eq!(statements[2].rows, "1");
    assert_eq!(
        editor.page(id, 2, 0).await.unwrap().page.rows,
        [vec![Value::Int64("1".into())]]
    );
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn typed_pages_remain_readable_during_later_execution_and_stop_on_error() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let sql = "SELECT 9223372036854775807::bigint AS exact, NULL::text AS missing, ''::text AS empty, decode('00ff','hex') AS bytes;\n\
               SELECT i FROM generate_series(1,505) AS g(i);\n\
               SELECT 1 AS absent WHERE false;\n\
               SELECT pg_sleep(0.4);\nSELECT 1/0;\nSELECT 999;";
    let id = submit(&editor, sql).await;
    wait(&editor, |s| {
        s.batch
            .as_ref()
            .is_some_and(|b| b.statements[3].state == EditorState::Running)
    })
    .await;
    let exact = editor.page(id, 0, 0).await.unwrap();
    assert_eq!(
        exact
            .columns
            .iter()
            .map(|c| c.native_type.as_str())
            .collect::<Vec<_>>(),
        ["int8", "text", "text", "bytea"]
    );
    assert_eq!(
        exact.page.rows[0],
        [
            Value::Int64(i64::MAX.to_string()),
            Value::Null,
            Value::Text(String::new()),
            Value::Bytes(vec![0, 255])
        ]
    );
    let next = editor.page(id, 1, 1).await.unwrap();
    assert_eq!((next.first_row.as_str(), next.page.rows.len()), ("501", 5));
    assert_eq!(
        next.page.rows.last().unwrap(),
        &[Value::Int64("505".into())]
    );
    let zero = editor.page(id, 2, 0).await.unwrap();
    assert_eq!(zero.columns[0].name, "absent");
    assert!(zero.page.rows.is_empty());
    assert!(editor.page(id, 1, 2).await.is_err());
    assert_eq!(editor.page(id, 1, 1).await.unwrap().first_row, "501");
    let batch = finish(&editor).await.batch.unwrap();
    assert_eq!(
        batch.statements.iter().map(|s| s.state).collect::<Vec<_>>(),
        [
            EditorState::Completed,
            EditorState::Completed,
            EditorState::Completed,
            EditorState::Completed,
            EditorState::Failed,
            EditorState::NotRun
        ]
    );
    assert_eq!(batch.statements[4].sqlstate.as_deref(), Some("22012"));
    assert_eq!(
        batch.statements[1].command_tag.as_deref(),
        Some("SELECT 505")
    );
    assert_eq!(batch.statements[5].range.start_line, 6);
    assert_eq!(
        fixture.events(id),
        [
            OperationState::Queued,
            OperationState::Running,
            OperationState::Streaming,
            OperationState::Completed
        ]
    );
    let unrelated = fixture.editor(None).await;
    assert!(matches!(
        unrelated.page(id, 0, 0).await,
        Err(EditorError::Stale)
    ));
    unrelated.close().await.unwrap();
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn autocommit_replay_fencing_and_authoritative_failed_transaction() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (first, first_view) = run(&editor, "CREATE TEMP TABLE ds_editor_writes (n integer); INSERT INTO ds_editor_writes VALUES (1); SELECT 1/0; INSERT INTO ds_editor_writes VALUES (2);").await;
    assert_eq!(first_view.transaction, EditorTransaction::Idle);
    assert_eq!(
        first_view.batch.unwrap().statements[1]
            .affected_rows
            .as_deref(),
        Some("1")
    );
    // Lost acknowledgements, including one carrying a different body, cannot reissue an operation.
    assert!(
        !editor
            .start(None, first, "SELECT 100".into(), 0, 0, EditorScope::All)
            .await
            .unwrap()
            .batch
            .unwrap()
            .active
    );
    let (second, second_view) = run(
        &editor,
        "BEGIN; INSERT INTO ds_editor_writes VALUES (3); SELECT 1/0; COMMIT;",
    )
    .await;
    assert_eq!(second_view.transaction, EditorTransaction::Failed);
    assert_eq!(
        second_view.batch.unwrap().statements[3].state,
        EditorState::NotRun
    );
    let stale = editor
        .start(
            Some(second),
            first,
            "INSERT INTO ds_editor_writes VALUES (4)".into(),
            0,
            0,
            EditorScope::All,
        )
        .await;
    assert!(matches!(stale, Err(EditorError::Stale)));
    let (_, commit) = run(&editor, "COMMIT;").await;
    assert_eq!(commit.transaction, EditorTransaction::Idle);
    let statement = &commit.batch.as_ref().unwrap().statements[0];
    assert_eq!(
        (statement.command_tag.as_deref(), statement.state),
        (Some("ROLLBACK"), EditorState::Failed)
    );
    let (read, _) = run(&editor, "SELECT n FROM ds_editor_writes ORDER BY n;").await;
    assert_eq!(
        editor.page(read, 0, 0).await.unwrap().page.rows,
        vec![vec![Value::Int64("1".into())]]
    );
    // Syntax errors outside a requested statement can be tolerated; Run all cannot partially dispatch.
    let invalid = editor
        .start(
            Some(read),
            Uuid::new_v4(),
            "INSERT INTO ds_editor_writes VALUES (9); SELECT FROM".into(),
            0,
            0,
            EditorScope::All,
        )
        .await;
    assert!(matches!(invalid, Err(EditorError::Source(_))));
    assert_eq!(current(&editor), Some(read));
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn cancellation_is_native_stops_further_dispatch_and_retains_the_journal() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let id = submit(&editor, "SELECT pg_sleep(15); SELECT 999;").await;
    wait(&editor, |s| {
        s.batch
            .as_ref()
            .is_some_and(|b| b.statements[0].state == EditorState::Running)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let requested = editor.cancel(id).await.unwrap();
    assert!(requested.batch.unwrap().cancel_requested);
    let finished = finish(&editor).await;
    let batch = finished.batch.unwrap();
    assert_eq!(batch.statements[0].state, EditorState::Cancelled);
    assert_eq!(batch.statements[0].sqlstate.as_deref(), Some("57014"));
    assert_eq!(batch.statements[1].state, EditorState::NotRun);
    assert_eq!(
        fixture.events(id),
        [
            OperationState::Queued,
            OperationState::Running,
            OperationState::Cancelling,
            OperationState::Cancelled
        ]
    );
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn guards_each_dispatch_and_keeps_pinned_editors_independent() {
    let fixture = Fixture::new();
    let evaluations = Arc::new(AtomicUsize::new(0));
    let counter = evaluations.clone();
    let guard: EditorGuard = Arc::new(move || {
        let allowed = counter.fetch_add(1, Ordering::SeqCst) < 4;
        Box::pin(async move {
            if allowed {
                Ok(())
            } else {
                Err("private test sentinel".into())
            }
        })
    });
    let editor = fixture.editor(Some(guard)).await;
    let other = fixture.editor(None).await;
    assert_ne!(editor.session_id(), other.session_id());
    let (id, result) = run(&editor, "BEGIN; SELECT 5; SELECT 6; SELECT 7;").await;
    let batch = result.batch.unwrap();
    assert_eq!(
        batch.statements.iter().map(|s| s.state).collect::<Vec<_>>(),
        [
            EditorState::Completed,
            EditorState::Completed,
            EditorState::NotRun,
            EditorState::NotRun
        ]
    );
    assert!(
        !batch.statements[2]
            .message
            .as_ref()
            .unwrap()
            .contains("sentinel")
    );
    assert_eq!(evaluations.load(Ordering::SeqCst), 5);
    assert_eq!(
        editor.page(id, 1, 0).await.unwrap().page.rows[0],
        [Value::Int64("5".into())]
    );
    assert_eq!(result.transaction, EditorTransaction::Active);
    assert_eq!(other.peek().transaction, EditorTransaction::Idle);
    let (_, other_result) = run(&other, "SELECT 12;").await;
    assert_eq!(other_result.transaction, EditorTransaction::Idle);
    editor.close().await.unwrap();
    other.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn closing_a_busy_editor_stops_the_batch_and_does_not_reuse_the_session() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let id = submit(&editor, "SELECT pg_sleep(15); SELECT 100;").await;
    wait(&editor, |s| {
        s.batch
            .as_ref()
            .is_some_and(|b| b.statements[0].state == EditorState::Running)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    tokio::time::timeout(Duration::from_secs(6), editor.close())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fixture.events(id).last(), Some(&OperationState::Cancelled));
    assert!(matches!(
        editor
            .start(
                Some(id),
                Uuid::new_v4(),
                "SELECT 100;".into(),
                0,
                0,
                EditorScope::All
            )
            .await,
        Err(EditorError::Closed)
    ));
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn delivery_loss_preserves_committed_effect_and_prior_page_information() {
    let mut fixture = Fixture::new();
    // One small in-memory page, no spill. A one-row RETURNING result exceeds the store
    // after ReadyForQuery, so delivery fails after PostgreSQL confirms autocommit.
    fixture.results = EditorResults(Arc::new(AsyncMutex::new(ResultStore::new(
        fixture.directory.path(),
        Limits {
            memory_bytes: 350,
            memory_per_result: 350,
            spill_bytes: 0,
            ..Limits::default()
        },
    ))));
    let editor = fixture.editor(None).await;
    let (id, completed) = run(&editor, "CREATE TEMP TABLE ds_editor_spill (n integer); SELECT 7; INSERT INTO ds_editor_spill VALUES (1) RETURNING repeat('x', 999); SELECT 8;").await;
    let batch = completed.batch.unwrap();
    assert_eq!(batch.statements[2].state, EditorState::Completed);
    assert_eq!(batch.statements[2].affected_rows.as_deref(), Some("1"));
    assert!(
        batch.statements[2]
            .message
            .as_ref()
            .unwrap()
            .contains("final result page")
    );
    assert_eq!(
        (batch.statements[2].pages, batch.statements[2].rows.as_str()),
        (0, "1")
    );
    assert!(editor.page(id, 2, 0).await.is_err());
    assert_eq!(
        editor.page(id, 1, 0).await.unwrap().page.rows[0],
        [Value::Int64("7".into())]
    );
    assert_eq!(batch.statements[3].state, EditorState::NotRun);
    let (verify, _) = run(&editor, "SELECT n FROM ds_editor_spill;").await;
    assert_eq!(
        editor.page(verify, 0, 0).await.unwrap().page.rows[0],
        [Value::Int64("1".into())]
    );
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn lost_backend_keeps_outcome_unknown_and_new_editor_verifies_independently() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    // Terminate only this editor’s disposable PostgreSQL backend.
    let (id, finished) = run(
        &editor,
        "SELECT pg_terminate_backend(pg_backend_pid()); SELECT 99;",
    )
    .await;
    assert_eq!(finished.transaction, EditorTransaction::Unknown);
    let batch = finished.batch.unwrap();
    assert_eq!(batch.statements[0].state, EditorState::OutcomeUnknown);
    assert_eq!(batch.statements[1].state, EditorState::NotRun);
    assert_eq!(
        fixture.events(id).last(),
        Some(&OperationState::OutcomeUnknown)
    );
    assert!(matches!(
        editor
            .start(
                Some(id),
                Uuid::new_v4(),
                "SELECT 77".into(),
                0,
                0,
                EditorScope::All
            )
            .await,
        Err(EditorError::Closed)
    ));
    let fresh = fixture.editor(None).await;
    assert_ne!(fresh.session_id(), editor.session_id());
    let (verify, _) = run(&fresh, "SELECT 77;").await;
    assert_eq!(
        fresh.page(verify, 0, 0).await.unwrap().page.rows[0],
        [Value::Int64("77".into())]
    );
    fresh.close().await.unwrap();
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn changed_server_lexical_setting_prevents_the_next_statement() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (id, result) = run(
        &editor,
        "SELECT set_config('standard_conforming_strings', 'off', false); SELECT 321;",
    )
    .await;
    let batch = result.batch.unwrap();
    assert_eq!(batch.statements[0].state, EditorState::Completed);
    assert_eq!(batch.statements[1].state, EditorState::NotRun);
    assert!(matches!(
        editor
            .start(
                Some(id),
                Uuid::new_v4(),
                "SELECT 321".into(),
                0,
                0,
                EditorScope::All
            )
            .await,
        Err(EditorError::Dialect)
    ));
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn explicit_fixed_rollback_can_unwind_an_unsupported_local_lexical_setting() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (id, result) = run(
        &editor,
        "BEGIN; SELECT set_config('standard_conforming_strings', 'off', true); SELECT 123;",
    )
    .await;
    assert_eq!(result.transaction, EditorTransaction::Active);
    assert_eq!(
        result.batch.unwrap().statements[2].state,
        EditorState::NotRun
    );
    assert!(matches!(
        editor
            .start(
                Some(id),
                Uuid::new_v4(),
                "ROLLBACK;SELECT 7;".into(),
                0,
                0,
                EditorScope::All
            )
            .await,
        Err(EditorError::Dialect)
    ));
    let (_, rolled_back) = run(&editor, "ROLLBACK").await;
    assert_eq!(rolled_back.transaction, EditorTransaction::Idle);
    assert_eq!(
        rolled_back.batch.unwrap().statements[0]
            .command_tag
            .as_deref(),
        Some("ROLLBACK")
    );
    let (fresh, _) = run(&editor, "SELECT 123;").await;
    assert_eq!(
        editor.page(fresh, 0, 0).await.unwrap().page.rows[0],
        [Value::Int64("123".into())]
    );
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn cancelling_after_confirmed_execution_keeps_completion_and_prevents_next_statement() {
    use datastratum_postgres::{Event, PageLimits};
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (previous, _) = run(&editor, "SELECT pg_backend_pid();").await;
    let Value::Int64(pid) = &editor.page(previous, 0, 0).await.unwrap().page.rows[0][0] else {
        panic!("backend pid")
    };
    let pid: i32 = pid.parse().unwrap();
    let (mut observer, _) = connect_from_environment(ConnectionMode::LoopbackFixture)
        .await
        .unwrap();
    let id = submit(
        &editor,
        "SELECT pg_sleep(0.3) AS ds_delivery_boundary; SELECT 23;",
    )
    .await;
    wait(&editor, |s| {
        s.batch
            .as_ref()
            .is_some_and(|b| b.statements[0].state == EditorState::Running)
    })
    .await;
    // Hold the delivery destination until an independent session sees this command
    // has actually finished on the server. No database operation is mocked.
    let delivery = fixture.results.0.lock().await;
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let mut idle = false;
            observer.operation().unwrap().run(
                "SELECT state = 'idle' AND query LIKE '%ds_delivery_boundary%' FROM pg_stat_activity WHERE pid=$1",
                &[&pid], PageLimits::default(), |event| {
                    if let Event::Page(page) = event { idle = page.rows[0][0] == Value::Bool(true); }
                    std::future::ready(Ok(()))
                }).await.unwrap();
            if idle { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    editor.cancel(id).await.unwrap();
    wait(&editor, |s| {
        s.batch
            .as_ref()
            .is_some_and(|b| b.statements[0].state == EditorState::Completed)
    })
    .await;
    drop(delivery);
    let result = finish(&editor).await;
    let batch = result.batch.unwrap();
    assert_eq!(batch.statements[0].command_tag.as_deref(), Some("SELECT 1"));
    assert_eq!(batch.statements[0].state, EditorState::Completed);
    assert_eq!(batch.statements[1].state, EditorState::NotRun);
    assert_eq!(result.transaction, EditorTransaction::Idle);
    assert_eq!(
        fixture.events(id),
        [
            OperationState::Queued,
            OperationState::Running,
            OperationState::Cancelling,
            OperationState::Completed
        ]
    );
    observer.close().await.unwrap();
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn current_and_selection_dispatch_only_the_exact_original_slices() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let source = "SELECT '🌊;literal' AS note;\n SELECT 22; SELECT 33;";
    let second = source[..source.find("SELECT 22").unwrap()]
        .encode_utf16()
        .count() as u32;
    let third = source.encode_utf16().count() as u32;
    let current_id = Uuid::new_v4();
    editor
        .start(
            None,
            current_id,
            source.into(),
            second,
            second,
            EditorScope::Statement,
        )
        .await
        .unwrap();
    let current = finish(&editor).await.batch.unwrap();
    assert_eq!(current.statements.len(), 1);
    assert_eq!(
        editor.page(current_id, 0, 0).await.unwrap().page.rows[0],
        [Value::Int64("22".into())]
    );
    let partial = editor
        .start(
            Some(current_id),
            Uuid::new_v4(),
            source.into(),
            second + 2,
            third,
            EditorScope::Selection,
        )
        .await;
    assert!(matches!(partial, Err(EditorError::Source(_))));
    let selected = Uuid::new_v4();
    editor
        .start(
            Some(current_id),
            selected,
            source.into(),
            second,
            third - 1,
            EditorScope::Selection,
        )
        .await
        .unwrap();
    let batch = finish(&editor).await.batch.unwrap();
    assert_eq!(batch.statements.len(), 2);
    assert_eq!(batch.statements[0].range.from, second);
    assert_eq!(batch.statements[1].range.to, third - 1);
    assert_eq!(
        editor.page(selected, 1, 0).await.unwrap().page.rows[0],
        [Value::Int64("33".into())]
    );
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn million_row_editor_keeps_random_access_with_a_bounded_private_spill() {
    let mut fixture = Fixture::new();
    let memory_limit = 256 << 10;
    let disk_limit = 128 << 20;
    fixture.results = EditorResults(Arc::new(AsyncMutex::new(ResultStore::new(
        fixture.directory.path(),
        Limits {
            memory_bytes: memory_limit,
            memory_per_result: memory_limit,
            spill_bytes: disk_limit,
            ..Limits::default()
        },
    ))));
    let editor = fixture.editor(None).await;
    let started = std::time::Instant::now();
    let id = submit(
        &editor,
        "SELECT i FROM generate_series(1::bigint,1000000::bigint) AS x(i);",
    )
    .await;
    tokio::time::timeout(Duration::from_secs(110), async {
        while editor.peek().batch.as_ref().unwrap().active {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let current = editor.peek().batch.unwrap();
    assert_eq!(current.statements[0].state, EditorState::Completed);
    assert_eq!(
        (
            current.statements[0].rows.as_str(),
            current.statements[0].pages
        ),
        ("1000000", 2000)
    );
    let context = editor.0.shared.context(id);
    let summary = fixture
        .results
        .access(move |s| s.summary(&context))
        .await
        .unwrap();
    assert!(
        summary.memory_bytes <= memory_limit
            && summary.spill_bytes > 0
            && summary.spill_bytes <= disk_limit
    );
    for (page, first) in [(1999, 999501), (0, 1), (1000, 500001)] {
        let result = editor.page(id, 0, page).await.unwrap();
        assert_eq!(result.first_row, first.to_string());
        assert_eq!(
            result.page.rows.first().unwrap()[0],
            Value::Int64(first.to_string())
        );
        assert_eq!(
            result.page.rows.last().unwrap()[0],
            Value::Int64((first + 499).to_string())
        );
    }
    println!(
        "Editor received {} rows in {} pages using {} memory bytes and {} private spill bytes in {:.2}s",
        summary.rows,
        summary.pages,
        summary.memory_bytes,
        summary.spill_bytes,
        started.elapsed().as_secs_f64()
    );
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn changed_revision_after_prepare_cannot_execute_the_write() {
    let fixture = Fixture::new();
    let checks = Arc::new(AtomicUsize::new(0));
    let counter = checks.clone();
    let guard: EditorGuard = Arc::new(move || {
        // CREATE checks 0 and 1. INSERT passes its pre-Parse check (2) but loses
        // authorization at Bind/Execute (3). A new explicit read can verify the outcome.
        let rejected = counter.fetch_add(1, Ordering::SeqCst) == 3;
        Box::pin(async move {
            if rejected {
                Err("stale synthetic revision".into())
            } else {
                Ok(())
            }
        })
    });
    let editor = fixture.editor(Some(guard)).await;
    run(&editor, "CREATE TEMP TABLE ds_guard_revision(n integer);").await;
    let (_, denied) = run(
        &editor,
        "INSERT INTO ds_guard_revision VALUES (1); SELECT 1;",
    )
    .await;
    let batch = denied.batch.unwrap();
    assert_eq!(batch.statements[0].state, EditorState::NotRun);
    assert_eq!(batch.statements[1].state, EditorState::NotRun);
    let (id, _) = run(&editor, "SELECT count(*) FROM ds_guard_revision;").await;
    assert_eq!(
        editor.page(id, 0, 0).await.unwrap().page.rows[0],
        [Value::Int64("0".into())]
    );
    editor.close().await.unwrap();
}
