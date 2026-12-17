//! A physical standby looks like its primary to backup verification. Run against a
//! disposable primary and streaming standby; the environment names both ports.
#![cfg(feature = "fixtures")]
use datastratum_postgres::{Config, Event, PageLimits, Session, backup::*};
use std::{env, future::ready, path::PathBuf, time::Duration};

async fn connect(port: &str) -> Session {
    let mut c = Config::new();
    c.host("127.0.0.1")
        .port(env::var(port).unwrap().parse().unwrap())
        .dbname(&env::var("PGDATABASE").unwrap())
        .user(&env::var("PGUSER").unwrap())
        .password(env::var("PGPASSWORD").unwrap())
        .connect_timeout(Duration::from_secs(3));
    Session::connect_loopback_fixture(c).await.unwrap()
}
async fn run(s: &mut Session, sql: &str) {
    s.operation()
        .unwrap()
        .run(sql, &[], PageLimits::default(), |_: Event| ready(Ok(())))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL primary and streaming standby"]
async fn a_standby_never_answers_for_the_primary_writer() {
    let tag = "ds_standby_writer";
    let mut primary = connect("DS_PRIMARY_PORT").await;
    let target = probe(&mut primary).await.unwrap();
    // The original restore writer is still connected to the primary.
    let mut writer = connect("DS_PRIMARY_PORT").await;
    run(&mut writer, &format!("SET application_name='{tag}'")).await;
    assert!(writer_active(&mut primary, &target, tag).await.unwrap());

    let mut standby = connect("DS_STANDBY_PORT").await;
    let replica = probe(&mut standby).await.unwrap();
    // Cluster, database and role are indistinguishable from the primary.
    assert_eq!(
        (
            &replica.cluster,
            replica.oid,
            &replica.name,
            &replica.role,
            replica.major
        ),
        (
            &target.cluster,
            target.oid,
            &target.name,
            &target.role,
            target.major
        )
    );
    let refused = writer_active(&mut standby, &target, tag).await.unwrap_err();
    assert_eq!(refused.message, STANDBY);

    let archive = Archive {
        path: PathBuf::new(),
        bytes: 0,
        sha256: String::new(),
        origin: target.clone(),
        baseline: Manifest::default(),
    };
    let refused = verify(&mut standby, &target, &archive).await.unwrap_err();
    assert_eq!(refused.message, STANDBY);
    // The refusal leaves the dedicated session idle for another check.
    let refused = writer_active(&mut standby, &target, tag).await.unwrap_err();
    assert_eq!(refused.message, STANDBY);
    // The primary still answers the same reads.
    verify(&mut primary, &target, &archive).await.unwrap();
    drop(writer);
}
