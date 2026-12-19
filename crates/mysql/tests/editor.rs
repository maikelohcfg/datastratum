use datastratum_core::{
    Column, MysqlEditorCell, MysqlOmittedCell, QueryExportChunk, QueryExportSink, Row, Value,
};
use datastratum_mysql::{
    EditorFailure, Family, MysqlConnection, MysqlEditor, NativeSet, Packets, StatementOutcome,
};
use std::{
    env, fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

trait ExactCell {
    fn value(&self, row: usize, column: usize) -> Value;
}

impl ExactCell for NativeSet {
    fn value(&self, row: usize, column: usize) -> Value {
        let page = self.rows.read(row..row + 1).unwrap();
        let MysqlEditorCell::Value(value) = &page.rows[0][column] else {
            panic!("unexpected omitted cell");
        };
        value.clone()
    }
}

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
async fn version_at_least(editor: &mut MysqlEditor, wanted: u32) -> bool {
    let r = success(editor, "SELECT VERSION()").await;
    let Value::Text(version) = r.sets[0].value(0, 0) else {
        panic!("server version type");
    };
    let mut parts = version
        .split(['.', '-'])
        .map(|p| p.parse::<u32>().unwrap_or(0));
    parts.next().unwrap_or(0) * 1000 + parts.next().unwrap_or(0) >= wanted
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

/// A plain read that fills its budget is stopped on the server, unless it
/// ends before the stop arrives. A stop is an Interrupted error, never success.
fn ended_or_stopped_at_cap(out: &StatementOutcome) -> bool {
    match &out.error {
        None => !out.stopped_at_cap,
        Some(error) => {
            out.stopped_at_cap
                && error.kind == EditorFailure::Interrupted
                && error.code == Some(1317)
        }
    }
}

#[derive(Default)]
struct ExportRows {
    columns: Vec<Column>,
    count: usize,
    first: Option<Row>,
    last: Option<Row>,
}

fn export_sink(rows: &Arc<Mutex<ExportRows>>, fail: bool) -> QueryExportSink {
    let rows = Arc::clone(rows);
    QueryExportSink::new(
        Uuid::new_v4().to_string(),
        move |chunk| {
            let rows = Arc::clone(&rows);
            Box::pin(async move {
                if fail {
                    return Err("Fixture writer declined the stream.".into());
                }
                let mut proof = rows.lock().unwrap();
                match chunk {
                    QueryExportChunk::Columns(columns) => {
                        assert!(proof.columns.is_empty());
                        proof.columns = columns;
                    }
                    QueryExportChunk::Rows(mut rows) => {
                        assert!(!proof.columns.is_empty());
                        assert!(!rows.is_empty() && rows.len() <= 256);
                        if proof.count == 0 {
                            proof.first = rows.first().cloned();
                        }
                        proof.count += rows.len();
                        proof.last = rows.pop();
                    }
                }
                Ok(())
            })
        },
        |_| panic!("SQL export uses the asynchronous sink"),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    )
}

async fn export_streaming(editor: &mut MysqlEditor, directory: &Path) {
    let rows = Arc::new(Mutex::new(ExportRows::default()));
    let id = Uuid::new_v4();
    editor.cancel_handle().arm(id).unwrap();
    let (outcome, exported) = editor
        .execute_streaming(
            id,
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<46) \
         SELECT a.i*2209+b.i*47+c.i AS n, \
         IF(a.i+b.i+c.i=0,REPEAT('x',80000),'') AS wide, \
         CAST(18446744073709551615 AS UNSIGNED) AS exact \
         FROM n AS a CROSS JOIN n AS b CROSS JOIN n AS c ORDER BY n",
            datastratum_mysql::EDITOR_BATCH_BYTES,
            directory,
            &export_sink(&rows, false),
        )
        .await;
    exported.unwrap();
    assert!(outcome.error.is_none() && outcome.state.is_some());
    assert!(!outcome.limited && !outcome.sets[0].rows.has_omitted_cells());
    assert_eq!(outcome.sets[0].rows.len(), 103_823);
    let late = outcome.sets[0].rows.page_range(100, 1000).unwrap();
    assert_eq!(late.rows.start, 100_000);
    assert_eq!(late.page_count, 104);
    {
        let proof = rows.lock().unwrap();
        assert_eq!(proof.columns, outcome.sets[0].columns);
        assert_eq!(proof.count, 103_823);
        assert_eq!(
            proof.first.as_ref().unwrap(),
            &[
                Value::Int64("0".into()),
                Value::Text("x".repeat(80000)),
                Value::UInt64("18446744073709551615".into()),
            ]
        );
        assert_eq!(
            proof.last.as_ref().unwrap()[0],
            Value::Int64("103822".into())
        );
    }

    let rows = Arc::new(Mutex::new(ExportRows::default()));
    let id = Uuid::new_v4();
    editor.cancel_handle().arm(id).unwrap();
    let (multi, exported) = editor
        .execute_streaming(
            id,
            "CALL editor_result_sets()",
            0,
            directory,
            &export_sink(&rows, false),
        )
        .await;
    exported.unwrap();
    assert!(multi.error.is_none() && multi.state.is_some());
    assert_eq!(multi.sets.len(), 2);
    assert_eq!(
        rows.lock().unwrap().first,
        Some(vec![Value::Int64("17".into())])
    );
    assert_eq!(rows.lock().unwrap().count, 1);

    success(editor, "SET @ds_export_count=0").await;
    let id = Uuid::new_v4();
    editor.cancel_handle().arm(id).unwrap();
    let (executed, exported) = editor
        .execute_streaming(
            id,
            "SELECT @ds_export_count:=@ds_export_count+1 AS n",
            0,
            directory,
            &export_sink(&rows, true),
        )
        .await;
    assert_eq!(exported.unwrap_err(), "Fixture writer declined the stream.");
    assert!(executed.error.is_none() && executed.state.is_some());
    let once = success(editor, "SELECT CAST(@ds_export_count AS SIGNED)").await;
    assert_eq!(once.sets[0].value(0, 0), Value::Int64("1".into()));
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
        MysqlConnection::connect_saved(
            family,
            "127.0.0.1",
            port,
            "datastratum_fixture",
            user,
            Some(pass),
            true,
            Some(&ca),
            None,
            Packets::EditorQuery,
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
    assert_eq!(
        set.value(0, 1),
        Value::UInt64("18446744073709551615".into())
    );
    assert_eq!(set.value(1, 1), Value::UInt64("9007199254740993".into()));
    assert_eq!(
        set.value(0, 2),
        Value::Decimal("12345678901234567890.123456789012345678".into())
    );
    assert_eq!(
        set.value(1, 2),
        Value::Decimal("-0.000000000000000001".into())
    );
    assert_eq!(set.columns[2].native_type, "decimal(38,18)");
    assert_eq!(set.value(0, 3), Value::Bytes(vec![0, 255, 171]));
    assert_eq!(set.value(1, 3), Value::Bytes(vec![]));
    assert_eq!(
        set.value(0, 4),
        Value::Temporal("2024-11-03 01:30:00.123456".into())
    );
    assert_eq!(set.value(0, 5), Value::Null);
    assert_eq!(set.value(1, 5), Value::Text("".into()));
    if family == Family::Mariadb && version_at_least(&mut a, 11_004).await {
        // MariaDB 11.4 defaults utf8mb4 to utf8mb4_uca1400_ai_ci, whose collation
        // id exceeds the classic range. Its values must still read as text.
        let uca = "SELECT _utf8mb4'caf\u{e9}' COLLATE utf8mb4_uca1400_ai_ci AS a, \
                   _utf8mb3'caf\u{e9}' COLLATE utf8mb3_uca1400_as_cs AS b";
        for names in [
            "SET NAMES utf8mb4",
            "SET NAMES utf8mb4 COLLATE utf8mb4_uca1400_ai_ci",
        ] {
            success(&mut a, names).await;
            let r = success(&mut a, uca).await;
            let set = &r.sets[0];
            assert_eq!(set.value(0, 0), Value::Text("caf\u{e9}".into()), "{names}");
            assert_eq!(set.value(0, 1), Value::Text("caf\u{e9}".into()), "{names}");
        }
        success(&mut a, "SET NAMES utf8mb4").await;
    }
    let multi = success(&mut a, "CALL editor_result_sets()").await;
    assert_eq!(multi.sets.len(), 2);
    assert_eq!(multi.sets[0].value(0, 0), Value::Int64("17".into()));
    assert_eq!(multi.sets[1].value(0, 0), Value::Text("two".into()));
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
    let limit = success(&mut b, "SELECT REPEAT('x',300000)").await;
    assert!(!limit.limited);
    assert!(limit.sets[0].rows.has_omitted_cells());
    assert_eq!(
        limit.sets[0].rows.read(0..1).unwrap().rows[0][0],
        MysqlEditorCell::Omitted(MysqlOmittedCell::Omitted { bytes: 300000 })
    );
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
            .value(0, 0),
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
        success(&mut b, "SELECT @ds_editor_local").await.sets[0].value(0, 0),
        Value::Null
    );
    export_streaming(&mut a, &root).await;

    let r=success(&mut b,"WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<32) SELECT a.i*33+b.i, REPEAT('x',9000) FROM n AS a CROSS JOIN n AS b ORDER BY a.i,b.i").await;
    assert!(!r.limited && r.sets[0].rows.len() == 1089 && r.retained_bytes > 8 * 1024 * 1024);
    assert_eq!(r.sets[0].value(1000, 0), Value::Int64("1000".into()));
    assert_eq!(r.sets[0].value(1088, 1), Value::Text("x".repeat(9000)));
    let empty = success(&mut b, "SELECT 1 AS id WHERE 1=0").await;
    assert!(empty.sets[0].rows.is_empty() && !empty.limited);
    assert_eq!(empty.sets[0].columns[0].name, "id");
    let dense = "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<31) SELECT REPEAT('z',9000) FROM n a CROSS JOIN n b";
    let id = Uuid::new_v4();
    b.cancel_handle().arm(id).unwrap();
    let unavailable = b
        .execute_retaining(
            id,
            dense,
            64 * 1024 * 1024,
            &root.join("missing-spool-directory"),
        )
        .await;
    assert!(ended_or_stopped_at_cap(&unavailable) && unavailable.state.is_some());
    assert!(unavailable.limited && unavailable.sets[0].storage_unavailable);
    assert_eq!(
        unavailable.sets[0].value(0, 0),
        Value::Text("z".repeat(9000))
    );
    let id = Uuid::new_v4();
    b.cancel_handle().arm(id).unwrap();
    let capped = b.execute_retaining(id, dense, 16 * 1024, &root).await;
    assert!(ended_or_stopped_at_cap(&capped) && capped.state.is_some() && capped.limited);
    assert!(!capped.sets[0].storage_unavailable && capped.sets[0].rows.len() == 1);
    let recovered = success(
        &mut b,
        "SELECT 1,REPEAT('x',9437184) UNION ALL SELECT 2,'following' ORDER BY 1",
    )
    .await;
    let first = recovered.sets[0].rows.read(0..1).unwrap();
    assert_eq!(
        first.rows[0][1],
        MysqlEditorCell::Omitted(MysqlOmittedCell::Omitted { bytes: 9437184 })
    );
    assert_eq!(
        recovered.sets[0].value(1, 1),
        Value::Text("following".into())
    );
    assert!(!recovered.limited && !success(&mut b, "SELECT 2").await.limited);
    let mut wide = open(port, "ds_profile_reader")
        .await
        .unwrap()
        .into_editor()
        .await
        .unwrap();
    let partial = step(&mut wide, "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<31) SELECT IF(a.i=31 AND b.i=31,REPEAT('x',9437184),'x'), IF(a.i=31 AND b.i=31,REPEAT('y',9437184),'y') FROM n AS a CROSS JOIN n AS b ORDER BY a.i,b.i").await;
    assert_eq!(
        partial.error.unwrap().kind,
        EditorFailure::ResultPacketTooLarge
    );
    assert_eq!(partial.sets[0].rows.len(), 1023);
    assert!(partial.sets[0].incomplete && !partial.sets[0].limited && partial.state.is_none());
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
            .value(0, 0),
        Value::Int64("11".into())
    );
    let changed = step(&mut verify, "SET character_set_results=latin1").await;
    assert_eq!(changed.error.unwrap().kind, EditorFailure::StateUnavailable);
    assert!(changed.state.is_none());
    let _ = verify.close().await;
}

