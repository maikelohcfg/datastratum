//! Real PostgreSQL checks. Run with the development fixture owner environment.

use std::env;
use std::future::ready;
use std::time::Duration;

use datastratum_core::{Column, OperationState, ResultPage, Row, Value};
use datastratum_postgres::{
    CancelDispatch, Completion, Config, Error, Event, PageLimits, Session, ToSql,
};

fn config() -> Config {
    let mut config = Config::new();
    config
        .host(env::var("PGHOST").expect("fixture PGHOST"))
        .port(env::var("PGPORT").unwrap().parse().unwrap())
        .dbname(env::var("PGDATABASE").unwrap())
        .user(env::var("PGUSER").unwrap())
        .password(env::var("PGPASSWORD").unwrap())
        .connect_timeout(Duration::from_secs(3));
    config
}

async fn session() -> Session {
    Session::connect_loopback_fixture(config()).await.unwrap()
}

async fn collect(
    session: &mut Session,
    sql: &str,
    args: &[&(dyn ToSql + Sync)],
    limits: PageLimits,
) -> Result<(Vec<Column>, Vec<ResultPage>, Completion), Error> {
    let mut columns = Vec::new();
    let mut pages = Vec::new();
    let completion = session
        .operation()?
        .run(sql, args, limits, |event| {
            match event {
                Event::Columns(value) => columns = value,
                Event::Page(value) => pages.push(value),
            }
            ready(Ok(()))
        })
        .await?;
    Ok((columns, pages, completion))
}

