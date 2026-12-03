use super::*;
use datastratum_application::connection::{ConnectionMode, connect_from_environment};
use datastratum_core::{Row, TableFilter, WorkbenchContext};
use datastratum_postgres::{Event, PageLimits, Session, TransactionStatus};
use std::{
    env, fs,
    future::ready,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::atomic::{AtomicUsize, Ordering},
};
use tauri::{Manager, async_runtime::block_on, test::mock_builder};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::{sleep, timeout, timeout_at},
};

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

#[test]
#[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
fn cancelling_a_blocked_export_releases_the_postgres_wait() {
    with_fixture(Block::RowScan);
}

#[test]
#[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
fn cancelling_during_export_preparation_releases_the_postgres_relation_wait() {
    with_fixture(Block::Preparation);
}

#[test]
#[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
fn an_undelivered_cancel_request_leaves_the_export_interrupted() {
    const CHILD: &str = "DATASTRATUM_EXPORT_CANCEL_RELAY_CHILD";
    if env::var_os(CHILD).is_some() {
        with_fixture(Block::LostCancel);
        return;
    }
    // A child process isolates the launcher's PGPORT from other Rust tests.
    assert_eq!(env::var("PGHOST").unwrap(), "127.0.0.1");
    let upstream = env::var("PGPORT").unwrap().parse::<u16>().unwrap();
    block_on(async {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let dropped = Arc::new(AtomicUsize::new(0));
        let relay = async {
            let mut connections = JoinSet::new();
            loop {
                let (mut client, _) = listener.accept().await.unwrap();
                let dropped = Arc::clone(&dropped);
                connections.spawn(async move {
                    let mut header = [0; 8];
                    client.read_exact(&mut header).await?;
                    // Accept the complete PostgreSQL v3 CancelRequest, then discard it.
                    if header[..4] == 16_u32.to_be_bytes()
                        && header[4..] == 80_877_102_u32.to_be_bytes()
                    {
                        client.read_exact(&mut [0; 8]).await?;
                        dropped.fetch_add(1, Ordering::Relaxed);
                    } else {
                        let mut server = TcpStream::connect(("127.0.0.1", upstream)).await?;
                        server.write_all(&header).await?;
                        copy_bidirectional(&mut client, &mut server).await?;
                    }
                    Ok::<(), std::io::Error>(())
                });
            }
        };
        let mut child = tokio::process::Command::new(env::current_exe().unwrap());
        child.args(["--exact", "export_commands::cancellation_fixture::an_undelivered_cancel_request_leaves_the_export_interrupted", "--ignored", "--nocapture"])
            .env(CHILD, "1").env("PGPORT", port.to_string()).kill_on_drop(true);
        let result = tokio::select! {
            result = timeout(Duration::from_secs(45), child.output()) => result.unwrap().unwrap(),
            () = relay => unreachable!(),
        };
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            dropped.load(Ordering::Relaxed) > 0,
            "PostgreSQL CancelRequest was never sent"
        );
    });
}

#[derive(Clone, Copy)]
enum Block {
    RowScan,
    Preparation,
    LostCancel,
}

fn with_fixture(block: Block) {
    let (mut observer, _) =
        block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
    let identity = block_on(sql(
        &mut observer,
        "SELECT current_database()::text, target, pg_backend_pid() FROM ds_fixture_control.identity",
    ));
    let [
        Value::Text(database),
        Value::Text(target),
        Value::Int64(pid),
    ] = &identity[0][..]
    else {
        panic!("expected the development fixture identity and backend PID");
    };
    assert_eq!(
        (database.as_str(), target.as_str()),
        ("datastratum_fixture", "development")
    );
    let owner: i32 = pid.parse().unwrap();
    let schema = format!("ds_export_cancel_{}", Uuid::new_v4().simple());
    block_on(sql(&mut observer, &format!("CREATE SCHEMA {schema}")));
    let result = catch_unwind(AssertUnwindSafe(|| {
        block_on(exercise(&mut observer, &schema, owner, block))
    }));
    // Release this test's locks and remove its schema if an assertion failed.
    if observer.transaction_status() != TransactionStatus::Idle {
        block_on(sql(&mut observer, "ROLLBACK"));
    }
    block_on(sql(&mut observer, "SELECT 1 FROM pg_advisory_unlock_all()"));
    block_on(sql(&mut observer, &format!("DROP SCHEMA {schema} CASCADE")));
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}