/// Measure a large SELECT on the MySQL editor and check that the server stops
/// a plain read at the display cap. Needs the table from
/// `scripts/fixtures/big/editor.py` and DS_BIG_MYSQL_PORT and
/// DS_BIG_MYSQL_PASSWORD_FILE for this checkout's fixture root login.
#[tokio::test]
#[ignore = "requires the large editor table from scripts/fixtures/big/editor.py"]
async fn measure_large_select_and_stop_at_cap() {
    let (Ok(port), Ok(file)) = (
        env::var("DS_BIG_MYSQL_PORT"),
        env::var("DS_BIG_MYSQL_PASSWORD_FILE"),
    ) else {
        return;
    };
    let family = if env::var("DS_BIG_MYSQL_FAMILY").as_deref() == Ok("mariadb") {
        Family::Mariadb
    } else {
        Family::Mysql
    };
    let pass = fs::read_to_string(file).unwrap();
    let mut editor = MysqlConnection::connect_saved(
        family,
        "127.0.0.1",
        port.parse().unwrap(),
        "datastratum_fixture",
        "root",
        Some(pass.trim_end().as_bytes()),
        false,
        None,
        None,
        Packets::EditorQuery,
    )
    .await
    .unwrap()
    .into_editor()
    .await
    .unwrap();
    let sql = env::var("DS_BIG_SQL")
        .unwrap_or_else(|_| "SELECT * FROM big_editor_numeric ORDER BY id".into());
    let started = std::time::Instant::now();
    let out = step(&mut editor, &sql).await;
    let elapsed = started.elapsed();
    let rows: usize = out.sets.iter().map(|set| set.rows.len()).sum();
    println!(
        "sql={sql:?} elapsed={elapsed:?} retained_rows={rows} limited={} stopped_at_cap={} error={:?}",
        out.limited, out.stopped_at_cap, out.error
    );
    let after = success(&mut editor, "SELECT 1").await;
    assert!(after.error.is_none());
}

/// An editor and a plain driver session as root on this checkout's fixture,
/// from DS_MYSQL_ROOT_PORT, DS_MYSQL_ROOT_PASSWORD_FILE and, for MariaDB,
/// DS_MYSQL_ROOT_FAMILY=mariadb. `None` when they are not set.
async fn root_sessions() -> Option<(MysqlEditor, mysql_async::Conn)> {
    let (Ok(port), Ok(file)) = (
        env::var("DS_MYSQL_ROOT_PORT"),
        env::var("DS_MYSQL_ROOT_PASSWORD_FILE"),
    ) else {
        return None;
    };
    let family = if env::var("DS_MYSQL_ROOT_FAMILY").as_deref() == Ok("mariadb") {
        Family::Mariadb
    } else {
        Family::Mysql
    };
    let pass = fs::read_to_string(file).unwrap();
    let pass = pass.trim_end();
    let editor = MysqlConnection::connect_saved(
        family,
        "127.0.0.1",
        port.parse().unwrap(),
        "datastratum_fixture",
        "root",
        Some(pass.as_bytes()),
        false,
        None,
        None,
        Packets::EditorQuery,
    )
    .await
    .unwrap()
    .into_editor()
    .await
    .unwrap();
    let other = mysql_async::Conn::new(
        mysql_async::OptsBuilder::default()
            .ip_or_hostname("127.0.0.1")
            .tcp_port(port.parse().unwrap())
            .user(Some("root"))
            .pass(Some(pass))
            .db_name(Some("datastratum_fixture")),
    )
    .await
    .unwrap();
    Some((editor, other))
}

/// A prepare that waits on a metadata lock ends on Cancel, and only that
/// statement is interrupted: the session runs its next statement.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn cancel_ends_a_prepare_waiting_on_a_metadata_lock() {
    use mysql_async::prelude::Queryable;
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    let table = format!("ds_mdl_{}", Uuid::new_v4().simple());
    other
        .query_drop(format!("CREATE TABLE {table} (id int PRIMARY KEY)"))
        .await
        .unwrap();
    other
        .query_drop(format!("LOCK TABLES {table} WRITE"))
        .await
        .unwrap();
    let id = Uuid::new_v4();
    let cancel = editor.cancel_handle();
    cancel.arm(id).unwrap();
    let started = std::time::Instant::now();
    let sql = format!("SELECT * FROM {table}");
    let (out, requested) = tokio::join!(editor.execute(id, &sql), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        cancel.request(id).await
    });
    other.query_drop("UNLOCK TABLES").await.unwrap();
    assert!(requested.unwrap(), "the waiting prepare was not killed");
    assert!(started.elapsed() < Duration::from_secs(10));
    let error = out.error.unwrap();
    assert_eq!(error.kind, EditorFailure::Interrupted, "{error:?}");
    assert_eq!(error.code, Some(1317));
    assert!(out.state.is_some());
    // The same session runs the next statements without a stray interruption.
    for _ in 0..3 {
        success(&mut editor, &format!("SELECT COUNT(*) FROM {table}")).await;
    }
    other
        .query_drop(format!("DROP TABLE {table}"))
        .await
        .unwrap();
    editor.close().await.unwrap();
    other.disconnect().await.unwrap();
}

