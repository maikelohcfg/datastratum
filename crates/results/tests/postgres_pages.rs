use datastratum_core::{OperationContext, OperationState, Value};
use datastratum_postgres::{Config, Error as PgError, Event, PageLimits, Session};
use datastratum_results::{Limits, ResultStore};
use std::env;
use std::time::Duration;

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL development fixture"]
async fn million_rows_remain_random_access_under_a_one_mib_memory_quota() {
    let mut cfg = Config::new();
    cfg.host(env::var("PGHOST").unwrap())
        .port(env::var("PGPORT").unwrap().parse().unwrap())
        .dbname(env::var("PGDATABASE").unwrap())
        .user(env::var("PGUSER").unwrap())
        .password(env::var("PGPASSWORD").unwrap())
        .connect_timeout(Duration::from_secs(4));
    let mut session = Session::connect_loopback_fixture(cfg).await.unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut store = ResultStore::new(
        temp.path(),
        Limits {
            memory_bytes: 1 << 20,
            memory_per_result: 1 << 20,
            spill_bytes: 100 << 20,
            ..Limits::default()
        },
    );
    let ctx = OperationContext {
        operation_id: "scale".into(),
        connection_id: "fixture".into(),
        connection_revision: 1,
        session_id: "reader".into(),
    };
    store.open(ctx.clone()).unwrap();
    let result = session
        .operation()
        .unwrap()
        .run(
            "SELECT n FROM generate_series(1::bigint, 1000000::bigint) AS s(n)",
            &[],
            PageLimits::new(500, 65536).unwrap(),
            |event| {
                let result = match event {
                    Event::Page(page) => store
                        .append(&ctx, page)
                        .map_err(|_| PgError::ConsumerClosed),
                    Event::Columns(_) => Ok(()),
                };
                std::future::ready(result)
            },
        )
        .await
        .unwrap();
    store.finish(&ctx, OperationState::Completed).unwrap();
    let summary = store.summary(&ctx).unwrap();
    assert_eq!(summary.rows, 1_000_000);
    assert_eq!(result.returned_rows, 1_000_000);
    assert_eq!(summary.pages, 2000);
    assert!(summary.memory_bytes <= 1 << 20 && summary.spill_bytes > 0);
    for (index, first, last) in [(1999, 999501, 1000000), (0, 1, 500), (1000, 500001, 500500)] {
        let page = store.page(&ctx, index).unwrap();
        assert_eq!(
            page.rows.first().unwrap(),
            &[Value::Int64(first.to_string())]
        );
        assert_eq!(page.rows.last().unwrap(), &[Value::Int64(last.to_string())]);
    }
    println!(
        "{} rows, {} pages, {} bytes retained in RAM, {} bytes spilled",
        summary.rows, summary.pages, summary.memory_bytes, summary.spill_bytes
    );
    store.release(&ctx).unwrap();
    session.close().await.unwrap();
}