async fn exercise(observer: &mut Session, schema: &str, owner: i32, block: Block) {
    const LOCK_CLASS: i32 = 164173629;
    let directory = tempfile::tempdir().unwrap();
    let destination = directory.path().join("replace.csv");
    let previous = b"the pre-existing chosen file\n";
    fs::write(&destination, previous).unwrap();
    let app = mock_builder()
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(Some((
                ConnectionMode::LoopbackFixture,
                directory.path().into(),
            ))),
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .manage(Exports::open(directory.path()))
        .build(crate::desktop_context())
        .unwrap();
    let host = app.state::<crate::workspaces::Workspaces>().sole();
    let exports = app.state::<Exports>();
    // Only the second row enters the lock. The source Data tab can still read row one.
    sql(
        observer,
        &format!(
            "CREATE VIEW {schema}.items AS SELECT id,
        CASE WHEN id=2 THEN (SELECT 2 FROM pg_advisory_xact_lock_shared({LOCK_CLASS}, {owner}))
             ELSE id END AS value FROM (VALUES (1),(2)) rows(id)"
        ),
    )
    .await;
    let WorkbenchContext::Connected { target } = host.context(false).await.unwrap() else {
        panic!("expected a connected fixture catalog");
    };
    let catalog = id(&target.session_id).unwrap();
    let opened = host
        .open_table(catalog, Uuid::new_v4(), schema, "items")
        .await
        .unwrap();
    let tab = id(&opened.tab_id).unwrap();
    let waiting_sql = match block {
        Block::RowScan | Block::LostCancel => {
            sql(
                observer,
                &format!("SELECT 1 FROM pg_advisory_lock({LOCK_CLASS}, {owner})"),
            )
            .await;
            format!("SELECT pid FROM pg_catalog.pg_locks WHERE locktype='advisory'
                AND database=(SELECT oid FROM pg_catalog.pg_database WHERE datname=current_database())
                AND classid={LOCK_CLASS} AND objid={owner} AND objsubid=2 AND NOT granted")
        }
        Block::Preparation => {
            sql(observer, "BEGIN").await;
            sql(
                observer,
                &format!("LOCK TABLE {schema}.items IN ACCESS EXCLUSIVE MODE"),
            )
            .await;
            format!(
                "SELECT pid FROM pg_catalog.pg_locks WHERE relation='{schema}.items'::regclass
                AND mode='AccessShareLock' AND NOT granted"
            )
        }
    };
    let format = ExportFormat::Csv;
    let token = Uuid::new_v4();
    // Supply exactly the grant that the native save dialog would have captured.
    exports.grants.lock().unwrap().insert(
        token,
        Grant {
            catalog,
            tab,
            format,
            chosen: Destination::capture(&destination, format).unwrap(),
            created: Instant::now(),
        },
    );
    let job = Uuid::new_v4().to_string();
    export_start(
        crate::workspaces::Scoped::sole(app.handle()),
        exports.clone(),
        target.session_id.clone(),
        opened.tab_id,
        job.clone(),
        token.to_string(),
        format,
        TableQuery::default(),
        false,
    )
    .await
    .unwrap();
    let waiter = timeout(Duration::from_secs(10), async {
        loop {
            let rows = sql(observer, &waiting_sql).await;
            if let [row] = rows.as_slice()
                && let [Value::Int64(pid)] = row.as_slice()
            {
                break pid.parse::<i32>().unwrap();
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the export must reach the fixture's lock in PostgreSQL");
    assert_ne!(waiter, owner);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let requested = export_cancel(exports.clone(), job.clone()).await.unwrap();
    assert_eq!(requested.phase, ExportPhase::Cancelling);
    let receipt = timeout_at(deadline, async {
        loop {
            let record = export_job(exports.clone(), job.clone())
                .await
                .unwrap()
                .unwrap();
            if record.phase != ExportPhase::Cancelling {
                break record;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("cancelled export receipt");
    assert_eq!(fs::read(&destination).unwrap(), previous);
    assert!(fs::read_dir(directory.path()).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".partial")
    }));
    let expected = match block {
        Block::LostCancel => ExportPhase::Interrupted,
        Block::Preparation | Block::RowScan => ExportPhase::Cancelled,
    };
    assert_eq!(receipt.phase, expected, "{:?}", receipt.message);
    if expected == ExportPhase::Cancelled {
        let released = timeout_at(deadline, async {
            while !sql(observer, &waiting_sql).await.is_empty() {
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .is_ok();
        assert!(
            released,
            "export reported {:?}, but PostgreSQL backend {waiter} remained blocked for 10 s while the fixture lock was held",
            receipt.phase
        );
    }
    if matches!(block, Block::Preparation) {
        sql(observer, "ROLLBACK").await;
    }
    let page = host
        .table(catalog, tab)
        .await
        .unwrap()
        .page(
            Uuid::new_v4(),
            TableQuery {
                filters: vec![TableFilter {
                    column: 1,
                    operator: FilterOperator::Eq,
                    value: Some(Value::Int64("1".into())),
                }],
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        page.rows[0].values,
        [Value::Int64("1".into()), Value::Int64("1".into())]
    );
    let _ = host.close().await;
    if matches!(block, Block::LostCancel) {
        let warning =
            datastratum_postgres::table::TableError::ExportStopUnconfirmed(None).to_string();
        assert!(receipt.message.as_deref().unwrap().contains(&warning));
        // Checking local files cannot establish that a remote backend stopped.
        let checked = export_check(exports, job.clone()).await.unwrap();
        assert_eq!(checked.phase, ExportPhase::Cleaned);
        assert!(
            checked.message.as_deref().unwrap().contains(&warning),
            "checking the file erased the unconfirmed database outcome: {:?}",
            checked.message
        );
        drop(app);
        let reopened = Store::open(directory.path())
            .unwrap()
            .get(id(&job).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(reopened.phase, checked.phase);
        assert_eq!(reopened.message, checked.message);
        assert_eq!(fs::read(&destination).unwrap(), previous);
        assert_eq!(
            sql(observer, &waiting_sql).await,
            [vec![Value::Int64(waiter.to_string())]]
        );
    }
}