/// A time limit reached while a prepare waits on a metadata lock ends it on
/// the server before the lock is released, and keeps the session.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn the_time_limit_ends_a_prepare_waiting_on_a_metadata_lock() {
    use mysql_async::prelude::Queryable;
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    let table = format!("ds_mdl_limit_{}", Uuid::new_v4().simple());
    other
        .query_drop(format!("CREATE TABLE {table} (id int PRIMARY KEY)"))
        .await
        .unwrap();
    other
        .query_drop(format!("LOCK TABLES {table} WRITE"))
        .await
        .unwrap();
    editor.set_time_limit(Some(Duration::from_secs(1)));
    let started = std::time::Instant::now();
    let out = step(&mut editor, &format!("SELECT * FROM {table}")).await;
    assert!(started.elapsed() < Duration::from_secs(10));
    let error = out.error.unwrap();
    assert_eq!(
        (error.kind, error.code),
        (EditorFailure::TimeLimit, Some(1317)),
        "{error:?}"
    );
    assert!(out.state.is_some(), "the session was not kept");
    // Still under the lock: nothing of the editor waits for it on the server.
    let waiting: Option<u64> = other
        .query_first(format!(
            "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE INFO LIKE '%FROM {table}%' AND INFO NOT LIKE '%PROCESSLIST%'"
        ))
        .await
        .unwrap();
    assert_eq!(waiting, Some(0));
    other.query_drop("UNLOCK TABLES").await.unwrap();
    editor.set_time_limit(None);
    success(&mut editor, &format!("SELECT COUNT(*) FROM {table}")).await;
    other
        .query_drop(format!("DROP TABLE {table}"))
        .await
        .unwrap();
    editor.close().await.unwrap();
    other.disconnect().await.unwrap();
}

/// A KILL QUERY that reaches a session between statements does not interrupt
/// the session's next statement. MySQL ends an interrupted SLEEP with 1 and no
/// error, so the next statement's SLEEP must also have returned 0.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn a_kill_query_on_an_idle_session_does_not_reach_its_next_statement() {
    use mysql_async::prelude::Queryable;
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    let thread = match success(&mut editor, "SELECT CONNECTION_ID()").await.sets[0].value(0, 0) {
        Value::Int64(id) | Value::UInt64(id) => id,
        other => panic!("connection id {other:?}"),
    };
    other
        .query_drop(format!("KILL QUERY {thread}"))
        .await
        .unwrap();
    let next = step(&mut editor, "SELECT SLEEP(0.2)").await;
    assert!(next.error.is_none(), "{:?}", next.error);
    assert_eq!(next.sets[0].value(0, 0), Value::Int64("0".into()));
    editor.close().await.unwrap();
    other.disconnect().await.unwrap();
}

/// A chosen time limit ends a statement on the server, as Cancel does, and
/// keeps the session; with no limit a statement runs to its end.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn the_time_limit_ends_a_statement_and_no_limit_waits() {
    use mysql_async::prelude::Queryable;
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    let started = std::time::Instant::now();
    let unlimited = step(&mut editor, "SELECT SLEEP(3)").await;
    assert!(unlimited.error.is_none(), "{:?}", unlimited.error);
    let slept = started.elapsed();
    // SLEEP returns 1 when something interrupted it (a KILL) and 0 when the
    // wait ended by itself, so an early return can be told apart.
    let value = unlimited.sets[0].value(0, 0);
    assert!(
        slept >= Duration::from_secs(3) && matches!(&value, Value::Int64(v) if v == "0"),
        "SLEEP(3) ended after {slept:?} with {value:?}"
    );
    editor.set_time_limit(Some(Duration::from_secs(1)));
    let marker = format!("ds_limit_{}", Uuid::new_v4().simple());
    // MySQL ends a statement that only calls SLEEP with SLEEP's 1 and no error
    // when it is interrupted; a statement that also reads a table reports the
    // interruption (1317), as every other statement does.
    other
        .query_drop(format!("CREATE TABLE {marker} (id int PRIMARY KEY)"))
        .await
        .unwrap();
    other
        .query_drop(format!("INSERT INTO {marker} VALUES (1)"))
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let limited = step(
        &mut editor,
        &format!("SELECT id AS {marker} FROM {marker} WHERE SLEEP(30) = 0"),
    )
    .await;
    assert!(started.elapsed() < Duration::from_secs(5));
    let error = limited.error.unwrap();
    assert_eq!(
        (error.kind, error.code),
        (EditorFailure::TimeLimit, Some(1317))
    );
    // The server stopped the statement: it is gone from the process list.
    let running: Option<u64> = other
        .query_first(format!(
            "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE INFO LIKE '%AS {marker} FROM%' AND INFO NOT LIKE '%PROCESSLIST%'"
        ))
        .await
        .unwrap();
    assert_eq!(running, Some(0));
    // As after Cancel, the session's state was confirmed and it is reused.
    assert!(limited.state.is_some());
    let next = step(&mut editor, "SELECT 1").await;
    assert!(next.error.is_none(), "{:?}", next.error);
    other
        .query_drop(format!("DROP TABLE {marker}"))
        .await
        .unwrap();
    editor.close().await.unwrap();
    other.disconnect().await.unwrap();
}

/// A statement that ends just after its limit, while the KILL QUERY is being
/// prepared, is still read: it keeps its own answer (or, if the KILL lands
/// first, reports the limit), its session is kept, and nothing waits for the
/// KILL's 10 s deadline. The statements end 1 to 50 ms after the limit.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn a_statement_that_ends_just_after_its_limit_keeps_its_answer() {
    use mysql_async::prelude::Queryable;
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    let marker = format!("ds_late_{}", Uuid::new_v4().simple());
    other
        .query_drop(format!("CREATE TABLE {marker} (id int PRIMARY KEY)"))
        .await
        .unwrap();
    other
        .query_drop(format!("INSERT INTO {marker} VALUES (7)"))
        .await
        .unwrap();
    editor.set_time_limit(Some(Duration::from_secs(1)));
    let mut answered = 0;
    for late_by in ["0.001", "0.005", "0.010", "0.020", "0.050"] {
        let started = std::time::Instant::now();
        let late = step(
            &mut editor,
            &format!(
                "SELECT id FROM {marker} WHERE SLEEP(1{}) = 0",
                &late_by[1..]
            ),
        )
        .await;
        let took = started.elapsed();
        println!(
            "{late_by} s late, ended after {took:?}: {:?}",
            late.error.as_ref().map(|e| (e.kind, e.code))
        );
        assert!(took < Duration::from_secs(3), "{took:?}");
        assert!(late.state.is_some(), "the session was retired");
        match &late.error {
            None => {
                assert!(matches!(late.sets[0].value(0, 0), Value::Int64(v) if v == "7"));
                answered += 1;
            }
            Some(error) => assert_eq!(
                (error.kind, error.code),
                (EditorFailure::TimeLimit, Some(1317))
            ),
        }
    }
    println!("{answered} of 5 kept their own answer");
    let next = step(&mut editor, "SELECT 1").await;
    assert!(next.error.is_none(), "{:?}", next.error);
    other
        .query_drop(format!("DROP TABLE {marker}"))
        .await
        .unwrap();
    editor.close().await.unwrap();
    other.disconnect().await.unwrap();
}

fn root_opts() -> Option<(mysql_async::OptsBuilder, Family, u16, String)> {
    let (Ok(port), Ok(file)) = (
        env::var("DS_MYSQL_ROOT_PORT"),
        env::var("DS_MYSQL_ROOT_PASSWORD_FILE"),
    ) else {
        return None;
    };
    let family = if env::var("DS_MYSQL_ROOT_FAMILY").as_deref() == Ok("mariadb") {
        Family::Mariadb
    } else {
        Family::Mysql
    };
    let pass = fs::read_to_string(file).unwrap().trim_end().to_owned();
    let port: u16 = port.parse().unwrap();
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(port)
        .user(Some("root"))
        .pass(Some(pass.clone()))
        .db_name(Some("datastratum_fixture"));
    Some((opts, family, port, pass))
}

