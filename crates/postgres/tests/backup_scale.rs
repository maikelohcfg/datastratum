//! The backup size check reads the catalog and the planner's statistics before
//! pg_dump runs. Each run creates and drops its own database on the project fixture.
#![cfg(feature = "fixtures")]

use std::{env, future::ready, sync::atomic::AtomicBool};

use datastratum_core::Row;
use datastratum_postgres::backup::{Access, discover, dump, probe};
use datastratum_postgres::{Config, Event, PageLimits, Session};

async fn session(database: &str) -> Session {
    let mut config = Config::new();
    config
        .host(env::var("PGHOST").expect("fixture PGHOST"))
        .port(env::var("PGPORT").unwrap().parse().unwrap())
        .dbname(database)
        .user(env::var("PGUSER").unwrap())
        .password(env::var("PGPASSWORD").unwrap());
    Session::connect_loopback_fixture(config).await.unwrap()
}

async fn sql(s: &mut Session, query: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    s.operation()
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

#[tokio::test]
#[ignore = "requires the DataStratum PostgreSQL loopback fixture"]
async fn a_backup_beyond_the_design_is_refused_before_pg_dump() {
    let name = format!("ds_scale_{}", uuid::Uuid::new_v4().simple());
    let mut admin = session(&env::var("PGDATABASE").unwrap()).await;
    sql(&mut admin, &format!("CREATE DATABASE {name}")).await;
    let result = tokio::spawn(check(name.clone())).await;
    sql(&mut admin, &format!("DROP DATABASE {name} WITH (FORCE)")).await;
    result.unwrap();
}

async fn check(name: String) {
    let mut s = session(&name).await;
    let empty = probe(&mut s).await.unwrap();
    assert_eq!(empty.scale.tables, 0);
    assert_eq!(empty.scale.beyond_design(), None);

    // Rows alone never make a database too large.
    for statement in [
        "CREATE SCHEMA wide",
        "CREATE TABLE wide.pairs(a int, b int)",
        "INSERT INTO wide.pairs SELECT n, n FROM generate_series(1, 800000) n",
        "ANALYZE wide.pairs",
    ] {
        sql(&mut s, statement).await;
    }
    let origin = probe(&mut s).await.unwrap();
    assert_eq!((origin.scale.schemas, origin.scale.tables), (2, 1));
    assert!(origin.scale.analyzed);
    assert!(origin.scale.rows > 700_000, "{:?}", origin.scale);
    assert_eq!(origin.scale.beyond_design(), None);
    sql(&mut s, "DROP TABLE wide.pairs").await;

    // 13 tables of 10 columns with 128 or more rows each sample 16,640 values.
    sql(
        &mut s,
        "DO $$ BEGIN FOR i IN 1..13 LOOP
           EXECUTE format('CREATE TABLE wide.s%s AS SELECT n c1,n c2,n c3,n c4,n c5,n c6,n c7,n c8,n c9,n c10 FROM generate_series(1,200) n', i);
           EXECUTE format('ANALYZE wide.s%s', i);
         END LOOP; END $$",
    )
    .await;
    let origin = probe(&mut s).await.unwrap();
    // Sampled values come from statistics, so they warn rather than refuse.
    assert_eq!(origin.scale.beyond_design(), None);
    let warning = origin.scale.may_exceed().expect("a sampled-value warning");
    assert!(warning.contains("about 16,640 sampled values"), "{warning}");

    // The exact manifest is read before pg_dump starts, so no archive is written.
    let tools = discover(origin.major).expect("matching pg_dump for the fixture");
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("refused.dump");
    let password = env::var("PGPASSWORD").unwrap();
    let access = Access {
        host: "localhost",
        hostaddr: Some("127.0.0.1"),
        port: env::var("PGPORT").unwrap().parse().unwrap(),
        database: &name,
        user: &origin.role,
        password: password.as_bytes(),
        ca_pem: None,
    };
    let error = dump(
        &mut s,
        &origin,
        &access,
        &tools,
        &path,
        &AtomicBool::new(false),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.message,
        "The verification manifest exceeds its bounded catalog or sampled-data limit."
    );
    assert!(!path.exists());
    assert!(
        std::fs::read_dir(directory.path())
            .unwrap()
            .next()
            .is_none()
    );

    // Stale statistics: the rows are gone, but no ANALYZE has run. The warning
    // stays, and the backup works, because the exact manifest samples no rows.
    sql(
        &mut s,
        "DO $$ BEGIN FOR i IN 1..13 LOOP EXECUTE format('DELETE FROM wide.s%s', i); END LOOP; END $$",
    )
    .await;
    let origin = probe(&mut s).await.unwrap();
    assert_eq!(origin.scale.beyond_design(), None);
    assert!(origin.scale.may_exceed().is_some());
    let archive = dump(
        &mut s,
        &origin,
        &access,
        &tools,
        &path,
        &AtomicBool::new(false),
    )
    .await
    .unwrap();
    assert!(archive.bytes > 0);
    std::fs::remove_file(&path).unwrap();

    // Exact catalog counts need no statistics.
    sql(&mut s, "DROP SCHEMA wide CASCADE").await;
    sql(&mut s, "CREATE SCHEMA wide").await;
    sql(
        &mut s,
        "DO $$ BEGIN FOR i IN 1..300 LOOP EXECUTE format('CREATE TABLE wide.t%s(id int)', i); END LOOP; END $$",
    )
    .await;
    let reason = probe(&mut s).await.unwrap().scale.beyond_design().unwrap();
    assert!(reason.contains("300 tables (at most 256)"), "{reason}");
    assert!(!reason.contains("SQL values"), "{reason}");
    assert!(!reason.contains("sampled values"), "{reason}");
    s.close().await.unwrap();
}