async fn rows(session: &mut Session, sql: &str, args: &[&(dyn ToSql + Sync)]) -> Vec<Row> {
    collect(session, sql, args, PageLimits::default())
        .await
        .unwrap()
        .1
        .into_iter()
        .flat_map(|page| page.rows)
        .collect()
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture"]
async fn command_tags_report_only_changed_rows_as_affected() {
    let mut pg = session().await;
    for (sql, tag, returned, affected) in [
        ("BEGIN", "BEGIN", 0, None),
        (
            "CREATE TEMP TABLE ds_command_tags(id int PRIMARY KEY)",
            "CREATE TABLE",
            0,
            None,
        ),
        (
            "INSERT INTO ds_command_tags VALUES (1), (2)",
            "INSERT 0 2",
            0,
            Some(2),
        ),
        (
            "SELECT id FROM ds_command_tags ORDER BY id",
            "SELECT 2",
            2,
            None,
        ),
        (
            "CREATE TEMP TABLE ds_command_copy AS SELECT id FROM ds_command_tags",
            "SELECT 2",
            0,
            None,
        ),
        (
            "WITH wanted(id) AS (VALUES (1)) UPDATE ds_command_tags SET id=3 FROM wanted WHERE ds_command_tags.id=wanted.id RETURNING ds_command_tags.id",
            "UPDATE 1",
            1,
            Some(1),
        ),
        (
            "UPDATE ds_command_tags SET id=4 WHERE id=9",
            "UPDATE 0",
            0,
            Some(0),
        ),
        (
            "DELETE FROM ds_command_tags WHERE id=3 RETURNING id",
            "DELETE 1",
            1,
            Some(1),
        ),
        (
            "MERGE INTO ds_command_tags t USING (VALUES (5)) s(id) ON t.id=s.id WHEN NOT MATCHED THEN INSERT (id) VALUES (s.id)",
            "MERGE 1",
            0,
            Some(1),
        ),
        (
            "DECLARE ds_cursor CURSOR FOR SELECT id FROM ds_command_tags ORDER BY id",
            "DECLARE CURSOR",
            0,
            None,
        ),
        ("MOVE FORWARD 1 FROM ds_cursor", "MOVE 1", 0, None),
        ("FETCH FORWARD 1 FROM ds_cursor", "FETCH 1", 1, None),
        ("ROLLBACK", "ROLLBACK", 0, None),
    ] {
        let (_, _, result) = collect(&mut pg, sql, &[], PageLimits::default())
            .await
            .unwrap();
        assert_eq!(result.command_tag.as_deref(), Some(tag));
        assert_eq!(
            (result.returned_rows, result.affected_rows),
            (returned, affected),
            "{tag}"
        );
    }
    pg.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a seeded DataStratum PostgreSQL fixture"]
async fn exact_values_and_visible_metadata() {
    let mut pg = session().await;
    let tables = pg.relations("public", Some("products"), 10).await.unwrap();
    assert!(
        tables
            .iter()
            .any(|relation| relation.name == "type_cases" && relation.kind == "BASE TABLE")
    );
    let limits = PageLimits::new(1, 1024).unwrap();
    let (cols, pages, summary) = collect(&mut pg,
        "SELECT big_value, exact_value, nullable_text, binary_value, document, sample_array, local_time, instant
         FROM public.type_cases WHERE id >= $1 ORDER BY id", &[&1_i64], limits).await.unwrap();
    assert_eq!(
        cols.iter()
            .map(|c| c.native_type.as_str())
            .collect::<Vec<_>>(),
        [
            "int8",
            "numeric",
            "text",
            "bytea",
            "jsonb",
            "_int4",
            "timestamp",
            "timestamptz"
        ]
    );
    assert_eq!(summary.returned_rows, 2);
    assert_eq!(pages.len(), 2);
    for page in &pages {
        assert_eq!(page.rows.len(), 1);
        assert_eq!(
            serde_json::to_vec(&page.rows).unwrap().len(),
            page.encoded_bytes
        );
        assert!(page.encoded_bytes <= 1024);
    }
    let a = &pages[0].rows[0];
    assert_eq!(a[0], Value::Int64("9007199254740993".into()));
    assert_eq!(
        a[1],
        Value::Decimal("12345678901234567890.123456789012345678".into())
    );
    assert_eq!(a[2], Value::Null);
    assert_eq!(a[3], Value::Bytes(vec![0, 255, 171]));
    assert_eq!(a[4], Value::Json("{\"verified\": true}".into()));
    assert!(matches!(&a[5], Value::NativeBinary(data) if !data.is_empty()));
    assert_eq!(a[6], Value::Temporal("2024-11-03T01:30:00.000000".into()));
    assert_eq!(a[7], Value::Temporal("2024-11-03T06:30:00.000000Z".into()));
    let b = &pages[1].rows[0];
    assert_eq!(b[0], Value::Int64("-9007199254740993".into()));
    assert_eq!(b[1], Value::Decimal("-0.000000000000000001".into()));
    assert_eq!(b[2], Value::Text(String::new()));
    assert_eq!(b[7], Value::Temporal("2024-11-03T05:30:00.000000Z".into()));
    // Compare our codec to the actual server's numeric output function.
    let decimals = rows(
        &mut pg,
        "SELECT n, n::text FROM unnest(ARRAY[
        'NaN'::numeric, 'Infinity', '-Infinity', -10000.1200, 99999999999999.00001000,
        0.00000, 0.0100, -12345678901234567890123456789012345678901234567890.890000,
        1e200, 1e-250]) AS n",
        &[],
    )
    .await;
    for row in decimals {
        assert!(matches!(row.as_slice(), [Value::Decimal(a), Value::Text(b)] if a == b));
    }
    let times = rows(
        &mut pg,
        "SELECT time '24:00:00', date 'infinity', timestamptz '-infinity',
        timestamp '1999-12-31 23:59:59.999999', timestamp '265000-01-02 01:02:03.000004',
        date '3000000-01-01'",
        &[],
    )
    .await;
    let t = &times[0];
    assert_eq!(t[0], Value::Temporal("24:00:00.000000".into()));
    assert_eq!(t[1], Value::Temporal("infinity".into()));
    assert_eq!(t[2], Value::Temporal("-infinity".into()));
    assert_eq!(t[3], Value::Temporal("1999-12-31T23:59:59.999999".into()));
    assert!(
        matches!(&t[4], Value::Temporal(s) if s.trim_start_matches('+') == "265000-01-02T01:02:03.000004")
    );
    assert!(matches!(&t[5], Value::NativeBinary(bytes) if bytes.len() == 4));
    pg.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn transaction_ownership_bound_parameters_and_native_errors() {
    let mut pg = session().await;
    rows(
        &mut pg,
        "CREATE TEMP TABLE ds_probe (id bigint, label text)",
        &[],
    )
    .await;
    rows(&mut pg, "BEGIN", &[]).await;
    let (_, _, summary) = collect(
        &mut pg,
        "INSERT INTO ds_probe VALUES($1, $2)",
        &[&99_i64, &"quote ' and ;"],
        PageLimits::default(),
    )
    .await
    .unwrap();
    assert_eq!(summary.affected_rows, Some(1));
    assert_eq!(
        rows(&mut pg, "SELECT label FROM ds_probe", &[]).await,
        [vec![Value::Text("quote ' and ;".into())]]
    );
    rows(&mut pg, "ROLLBACK", &[]).await;
    assert_eq!(
        rows(&mut pg, "SELECT count(*) FROM ds_probe", &[]).await,
        [vec![Value::Int64("0".into())]]
    );
    let failure = collect(&mut pg, "SELECT 1/0", &[], PageLimits::default())
        .await
        .unwrap_err();
    assert!(
        matches!(&failure, Error::Database { sqlstate, message, .. } if sqlstate == "22012" && !message.is_empty())
    );
    assert_eq!(failure.operation_state(), OperationState::Failed);
    assert_eq!(rows(&mut pg, "SELECT 42", &[]).await.len(), 1);
    pg.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn cancel_active_query_is_confirmed_by_the_server() {
    let mut pg = session().await;
    let mut observer = session().await;
    let first = rows(&mut pg, "SELECT pg_backend_pid()", &[]).await;
    let [Value::Int64(pid)] = first[0].as_slice() else {
        panic!("backend pid");
    };
    let pid: i32 = pid.parse().unwrap();
    let op = pg.operation().unwrap();
    let cancel = op.cancellation();
    let wait = async {
        loop {
            let state = rows(
                &mut observer,
                "SELECT EXISTS(SELECT FROM pg_catalog.pg_stat_activity
                WHERE pid=$1 AND state='active' AND wait_event='PgSleep')",
                &[&pid],
            )
            .await;
            if state == [vec![Value::Bool(true)]] {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(cancel.request().await.unwrap(), CancelDispatch::Requested);
    };
    let execute = op.run("SELECT pg_sleep(15)", &[], PageLimits::default(), |_| {
        ready(Ok(()))
    });
    let (outcome, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(execute, wait)
    })
    .await
    .unwrap();
    let error = outcome.unwrap_err();
    assert!(matches!(&error, Error::Database { sqlstate, .. } if sqlstate == "57014"));
    assert_eq!(error.operation_state(), OperationState::Cancelled);
    assert_eq!(cancel.request().await.unwrap(), CancelDispatch::Inactive);
    assert!(matches!(pg.operation(), Err(Error::SessionClosed)));
    observer.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn disconnect_during_execution_reports_uncertain_outcome() {
    let mut pg = session().await;
    // Only this test session is targeted. PostgreSQL closes its own connection.
    let err = collect(
        &mut pg,
        "SELECT pg_terminate_backend(pg_backend_pid())",
        &[],
        PageLimits::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.operation_state(), OperationState::OutcomeUnknown);
    assert!(matches!(pg.operation(), Err(Error::SessionClosed)));
}

#[tokio::test]
#[ignore = "requires the disposable DataStratum PostgreSQL owner fixture"]
async fn lost_write_acknowledgement_is_verified_once_from_another_session() {
    let mut writer = session().await;
    let mut observer = session().await;
    let pid = rows(&mut writer, "SELECT pg_backend_pid()", &[]).await;
    let [Value::Int64(pid)] = pid[0].as_slice() else {
        panic!("expected the writer's native backend PID");
    };
    let table = format!("public.ds_ack_probe_{}", pid.parse::<u32>().unwrap());
    rows(&mut observer, &format!("CREATE TABLE {table} (n int)"), &[]).await;

    // The server commits a real row before ending this connection. The
    // client cannot infer that commit from its missing command acknowledgement.
    let write = format!(
        "DO $$ BEGIN INSERT INTO {table} VALUES (1); COMMIT;
         PERFORM pg_terminate_backend(pg_backend_pid()); END $$"
    );
    let outcome = collect(&mut writer, &write, &[], PageLimits::default()).await;
    let stored = rows(&mut observer, &format!("SELECT count(*) FROM {table}"), &[]).await;
    rows(&mut observer, &format!("DROP TABLE {table}"), &[]).await;
    observer.close().await.unwrap();

    assert_eq!(
        outcome.unwrap_err().operation_state(),
        OperationState::OutcomeUnknown
    );
    assert!(matches!(writer.operation(), Err(Error::SessionClosed)));
    assert_eq!(stored, [vec![Value::Int64("1".into())]]);
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn million_rows_flow_through_bounded_pages() {
    let mut pg = session().await;
    let mut count = 0_u64;
    let mut page_count = 0;
    let mut peak_page = 0;
    let limits = PageLimits::new(500, 8192).unwrap();
    let summary = pg
        .operation()
        .unwrap()
        .run(
            "SELECT n FROM generate_series(1, 1000000) n",
            &[],
            limits,
            |event| {
                if let Event::Page(page) = event {
                    assert!(page.rows.len() <= 500 && page.encoded_bytes <= 8192);
                    peak_page = peak_page.max(page.encoded_bytes);
                    page_count += 1;
                    for row in page.rows {
                        count += 1;
                        assert_eq!(row, [Value::Int64(count.to_string())]);
                    }
                }
                ready(Ok(()))
            },
        )
        .await
        .unwrap();
    assert_eq!(summary.returned_rows, 1_000_000);
    assert_eq!(count, summary.returned_rows);
    eprintln!("rows={count} pages={page_count} largest_rows_array_bytes={peak_page}");
    let err = collect(&mut pg, "SELECT repeat('x', 20000)", &[], limits)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::RowTooLarge));
    assert!(matches!(pg.operation(), Err(Error::SessionClosed)));
}

#[tokio::test]
async fn plaintext_fixture_rejects_ambiguous_or_remote_targets() {
    for host in ["localhost", "192.0.2.1"] {
        let mut cfg = Config::new();
        cfg.host(host);
        assert!(matches!(
            Session::connect_loopback_fixture(cfg).await,
            Err(Error::InvalidFixtureHost)
        ));
    }
    let mut cfg = Config::new();
    cfg.host("127.0.0.1").hostaddr("192.0.2.1".parse().unwrap());
    assert!(matches!(
        Session::connect_loopback_fixture(cfg).await,
        Err(Error::InvalidFixtureHost)
    ));
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn pre_dispatch_errors_and_expired_handles_preserve_session() {
    let mut pg = session().await;
    let op = pg.operation().unwrap();
    let early = op.cancellation();
    assert_eq!(early.request().await.unwrap(), CancelDispatch::Prevented);
    let error = op
        .run("SELECT pg_sleep(10)", &[], PageLimits::default(), |_| {
            ready(Ok(()))
        })
        .await
        .unwrap_err();
    assert!(matches!(error, Error::CancelledBeforeDispatch));
    assert_eq!(early.request().await.unwrap(), CancelDispatch::Inactive);
    let op = pg.operation().unwrap();
    let stale = op.cancellation();
    op.run("SELECT 1", &[], PageLimits::default(), |_| ready(Ok(())))
        .await
        .unwrap();
    let op = pg.operation().unwrap();
    let (completion, dispatch) = tokio::join!(
        op.run("SELECT 2", &[], PageLimits::default(), |_| ready(Ok(()))),
        stale.request()
    );
    assert_eq!(completion.unwrap().returned_rows, 1);
    assert_eq!(dispatch.unwrap(), CancelDispatch::Inactive);
    let err = collect(&mut pg, "SELECT $1::integer", &[], PageLimits::default())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::ParameterCount));
    let err = collect(
        &mut pg,
        "SELECT $1::integer",
        &[&"text"],
        PageLimits::default(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::ParameterType));
    let err = collect(
        &mut pg,
        "SELECT ($1::text)::int4",
        &[&"example-sensitive-value"],
        PageLimits::default(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, Error::Database { message, .. } if message.contains("example-sensitive-value"))
    );
    assert!(!format!("{err:?} {err}").contains("example-sensitive-value"));
    pg.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn native_frame_is_refused_before_oversized_payload_is_decoded() {
    let mut pg = session().await;
    let err = collect(
        &mut pg,
        "SELECT repeat('x', 9 * 1024 * 1024)",
        &[],
        PageLimits::default(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::FrameTooLarge));
    assert!(matches!(pg.operation(), Err(Error::SessionClosed)));
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn deadline_cancels_server_and_abandoned_stream_retires_session() {
    let mut pg = session().await;
    let err = pg
        .operation()
        .unwrap()
        .run_with_deadline(
            "SELECT pg_sleep(15)",
            &[],
            PageLimits::default(),
            Duration::from_millis(200),
            |_| ready(Ok(())),
        )
        .await
        .unwrap_err();
    assert_eq!(err.operation_state(), OperationState::Cancelled);
    assert!(matches!(pg.operation(), Err(Error::SessionClosed)));

    let mut pg = session().await;
    let (entered, mut at_page) = tokio::sync::mpsc::channel(1);
    let op = pg.operation().unwrap();
    {
        let mut running = std::pin::pin!(op.run(
            "SELECT n FROM generate_series(1,10000) n",
            &[],
            PageLimits::new(1, 1024).unwrap(),
            |event| {
                let entered = entered.clone();
                async move {
                    if matches!(event, Event::Page(_)) {
                        entered.send(()).await.unwrap();
                        std::future::pending::<()>().await;
                    }
                    Ok(())
                }
            }
        ));
        tokio::select! {
            _ = &mut running => panic!("paused consumer"),
            received = at_page.recv() => assert_eq!(received, Some(())),
        }
    }
    assert!(matches!(pg.operation(), Err(Error::SessionClosed)));
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn server_notice_content_does_not_enter_normal_logs() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Probe(AtomicBool);
    impl log::Log for Probe {
        fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
            meta.level() <= log::Level::Info
        }
        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata())
                && record.args().to_string().contains("ds-private-notice-test")
            {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        fn flush(&self) {}
    }
    static PROBE: Probe = Probe(AtomicBool::new(false));
    log::set_logger(&PROBE).unwrap();
    log::set_max_level(log::LevelFilter::Info);
    log::info!("ds-private-notice-test control");
    assert!(PROBE.0.swap(false, Ordering::SeqCst));
    let mut pg = session().await;
    rows(
        &mut pg,
        "DO $$ BEGIN RAISE NOTICE 'ds-private-notice-test'; END $$",
        &[],
    )
    .await;
    pg.close().await.unwrap();
    assert!(
        !PROBE.0.load(Ordering::SeqCst),
        "native NOTICE was written to logs"
    );
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn failed_commit_reports_the_native_rollback_and_rechecks_the_table() {
    use datastratum_postgres::TransactionStatus;
    let mut pg = session().await;
    rows(&mut pg, "CREATE TEMP TABLE ds_commit_check (id int)", &[]).await;
    for commit in [
        "COMMIT",
        "/* outer /* nested */ */ -- comment\n eNd TRANSACTION",
    ] {
        let (_, _, begin) = collect(&mut pg, "BEGIN", &[], PageLimits::default())
            .await
            .unwrap();
        assert_eq!(begin.transaction, TransactionStatus::Active);
        rows(&mut pg, "INSERT INTO ds_commit_check VALUES (1)", &[]).await;
        collect(&mut pg, "SELECT 1/0", &[], PageLimits::default())
            .await
            .unwrap_err();
        let err = collect(&mut pg, commit, &[], PageLimits::default())
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            Error::TransactionRolledBack {
                transaction: TransactionStatus::Idle
            }
        ));
        assert_eq!(
            rows(&mut pg, "SELECT count(*) FROM ds_commit_check", &[]).await,
            [vec![Value::Int64("0".into())]]
        );
    }
    rows(&mut pg, "BEGIN", &[]).await;
    rows(&mut pg, "INSERT INTO ds_commit_check VALUES (2)", &[]).await;
    let (_, _, committed) = collect(&mut pg, "COMMIT", &[], PageLimits::default())
        .await
        .unwrap();
    assert_eq!(committed.command_tag.as_deref(), Some("COMMIT"));
    assert_eq!(committed.transaction, TransactionStatus::Idle);
    rows(&mut pg, "BEGIN", &[]).await;
    collect(&mut pg, "SELECT 1/0", &[], PageLimits::default())
        .await
        .unwrap_err();
    let (_, _, rolled_back) = collect(
        &mut pg,
        "/* first */ ; -- intent\n AbOrT",
        &[],
        PageLimits::default(),
    )
    .await
    .unwrap();
    assert_eq!(rolled_back.command_tag.as_deref(), Some("ROLLBACK"));
    assert_eq!(rolled_back.transaction, TransactionStatus::Idle);
    assert_eq!(
        rows(&mut pg, "SELECT id FROM ds_commit_check", &[]).await,
        [vec![Value::Int64("2".into())]]
    );
    pg.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn final_page_delivery_preserves_server_outcome_and_session() {
    use datastratum_postgres::TransactionStatus;
    let mut pg = session().await;
    rows(&mut pg, "CREATE TEMP TABLE ds_delivery_check (id int)", &[]).await;
    let err = pg
        .operation()
        .unwrap()
        .run(
            "INSERT INTO ds_delivery_check VALUES (1) RETURNING id",
            &[],
            PageLimits::new(1, 4096).unwrap(),
            |event| {
                ready(match event {
                    Event::Columns(_) => Ok(()),
                    Event::Page(_) => Err(Error::ConsumerClosed),
                })
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.operation_state(), OperationState::Completed);
    let Error::Delivery {
        completion,
        acknowledged_rows: 0,
    } = err
    else {
        panic!("final page delivery");
    };
    assert_eq!(completion.command_tag.as_deref(), Some("INSERT 0 1"));
    assert_eq!(completion.affected_rows, Some(1));
    assert_eq!(completion.transaction, TransactionStatus::Idle);
    rows(&mut pg, "BEGIN", &[]).await;
    let op = pg.operation().unwrap();
    let cancel = op.cancellation();
    let (arrival, mut received) = tokio::sync::mpsc::channel(1);
    let execute = op.run(
        "INSERT INTO ds_delivery_check VALUES (2) RETURNING id",
        &[],
        PageLimits::default(),
        |event| {
            let arrival = arrival.clone();
            async move {
                if matches!(event, Event::Page(_)) {
                    arrival.send(()).await.unwrap();
                    std::future::pending::<()>().await;
                }
                Ok(())
            }
        },
    );
    let stop_delivery = async {
        received.recv().await.unwrap();
        cancel.request().await.unwrap()
    };
    let (outcome, dispatch) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(execute, stop_delivery)
    })
    .await
    .unwrap();
    assert_eq!(dispatch, CancelDispatch::ServerCompleted);
    assert!(matches!(
        outcome,
        Err(Error::Delivery {
            completion: Completion {
                transaction: TransactionStatus::Active,
                ..
            },
            ..
        })
    ));
    assert_eq!(pg.transaction_status(), TransactionStatus::Active);
    rows(&mut pg, "ROLLBACK", &[]).await;
    assert_eq!(
        rows(&mut pg, "SELECT id FROM ds_delivery_check", &[]).await,
        [vec![Value::Int64("1".into())]]
    );
    pg.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a seeded DataStratum PostgreSQL fixture"]
async fn cancellation_wakes_blocked_prepare_and_pre_dispatch_sink() {
    let mut pg = session().await;
    let op = pg.operation().unwrap();
    let cancel = op.cancellation();
    let (arrival, mut received) = tokio::sync::mpsc::channel(1);
    let execute = op.run("SELECT pg_sleep(10)", &[], PageLimits::default(), |_| {
        let arrival = arrival.clone();
        async move {
            arrival.send(()).await.unwrap();
            std::future::pending().await
        }
    });
    let stop = async {
        received.recv().await.unwrap();
        cancel.request().await.unwrap()
    };
    let (outcome, dispatch) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(execute, stop)
    })
    .await
    .unwrap();
    assert_eq!(dispatch, CancelDispatch::Prevented);
    assert!(matches!(outcome, Err(Error::CancelledBeforeDispatch)));
    let pid = rows(&mut pg, "SELECT pg_backend_pid()", &[]).await;
    let [Value::Int64(pid)] = pid[0].as_slice() else {
        panic!("backend pid");
    };
    let pid: i32 = pid.parse().unwrap();
    let mut locker = session().await;
    rows(&mut locker, "BEGIN", &[]).await;
    rows(
        &mut locker,
        "LOCK TABLE public.ambiguous_rows IN ACCESS EXCLUSIVE MODE",
        &[],
    )
    .await;
    let mut observer = session().await;
    let op = pg.operation().unwrap();
    let cancel = op.cancellation();
    let execute = op.run(
        "SELECT * FROM public.ambiguous_rows LIMIT 0",
        &[],
        PageLimits::default(),
        |_| ready(Ok(())),
    );
    let stop = async {
        loop {
            if rows(&mut observer, "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE pid=$1 AND wait_event_type='Lock')", &[&pid]).await
                == [vec![Value::Bool(true)]] { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.request().await.unwrap()
    };
    let (outcome, dispatch) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(execute, stop)
    })
    .await
    .unwrap();
    assert_eq!(dispatch, CancelDispatch::Prevented);
    assert!(matches!(outcome, Err(Error::CancelledBeforeDispatch)));
    assert!(matches!(pg.operation(), Err(Error::SessionClosed)));
    rows(&mut locker, "ROLLBACK", &[]).await;
    locker.close().await.unwrap();
    observer.close().await.unwrap();
}

/// R16: a user's `RAISE` with an administrator-shutdown SQLSTATE is not the server's end.
/// Its SQLSTATE retires the session; the settle then reads the server's answer, rolls the
/// open transaction back and confirms the close. A FATAL end the server reports to a
/// running statement leaves nothing to answer and is confirmed on its own.
#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL fixture"]
async fn only_a_fatal_server_end_confirms_a_retired_session() {
    let mut raised = session().await;
    let mut observer = session().await;
    collect(&mut raised, "BEGIN", &[], PageLimits::default())
        .await
        .unwrap();
    rows(
        &mut raised,
        "SELECT pg_catalog.pg_advisory_xact_lock(42016)::text",
        &[],
    )
    .await;
    let error = collect(
        &mut raised,
        "DO $$ BEGIN RAISE EXCEPTION 'not an end' USING ERRCODE = '57P01'; END $$",
        &[],
        PageLimits::default(),
    )
    .await
    .unwrap_err();
    assert!(matches!(&error, Error::Database { sqlstate, .. } if sqlstate == "57P01"));
    assert!(matches!(raised.operation(), Err(Error::SessionClosed)));
    raised.close().await.unwrap();
    let free = rows(
        &mut observer,
        "SELECT pg_catalog.pg_try_advisory_lock(42016)",
        &[],
    )
    .await;
    assert_eq!(
        free,
        [vec![Value::Bool(true)]],
        "the transaction stayed open"
    );
    observer.close().await.unwrap();

    let mut ended = session().await;
    let mut observer = session().await;
    let first = rows(&mut ended, "SELECT pg_backend_pid()", &[]).await;
    let [Value::Int64(pid)] = first[0].as_slice() else {
        panic!("backend pid");
    };
    let pid: i32 = pid.parse().unwrap();
    collect(&mut ended, "BEGIN", &[], PageLimits::default())
        .await
        .unwrap();
    let terminate = async {
        loop {
            let state = rows(
                &mut observer,
                "SELECT EXISTS(SELECT FROM pg_catalog.pg_stat_activity
                WHERE pid=$1 AND state='active' AND wait_event='PgSleep')",
                &[&pid],
            )
            .await;
            if state == [vec![Value::Bool(true)]] {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        rows(
            &mut observer,
            "SELECT pg_catalog.pg_terminate_backend($1)",
            &[&pid],
        )
        .await;
    };
    let (outcome, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(
            collect(
                &mut ended,
                "SELECT pg_sleep(15)",
                &[],
                PageLimits::default()
            ),
            terminate
        )
    })
    .await
    .unwrap();
    assert!(
        matches!(&outcome, Err(Error::Database { sqlstate, .. }) if sqlstate == "57P01"),
        "{outcome:?}"
    );
    ended.close().await.unwrap();
    observer.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture with schema creation privileges"]
async fn live_diagram_reads_qualified_tables_and_ordered_composite_keys() {
    use datastratum_core::{DiagramEngine, DiagramObjectRef, DiagramPage};

    let database = env::var("PGDATABASE").unwrap();
    assert!(matches!(
        database.as_str(),
        "ds_diagram_fixture" | "datastratum_fixture"
    ));
    let schema = format!("ds_live_{}", uuid::Uuid::new_v4().simple());
    let reference_schema = format!("{schema}_ref");
    let child = DiagramObjectRef::new(&schema, "Line Item");
    let parent = DiagramObjectRef::new(&reference_schema, "Orders");
    let mut pg = session().await;
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE SCHEMA {reference_schema}"),
        format!(
            "CREATE TABLE {reference_schema}.\"Orders\" (id bigint, \"Region ID\" integer, PRIMARY KEY (\"Region ID\", id))"
        ),
        format!("CREATE TABLE {schema}.\"Orders\" (id integer)"),
        format!(
            "CREATE TABLE {schema}.\"Line Item\" (order_id bigint, region integer,
            CONSTRAINT \"Order link\" FOREIGN KEY (region, order_id)
            REFERENCES {reference_schema}.\"Orders\" (\"Region ID\", id) ON DELETE CASCADE)"
        ),
        format!("CREATE TABLE {schema}.inventory (on_hand integer)"),
    ] {
        collect(&mut pg, &sql, &[], PageLimits::default())
            .await
            .unwrap();
    }

    let diagram = pg
        .live_diagram(&DiagramPage {
            search: schema.clone(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (diagram.engine, diagram.database),
        (DiagramEngine::Postgres, database)
    );
    assert_eq!(
        diagram
            .objects
            .iter()
            .map(|table| (table.schema.as_str(), table.name.as_str()))
            .collect::<Vec<_>>(),
        [
            (schema.as_str(), "Line Item"),
            (schema.as_str(), "Orders"),
            (schema.as_str(), "inventory"),
            (reference_schema.as_str(), "Orders"),
        ]
    );
    assert!(diagram.next_after.is_none());
    let [key] = diagram.relationships.as_slice() else {
        panic!("expected one foreign key: {:?}", diagram.relationships);
    };
    assert_eq!((&key.source, key.target.as_ref()), (&child, Some(&parent)));
    assert_eq!(
        (key.name.as_str(), key.on_delete.as_deref()),
        ("Order link", Some("CASCADE"))
    );
    assert_eq!(
        key.pairs
            .iter()
            .map(|pair| (pair.source.as_deref(), pair.target.as_deref()))
            .collect::<Vec<_>>(),
        [
            (Some("region"), Some("Region ID")),
            (Some("order_id"), Some("id")),
        ]
    );

    let exact = pg
        .live_diagram(&DiagramPage {
            exact: Some(parent.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let [table] = exact.objects.as_slice() else {
        panic!("expected one qualified table: {:?}", exact.objects);
    };
    assert_eq!((&table.schema, &table.name), (&parent.schema, &parent.name));
    assert_eq!(
        table
            .columns
            .iter()
            .map(|column| (
                column.name.as_str(),
                column.native_type.as_str(),
                column.primary_key_position
            ))
            .collect::<Vec<_>>(),
        [("id", "bigint", Some(2)), ("Region ID", "integer", Some(1)),]
    );
    assert!(exact.relationships.is_empty());
    for related_to in [parent, child] {
        let related = pg
            .live_diagram(&DiagramPage {
                related_to: Some(related_to),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(related.objects.len(), 2);
        assert_eq!(related.relationships, diagram.relationships);
    }
    let lookup = pg
        .live_diagram(&DiagramPage {
            search: format!("{schema}.orders"),
            names_only: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(lookup.objects.len(), 1);
    assert_eq!(lookup.objects[0].name, "Orders");
    assert!(lookup.objects[0].columns.is_empty());
    for schema in [schema, reference_schema] {
        collect(
            &mut pg,
            &format!("DROP SCHEMA {schema} CASCADE"),
            &[],
            PageLimits::default(),
        )
        .await
        .unwrap();
    }
    pg.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a DataStratum PostgreSQL 16 loopback fixture with schema creation privileges"]
async fn diagram_ddl_revalidates_and_applies_exact_changes() {
    use datastratum_core::{
        DiagramChange, DiagramColumnType, DiagramEngine, DiagramForeignKeyDefinition,
        DiagramForeignKeyEnforcement, DiagramObjectRef, DiagramReferentialAction,
        DiagramSchemaOutcomeKind, DiagramSchemaPair, DiagramSchemaPlan, compile_diagram_change,
        diagram_foreign_key_effect,
    };
    async fn review(session: &mut Session, change: DiagramChange) -> DiagramSchemaPlan {
        let state = session.read_diagram_schema(&change).await.unwrap();
        DiagramSchemaPlan {
            sql: compile_diagram_change(DiagramEngine::Postgres, &change, &state).unwrap(),
            baseline: state.fingerprint,
            change,
        }
    }
    async fn execute(session: &mut Session, sql: &str) {
        collect(session, sql, &[], PageLimits::default())
            .await
            .unwrap();
    }
    assert!(matches!(
        env::var("PGDATABASE").as_deref(),
        Ok("ds_diagram_fixture" | "datastratum_fixture")
    ));
    let schema = format!("ds_diagram_{}", uuid::Uuid::new_v4().simple());
    let child = DiagramObjectRef::new(&schema, "Line Item");
    let parent = DiagramObjectRef::new(&schema, "Orders");
    let mut editor = session().await;
    let mut independent = session().await;
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!(
            "CREATE TABLE {schema}.\"Orders\" (region integer, id bigint, PRIMARY KEY(region,id))"
        ),
        format!("CREATE TABLE {schema}.\"Line Item\" (region integer, order_id bigint)"),
        format!("INSERT INTO {schema}.\"Orders\" VALUES (7,10)"),
        format!("INSERT INTO {schema}.\"Line Item\" VALUES (7,10)"),
    ] {
        execute(&mut independent, &sql).await;
    }

    let add = DiagramChange::AddColumn {
        table: child.clone(),
        column: "amount".into(),
        native_type: DiagramColumnType::Decimal {
            precision: 20,
            scale: 4,
        },
        nullable: true,
    };
    let stale = review(&mut editor, add.clone()).await;
    execute(
        &mut independent,
        &format!(
            "ALTER TABLE {schema}.\"Line Item\" ADD CONSTRAINT unique_line UNIQUE(region,order_id)"
        ),
    )
    .await;
    assert_eq!(
        editor.apply_diagram_schema(&stale).await.state,
        DiagramSchemaOutcomeKind::Drifted
    );
    let mut altered = review(&mut editor, add.clone()).await;
    altered.sql = vec!["SELECT 1;".into()];
    assert_eq!(
        editor.apply_diagram_schema(&altered).await.state,
        DiagramSchemaOutcomeKind::Drifted
    );
    let fresh = review(&mut editor, add).await;
    let outcome = editor.apply_diagram_schema(&fresh).await;
    assert_eq!(
        outcome.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        outcome.message
    );
    assert_eq!(rows(&mut independent,&format!("SELECT format_type(a.atttypid,a.atttypmod) FROM pg_attribute a WHERE a.attrelid='{schema}.\"Line Item\"'::regclass AND a.attname='amount'"),&[]).await,
        vec![vec![Value::Text("numeric(20,4)".into())]]);

    let rejected = review(
        &mut editor,
        DiagramChange::AddColumn {
            table: child.clone(),
            column: "required".into(),
            native_type: DiagramColumnType::Text,
            nullable: false,
        },
    )
    .await;
    let failure = editor.apply_diagram_schema(&rejected).await;
    assert_eq!(failure.state, DiagramSchemaOutcomeKind::Failed);
    assert!(failure.message.contains("23502"));
    assert_eq!(rows(&mut independent,&format!("SELECT count(*) FROM pg_attribute WHERE attrelid='{schema}.\"Line Item\"'::regclass AND attname='required'"),&[]).await,
        vec![vec![Value::Int64("0".into())]]);

    let relation = review(
        &mut editor,
        DiagramChange::AddForeignKey {
            table: child.clone(),
            name: "order fk".into(),
            target: parent,
            pairs: vec![
                DiagramSchemaPair {
                    source: "region".into(),
                    target: "region".into(),
                },
                DiagramSchemaPair {
                    source: "order_id".into(),
                    target: "id".into(),
                },
            ],
            on_update: DiagramReferentialAction::NoAction,
            on_delete: DiagramReferentialAction::Cascade,
        },
    )
    .await;
    let outcome = editor.apply_diagram_schema(&relation).await;
    assert_eq!(
        outcome.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        outcome.message
    );
    let rename = review(
        &mut editor,
        DiagramChange::RenameColumn {
            table: child.clone(),
            column: "amount".into(),
            name: "net amount".into(),
        },
    )
    .await;
    assert_eq!(
        editor.apply_diagram_schema(&rename).await.state,
        DiagramSchemaOutcomeKind::Applied
    );
    let rename = review(
        &mut editor,
        DiagramChange::RenameTable {
            table: child,
            name: "Items".into(),
        },
    )
    .await;
    assert_eq!(
        editor.apply_diagram_schema(&rename).await.state,
        DiagramSchemaOutcomeKind::Applied
    );
    execute(
        &mut independent,
        &format!("DELETE FROM {schema}.\"Orders\" WHERE region=7 AND id=10"),
    )
    .await;
    assert_eq!(
        rows(
            &mut independent,
            &format!("SELECT count(\"net amount\") FROM {schema}.\"Items\""),
            &[]
        )
        .await,
        vec![vec![Value::Int64("0".into())]]
    );
    assert_eq!(
        rows(
            &mut independent,
            &format!("SELECT count(*) FROM {schema}.\"Items\""),
            &[]
        )
        .await,
        vec![vec![Value::Int64("0".into())]]
    );
    let table = DiagramObjectRef::new(&schema, "Items");
    let mut probe = relation.change.clone();
    let DiagramChange::AddForeignKey {
        table: source,
        target,
        pairs,
        ..
    } = &mut probe
    else {
        unreachable!();
    };
    source.clone_from(&table);
    let definition = DiagramForeignKeyDefinition {
        name: "order fk".into(),
        target: target.clone(),
        pairs: pairs.clone(),
        on_update: DiagramReferentialAction::NoAction,
        on_delete: DiagramReferentialAction::SetNull,
    };
    let before = independent.read_diagram_schema(&probe).await.unwrap();
    let old = before.relationships[0].clone();
    assert_eq!(old.enforcement, DiagramForeignKeyEnforcement::Enforced);
    let mut replace = DiagramChange::ReplaceForeignKey {
        table: table.clone(),
        existing: old.clone(),
        replacement: definition,
    };
    let stale = review(&mut editor, replace.clone()).await;
    execute(
        &mut independent,
        &format!(
            "ALTER TABLE {schema}.\"Items\" DROP CONSTRAINT \"order fk\",
            ADD CONSTRAINT \"order fk\" FOREIGN KEY(region,order_id)
            REFERENCES {schema}.\"Orders\"(region,id) ON DELETE CASCADE"
        ),
    )
    .await;
    assert_eq!(
        editor.apply_diagram_schema(&stale).await.state,
        DiagramSchemaOutcomeKind::Drifted
    );
    let state = independent.read_diagram_schema(&probe).await.unwrap();
    let DiagramChange::ReplaceForeignKey { existing, .. } = &mut replace else {
        unreachable!()
    };
    assert_ne!(existing.native_id, state.relationships[0].native_id);
    *existing = state.relationships[0].clone();
    let fresh = review(&mut editor, replace.clone()).await;
    let outcome = editor.apply_diagram_schema(&fresh).await;
    assert_eq!(
        outcome.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        outcome.message
    );
    let after = independent.read_diagram_schema(&replace).await.unwrap();
    assert!(diagram_foreign_key_effect(
        DiagramEngine::Postgres,
        &replace,
        &after
    ));
    let drop = DiagramChange::DropForeignKey {
        table,
        existing: after.relationships[0].clone(),
    };
    let reviewed = review(&mut editor, drop.clone()).await;
    let outcome = editor.apply_diagram_schema(&reviewed).await;
    assert_eq!(
        outcome.state,
        DiagramSchemaOutcomeKind::Applied,
        "{}",
        outcome.message
    );
    let after = independent.read_diagram_schema(&drop).await.unwrap();
    assert!(diagram_foreign_key_effect(
        DiagramEngine::Postgres,
        &drop,
        &after
    ));
    execute(&mut independent, &format!("DROP SCHEMA {schema} CASCADE")).await;
}