/// Disposable tables and stored programs for the CALL stop tests. Each writes
/// numbered rows to `{n}_w`, and waits where noted on the row lock of
/// `{n}_lock`, which `hold` takes from another session. A row lock wait ends
/// with 1317 on KILL QUERY, as most long statements do; `SLEEP()` does not.
struct Lab {
    n: String,
}
impl Lab {
    async fn new(other: &mut mysql_async::Conn) -> Self {
        use mysql_async::prelude::Queryable;
        let n = format!("ds_call_{}", Uuid::new_v4().simple());
        let wait = format!("SELECT id INTO v FROM {n}_lock WHERE id=1 FOR UPDATE");
        for sql in [
            format!("CREATE TABLE {n}_w (id int PRIMARY KEY)"),
            format!("CREATE TABLE {n}_lock (id int PRIMARY KEY)"),
            format!("INSERT INTO {n}_lock VALUES (1)"),
            format!("CREATE TABLE {n}_trig (id int PRIMARY KEY)"),
            format!(
                "CREATE PROCEDURE {n}_wait() BEGIN DECLARE v int; INSERT INTO {n}_w VALUES (1); {wait}; INSERT INTO {n}_w VALUES (2); END"
            ),
            format!(
                "CREATE PROCEDURE {n}_invoker() SQL SECURITY INVOKER BEGIN DECLARE v int; INSERT INTO {n}_w VALUES (1); {wait}; INSERT INTO {n}_w VALUES (2); END"
            ),
            format!(
                "CREATE PROCEDURE {n}_sleep() BEGIN INSERT INTO {n}_w VALUES (1); DO SLEEP(15); INSERT INTO {n}_w VALUES (2); END"
            ),
            format!(
                "CREATE PROCEDURE {n}_continue() BEGIN DECLARE v int; DECLARE CONTINUE HANDLER FOR SQLEXCEPTION INSERT INTO {n}_w VALUES (8); INSERT INTO {n}_w VALUES (1); {wait}; INSERT INTO {n}_w VALUES (2); END"
            ),
            format!(
                "CREATE PROCEDURE {n}_exit() BEGIN DECLARE v int; DECLARE EXIT HANDLER FOR SQLEXCEPTION INSERT INTO {n}_w VALUES (9); INSERT INTO {n}_w VALUES (1); {wait}; INSERT INTO {n}_w VALUES (2); END"
            ),
            format!(
                "CREATE PROCEDURE {n}_outer() BEGIN INSERT INTO {n}_w VALUES (10); CALL {n}_wait(); INSERT INTO {n}_w VALUES (11); END"
            ),
            // A join of k times ten thousand rows: work that ends with 1317 when stopped.
            format!("CREATE TABLE {n}_seq (id int PRIMARY KEY)"),
            format!(
                "INSERT INTO {n}_seq VALUES {}",
                (0..1000)
                    .map(|i| format!("({i})"))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            format!(
                "CREATE PROCEDURE {n}_busy(k int) BEGIN DECLARE v int; SELECT COUNT(*) INTO v FROM {n}_seq a, {n}_seq b, {n}_seq c WHERE a.id < k AND c.id < 10 AND a.id <> b.id; END"
            ),
            // DETERMINISTIC only so that a server with binary logging accepts it.
            format!(
                "CREATE FUNCTION {n}_f() RETURNS int DETERMINISTIC MODIFIES SQL DATA BEGIN DECLARE v int; INSERT INTO {n}_w VALUES (1); {wait}; INSERT INTO {n}_w VALUES (2); RETURN v; END"
            ),
            format!(
                "CREATE TRIGGER {n}_t BEFORE INSERT ON {n}_trig FOR EACH ROW BEGIN DECLARE v int; INSERT INTO {n}_w VALUES (1); {wait}; END"
            ),
        ] {
            other.query_drop(sql).await.unwrap();
        }
        Self { n }
    }

    /// Another session holding the lock row until it is dropped or rolled back.
    async fn hold(&self) -> mysql_async::Conn {
        use mysql_async::prelude::Queryable;
        let mut holder = mysql_async::Conn::new(root_opts().unwrap().0)
            .await
            .unwrap();
        holder.query_drop("BEGIN").await.unwrap();
        holder
            .query_drop(format!(
                "SELECT id FROM {}_lock WHERE id=1 FOR UPDATE",
                self.n
            ))
            .await
            .unwrap();
        holder
    }

    async fn rows(&self, other: &mut mysql_async::Conn) -> Vec<i32> {
        use mysql_async::prelude::Queryable;
        other
            .query(format!("SELECT id FROM {}_w ORDER BY id", self.n))
            .await
            .unwrap()
    }

    async fn clear(&self, other: &mut mysql_async::Conn) {
        use mysql_async::prelude::Queryable;
        other
            .query_drop(format!("DELETE FROM {}_w", self.n))
            .await
            .unwrap();
    }

    async fn drop(self, other: &mut mysql_async::Conn) {
        use mysql_async::prelude::Queryable;
        let n = &self.n;
        for sql in [
            format!("DROP TRIGGER {n}_t"),
            format!("DROP FUNCTION {n}_f"),
            format!("DROP PROCEDURE {n}_busy"),
            format!("DROP PROCEDURE {n}_outer"),
            format!("DROP PROCEDURE {n}_exit"),
            format!("DROP PROCEDURE {n}_continue"),
            format!("DROP PROCEDURE {n}_sleep"),
            format!("DROP PROCEDURE {n}_invoker"),
            format!("DROP PROCEDURE {n}_wait"),
            format!("DROP TABLE {n}_seq, {n}_trig, {n}_lock, {n}_w"),
        ] {
            other.query_drop(sql).await.unwrap();
        }
    }
}

/// Run `sql`, press Cancel after `after`, and return the outcome, how long the
/// Cancel took to answer and what it answered, and when the statement ended.
async fn cancel_after(
    editor: &mut MysqlEditor,
    sql: &str,
    after: Duration,
) -> (
    StatementOutcome,
    Result<bool, EditorFailure>,
    Duration,
    Duration,
) {
    let id = Uuid::new_v4();
    let cancel = editor.cancel_handle();
    cancel.arm(id).unwrap();
    let started = std::time::Instant::now();
    let (out, (requested, answered)) = tokio::join!(editor.execute(id, sql), async {
        tokio::time::sleep(after).await;
        let requested = cancel.request(id).await.map_err(|e| e.kind);
        (requested, started.elapsed())
    });
    (out, requested, answered, started.elapsed())
}

fn stopped(out: &StatementOutcome, kind: EditorFailure) -> bool {
    out.error
        .as_ref()
        .is_some_and(|e| e.kind == kind && e.code == Some(1317))
}

/// Cancel on a CALL stops it on the server within a fraction of a second: the
/// statement it was waiting in ends with 1317, the procedure ends there, and
/// what it had already committed stays, as the message says. The session is
/// kept. Negative control: once the editor session no longer holds its
/// identity lock, the canceller does not stop the CALL, which the process list
/// shows only by its current inner statement; Cancel then answers Control
/// after its 10 s deadline, as before this change.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn cancel_stops_a_procedure_and_keeps_what_it_finished() {
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    let lab = Lab::new(&mut other).await;
    let call = format!("CALL {}_wait()", lab.n);
    // The person's own named locks leave the editor's in place.
    success(&mut editor, "SELECT GET_LOCK('ds_user_lock', 0)").await;
    success(&mut editor, "SELECT RELEASE_LOCK('ds_user_lock')").await;
    let holder = lab.hold().await;
    let (out, requested, answered, ended) =
        cancel_after(&mut editor, &call, Duration::from_secs(1)).await;
    let rows = lab.rows(&mut other).await;
    println!(
        "Cancel answered after {answered:?} with {requested:?}; CALL ended after {ended:?} with {:?}; session kept: {}; rows: {rows:?}",
        out.error.as_ref().map(|e| (e.kind, e.code)),
        out.state.is_some()
    );
    assert_eq!(requested, Ok(true));
    assert!(answered < Duration::from_secs(2), "{answered:?}");
    assert!(ended < Duration::from_secs(2), "{ended:?}");
    assert!(stopped(&out, EditorFailure::Interrupted), "{:?}", out.error);
    assert!(
        out.error
            .as_ref()
            .unwrap()
            .to_string()
            .contains("had already finished keep their changes")
    );
    assert!(out.state.is_some(), "the session was not kept");
    assert_eq!(rows, [1]);
    success(&mut editor, "SELECT 1").await;

