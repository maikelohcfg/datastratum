use super::*;

async fn estimated(
    editor: &Editor,
    source: &str,
    bindings: Vec<EditorBinding>,
) -> (Uuid, EditorPlanSnapshot) {
    let id = Uuid::new_v4();
    let previous = editor
        .plan_status()
        .map(|p| Uuid::parse_str(&p.id).unwrap());
    editor
        .estimate(
            previous,
            id,
            source.into(),
            0,
            0,
            EditorScope::Statement,
            bindings,
        )
        .await
        .unwrap();
    (id, terminal(editor).await)
}

async fn terminal(editor: &Editor) -> EditorPlanSnapshot {
    tokio::time::timeout(Duration::from_secs(16), async {
        loop {
            let plan = editor.plan_status().unwrap();
            if !matches!(
                plan.state,
                EditorPlanState::Planning | EditorPlanState::Cancelling
            ) {
                return plan;
            }
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
    })
    .await
    .expect("terminal estimate")
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn same_session_estimates_preserve_results_writes_settings_and_private_native_json() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let sql = "CREATE TEMP TABLE ds_estimate_items(id int, note text);
        BEGIN; SET LOCAL statement_timeout='1600ms';
        INSERT INTO ds_estimate_items VALUES (1, 'previous'); SELECT note FROM ds_estimate_items";
    let (batch, before) = run(&editor, sql).await;
    assert_eq!(before.transaction, EditorTransaction::Active);
    let page = editor.page(batch, 4, 0).await.unwrap();

    let filter = "private_estimate_fixture_73";
    let source =
        "UPDATE ds_estimate_items SET note='modified' WHERE note=:filter::text RETURNING id";
    let bindings = vec![binding(":filter", Some(filter))];
    let (id, plan) = estimated(&editor, source, bindings.clone()).await;
    assert_eq!(plan.state, EditorPlanState::Completed, "{plan:?}");
    assert_eq!(plan.transaction, EditorTransaction::Active);
    let root = plan.root.as_ref().unwrap();
    assert_eq!(root.node_type, "ModifyTable");
    assert_eq!(root.operation.as_deref(), Some("Update"));
    assert!(!format!("{plan:?}").contains(filter));
    let raw = editor.plan_native_json(id).unwrap();
    assert!(raw.contains("Filter") && raw.contains(filter));
    assert!(editor.plan_native_json(Uuid::new_v4()).is_err());
    let after = editor.peek();
    assert_eq!(after.editor_id, before.editor_id);
    assert_eq!(after.transaction, before.transaction);
    let original_batch = before.batch.as_ref().unwrap();
    let retained_batch = after.batch.as_ref().unwrap();
    assert_eq!(retained_batch.id, original_batch.id);
    assert_eq!(
        retained_batch.statements.len(),
        original_batch.statements.len()
    );
    for (retained, expected) in retained_batch
        .statements
        .iter()
        .zip(&original_batch.statements)
    {
        assert_eq!(
            (
                retained.range,
                retained.state,
                retained.pages,
                &retained.rows
            ),
            (
                expected.range,
                expected.state,
                expected.pages,
                &expected.rows
            )
        );
    }
    assert_eq!(
        editor.page(batch, 4, 0).await.unwrap().page.rows,
        page.page.rows
    );
    assert_eq!(
        editor
            .estimate(
                None,
                id,
                source.into(),
                0,
                0,
                EditorScope::Statement,
                bindings
            )
            .await
            .unwrap(),
        plan
    );
    assert!(matches!(
        editor
            .estimate(
                None,
                id,
                source.into(),
                0,
                0,
                EditorScope::Statement,
                vec![binding(":filter", Some("different"))]
            )
            .await,
        Err(EditorError::RequestChanged)
    ));
    assert_eq!(fixture.events(id).last(), Some(&OperationState::Completed));

    let (_, failed) = estimated(
        &editor,
        "SELECT :amount::integer",
        vec![binding(":amount", Some(filter))],
    )
    .await;
    assert_eq!(failed.state, EditorPlanState::Failed, "{failed:?}");
    assert_eq!(failed.sqlstate.as_deref(), Some("22P02"));
    assert_eq!(failed.transaction, EditorTransaction::Active);
    assert!(!format!("{failed:?}").contains(filter));
    assert!(editor.plan_native_json(id).is_err());
    let (observed, _) = run(
        &editor,
        "SELECT note, current_setting('statement_timeout') FROM ds_estimate_items",
    )
    .await;
    assert_eq!(
        editor.page(observed, 0, 0).await.unwrap().page.rows,
        [vec![
            Value::Text("previous".into()),
            Value::Text("1600ms".into())
        ]]
    );
    run(&editor, "ROLLBACK").await;
    let (_, idle) = estimated(
        &editor,
        "INSERT INTO ds_estimate_items VALUES (17, 'never_inserted')",
        vec![],
    )
    .await;
    assert_eq!(
        (idle.state, idle.transaction),
        (EditorPlanState::Completed, EditorTransaction::Idle)
    );
    let (observed, _) = run(&editor, "SELECT count(*) FROM ds_estimate_items").await;
    assert_eq!(
        editor.page(observed, 0, 0).await.unwrap().page.rows,
        [vec![Value::Int64("0".into())]]
    );
    editor.close().await.unwrap();
    assert!(matches!(
        editor.plan_native_json(Uuid::parse_str(&idle.id).unwrap()),
        Err(EditorError::Closed)
    ));
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 owner loopback fixture"]
async fn cancellation_during_native_prepare_restores_the_pinned_transaction() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let locker = fixture.editor(None).await;
    let (batch, _) = run(
        &editor,
        "CREATE TEMP TABLE ds_estimate_lock(id int);
        BEGIN; SAVEPOINT datastratum_private_estimate;
        SELECT pg_my_temp_schema()::regnamespace::text, pg_backend_pid()",
    )
    .await;
    let rows = editor.page(batch, 3, 0).await.unwrap().page.rows;
    let [Value::Text(schema), Value::Int64(pid)] = rows[0].as_slice() else {
        panic!("fixture session identity")
    };
    let suffix = schema
        .strip_prefix("pg_temp_")
        .unwrap()
        .parse::<u32>()
        .unwrap();
    let pid: u32 = pid.parse().unwrap();
    let lock =
        format!("BEGIN; LOCK TABLE pg_temp_{suffix}.ds_estimate_lock IN ACCESS EXCLUSIVE MODE");
    let (_, locked) = run(&locker, &lock).await;
    assert_eq!(locked.transaction, EditorTransaction::Active);
    let id = Uuid::new_v4();
    editor
        .estimate(
            None,
            id,
            "SELECT * FROM ds_estimate_lock".into(),
            0,
            0,
            EditorScope::Statement,
            vec![],
        )
        .await
        .unwrap();
    let observation =
        format!("SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_locks WHERE pid={pid} AND NOT granted)");
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (observed, _) = run(&locker, &observation).await;
            if locker.page(observed, 0, 0).await.unwrap().page.rows[0] == [Value::Bool(true)] {
                break;
            }
        }
    })
    .await
    .expect("actual PostgreSQL lock wait");
    assert!(matches!(
        editor
            .start(
                Some(batch),
                Uuid::new_v4(),
                "SELECT 1".into(),
                0,
                0,
                EditorScope::Statement
            )
            .await,
        Err(EditorError::Busy)
    ));
    let stopping = editor.cancel_plan(id).await.unwrap();
    assert_eq!(stopping.state, EditorPlanState::Cancelling);
    let done = terminal(&editor).await;
    assert_eq!(done.state, EditorPlanState::Cancelled, "{done:?}");
    assert_eq!(done.sqlstate.as_deref(), Some("57014"));
    assert_eq!(done.transaction, EditorTransaction::Active);
    assert_eq!(fixture.events(id).last(), Some(&OperationState::Cancelled));
    run(&locker, "ROLLBACK").await;
    let (_, restored) = run(&editor, "ROLLBACK TO datastratum_private_estimate; COMMIT").await;
    assert_eq!(restored.transaction, EditorTransaction::Idle);
    assert!(
        restored
            .batch
            .unwrap()
            .statements
            .iter()
            .all(|s| s.state == EditorState::Completed)
    );
    locker.close().await.unwrap();
    editor.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 owner loopback fixture"]
