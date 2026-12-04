use datastratum_core::Value;
use datastratum_mysql::{EditorFailure, Family, MysqlConnection, MysqlEditor, StatementOutcome};
use std::{env, fs, path::Path, time::Duration};
use uuid::Uuid;

async fn step(editor: &mut MysqlEditor, sql: &str) -> StatementOutcome {
    let id = Uuid::new_v4();
    editor.cancel_handle().arm(id).unwrap();
    editor.execute(id, sql).await
}
async fn success(editor: &mut MysqlEditor, sql: &str) -> StatementOutcome {
    let out = step(editor, sql).await;
    assert!(
        out.error.is_none(),
        "fixture statement {sql} failed: {:?}",
        out.error
    );
    assert!(out.state.is_some());
    out
}
async fn handshake(root: &Path, phase: &str) {
    fs::write(root.join(phase), "").unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while !root.join(format!("{phase}.ok")).exists() {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("fixture observer timeout");
}
#[tokio::test]
#[ignore = "scripts/check-mysql-editor-native.py owns the isolated TLS fixture and acknowledgement relay"]
async fn independent_verified_editor() {
    let root = std::path::PathBuf::from(env::var_os("DS_EDITOR_ROOT").unwrap());
    let family = if env::var("DS_EDITOR_FAMILY").unwrap() == "mysql" {
        Family::Mysql
    } else {
        Family::Mariadb
    };
    let port = env::var("DS_EDITOR_PORT").unwrap().parse().unwrap();
    let relay = env::var("DS_EDITOR_RELAY_PORT").unwrap().parse().unwrap();
    let pass = fs::read_to_string(root.join("reader")).unwrap();
    let pass = pass.strip_suffix('\n').unwrap().as_bytes();
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let open = |port, user| {
        MysqlConnection::connect_for_editor(
            family,
            "127.0.0.1",
            port,
            "datastratum_fixture",
            user,
            pass,
            Some(&ca),
        )
    };
    let mut a = open(port, "ds_editor_writer")
        .await
        .unwrap()
        .into_editor()
        .await
        .unwrap();
    let mut b = open(port, "ds_profile_reader")
        .await
        .unwrap()
        .into_editor()
        .await
        .unwrap();
    assert!(a.state().autocommit && !a.state().in_transaction);
    assert!(!a.state().sql_mode.contains("ANSI_QUOTES"));
    let r=success(&mut a,"SELECT id,unsigned_value,exact_value,binary_value,local_time,notes FROM fixture_type_samples ORDER BY id").await;
    let set = &r.sets[0];
    assert_eq!(set.columns.len(), 6);
    assert_eq!(set.rows.len(), 2);
    assert_eq!(set.rows[0][1], Value::UInt64("18446744073709551615".into()));
    assert_eq!(set.rows[1][1], Value::UInt64("9007199254740993".into()));
    assert_eq!(
        set.rows[0][2],
        Value::Decimal("12345678901234567890.123456789012345678".into())
    );
    assert_eq!(
        set.rows[1][2],
        Value::Decimal("-0.000000000000000001".into())
    );
    assert_eq!(set.columns[2].native_type, "decimal(38,18)");
    assert_eq!(set.rows[0][3], Value::Bytes(vec![0, 255, 171]));
    assert_eq!(set.rows[1][3], Value::Bytes(vec![]));
    assert_eq!(
        set.rows[0][4],
        Value::Temporal("2024-11-03 01:30:00.123456".into())
    );
    assert_eq!(set.rows[0][5], Value::Null);
    assert_eq!(set.rows[1][5], Value::Text("".into()));
    let multi = success(&mut a, "CALL editor_result_sets()").await;
    assert_eq!(multi.sets.len(), 2);
    assert_eq!(multi.sets[0].rows[0][0], Value::Int64("17".into()));
    assert_eq!(multi.sets[1].rows[0][0], Value::Text("two".into()));
    let invalid = step(
        &mut b,
        "SELECT ds_absent_column FROM fixture_type_samples LIMIT 0",
    )
    .await;
    let err = invalid.error.unwrap();
    assert_eq!(err.code, Some(1054));
    assert_eq!(err.sqlstate.as_deref(), Some("42S22"));
    assert!(invalid.state.is_some());
    let multi=step(&mut a,"UPDATE editor_ledger SET amount=500 WHERE id=1; UPDATE editor_ledger SET amount=999 WHERE id=1").await;
    assert_eq!(multi.error.unwrap().kind, EditorFailure::Database);
    let id = Uuid::new_v4();
    let cancel = a.cancel_handle();
    cancel.arm(id).unwrap();
    assert!(!cancel.request(id).await.unwrap());
    let stopped = a
        .execute(id, "UPDATE editor_ledger SET amount=777 WHERE id=1")
        .await;
    let err = stopped.error.unwrap();
    assert_eq!(err.kind, EditorFailure::Interrupted);
    assert_eq!(err.code, None);
    let limit = success(&mut b, "SELECT REPEAT('x',80000)").await;
    assert!(limit.limited && limit.sets[0].limited && limit.sets[0].rows.is_empty());
    assert!(
        success(&mut a, "START TRANSACTION")
            .await
            .state
            .unwrap()
            .in_transaction
    );
    assert_eq!(
        success(
            &mut a,
            "UPDATE editor_ledger SET amount=amount+3 WHERE id=1"
        )
        .await
        .affected_rows,
        Some(1)
    );
    assert_eq!(
        success(&mut b, "SELECT amount FROM editor_ledger WHERE id=1")
            .await
            .sets[0]
            .rows[0][0],
        Value::Int64("0".into())
    );
    assert!(
        !success(&mut a, "ROLLBACK")
            .await
            .state
            .unwrap()
            .in_transaction
    );
    assert!(
        !success(&mut a, "SET autocommit=0")
            .await
            .state
            .unwrap()
            .autocommit
    );
    success(
        &mut a,
        "UPDATE editor_ledger SET amount=amount+4 WHERE id=1",
    )
    .await;
    assert!(a.state().in_transaction);
    success(&mut a, "SET autocommit=1").await;
    assert!(a.state().autocommit && !a.state().in_transaction);
    success(&mut a, "SET @ds_editor_local='alpha'").await;
    assert_eq!(
        success(&mut b, "SELECT @ds_editor_local").await.sets[0].rows[0][0],
        Value::Null
    );

    let r=success(&mut b,"WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<32) SELECT a.i FROM n AS a CROSS JOIN n AS b").await;
    assert!(r.limited && r.sets[0].rows.len() == 1000);
    assert!(!success(&mut b, "SELECT 2").await.limited);
    let mut wide = open(port, "ds_profile_reader")
        .await
        .unwrap()
        .into_editor()
        .await
        .unwrap();
    let partial = step(&mut wide, "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<31) SELECT IF(a.i=31 AND b.i=31,REPEAT('x',9437184),'x') FROM n AS a CROSS JOIN n AS b ORDER BY a.i,b.i").await;
    assert_eq!(
        partial.error.unwrap().kind,
        EditorFailure::ResultPacketTooLarge
    );
    assert_eq!(partial.sets[0].rows.len(), 1000);
    assert!(partial.sets[0].limited && partial.state.is_none());
    assert_eq!(
        step(&mut wide, "SELECT 3").await.error.unwrap().kind,
        EditorFailure::Rejected
    );
    assert!(!success(&mut b, "SELECT 4").await.limited);
    let mode = success(&mut a, "SET SESSION sql_mode='ANSI_QUOTES'")
        .await
        .state
        .unwrap();
    assert_eq!(mode.sql_mode, "ANSI_QUOTES");
    assert!(!b.state().sql_mode.contains("ANSI_QUOTES"));
    success(&mut a, "START TRANSACTION").await;
    assert!(a.state().in_transaction);
    let ddl = success(&mut a, "TRUNCATE TABLE editor_ddl_probe").await;
    assert!(!ddl.state.unwrap().in_transaction);

    let denied_id = Uuid::new_v4();
    let denied = a.cancel_handle();
    denied.arm(denied_id).unwrap();
    let (finished, denial) = tokio::join!(
        a.execute(
            denied_id,
            "SELECT amount FROM editor_ledger WHERE SLEEP(2)=0"
        ),
        async {
            handshake(&root, "deny-control").await;
            denied.request(denied_id).await
        }
    );
    let error = denial.unwrap_err();
    assert_eq!(error.kind, EditorFailure::Control);
    assert_eq!(error.code, Some(1045));
    assert_eq!(error.sqlstate.as_deref(), Some("28000"));
    assert!(finished.error.is_none() && finished.state.is_some());
    handshake(&root, "restore-control").await;
    let id = Uuid::new_v4();
    let cancel = a.cancel_handle();
    cancel.arm(id).unwrap();
    let (out, request) = tokio::join!(
        a.execute(id, "SELECT amount FROM editor_ledger WHERE SLEEP(30)=0"),
        async {
            handshake(&root, "running").await;
            cancel.request(id).await
        }
    );
    assert!(request.unwrap());
    let err = out.error.unwrap();
    assert_eq!(err.kind, EditorFailure::Interrupted);
    assert_eq!(err.code, Some(1317));
    assert_eq!(err.sqlstate.as_deref(), Some("70100"));
    assert!(!cancel.request(id).await.unwrap());
    assert!(out.state.is_some());
    success(&mut a, "SELECT 1").await;
    a.close().await.unwrap();
    b.close().await.unwrap();

    let mut lost = open(relay, "ds_editor_writer")
        .await
        .unwrap()
        .into_editor()
        .await
        .unwrap();
    success(&mut lost, "START TRANSACTION").await;
    success(
        &mut lost,
        "UPDATE editor_ledger SET amount=amount+7 WHERE id=1",
    )
    .await;
    handshake(&root, "ready-commit").await;
    let lost_ack = step(&mut lost, "COMMIT").await;
    assert_eq!(lost_ack.error.unwrap().kind, EditorFailure::Unknown);
    assert!(lost_ack.state.is_none());
    let _ = lost.close().await;
    let mut verify = open(port, "ds_profile_reader")
        .await
        .unwrap()
        .into_editor()
        .await
        .unwrap();
    assert_eq!(
        success(&mut verify, "SELECT amount FROM editor_ledger WHERE id=1")
            .await
            .sets[0]
            .rows[0][0],
        Value::Int64("11".into())
    );
    let changed = step(&mut verify, "SET character_set_results=latin1").await;
    assert_eq!(changed.error.unwrap().kind, EditorFailure::StateUnavailable);
    assert!(changed.state.is_none());
    let _ = verify.close().await;
}