    // Negative control.
    lab.clear(&mut other).await;
    success(&mut editor, "SELECT RELEASE_ALL_LOCKS()").await;
    let (out, requested, answered, ended) = tokio::join!(
        cancel_after(&mut editor, &call, Duration::from_secs(1)),
        async {
            // The holder lets the CALL go once Cancel has had its 10 s.
            tokio::time::sleep(Duration::from_secs(13)).await;
            drop(holder);
        }
    )
    .0;
    let rows = lab.rows(&mut other).await;
    println!(
        "Without the identity lock: Cancel answered after {answered:?} with {requested:?}; CALL ended after {ended:?} with {:?}; rows: {rows:?}",
        out.error.as_ref().map(|e| (e.kind, e.code)),
    );
    assert_eq!(requested, Err(EditorFailure::Control));
    assert!(answered >= Duration::from_secs(10), "{answered:?}");
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(rows, [1, 2]);
    lab.drop(&mut other).await;
    editor.close().await.unwrap();
    other.disconnect().await.unwrap();
}

/// A time limit on a CALL stops it on the server, as Cancel does, and the
/// editor reports the limit and keeps the session. Negative control: with no
/// limit the same CALL waits until the lock is released and runs to its end.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn the_time_limit_stops_a_procedure_and_keeps_what_it_finished() {
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    let lab = Lab::new(&mut other).await;
    let call = format!("CALL {}_wait()", lab.n);
    let holder = lab.hold().await;
    editor.set_time_limit(Some(Duration::from_secs(1)));
    let started = std::time::Instant::now();
    let out = step(&mut editor, &call).await;
    let took = started.elapsed();
    let rows = lab.rows(&mut other).await;
    println!(
        "CALL under a 1 s limit answered after {took:?} with {:?}; session kept: {}; rows: {rows:?}",
        out.error.as_ref().map(|e| (e.kind, e.code)),
        out.state.is_some()
    );
    assert!(stopped(&out, EditorFailure::TimeLimit), "{:?}", out.error);
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert!(out.state.is_some(), "the session was not kept");
    assert_eq!(rows, [1]);

    // Negative control.
    lab.clear(&mut other).await;
    editor.set_time_limit(None);
    let started = std::time::Instant::now();
    let (out, ()) = tokio::join!(step(&mut editor, &call), async {
        tokio::time::sleep(Duration::from_secs(3)).await;
        drop(holder);
    });
    let took = started.elapsed();
    let rows = lab.rows(&mut other).await;
    println!("With no limit the CALL answered after {took:?}; rows: {rows:?}");
    assert!(out.error.is_none(), "{:?}", out.error);
    assert!(took >= Duration::from_secs(3), "{took:?}");
    assert_eq!(rows, [1, 2]);
    lab.drop(&mut other).await;
    editor.close().await.unwrap();
    other.disconnect().await.unwrap();
}

/// What the desktop does on Close: Cancel, then at most 2 s for the statement's
/// answer, then close the session. On a running CALL the whole close now
/// takes a fraction of a second, and the procedure does not run on. Negative
/// control: a plain marked statement closes the same way, as before.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn close_on_a_running_procedure_stops_it() {
    let Some((_, mut other)) = root_sessions().await else {
        return;
    };
    let lab = Lab::new(&mut other).await;
    for sql in [
        format!("CALL {}_wait()", lab.n),
        format!("SELECT id FROM {}_lock WHERE id=1 FOR UPDATE", lab.n),
    ] {
        let mut editor = root_sessions().await.unwrap().0;
        lab.clear(&mut other).await;
        let holder = lab.hold().await;
        let expected: &[i32] = if sql.starts_with("CALL") { &[1] } else { &[] };
        let id = Uuid::new_v4();
        let cancel = editor.cancel_handle();
        cancel.arm(id).unwrap();
        let task = tokio::spawn(async move {
            let out = editor.execute(id, &sql).await;
            (editor, out)
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        let started = std::time::Instant::now();
        let requested = cancel.request(id).await.map_err(|e| e.kind);
        let (editor, out) = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("the statement did not end within 2 s of the stop")
            .unwrap();
        editor.close().await.unwrap();
        let closed = started.elapsed();
        drop(holder);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let rows = lab.rows(&mut other).await;
        println!(
            "Close: stop answered {requested:?}, statement ended with {:?}, session closed after {closed:?}; rows: {rows:?}",
            out.error.as_ref().map(|e| (e.kind, e.code))
        );
        assert_eq!(requested, Ok(true));
        assert!(closed < Duration::from_secs(2), "{closed:?}");
        assert!(stopped(&out, EditorFailure::Interrupted), "{:?}", out.error);
        assert_eq!(rows, expected);
    }
    lab.drop(&mut other).await;
    other.disconnect().await.unwrap();
}

/// Cancel on each kind of stored program, against what the server then did.
/// The KILL QUERY reaches the statement the program is running; whether the
/// program ends there depends on the server and the program, and the editor
/// reports what the server answered.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn stopping_a_stored_program_reports_what_the_server_did() {
    use mysql_async::prelude::Queryable;
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    let mariadb = env::var("DS_MYSQL_ROOT_FAMILY").as_deref() == Ok("mariadb");
    let lab = Lab::new(&mut other).await;
    let n = &lab.n;
    // (statement, needs the lock held, expected stop, expected rows)
    let cases: [(String, bool, Option<EditorFailure>, &[i32]); 6] = [
        // SLEEP() returns early on KILL QUERY and the procedure goes on.
        (format!("CALL {n}_sleep()"), false, None, &[1, 2]),
        // A handler for SQLEXCEPTION catches the interruption on MariaDB only.
        (
            format!("CALL {n}_continue()"),
            true,
            (!mariadb).then_some(EditorFailure::Interrupted),
            if mariadb { &[1, 2, 8] } else { &[1] },
        ),
        (
            format!("CALL {n}_exit()"),
            true,
            (!mariadb).then_some(EditorFailure::Interrupted),
            if mariadb { &[1, 9] } else { &[1] },
        ),
        // The outer procedure ends too.
        (
            format!("CALL {n}_outer()"),
            true,
            Some(EditorFailure::Interrupted),
            &[1, 10],
        ),
        // A function or trigger is part of one statement, which is rolled back.
        (
            format!("SELECT {n}_f()"),
            true,
            Some(EditorFailure::Interrupted),
            &[],
        ),
        (
            format!("INSERT INTO {n}_trig VALUES (1)"),
            true,
            Some(EditorFailure::Interrupted),
            &[],
        ),
    ];
    for (sql, lock, expected, expected_rows) in cases {
        lab.clear(&mut other).await;
        let holder = if lock { Some(lab.hold().await) } else { None };
        let (out, requested, answered, ended) =
            cancel_after(&mut editor, &sql, Duration::from_secs(1)).await;
        drop(holder);
        let rows = lab.rows(&mut other).await;
        let triggered: Option<i64> = other
            .query_first(format!("SELECT COUNT(*) FROM {n}_trig"))
            .await
            .unwrap();
        println!(
            "{}: Cancel answered after {answered:?} with {requested:?}; ended after {ended:?} with {:?}; rows: {rows:?}",
            sql.replace(n.as_str(), "p"),
            out.error.as_ref().map(|e| (e.kind, e.code)),
        );
        assert_eq!(requested, Ok(true), "{sql}");
        assert!(ended < Duration::from_secs(2), "{sql}: {ended:?}");
        match expected {
            None => assert!(out.error.is_none(), "{sql}: {:?}", out.error),
            Some(kind) => assert!(stopped(&out, kind), "{sql}: {:?}", out.error),
        }
        assert!(out.state.is_some(), "{sql}: the session was not kept");
        assert_eq!(rows, expected_rows, "{sql}");
        assert_eq!(triggered, Some(0), "{sql}");
    }
    // The editor prepares every statement on the server, so each CALL above
    // was a prepared CALL; SQL-level PREPARE cannot itself be prepared.
    let prepare = step(&mut editor, &format!("PREPARE s FROM 'CALL {n}_wait()'")).await;
    println!(
        "PREPARE in the editor: {:?}",
        prepare.error.as_ref().map(|e| (e.kind, e.code))
    );
    assert_eq!(prepare.error.as_ref().and_then(|e| e.code), Some(1295));
    lab.drop(&mut other).await;
    editor.close().await.unwrap();
    other.disconnect().await.unwrap();
}