async fn effective_reader_role_and_native_plan_retirement_follow_the_pinned_editor() {
    let fixture = Fixture::new();
    let editor = fixture.editor(None).await;
    let (_, active) = run(&editor, "BEGIN; SET LOCAL ROLE ds_reader").await;
    assert_eq!(active.transaction, EditorTransaction::Active);
    let (_, allowed) = estimated(&editor, "SELECT total FROM public.orders LIMIT 1", vec![]).await;
    assert_eq!(allowed.state, EditorPlanState::Completed, "{allowed:?}");
    let (_, denied) = estimated(
        &editor,
        "UPDATE public.orders SET total=total WHERE false",
        vec![],
    )
    .await;
    assert_eq!(denied.state, EditorPlanState::Failed, "{denied:?}");
    assert_eq!(denied.sqlstate.as_deref(), Some("42501"));
    assert_eq!(denied.transaction, EditorTransaction::Active);
    let (observed, _) = run(&editor, "SELECT current_user::text").await;
    assert_eq!(
        editor.page(observed, 0, 0).await.unwrap().page.rows[0],
        [Value::Text("ds_reader".into())]
    );
    run(&editor, "ROLLBACK").await;
    let (id, completed) = estimated(&editor, "SELECT 1", vec![]).await;
    assert!(editor.plan_native_json(id).is_ok());
    // Terminates only this test's disposable fixture connection.
    let (_, gone) = run(
        &editor,
        "SELECT pg_catalog.pg_terminate_backend(pg_catalog.pg_backend_pid())",
    )
    .await;
    assert_eq!(gone.transaction, EditorTransaction::Unknown);
    assert!(matches!(
        editor.plan_native_json(id),
        Err(EditorError::Closed)
    ));
    assert_eq!(editor.plan_status(), Some(completed));
    let _ = editor.close().await;
}
