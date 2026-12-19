use super::*;
use crate::connection::{ConnectionMode, connect_from_environment};
use datastratum_activity::Journal;
use datastratum_core::{OperationState, QueryExportChunk, QueryExportEngine, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

mod estimate;

struct Fixture {
    directory: tempfile::TempDir,
    activity: Activity,
    results: EditorResults,
    connection: Uuid,
}

impl Fixture {
    async fn enable_history(&self) {
        self.activity
            .query_history(self.connection, 3)
            .set_policy(datastratum_core::HistoryPolicy {
                enabled: true,
                retention_days: 7,
            })
            .await
            .unwrap();
    }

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
        // DS_EDITOR_VERIFIED_TLS runs the same checks over a verified TLS session.
        let mode = if std::env::var_os("DS_EDITOR_VERIFIED_TLS").is_some() {
            ConnectionMode::VerifiedTls
        } else {
            ConnectionMode::LoopbackFixture
        };
        let (native, _) = connect_from_environment(mode).await.unwrap();
        Editor::create(
            native,
            self.connection.into(),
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
async fn query_export_uses_original_session_and_streams_past_preview_quota() {
    let mut fixture = Fixture::new();
    fixture.results = EditorResults(Arc::new(AsyncMutex::new(ResultStore::new(
        fixture.directory.path(),
        Limits {
            memory_bytes: 50_000,
            memory_per_result: 50_000,
            spill_bytes: 0,
            ..Limits::default()
        },
    ))));
    let editor = fixture.editor(None).await;
    let (prior, initial) = run(&editor, "CREATE TEMP TABLE ds_query_export (id int, value bigint); INSERT INTO ds_query_export SELECT id, 9007199254740993 FROM generate_series(1,1305) AS id; BEGIN;").await;
    assert_eq!(initial.transaction, EditorTransaction::Active);

    let sql = "SELECT pg_backend_pid(); UPDATE ds_query_export SET value = value + :step::bigint RETURNING id, value;";
    let request = |previous: Uuid, text: &str, caret: usize, bindings| QueryRunSource {
        engine: QueryExportEngine::Postgres,
        session_id: "fixture-workspace".into(),
        editor_id: editor.peek().editor_id,
        previous_run_id: Some(previous.to_string()),
        sql: text.into(),
        start: caret as u32,
        end: caret as u32,
        bindings,
        sequence: None,
    };
    let id = Uuid::new_v4();
    let input = request(prior, sql, 31, vec![binding(":step", Some("2"))]);
    assert!(
        editor
            .review_export(&input)
            .unwrap()
            .trim_start()
            .starts_with("UPDATE ds_query_export")
    );
    let collected = Arc::new(Mutex::new((Vec::new(), Vec::new())));
    let output = collected.clone();
    let pipe = QueryExportSink::new(
        id.to_string(),
        move |chunk| {
            let output = output.clone();
            Box::pin(async move {
                let mut output = output.lock().unwrap();
                match chunk {
                    QueryExportChunk::Columns(columns) => output.0 = columns,
                    QueryExportChunk::Rows(rows) => output.1.extend(rows),
                }
                Ok(())
            })
        },
        |_| unreachable!("PostgreSQL sends asynchronously"),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    );
    editor.start_export(input, pipe.clone()).await.unwrap();
    let snapshot = finish(&editor).await;
    assert_eq!(snapshot.transaction, EditorTransaction::Active);
    let batch = snapshot.batch.unwrap();
    assert_eq!(batch.id, id.to_string());
    let [receipt] = &batch.statements[..] else {
        panic!("one receipt")
    };
    assert_eq!(
        (receipt.state, receipt.rows.as_str()),
        (EditorState::Completed, "1305")
    );
    assert_eq!(pipe.rows_sent(), 1305);
    let (cols, saved, _, complete) = editor.completed_output(id, 0).unwrap();
    assert!((1..1305).contains(&saved));
    assert_eq!(receipt.retained_rows, Some(saved.to_string()));
    assert!(!complete);
    {
        let output = collected.lock().unwrap();
        assert_eq!(output.0, cols);
        assert_eq!(output.1.len(), 1305);
        assert!(
            output
                .1
                .iter()
                .all(|row| row[1] == Value::Int64("9007199254740995".into()))
        );
    }

    let failed_file = Uuid::new_v4();
    let pipe = QueryExportSink::new(
        failed_file.to_string(),
        |_| Box::pin(async { Err("Fixture file unavailable".into()) }),
        |_| unreachable!("PostgreSQL sends asynchronously"),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    );
    let input = request(
        id,
        "UPDATE ds_query_export SET value=value+1 WHERE id=1 RETURNING value;",
        0,
        vec![],
    );
    editor.start_export(input, pipe).await.unwrap();
    assert_eq!(
        finish(&editor).await.batch.unwrap().statements[0].state,
        EditorState::Completed
    );
    let (verify, receipt) = run(&editor, "SELECT value FROM ds_query_export WHERE id=1;").await;
    assert_eq!(receipt.transaction, EditorTransaction::Active);
    assert_eq!(
        editor.page(verify, 0, 0).await.unwrap().page.rows[0],
        [Value::Int64("9007199254740996".into())]
    );
    editor.close().await.unwrap();
}

/// Rows that arrive slowly reach an export without waiting for a full page,
/// so its progress counts them as they arrive.
#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn a_trickling_export_sends_rows_before_a_page_fills() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (prior, _) = run(&editor, "SELECT 1").await;
    let input = QueryRunSource {
        engine: QueryExportEngine::Postgres,
        session_id: "fixture-workspace".into(),
        editor_id: editor.peek().editor_id,
        previous_run_id: Some(prior.to_string()),
        // One row every half second: twelve rows, far fewer than a page. Each
        // row is wider than PostgreSQL's 8 KB send buffer, so the server sends
        // it when it is produced instead of holding it back.
        sql: "SELECT g, repeat('x', 9000) AS pad, length(pg_sleep(0.5)::text) AS waited FROM generate_series(1, 12) AS g"
            .into(),
        start: 0,
        end: 0,
        bindings: vec![],
        sequence: None,
    };
    let started = std::time::Instant::now();
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let output = arrivals.clone();
    let pipe = QueryExportSink::new(
        Uuid::new_v4().to_string(),
        move |chunk| {
            if let QueryExportChunk::Rows(rows) = chunk {
                output.lock().unwrap().push((started.elapsed(), rows.len()));
            }
            Box::pin(async { Ok(()) })
        },
        |_| unreachable!("PostgreSQL sends asynchronously"),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    );
    editor.start_export(input, pipe).await.unwrap();
    let snapshot = finish(&editor).await;
    assert_eq!(
        snapshot.batch.unwrap().statements[0].state,
        EditorState::Completed
    );
    let arrivals = arrivals.lock().unwrap().clone();
    assert_eq!(arrivals.iter().map(|(_, n)| n).sum::<usize>(), 12);
    // Without the page wait, all twelve rows would arrive in one page at the end.
    assert!(arrivals.len() >= 2, "{arrivals:?}");
    assert!(arrivals[0].0 < Duration::from_millis(4_000), "{arrivals:?}");
    editor.close().await.unwrap();
}

/// A row followed by a long silence is sent once it has waited the page wait,
/// not when the next row arrives.
#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn a_lone_row_is_sent_without_waiting_for_the_next() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (prior, _) = run(&editor, "SELECT 1").await;
    let input = QueryRunSource {
        engine: QueryExportEngine::Postgres,
        session_id: "fixture-workspace".into(),
        editor_id: editor.peek().editor_id,
        previous_run_id: Some(prior.to_string()),
        // Rows 1 and 2 at once, row 3 after 6 s. Each row is wider than
        // PostgreSQL's 8 KB send buffer, so row 2 pushes all of row 1 out and
        // row 1 reaches DataStratum alone; the end of row 2 stays on the
        // server until row 3.
        sql: "SELECT g, repeat('x', 9000) AS pad, CASE WHEN g = 3 THEN length(pg_sleep(6)::text) END AS waited FROM generate_series(1, 3) AS g"
            .into(),
        start: 0,
        end: 0,
        bindings: vec![],
        sequence: None,
    };
    let started = std::time::Instant::now();
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let output = arrivals.clone();
    let pipe = QueryExportSink::new(
        Uuid::new_v4().to_string(),
        move |chunk| {
            if let QueryExportChunk::Rows(rows) = chunk {
                output.lock().unwrap().push((started.elapsed(), rows.len()));
            }
            Box::pin(async { Ok(()) })
        },
        |_| unreachable!("PostgreSQL sends asynchronously"),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    );
    editor.start_export(input, pipe).await.unwrap();
    let snapshot = finish(&editor).await;
    assert_eq!(
        snapshot.batch.unwrap().statements[0].state,
        EditorState::Completed
    );
    let arrivals = arrivals.lock().unwrap().clone();
    assert_eq!(arrivals.iter().map(|(_, n)| n).sum::<usize>(), 3);
    // Sent on the timer, about 2 s after it arrived. Sending it with the next
    // row would take until row 3, after 6 s.
    assert_eq!(arrivals[0].1, 1, "{arrivals:?}");
    assert!(arrivals[0].0 < Duration::from_millis(4_000), "{arrivals:?}");
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn query_export_refuses_binary_only_columns_before_the_statement_runs() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (prior, _) = run(&editor, "CREATE TEMP TABLE ds_binary_export (id int, span interval, note text); INSERT INTO ds_binary_export VALUES (1, '1 day', 'a');").await;
    let sql =
        "UPDATE ds_binary_export SET id = id + 1 RETURNING id, span, note, '{1}'::int[] AS list;";
    let input = QueryRunSource {
        engine: QueryExportEngine::Postgres,
        session_id: "fixture-workspace".into(),
        editor_id: editor.peek().editor_id,
        previous_run_id: Some(prior.to_string()),
        sql: sql.into(),
        start: 0,
        end: 0,
        bindings: vec![],
        sequence: None,
    };
    let sent = Arc::new(AtomicUsize::new(0));
    let counter = sent.clone();
    let pipe = QueryExportSink::new(
        Uuid::new_v4().to_string(),
        move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        },
        |_| unreachable!("PostgreSQL sends asynchronously"),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    );
    editor.start_export(input, pipe).await.unwrap();
    let snapshot = finish(&editor).await;
    let [receipt] = &snapshot.batch.unwrap().statements[..] else {
        panic!("one receipt")
    };
    assert_eq!(receipt.state, EditorState::NotRun);
    let message = receipt.message.as_deref().unwrap();
    assert!(
        message.contains(r#"2 "span" (interval), 4 "list" (_int4)"#),
        "{message}"
    );
    assert!(!message.contains("note"), "{message}");
    assert_eq!(sent.load(Ordering::SeqCst), 0);
    // The statement did not run, and the grid still shows these types.
    let (verify, receipt) = run(&editor, "SELECT id, span FROM ds_binary_export;").await;
    assert_eq!(
        receipt.batch.unwrap().statements[0].state,
        EditorState::Completed
    );
    let row = &editor.page(verify, 0, 0).await.unwrap().page.rows[0];
    assert_eq!(row[0], Value::Int64("1".into()));
    assert!(matches!(row[1], Value::NativeBinary(_)));
    editor.close().await.unwrap();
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
               SELECT i FROM generate_series(1,1260) AS g(i);\n\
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
    assert_eq!(
        (next.first_row.as_str(), next.page.rows.len()),
        ("501", 500)
    );
    assert_eq!(
        next.page.rows.last().unwrap(),
        &[Value::Int64("1000".into())]
    );
    let sized = editor.page_sized(id, 1, 1, 1000).await.unwrap();
    assert_eq!(sized.first_row, "1001");
    assert_eq!(sized.page_count, Some(2));
    assert_eq!(sized.page.rows.len(), 260);
    assert_eq!(sized.page.rows[259], [Value::Int64("1260".into())]);
    let zero = editor.page(id, 2, 0).await.unwrap();
    assert_eq!(zero.columns[0].name, "absent");
    assert!(zero.page.rows.is_empty());
    assert!(editor.page(id, 1, 3).await.is_err());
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
        Some("SELECT 1260")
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
    // A reused receipt cannot authorize a different document.
    assert!(matches!(
        editor
            .start(None, first, "SELECT 100".into(), 0, 0, EditorScope::All)
            .await,
        Err(EditorError::RequestChanged)
    ));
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
    // A one-row RETURNING result spills to an unavailable directory, so its
    // preview is lost although PostgreSQL confirms the autocommit.
    fixture.results = EditorResults(Arc::new(AsyncMutex::new(ResultStore::new(
        &fixture.directory.path().join("missing"),
        Limits {
            memory_bytes: 350,
            memory_per_result: 350,
            spill_bytes: 16_384,
            ..Limits::default()
        },
    ))));
    let editor = fixture.editor(None).await;
    let (id, completed) = run(&editor, "CREATE TEMP TABLE ds_editor_spill (n integer); SELECT 7; INSERT INTO ds_editor_spill VALUES (1) RETURNING repeat('x', 999); SELECT 8;").await;
    let batch = completed.batch.unwrap();
    assert_eq!(batch.statements[2].state, EditorState::Completed);
    assert_eq!(batch.statements[2].affected_rows.as_deref(), Some("1"));
    // The editor says that it kept none of the rows, and the batch goes on.
    assert_eq!(batch.statements[2].retained_rows.as_deref(), Some("0"));
    assert!(batch.statements[2].message.is_none());
    assert_eq!(
        (batch.statements[2].pages, batch.statements[2].rows.as_str()),
        (0, "1")
    );
    assert!(editor.page(id, 2, 0).await.is_err());
    assert_eq!(
        editor.page(id, 1, 0).await.unwrap().page.rows[0],
        [Value::Int64("7".into())]
    );
    assert_eq!(batch.statements[3].state, EditorState::Completed);
    let (verify, _) = run(&editor, "SELECT n FROM ds_editor_spill;").await;
    assert_eq!(
        editor.page(verify, 0, 0).await.unwrap().page.rows[0],
        [Value::Int64("1".into())]
    );
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn preview_quota_keeps_the_prefix_and_waits_for_postgres_completion() {
    let mut fixture = Fixture::new();
    fixture.results = EditorResults(Arc::new(AsyncMutex::new(ResultStore::new(
        fixture.directory.path(),
        Limits {
            memory_per_result: 20_000,
            spill_bytes: 0,
            ..Limits::default()
        },
    ))));
    let editor = fixture.editor(None).await;
    let (id, snapshot) = run(
        &editor,
        "SELECT generate_series(1::bigint, 1200); SELECT 8;",
    )
    .await;
    let batch = snapshot.batch.unwrap();
    let first_statement = &batch.statements[0];
    assert_eq!(first_statement.retained_rows.as_deref(), Some("500"));
    // The plain read is asked to stop at the cap. The server either stops it,
    // which stops the batch, or finishes first; a finish that raced the stop
    // retires the session before the next statement, and one that came before
    // the stop was sent runs it.
    if first_statement.state == EditorState::Cancelled {
        assert_eq!(
            first_statement.message.as_deref(),
            Some(worker::STOPPED_AT_CAP)
        );
        assert_eq!(first_statement.rows, "500");
        assert_eq!(batch.statements[1].state, EditorState::NotRun);
    } else {
        assert_eq!(first_statement.state, EditorState::Completed);
        assert_eq!(first_statement.rows, "1200");
        if batch.statements[1].state == EditorState::Completed {
            assert_eq!(
                editor.page(id, 1, 0).await.unwrap().page.rows[0],
                [Value::Int64("8".into())]
            );
        } else {
            assert_eq!(batch.statements[1].state, EditorState::NotRun);
        }
    }
    let first = editor.page(id, 0, 0).await.unwrap();
    assert_eq!(
        first.page.rows.first().unwrap()[0],
        Value::Int64("1".into())
    );
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn lost_backend_keeps_outcome_unknown_and_new_editor_verifies_independently() {
    let fixture = Fixture::new();
    fixture.enable_history().await;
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
    let journal = Journal::open(&fixture.directory.path().join("activity.sqlite")).unwrap();
    let receipt = journal
        .history_detail(fixture.connection, 3, id)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.entry.state, EditorState::OutcomeUnknown);
    assert_eq!(receipt.entry.affected_rows, None);
    assert!(receipt.template.is_none());
    let page = journal
        .history_list(fixture.connection, 3, None, 5)
        .unwrap();
    assert_eq!(page.entries.len(), 2);
    let skipped = page
        .entries
        .iter()
        .find(|entry| entry.ordinal == 2)
        .unwrap();
    assert_eq!(skipped.state, EditorState::NotRun);
    assert_eq!(skipped.affected_rows, None);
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
    fixture.enable_history().await;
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
    let (denied_id, denied) = run(
        &editor,
        "INSERT INTO ds_guard_revision VALUES (1); SELECT 1;",
    )
    .await;
    let batch = denied.batch.unwrap();
    assert_eq!(batch.statements[0].state, EditorState::NotRun);
    assert_eq!(batch.statements[1].state, EditorState::NotRun);
    let journal = Journal::open(&fixture.directory.path().join("activity.sqlite")).unwrap();
    let events = journal.events(denied_id).unwrap();
    assert!(events.iter().any(|e| e.state == OperationState::Running));
    assert!(events.last().unwrap().verified_not_dispatched);
    let receipt = journal
        .history_detail(fixture.connection, 3, denied_id)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.entry.state, EditorState::NotRun);
    assert_eq!(receipt.entry.affected_rows, None);
    let page = journal
        .history_list(fixture.connection, 3, None, 10)
        .unwrap();
    let siblings: Vec<_> = page
        .entries
        .iter()
        .filter(|e| e.statement_count == 2)
        .collect();
    assert_eq!(siblings.len(), 2);
    assert!(siblings.iter().all(|e| e.state == EditorState::NotRun));
    let (id, _) = run(&editor, "SELECT count(*) FROM ds_guard_revision;").await;
    assert_eq!(
        editor.page(id, 0, 0).await.unwrap().page.rows[0],
        [Value::Int64("0".into())]
    );
    editor.close().await.unwrap();
}

fn binding(key: &str, text: Option<&str>) -> EditorBinding {
    EditorBinding {
        key: key.to_owned(),
        value: text.map(str::to_owned),
    }
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn bound_values_preserve_exact_types_and_stay_out_of_failures_and_journal() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let note = "  QA ticket 7309: Ada's café; :amount, $8, $$ and a backslash \\  ";
    let decimal = "-12345678901234567890.000010";
    let sql = "SELECT :amount::numeric(30,6), $8::bigint, :empty::text, :nothing::text, \
               :binary::bytea, :note::text, :note::text, 'literal :unbound / $3'; \
               SELECT $8::bigint, :amount::text, :nothing::bigint;";
    let id = Uuid::new_v4();
    editor
        .start_bound(
            None,
            id,
            sql.into(),
            0,
            0,
            EditorScope::All,
            vec![
                binding(":nothing", None),
                binding(":binary", Some(r"\x00afff")),
                binding(":note", Some(note)),
                binding("$8", Some("9223372036854775807")),
                binding(":amount", Some(decimal)),
                binding(":empty", Some("")),
            ],
        )
        .await
        .unwrap();
    let view = finish(&editor).await;
    assert!(
        view.batch
            .as_ref()
            .unwrap()
            .statements
            .iter()
            .all(|s| s.state == EditorState::Completed)
    );
    assert!(!format!("{view:?}").contains(note));
    assert_eq!(
        editor.page(id, 0, 0).await.unwrap().page.rows[0],
        [
            Value::Decimal(decimal.into()),
            Value::Int64(i64::MAX.to_string()),
            Value::Text(String::new()),
            Value::Null,
            Value::Bytes(vec![0, 175, 255]),
            Value::Text(note.into()),
            Value::Text(note.into()),
            Value::Text("literal :unbound / $3".into()),
        ]
    );
    assert_eq!(
        editor.page(id, 1, 0).await.unwrap().page.rows[0],
        [
            Value::Int64(i64::MAX.to_string()),
            Value::Text(decimal.into()),
            Value::Null,
        ]
    );

    let invalid = "private-test-bind-value-517b";
    let failed = Uuid::new_v4();
    editor
        .start_bound(
            Some(id),
            failed,
            "SELECT :n::bigint;".into(),
            0,
            0,
            EditorScope::All,
            vec![binding(":n", Some(invalid))],
        )
        .await
        .unwrap();
    let view = finish(&editor).await;
    let statement = &view.batch.as_ref().unwrap().statements[0];
    assert_eq!(statement.state, EditorState::Failed);
    assert_eq!(statement.sqlstate.as_deref(), Some("22P02"));
    assert!(!format!("{view:?}").contains(invalid));
    assert_eq!(fixture.events(failed).last(), Some(&OperationState::Failed));
    let offset_run = Uuid::new_v4();
    let original = "SELECT '🌊', :long_parameter_name::text, ds_bound_fixture_missing_column;";
    editor
        .start_bound(
            Some(failed),
            offset_run,
            original.into(),
            0,
            0,
            EditorScope::All,
            vec![binding(":long_parameter_name", Some(note))],
        )
        .await
        .unwrap();
    let reported = &finish(&editor).await.batch.unwrap().statements[0];
    let offset = original[..original.find("ds_bound_fixture_missing_column").unwrap()]
        .encode_utf16()
        .count();
    assert_eq!(reported.sqlstate.as_deref(), Some("42703"));
    assert!(
        reported
            .message
            .as_ref()
            .unwrap()
            .contains(&format!("offset {offset} in the captured document"))
    );
    editor.close().await.unwrap();
    for entry in std::fs::read_dir(fixture.directory.path()).unwrap() {
        let entry = entry.unwrap();
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("activity.sqlite")
            && entry.path().is_file()
        {
            let bytes = std::fs::read(entry.path()).unwrap();
            for private in [note, decimal, invalid, "literal :unbound / $3"] {
                assert!(
                    !bytes
                        .windows(private.len())
                        .any(|s| s == private.as_bytes())
                );
            }
        }
    }
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn bound_preflight_rejects_an_entire_batch_before_the_first_write() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (previous, _) = run(
        &editor,
        "CREATE TEMP TABLE ds_editor_bound_preflight (n integer);",
    )
    .await;
    let sql = "INSERT INTO ds_editor_bound_preflight VALUES (:early); SELECT :later::text;";
    let id = Uuid::new_v4();
    let first = binding(":early", Some("1"));
    let later = binding(":later", None);
    let at_limit = "🌊".repeat(MAX_EDITOR_BINDING_BYTES / '🌊'.len_utf8());
    let over_limit = format!("{at_limit}x");
    let many = (0..=MAX_EDITOR_BINDINGS)
        .map(|k| binding(&format!(":p{k}"), None))
        .collect();
    let too_many_bytes = (0..4)
        .map(|k| binding(&format!(":p{k}"), Some(&at_limit)))
        .collect();
    for (bindings, expected) in [
        (vec![first.clone()], EditorError::MissingBinding),
        (
            vec![first.clone(), later.clone(), binding(":other", None)],
            EditorError::ExtraBinding,
        ),
        (
            vec![first.clone(), later.clone(), later],
            EditorError::DuplicateBinding,
        ),
        (
            vec![first.clone(), binding(":later", Some("a\0b"))],
            EditorError::BindingText,
        ),
        (
            vec![first.clone(), binding(":later", Some(&over_limit))],
            EditorError::BindingLimit,
        ),
        (many, EditorError::BindingLimit),
        (too_many_bytes, EditorError::BindingLimit),
    ] {
        let error = editor
            .start_bound(
                Some(previous),
                id,
                sql.into(),
                0,
                0,
                EditorScope::All,
                bindings,
            )
            .await
            .unwrap_err();
        assert_eq!(
            std::mem::discriminant(&error),
            std::mem::discriminant(&expected)
        );
        assert_eq!(current(&editor), Some(previous));
        assert!(fixture.events(id).is_empty());
    }
    let (read, _) = run(&editor, "SELECT count(*) FROM ds_editor_bound_preflight;").await;
    assert_eq!(
        editor.page(read, 0, 0).await.unwrap().page.rows[0],
        [Value::Int64("0".into())]
    );
    editor
        .start_bound(
            Some(read),
            id,
            "SELECT octet_length(:arg::text);".into(),
            0,
            0,
            EditorScope::All,
            vec![binding(":arg", Some(&at_limit))],
        )
        .await
        .unwrap();
    finish(&editor).await;
    assert_eq!(
        editor.page(id, 0, 0).await.unwrap().page.rows[0],
        [Value::Int64(MAX_EDITOR_BINDING_BYTES.to_string())]
    );
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn bound_retries_keep_the_original_values_scope_and_editor_session() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let second_editor = fixture.editor(None).await;
    let (previous, _) = run(
        &editor,
        "CREATE TEMP TABLE ds_editor_bound_replay (n int, note text);",
    )
    .await;
    let id = Uuid::new_v4();
    let sql = "INSERT INTO ds_editor_bound_replay VALUES (:n, $1); SELECT pg_sleep(0.25);";
    let values = vec![binding(":n", Some("34")), binding("$1", None)];
    editor
        .start_bound(
            Some(previous),
            id,
            sql.into(),
            0,
            0,
            EditorScope::All,
            values.clone(),
        )
        .await
        .unwrap();
    wait(&editor, |s| {
        s.batch
            .as_ref()
            .is_some_and(|b| b.statements[1].state == EditorState::Running)
    })
    .await;
    let mut reordered = values.clone();
    reordered.reverse();
    let receipt = editor
        .start_bound(
            Some(previous),
            id,
            sql.into(),
            0,
            0,
            EditorScope::All,
            reordered,
        )
        .await
        .unwrap();
    assert_eq!(receipt.batch.unwrap().id, id.to_string());
    for (prior, text, start, scope, parameters) in [
        (
            Some(previous),
            sql,
            0,
            EditorScope::All,
            vec![binding(":n", Some("35")), binding("$1", None)],
        ),
        (
            Some(previous),
            sql,
            0,
            EditorScope::All,
            vec![binding(":n", Some("34")), binding("$1", Some(""))],
        ),
        (
            Some(previous),
            sql,
            0,
            EditorScope::Statement,
            values.clone(),
        ),
        (Some(previous), sql, 1, EditorScope::All, values.clone()),
        (
            Some(previous),
            "SELECT :n::int, $1::text;",
            0,
            EditorScope::All,
            values.clone(),
        ),
        (Some(id), sql, 0, EditorScope::All, values.clone()),
    ] {
        assert!(matches!(
            editor
                .start_bound(prior, id, text.into(), start, start, scope, parameters)
                .await,
            Err(EditorError::RequestChanged)
        ));
    }
    assert!(matches!(
        second_editor
            .start_bound(None, id, sql.into(), 0, 0, EditorScope::All, values.clone())
            .await,
        Err(EditorError::Stale)
    ));
    assert!(second_editor.peek().batch.is_none());
    finish(&editor).await;
    let repeat = editor
        .start_bound(
            Some(previous),
            id,
            sql.into(),
            0,
            0,
            EditorScope::All,
            values.clone(),
        )
        .await
        .unwrap();
    assert!(!repeat.batch.unwrap().active);
    let (read, _) = run(&editor, "SELECT n,note FROM ds_editor_bound_replay;").await;
    assert_eq!(
        editor.page(read, 0, 0).await.unwrap().page.rows,
        [vec![Value::Int64("34".into()), Value::Null]]
    );
    assert!(matches!(
        editor
            .start_bound(Some(read), id, sql.into(), 0, 0, EditorScope::All, values)
            .await,
        Err(EditorError::Stale)
    ));
    second_editor.close().await.unwrap();
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn bound_selection_and_current_require_only_keys_in_the_chosen_utf16_range() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let sql = "SELECT '🌊', :outside::int;\nSELECT :here::text, $7::text;\nSELECT $7::text, :more::int;\nSELECT :tail::text;";
    let offset = |prefix: &str| sql[..sql.find(prefix).unwrap()].encode_utf16().count() as u32;
    let start = offset("SELECT :here");
    let end = offset("\nSELECT :tail");
    let id = Uuid::new_v4();
    let args = vec![binding("$7", Some("seven")), binding(":here", Some("here"))];
    let mut extra = args.clone();
    extra.push(binding(":outside", Some("91")));
    assert!(matches!(
        editor
            .start_bound(
                None,
                id,
                sql.into(),
                start,
                start,
                EditorScope::Statement,
                extra
            )
            .await,
        Err(EditorError::ExtraBinding)
    ));
    editor
        .start_bound(
            None,
            id,
            sql.into(),
            start,
            start,
            EditorScope::Statement,
            args.clone(),
        )
        .await
        .unwrap();
    assert_eq!(finish(&editor).await.batch.unwrap().statements.len(), 1);
    assert_eq!(
        editor.page(id, 0, 0).await.unwrap().page.rows[0],
        [Value::Text("here".into()), Value::Text("seven".into())]
    );
    let selected = Uuid::new_v4();
    assert!(matches!(
        editor
            .start_bound(
                Some(id),
                selected,
                sql.into(),
                start,
                end,
                EditorScope::Selection,
                args.clone()
            )
            .await,
        Err(EditorError::MissingBinding)
    ));
    let mut both = args;
    both.push(binding(":more", Some("73")));
    editor
        .start_bound(
            Some(id),
            selected,
            sql.into(),
            start,
            end,
            EditorScope::Selection,
            both,
        )
        .await
        .unwrap();
    let batch = finish(&editor).await.batch.unwrap();
    assert_eq!(batch.statements.len(), 2);
    assert_eq!(batch.statements[0].range.from, start);
    assert_eq!(batch.statements[1].range.to, end);
    assert_eq!(
        editor.page(selected, 1, 0).await.unwrap().page.rows[0],
        [Value::Text("seven".into()), Value::Int64("73".into())]
    );
    editor.close().await.unwrap();
}

fn small_results(fixture: &mut Fixture) {
    fixture.results = EditorResults(Arc::new(AsyncMutex::new(ResultStore::new(
        fixture.directory.path(),
        Limits {
            memory_bytes: 50_000,
            memory_per_result: 50_000,
            spill_bytes: 0,
            ..Limits::default()
        },
    ))));
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn a_plain_read_stops_on_the_server_at_the_display_cap() {
    let mut fixture = Fixture::new();
    small_results(&mut fixture);
    let editor = fixture.editor(None).await;
    let started = std::time::Instant::now();
    // Without the stop this reads two hundred million rows to the end. The
    // series is in the select list so the server streams it instead of
    // building it whole before the first row.
    let (id, done) = run(
        &editor,
        "SELECT generate_series(1, 200000000) AS g, repeat('x', 40)",
    )
    .await;
    assert!(started.elapsed() < Duration::from_secs(8));
    let statement = &done.batch.as_ref().unwrap().statements[0];
    assert_eq!(statement.state, EditorState::Cancelled);
    assert_eq!(statement.message.as_deref(), Some(worker::STOPPED_AT_CAP));
    let retained = statement.retained_rows.clone().unwrap();
    assert!(retained.parse::<u64>().unwrap() > 0);
    assert_eq!(statement.rows, retained);
    assert_eq!(done.transaction, EditorTransaction::Idle);
    // The server's own cancellation is the terminal outcome in the journal.
    assert_eq!(
        fixture.events(statement_id(&editor, id)).last(),
        Some(&OperationState::Cancelled)
    );
    // The session stays usable after the acknowledged stop.
    let (_, next) = run(&editor, "SELECT 1").await;
    assert_eq!(
        next.batch.unwrap().statements[0].state,
        EditorState::Completed
    );
}

fn statement_id(editor: &Editor, _run: Uuid) -> Uuid {
    let state = editor.0.shared.lock();
    let batch = state.batch.as_ref().unwrap();
    Uuid::parse_str(&batch.outputs[0].context.operation_id).unwrap()
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn a_read_in_an_open_transaction_is_not_cancelled_at_the_cap() {
    let mut fixture = Fixture::new();
    small_results(&mut fixture);
    let editor = fixture.editor(None).await;
    run(&editor, "BEGIN").await;
    let (_, done) = run(
        &editor,
        "SELECT g, repeat('x', 40) FROM generate_series(1, 20000) AS g",
    )
    .await;
    let statement = &done.batch.as_ref().unwrap().statements[0];
    assert_eq!(statement.state, EditorState::Completed);
    assert_eq!(statement.rows, "20000");
    assert!(statement.retained_rows.is_some());
    assert_ne!(statement.message.as_deref(), Some(worker::STOPPED_AT_CAP));
    // Cancelling would have aborted the operator's transaction.
    assert_eq!(done.transaction, EditorTransaction::Active);
    run(&editor, "ROLLBACK").await;
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn a_write_with_returning_is_read_to_its_end_at_the_cap() {
    let mut fixture = Fixture::new();
    small_results(&mut fixture);
    let editor = fixture.editor(None).await;
    run(&editor, "CREATE TEMP TABLE ds_cap_write (id int)").await;
    let (_, done) = run(
        &editor,
        "INSERT INTO ds_cap_write SELECT g FROM generate_series(1, 20000) AS g RETURNING id, repeat('x', 40)",
    )
    .await;
    let statement = &done.batch.as_ref().unwrap().statements[0];
    assert_eq!(statement.state, EditorState::Completed);
    assert_eq!(statement.affected_rows.as_deref(), Some("20000"));
    assert!(statement.retained_rows.is_some());
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn the_time_limit_is_a_setting_and_no_limit_waits() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let start = |limit| {
        let editor = editor.clone();
        async move {
            let id = Uuid::new_v4();
            editor
                .start_within(
                    current(&editor),
                    id,
                    "SELECT pg_sleep(2.5)".into(),
                    0,
                    0,
                    EditorScope::All,
                    Vec::new(),
                    limit,
                )
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let view = editor.peek();
                    if view.batch.as_ref().is_some_and(|b| !b.active) {
                        return view;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap()
        }
    };
    let limited = start(Some(Duration::from_secs(1))).await;
    assert_ne!(
        limited.batch.unwrap().statements[0].state,
        EditorState::Completed
    );
    // A cancelled statement can retire the session; continue on a fresh one.
    let editor = fixture.editor(None).await;
    let id = Uuid::new_v4();
    editor
        .start_within(
            None,
            id,
            "SELECT pg_sleep(2.5)".into(),
            0,
            0,
            EditorScope::All,
            Vec::new(),
            None,
        )
        .await
        .unwrap();
    let unlimited = finish(&editor).await;
    assert_eq!(
        unlimited.batch.unwrap().statements[0].state,
        EditorState::Completed
    );
}

/// Measure a large SELECT through the real editor with the desktop's default
/// result limits. Set DS_BIG_SQL; the report goes to standard output.
#[tokio::test]
#[ignore = "requires the large editor table from scripts/fixtures/big/editor.py"]
async fn measure_large_select() {
    let Ok(sql) = std::env::var("DS_BIG_SQL") else {
        return;
    };
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (_, pid) = run(&editor, "SELECT pg_backend_pid()").await;
    drop(pid);
    let started = std::time::Instant::now();
    let id = Uuid::new_v4();
    editor
        .start_within(
            current(&editor),
            id,
            sql,
            0,
            0,
            EditorScope::All,
            Vec::new(),
            None,
        )
        .await
        .unwrap();
    let mut first = None;
    let mut capped = None;
    let done = loop {
        let view = editor.peek();
        let statement = &view.batch.as_ref().unwrap().statements[0];
        if first.is_none() && statement.pages > 0 {
            first = Some(started.elapsed());
        }
        if capped.is_none() && statement.retained_rows.is_some() {
            capped = Some(started.elapsed());
        }
        if !view.batch.as_ref().unwrap().active {
            break view;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let total = started.elapsed();
    let statement = &done.batch.as_ref().unwrap().statements[0];
    println!(
        "first_page={:?} cap={:?} end={:?} state={:?} rows={} retained={:?} message={:?}",
        first,
        capped,
        total,
        statement.state,
        statement.rows,
        statement.retained_rows,
        statement.message
    );
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn a_stop_that_races_completion_retires_the_session() {
    let mut fixture = Fixture::new();
    small_results(&mut fixture);
    let mut editor = fixture.editor(None).await;
    let (mut stopped, mut finished, mut raced) = (0, 0, 0);
    // From results that end with the page that crosses the cap to results the
    // server is still producing when the stop arrives.
    let sizes = (0..40).map(|step| 1_000 * (1u64 << (step / 4)) + 250 * (step % 4));
    for size in sizes {
        let (_, created) = run(
            &editor,
            "CREATE TEMP TABLE IF NOT EXISTS ds_stop_race (n int)",
        )
        .await;
        assert_eq!(
            created.batch.unwrap().statements[0].state,
            EditorState::Completed
        );
        let (_, done) = run(
            &editor,
            &format!(
                "SELECT generate_series(1, {size}) AS g, repeat('x', 40); SELECT n FROM ds_stop_race;"
            ),
        )
        .await;
        let batch = done.batch.unwrap();
        let (first, second) = (&batch.statements[0], &batch.statements[1]);
        if first.state == EditorState::Cancelled {
            // The server acknowledged the stop: the batch stops there and the
            // session, with its temporary table, stays usable.
            stopped += 1;
            assert_eq!(first.message.as_deref(), Some(worker::STOPPED_AT_CAP));
            assert_eq!(second.state, EditorState::NotRun, "{size}: {second:?}");
            let (_, next) = run(&editor, "SELECT n FROM ds_stop_race").await;
            assert_eq!(
                next.batch.unwrap().statements[0].state,
                EditorState::Completed
            );
        } else if second.state == EditorState::Completed {
            // The result ended before the stop was sent; nothing was cancelled.
            finished += 1;
            assert_eq!(first.state, EditorState::Completed);
            assert_eq!(first.rows, size.to_string());
        } else {
            // The stop raced completion. The interrupt might still reach a later
            // statement, so the session is retired before anything else runs.
            raced += 1;
            assert_eq!(first.state, EditorState::Completed, "{size}: {first:?}");
            assert_eq!(first.rows, size.to_string());
            assert_eq!(second.state, EditorState::NotRun, "{size}: {second:?}");
            let next = editor
                .start(
                    current(&editor),
                    Uuid::new_v4(),
                    "SELECT 1".into(),
                    0,
                    0,
                    EditorScope::All,
                )
                .await;
            assert!(matches!(next, Err(EditorError::Closed)), "{next:?}");
            editor = fixture.editor(None).await;
        }
    }
    println!("stopped={stopped} finished={finished} raced={raced}");
    assert!(stopped > 0, "no result was stopped at the cap");
    assert!(raced > 0, "no stop raced completion");
}