/// A stop that meets the end of a CALL: the KILL QUERY can reach only the
/// editor session while it is still in that statement or idle after it, never
/// the session's next statement, which the editor sends only after the KILL
/// has been answered. Each CALL is followed by another statement that must
/// succeed.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn a_stop_at_the_end_of_a_procedure_never_reaches_the_next_statement() {
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    let lab = Lab::new(&mut other).await;
    // Two runs: 60 stops spread over twice a longer CALL, then 400 stops packed
    // more finely over twice a shorter one, so that some process-list reads
    // see the CALL just before its answer and their KILL arrives after it ended.
    for (k, rounds, spread) in [(300, 60u32, 15u32), (100, 400, 40)] {
        let call = format!("CALL {}_busy({k})", lab.n);
        let started = std::time::Instant::now();
        success(&mut editor, &call).await;
        let length = started.elapsed();
        let (mut finished, mut interrupted, mut late) = (0, 0, 0);
        for round in 0..rounds {
            let after = length * (round % (2 * spread)) / spread;
            let (out, requested, ..) = cancel_after(&mut editor, &call, after).await;
            assert!(requested.is_ok(), "{requested:?}");
            // The join ends with 1317 when a KILL reaches it, so a KILL that was
            // sent while the CALL then ended without an error arrived after it
            // ended: the window this test is about.
            late += u32::from(requested == Ok(true) && out.error.is_none());
            match &out.error {
                None => finished += 1,
                // Stopped in the CALL, or before it was sent.
                Some(error) if error.kind == EditorFailure::Interrupted => interrupted += 1,
                Some(error) => panic!("round {round}: {error:?}"),
            }
            assert!(
                out.state.is_some(),
                "round {round}: the session was not kept"
            );
            // MySQL ends an interrupted SLEEP with 1 and no error, so the value
            // shows whether the KILL reached this statement.
            let next = step(&mut editor, "SELECT SLEEP(0.01)").await;
            assert!(next.error.is_none(), "round {round}: {:?}", next.error);
            assert_eq!(
                next.sets[0].value(0, 0),
                Value::Int64("0".into()),
                "round {round}: the next statement was interrupted"
            );
        }
        println!(
            "CALL of {length:?}, {rounds} stops: {finished} finished first ({late} of them after the KILL was sent) and {interrupted} were stopped; every next SLEEP returned 0"
        );
    }
    lab.drop(&mut other).await;
    editor.close().await.unwrap();
    other.disconnect().await.unwrap();
}

/// An account with no administrative privilege stops its own CALL of a
/// procedure that runs with the caller's rights: KILL QUERY on its own thread,
/// its own rows in the process list and a named lock need none.
///
/// A procedure that runs with its definer's rights (the default) runs under
/// the definer's account. The server then shows the thread with the definer's
/// name and refuses the caller a KILL of it (1095), unless the caller may see
/// and stop other accounts' work. Cancel then answers Control after its 10 s
/// deadline, as before, and the CALL goes on. Negative control: when the
/// control connection cannot log in, Cancel answers Control at once and the
/// CALL goes on to its end.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn a_plain_account_stops_its_own_procedure() {
    use mysql_async::prelude::Queryable;
    let Some((_, family, port, _)) = root_opts() else {
        return;
    };
    let (_, mut other) = root_sessions().await.unwrap();
    let lab = Lab::new(&mut other).await;
    let user = format!("ds_cs_{}", &Uuid::new_v4().simple().to_string()[..12]);
    let pass = format!("{}-Aa1", Uuid::new_v4().simple());
    for sql in [
        format!("CREATE USER '{user}'@'%' IDENTIFIED BY '{pass}'"),
        format!("GRANT SELECT, INSERT, UPDATE, EXECUTE ON datastratum_fixture.* TO '{user}'@'%'"),
    ] {
        other.query_drop(sql).await.unwrap();
    }
    let mut editor = MysqlConnection::connect_saved(
        family,
        "127.0.0.1",
        port,
        "datastratum_fixture",
        &user,
        Some(pass.as_bytes()),
        false,
        None,
        None,
        Packets::EditorQuery,
    )
    .await
    .unwrap()
    .into_editor()
    .await
    .unwrap();
    // (procedure, lock the account first, Cancel stops it)
    for (procedure, locked, stops) in [
        ("invoker", false, true),
        ("wait", false, false),
        ("invoker", true, false),
    ] {
        lab.clear(&mut other).await;
        if locked {
            other
                .query_drop(format!("ALTER USER '{user}'@'%' ACCOUNT LOCK"))
                .await
                .unwrap();
        }
        let call = format!("CALL {}_{procedure}()", lab.n);
        let holder = Mutex::new(Some(lab.hold().await));
        // A CALL that is not stopped waits on the lock until then.
        let release = if stops {
            0
        } else if locked {
            4
        } else {
            13
        };
        let (out, requested, answered, ended) = tokio::join!(
            cancel_after(&mut editor, &call, Duration::from_secs(1)),
            async {
                if !stops {
                    tokio::time::sleep(Duration::from_secs(release)).await;
                    holder.lock().unwrap().take();
                }
            }
        )
        .0;
        holder.lock().unwrap().take();
        let rows = lab.rows(&mut other).await;
        println!(
            "Plain account, {procedure}{}: Cancel answered after {answered:?} with {requested:?}; CALL ended after {ended:?} with {:?}; rows: {rows:?}",
            if locked {
                ", control login refused"
            } else {
                ""
            },
            out.error.as_ref().map(|e| (e.kind, e.code))
        );
        if stops {
            assert_eq!(requested, Ok(true));
            assert!(stopped(&out, EditorFailure::Interrupted), "{:?}", out.error);
            assert_eq!(rows, [1]);
        } else {
            assert_eq!(requested, Err(EditorFailure::Control));
            if locked {
                assert!(answered < Duration::from_secs(3), "{answered:?}");
            } else {
                assert!(answered >= Duration::from_secs(10), "{answered:?}");
            }
            assert!(out.error.is_none(), "{:?}", out.error);
            assert_eq!(rows, [1, 2]);
        }
    }
    editor.close().await.unwrap();
    other
        .query_drop(format!("DROP USER '{user}'@'%'"))
        .await
        .unwrap();
    lab.drop(&mut other).await;
    other.disconnect().await.unwrap();
}

/// An account with PROCESS but no right to stop other accounts' statements
/// sees a definer-rights CALL under the definer's name, and the server refuses
/// its KILL QUERY (1095) at once: Cancel answers Control with 1095 within a
/// second, not after the 10 s deadline, and the CALL goes on. At a time limit
/// the editor cannot tell what happened, reports Unknown and retires the
/// session at once. Negative control: the same account without PROCESS cannot
/// see the CALL, and Cancel answers Control only after its deadline.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn an_account_that_sees_but_cannot_stop_a_definer_call() {
    use mysql_async::prelude::Queryable;
    let Some((_, family, port, _)) = root_opts() else {
        return;
    };
    let (_, mut other) = root_sessions().await.unwrap();
    let lab = Lab::new(&mut other).await;
    let user = format!("ds_cs_{}", &Uuid::new_v4().simple().to_string()[..12]);
    let pass = format!("{}-Aa1", Uuid::new_v4().simple());
    for sql in [
        format!("CREATE USER '{user}'@'%' IDENTIFIED BY '{pass}'"),
        format!("GRANT SELECT, INSERT, UPDATE, EXECUTE ON datastratum_fixture.* TO '{user}'@'%'"),
    ] {
        other.query_drop(sql).await.unwrap();
    }
    let open = || async {
        MysqlConnection::connect_saved(
            family,
            "127.0.0.1",
            port,
            "datastratum_fixture",
            &user,
            Some(pass.as_bytes()),
            false,
            None,
            None,
            Packets::EditorQuery,
        )
        .await
        .unwrap()
        .into_editor()
        .await
        .unwrap()
    };
    let call = format!("CALL {}_wait()", lab.n);
    // (PROCESS granted, a 1 s time limit instead of Cancel)
    for (process, limited) in [(false, false), (true, false), (true, true)] {
        if process {
            other
                .query_drop(format!("GRANT PROCESS ON *.* TO '{user}'@'%'"))
                .await
                .unwrap();
        }
        lab.clear(&mut other).await;
        let mut editor = open().await;
        let holder = Mutex::new(Some(lab.hold().await));
        let id = Uuid::new_v4();
        let cancel = editor.cancel_handle();
        cancel.arm(id).unwrap();
        editor.set_time_limit(limited.then(|| Duration::from_secs(1)));
        let started = std::time::Instant::now();
        let ((out, ended), requested) = tokio::join!(
            async {
                let out = editor.execute(id, &call).await;
                (out, started.elapsed())
            },
            async {
                let requested = if limited {
                    None
                } else {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let r = cancel.request(id).await.map_err(|e| (e.kind, e.code));
                    Some((r, started.elapsed()))
                };
                // Let the CALL go on for a while, then let it end.
                tokio::time::sleep(Duration::from_secs(13).saturating_sub(started.elapsed())).await;
                holder.lock().unwrap().take();
                requested
            }
        );
        holder.lock().unwrap().take();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let rows = lab.rows(&mut other).await;
        println!(
            "PROCESS {process}, {}: {requested:?}; the editor answered after {ended:?} with {:?}; session kept: {}; rows: {rows:?}",
            if limited { "1 s limit" } else { "Cancel" },
            out.error.as_ref().map(|e| (e.kind, e.code)),
            out.state.is_some()
        );
        match (process, limited) {
            (false, _) => {
                let (r, answered) = requested.unwrap();
                assert_eq!(r.map_err(|e| e.0), Err(EditorFailure::Control));
                assert!(answered >= Duration::from_secs(10), "{answered:?}");
                assert!(out.error.is_none(), "{:?}", out.error);
            }
            (true, false) => {
                let (r, answered) = requested.unwrap();
                assert_eq!(r, Err((EditorFailure::Control, Some(1095))));
                assert!(answered < Duration::from_secs(2), "{answered:?}");
                assert!(out.error.is_none(), "{:?}", out.error);
            }
            (true, true) => {
                assert_eq!(
                    out.error.as_ref().map(|e| e.kind),
                    Some(EditorFailure::Unknown)
                );
                assert!(out.state.is_none(), "the session was kept");
                assert!(ended < Duration::from_secs(3), "{ended:?}");
            }
        }
        // The CALL went on to its end in every case.
        assert_eq!(rows, [1, 2]);
        let _ = editor.close().await;
    }
    other
        .query_drop(format!("DROP USER '{user}'@'%'"))
        .await
        .unwrap();
    lab.drop(&mut other).await;
    other.disconnect().await.unwrap();
}

