use datastratum_core::{Row, Value};
use datastratum_postgres::{Config, Event, PageLimits, Session};
use futures_util::FutureExt;
use std::env;
use std::future::{Future, ready};
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn config(port: u16) -> Config {
    assert_eq!(env::var("PGDATABASE").unwrap(), "datastratum_fixture");
    let mut config = Config::new();
    config
        .host(env::var("PGHOST").unwrap())
        .port(port)
        .dbname("datastratum_fixture")
        .user(env::var("PGUSER").unwrap())
        .password(env::var("PGPASSWORD").unwrap())
        .connect_timeout(Duration::from_secs(3));
    config
}

pub fn fixture_port() -> u16 {
    env::var("PGPORT").unwrap().parse().unwrap()
}

pub async fn session() -> Session {
    Session::connect_loopback_fixture(config(fixture_port()))
        .await
        .unwrap()
}

pub async fn rows(session: &mut Session, sql: &str) -> Vec<Row> {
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

pub async fn with_schema<Fut: Future<Output = ()>>(case: impl FnOnce(String) -> Fut) {
    static NEXT_SCHEMA: AtomicU32 = AtomicU32::new(0);
    let mut owner = session().await;
    let target = rows(&mut owner, "SELECT target FROM ds_fixture_control.identity").await;
    assert_eq!(target, [vec![Value::Text("development".into())]]);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!(
        "ds_change_{}_{stamp}_{}",
        std::process::id(),
        NEXT_SCHEMA.fetch_add(1, Ordering::Relaxed)
    );
    rows(&mut owner, &format!("CREATE SCHEMA {schema}")).await;
    let result = AssertUnwindSafe(case(schema.clone())).catch_unwind().await;
    rows(&mut owner, &format!("DROP SCHEMA {schema} CASCADE")).await;
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}