/// A plain read is stopped on the server at the display cap only outside a
/// transaction. The stop is reported as an interruption, not a success.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn a_read_is_stopped_at_the_cap_only_outside_a_transaction() {
    use mysql_async::prelude::Queryable;
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    // MySQL cannot read a temporary table twice in one statement.
    let table = format!("ds_cap_{}", Uuid::new_v4().simple());
    other
        .query_drop(format!("CREATE TABLE {table} (n int)"))
        .await
        .unwrap();
    other
        .query_drop(format!("INSERT INTO {table} VALUES (0)"))
        .await
        .unwrap();
    for k in 0..10 {
        other
            .query_drop(format!(
                "INSERT INTO {table} SELECT n + {} FROM {table}",
                1 << k
            ))
            .await
            .unwrap();
    }
    let directory = tempfile::tempdir().unwrap();
    let sql = format!("SELECT a.n, b.n, REPEAT('x', 40) FROM {table} a, {table} b");
    let sql = sql.as_str();
    async fn read(editor: &mut MysqlEditor, sql: &str, path: &Path) -> StatementOutcome {
        let id = Uuid::new_v4();
        editor.cancel_handle().arm(id).unwrap();
        editor.execute_retaining(id, sql, 200_000, path).await
    }
    let stopped = read(&mut editor, sql, directory.path()).await;
    assert!(stopped.stopped_at_cap && stopped.limited);
    let error = stopped.error.unwrap();
    assert_eq!(
        (error.kind, error.code),
        (EditorFailure::Interrupted, Some(1317))
    );
    assert!(!stopped.sets[0].incomplete && !stopped.sets[0].rows.is_empty());
    success(&mut editor, "START TRANSACTION").await;
    let read_through = read(&mut editor, sql, directory.path()).await;
    assert!(read_through.error.is_none(), "{:?}", read_through.error);
    assert!(!read_through.stopped_at_cap && read_through.limited);
    assert!(read_through.state.as_ref().unwrap().in_transaction);
    success(&mut editor, "ROLLBACK").await;
    editor.close().await.unwrap();
    other
        .query_drop(format!("DROP TABLE {table}"))
        .await
        .unwrap();
    other.disconnect().await.unwrap();
}

/// Rows that arrive slowly reach an export without waiting for a full page,
/// so the export's progress counts them as they arrive.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn a_trickling_export_sends_rows_before_a_page_fills() {
    let Some((mut editor, other)) = root_sessions().await else {
        return;
    };
    other.disconnect().await.unwrap();
    let started = std::time::Instant::now();
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let output = Arc::clone(&arrivals);
    let sink = QueryExportSink::new(
        Uuid::new_v4().to_string(),
        move |chunk| {
            if let QueryExportChunk::Rows(rows) = chunk {
                output.lock().unwrap().push((started.elapsed(), rows.len()));
            }
            Box::pin(async { Ok(()) })
        },
        |_| panic!("SQL export uses the asynchronous sink"),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    );
    let directory = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    editor.cancel_handle().arm(id).unwrap();
    // Twelve rows, one every half second, each wider than the server's send buffer.
    let sql = "WITH RECURSIVE s(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM s WHERE n < 12) SELECT n, REPEAT('x', 20000) AS pad, SLEEP(0.5) AS waited FROM s";
    let (out, exported) = editor
        .execute_streaming(id, sql, 1 << 20, directory.path(), &sink)
        .await;
    assert!(out.error.is_none(), "{:?}", out.error);
    exported.unwrap();
    let arrivals = arrivals.lock().unwrap().clone();
    assert_eq!(arrivals.iter().map(|(_, n)| n).sum::<usize>(), 12);
    assert!(arrivals.len() >= 2, "{arrivals:?}");
    assert!(arrivals[0].0 < Duration::from_millis(4_000), "{arrivals:?}");
    editor.close().await.unwrap();
}

/// A row followed by a long silence is sent once it has waited the page wait,
/// not when the next row arrives.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn a_lone_row_is_sent_without_waiting_for_the_next() {
    let Some((mut editor, other)) = root_sessions().await else {
        return;
    };
    other.disconnect().await.unwrap();
    let started = std::time::Instant::now();
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let output = Arc::clone(&arrivals);
    let sink = QueryExportSink::new(
        Uuid::new_v4().to_string(),
        move |chunk| {
            if let QueryExportChunk::Rows(rows) = chunk {
                output.lock().unwrap().push((started.elapsed(), rows.len()));
            }
            Box::pin(async { Ok(()) })
        },
        |_| panic!("SQL export uses the asynchronous sink"),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    );
    let directory = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    editor.cancel_handle().arm(id).unwrap();
    // Rows 1 and 2 at once, row 3 after 6 s, each wider than the server's
    // send buffer, so row 1 reaches DataStratum alone well before row 3.
    let sql = "WITH RECURSIVE s(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM s WHERE n < 3) SELECT n, REPEAT('x', 20000) AS pad, IF(n = 3, SLEEP(6), 0) AS waited FROM s";
    let (out, exported) = editor
        .execute_streaming(id, sql, 1 << 20, directory.path(), &sink)
        .await;
    assert!(out.error.is_none(), "{:?}", out.error);
    exported.unwrap();
    let arrivals = arrivals.lock().unwrap().clone();
    assert_eq!(arrivals.iter().map(|(_, n)| n).sum::<usize>(), 3);
    // Sent on the timer, about 2 s after it arrived. Sending it with the next
    // row would take until row 3, after 6 s.
    assert!(arrivals[0].0 < Duration::from_millis(4_000), "{arrivals:?}");
    assert!(arrivals[0].1 <= 2, "{arrivals:?}");
    editor.close().await.unwrap();
}

/// A statement with several result sets exports its first set. That set's
/// last page goes out when the set ends, not after the later sets, which can
/// take long: here the export is past the first set within a moment, and the
/// second set ends 6 s later. The page timer does not run while later sets
/// are read.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn the_first_result_set_is_sent_when_it_ends_not_after_later_sets() {
    use mysql_async::prelude::Queryable;
    let Some((mut editor, mut other)) = root_sessions().await else {
        return;
    };
    let procedure = format!("ds_sets_{}", Uuid::new_v4().simple());
    let table = format!("ds_sets_t_{}", Uuid::new_v4().simple());
    other
        .query_drop(format!("CREATE TABLE {table} (n int)"))
        .await
        .unwrap();
    other
        .query_drop(format!("INSERT INTO {table} VALUES (1), (2)"))
        .await
        .unwrap();
    // The second set's first row is wide and comes at once, which pushes the
    // end of the first set out of the server's send buffer; its second row
    // comes after 6 s.
    other
        .query_drop(format!(
            "CREATE PROCEDURE {procedure}() BEGIN SELECT 1 AS n, REPEAT('x', 20000) AS pad; SELECT n, REPEAT('y', 20000) AS pad, IF(n = 2, SLEEP(6), 0) AS waited FROM {table} ORDER BY n; END"
        ))
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let output = Arc::clone(&arrivals);
    let sink = QueryExportSink::new(
        Uuid::new_v4().to_string(),
        move |chunk| {
            if let QueryExportChunk::Rows(rows) = chunk {
                output.lock().unwrap().push((started.elapsed(), rows.len()));
            }
            Box::pin(async { Ok(()) })
        },
        |_| panic!("SQL export uses the asynchronous sink"),
        || false,
        || false,
        || Box::pin(std::future::pending()),
    );
    let directory = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    editor.cancel_handle().arm(id).unwrap();
    let (out, exported) = editor
        .execute_streaming(
            id,
            &format!("CALL {procedure}()"),
            1 << 20,
            directory.path(),
            &sink,
        )
        .await;
    let total = started.elapsed();
    other
        .query_drop(format!("DROP PROCEDURE {procedure}"))
        .await
        .unwrap();
    other
        .query_drop(format!("DROP TABLE {table}"))
        .await
        .unwrap();
    other.disconnect().await.unwrap();
    assert!(out.error.is_none(), "{:?}", out.error);
    exported.unwrap();
    let arrivals = arrivals.lock().unwrap().clone();
    // Only the first set is exported: one row.
    assert_eq!(
        arrivals.iter().map(|(_, n)| n).sum::<usize>(),
        1,
        "{arrivals:?}"
    );
    assert!(total >= Duration::from_secs(6), "{total:?}");
    // Sent when the first set ended, well before the 2 s page wait and the
    // end of the statement after 6 s.
    assert!(arrivals[0].0 < Duration::from_millis(1_500), "{arrivals:?}");
    editor.close().await.unwrap();
}

/// What the relay below does to an editor connection, to stand in for a
/// server or proxy this suite cannot run.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Relay {
    /// Pass everything through.
    Plain,
    /// Stop forwarding once the client asks for the editor's lock: a server
    /// that stops answering.
    Freeze,
    /// Rename `GET_LOCK` so that the server answers with an error.
    Misname,
    /// Add one to the connection ID in the server's handshake: a proxy that
    /// reports another ID than the server.
    ShiftId,
}

/// A running relay. Dropping it stops its listener and every connection it
/// relays, frozen ones included, so that the server sees them close.
struct RelayGuard {
    port: u16,
    /// The server's connection ID for each relayed connection, from its handshake.
    ids: Arc<Mutex<Vec<u32>>>,
    tasks: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
}

impl Drop for RelayGuard {
    fn drop(&mut self) {
        for task in self.tasks.lock().unwrap().drain(..) {
            task.abort();
        }
    }
}

/// A loopback relay to the fixture that applies `mode` to every connection.
async fn relay(port: u16, mode: Relay) -> RelayGuard {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap().port();
    let ids = Arc::new(Mutex::new(Vec::new()));
    let tasks = Arc::new(Mutex::new(Vec::new()));
    let (seen, spawned) = (ids.clone(), tasks.clone());
    let accept = tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let server = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let (mut client_in, mut client_out) = client.into_split();
            let (mut server_in, mut server_out) = server.into_split();
            let seen = seen.clone();
            let down = tokio::spawn(async move {
                let mut buf = vec![0; 64 * 1024];
                let mut first = true;
                while let Ok(n) = server_in.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    // The handshake: header, protocol 10, version, NUL, then the
                    // connection ID as four little-endian bytes.
                    if first && n > 5 && buf[4] == 10 {
                        let end = 5 + buf[5..n].iter().position(|b| *b == 0).unwrap();
                        let at = end + 1..end + 5;
                        let id = u32::from_le_bytes(buf[at.clone()].try_into().unwrap());
                        seen.lock().unwrap().push(id);
                        if mode == Relay::ShiftId {
                            buf[at].copy_from_slice(&(id + 1).to_le_bytes());
                        }
                    }
                    first = false;
                    if client_out.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
            let up = tokio::spawn(async move {
                let mut buf = vec![0; 64 * 1024];
                while let Ok(n) = client_in.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let asks = buf[..n].windows(9).position(|w| w == b"GET_LOCK(");
                    match (mode, asks) {
                        (Relay::Freeze, Some(_)) => {
                            // Keep both sockets open and silent.
                            tokio::time::sleep(Duration::from_secs(3600)).await;
                        }
                        (Relay::Misname, Some(at)) => buf[at + 6] = b'X',
                        _ => {}
                    }
                    if server_out.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
            spawned
                .lock()
                .unwrap()
                .extend([down.abort_handle(), up.abort_handle()]);
        }
    });
    tasks.lock().unwrap().push(accept.abort_handle());
    RelayGuard {
        port: local,
        ids,
        tasks,
    }
}

/// The editor's lock at open, through a relay that stands in for a server or
/// proxy: a lock query the server does not answer fails the open at once,
/// within one I/O timeout and not two; a server error leaves the session
/// usable without the lock; and a lock taken under another connection ID than
/// the handshake's is released, not kept. `RELEASE_ALL_LOCKS()` in the session
/// counts the locks it still held. Negative control: through a plain relay the
/// session holds its lock. At the end no relayed session, the frozen one
/// included, is left open on the server.
#[tokio::test]
#[ignore = "requires this checkout's MySQL or MariaDB fixture root login"]
async fn the_editor_lock_at_open_through_a_relay() {
    let Some((_, family, port, pass)) = root_opts() else {
        return;
    };
    let open = |port: u16| {
        let pass = pass.clone();
        async move {
            MysqlConnection::connect_saved(
                family,
                "127.0.0.1",
                port,
                "datastratum_fixture",
                "root",
                Some(pass.as_bytes()),
                false,
                None,
                None,
                Packets::EditorQuery,
            )
            .await
            .unwrap()
            .into_editor()
            .await
        }
    };
    let mut relayed = Vec::new();
    for mode in [Relay::Plain, Relay::Misname, Relay::ShiftId, Relay::Freeze] {
        let relay = relay(port, mode).await;
        let started = std::time::Instant::now();
        let opened = open(relay.port).await;
        let took = started.elapsed();
        match opened {
            Ok(mut editor) => {
                let held = success(&mut editor, "SELECT RELEASE_ALL_LOCKS()")
                    .await
                    .sets[0]
                    .value(0, 0);
                println!("{mode:?}: opened after {took:?}; locks it held: {held:?}");
                let held = match held {
                    Value::Int64(n) | Value::UInt64(n) => n,
                    other => panic!("{mode:?}: RELEASE_ALL_LOCKS() gave {other:?}"),
                };
                let expected = if mode == Relay::Plain { "1" } else { "0" };
                assert_eq!(held, expected, "{mode:?}");
                assert_ne!(mode, Relay::Freeze);
                editor.close().await.unwrap();
            }
            Err(error) => {
                println!("{mode:?}: open failed after {took:?} with {:?}", error.kind);
                assert_eq!(mode, Relay::Freeze);
                assert_eq!(error.kind, EditorFailure::StateUnavailable);
                assert!(took < Duration::from_secs(13), "{took:?}");
            }
        }
        relayed.extend(relay.ids.lock().unwrap().iter().copied());
    }
    // Every relay is dropped by now; the server sees its sessions close.
    use mysql_async::prelude::Queryable;
    let (editor, mut root) = root_sessions().await.unwrap();
    editor.close().await.unwrap();
    let ids = relayed
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let started = std::time::Instant::now();
    let left = loop {
        let left: Vec<u64> = root
            .query(format!(
                "SELECT ID FROM information_schema.PROCESSLIST WHERE ID IN ({ids})"
            ))
            .await
            .unwrap();
        if left.is_empty() || started.elapsed() > Duration::from_secs(5) {
            break left;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    println!(
        "Relayed sessions {relayed:?}: still open after {:?}: {left:?}",
        started.elapsed()
    );
    assert!(left.is_empty(), "{left:?}");
    root.disconnect().await.unwrap();
}
