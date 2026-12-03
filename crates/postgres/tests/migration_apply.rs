//! Protocol-level migration verification on the project-owned development fixture.
#![cfg(feature = "fixtures")]
#[path = "support/commit_reply.rs"]
mod commit_reply;
#[path = "support/table_fixture.rs"]
mod table_fixture;

use datastratum_core::{
    ComparisonKind, ComparisonObject, MigrationBlocking, MigrationDataAccess, MigrationRisk,
    MigrationStep, MigrationStepKind as Kind, Value,
};

#[path = "support/migration_drift.rs"]
mod migration_drift;

// The driver takes locks from step kinds. Risk is review text and does not affect execution.
fn risk() -> MigrationRisk {
    MigrationRisk {
        blocking: MigrationBlocking::ReadsAndWrites,
        data: MigrationDataAccess::None,
        destructive: false,
    }
}
use datastratum_postgres::{
    Session,
    migration::{self, Execution, Failure, Outcome, Target},
    snapshot,
};
use std::{future::ready, time::Duration};
use table_fixture::{config, fixture_port, rows, session, with_schema};
use tokio::{net::TcpListener, sync::watch};

/// The desktop compares definitions through the planner's CHECK grammar. A
/// round-trip accepts exactly the reviewed spelling followed by NOT VALID.
fn same_check(reviewed: &str, live: &str) -> bool {
    live.strip_suffix(" NOT VALID") == Some(reviewed)
}
const EXECUTION: Execution = Execution {
    statement_timeout: Duration::from_secs(15),
    same_check,
};

fn writer_config(port: u16) -> datastratum_postgres::Config {
    // The writer's login identity is recorded in pg_stat_activity. SET ROLE on
    // the fixture administrator is observably different from authenticating it.
    let pass = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/.local/dev-writer"),
    )
    .unwrap();
    let mut c = config(port);
    c.user("ds_writer").password(pass.trim_end());
    c
}
async fn writer() -> Session {
    Session::connect_loopback_fixture(writer_config(fixture_port()))
        .await
        .unwrap()
}
async fn seed(schema: &str) -> (Target, Vec<MigrationStep>) {
    let mut admin = session().await;
    rows(
        &mut admin,
        &format!("GRANT USAGE,CREATE ON SCHEMA {schema} TO ds_writer"),
    )
    .await;
    let mut s = writer().await;
    rows(
        &mut s,
        &format!("CREATE TABLE {schema}.items (qty integer DEFAULT 2)"),
    )
    .await;
    rows(
        &mut s,
        &format!("INSERT INTO {schema}.items DEFAULT VALUES"),
    )
    .await;
    let c = snapshot::capture(&mut s, schema).await.unwrap();
    let target = Target {
        database: c.database,
        schema: schema.into(),
        role: c.role,
        server: c.server,
        database_oid: c.database_oid,
        schema_oid: Some(c.schema_oid),
        fingerprint: c.fingerprint,
    };
    let steps = [
        (
            Kind::AddColumn,
            "slot",
            format!(
                "ALTER TABLE ONLY \"{schema}\".\"items\"\n  ADD COLUMN \"slot\" pg_catalog.int2;"
            ),
        ),
        (
            Kind::CreateIndex,
            "slot lookup",
            format!(
                "CREATE INDEX \"slot lookup\"\n  ON \"{schema}\".\"items\" USING btree (\"slot\");"
            ),
        ),
        (
            Kind::SetDefault,
            "qty",
            format!(
                "ALTER TABLE ONLY \"{schema}\".\"items\"\n  ALTER COLUMN \"qty\" SET DEFAULT 1;"
            ),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (kind, name, sql))| MigrationStep {
        number: i as u32 + 1,
        kind,
        object: ComparisonObject {
            table: "items".into(),
            kind: if kind == Kind::CreateIndex {
                ComparisonKind::Index
            } else {
                ComparisonKind::Column
            },
            name: name.into(),
        },
        sql,
        depends_on: if i == 1 { vec![1] } else { vec![] },
        effect: String::new(),
        lock: String::new(),
        preconditions: vec![],
        risk: risk(),
        transaction: 1,
        definition: None,
    })
    .collect();
    (target, steps)
}
#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn binds_writer_and_refuses_native_drift_hidden_collisions_and_restricted_roles() {
    with_schema(preconditions).await;
}

async fn preconditions(schema: String) {
    let (target, steps) = seed(&schema).await;
    let mut s = writer().await;
    let mut editor = writer().await;
    let identity = migration::preflight(&mut s, &target, &steps).await.unwrap();
    assert!(
        migration::verify(&mut writer().await, &target, &identity)
            .await
            .unwrap()
            .is_none()
    );
    let mut wrong = target.clone();
    wrong.database_oid += 1;
    assert_eq!(
        migration::preflight(&mut writer().await, &wrong, &steps)
            .await
            .unwrap_err()
            .kind,
        Failure::Stale
    );
    rows(
        &mut editor,
        &format!("CREATE VIEW {schema}.\"slot lookup\" AS SELECT 1"),
    )
    .await;
    assert_eq!(
        migration::preflight(&mut writer().await, &target, &steps)
            .await
            .unwrap_err()
            .kind,
        Failure::Stale
    );
    rows(&mut editor, &format!("DROP VIEW {schema}.\"slot lookup\"")).await;
    rows(
        &mut editor,
        &format!("ALTER TABLE {schema}.items ADD CHECK (qty>0)"),
    )
    .await;
    assert_eq!(
        migration::preflight(&mut writer().await, &target, &steps)
            .await
            .unwrap_err()
            .kind,
        Failure::Stale
    );
    rows(
        &mut editor,
        &format!("ALTER TABLE {schema}.items DROP CONSTRAINT items_qty_check"),
    )
    .await;
    let mut admin = session().await;
    rows(
        &mut admin,
        &format!("GRANT USAGE ON SCHEMA {schema} TO ds_reader"),
    )
    .await;
    rows(
        &mut editor,
        &format!("GRANT SELECT ON {schema}.items TO ds_reader"),
    )
    .await;
    let mut reader = session().await;
    rows(&mut reader, "SET ROLE ds_reader").await;
    let mut denied = target.clone();
    denied.role = "ds_reader".into();
    assert_eq!(
        migration::preflight(&mut reader, &denied, &steps)
            .await
            .unwrap_err()
            .kind,
        Failure::Denied
    );
    rows(
        &mut editor,
        &format!("ALTER TABLE {schema}.items ALTER COLUMN qty SET DEFAULT 7"),
    )
    .await;
    let (_tx, rx) = watch::channel(false);
    assert!(
        matches!(migration::apply(&mut s, &target, &steps, &identity, &EXECUTION,rx,|_|ready(true)).await,Outcome::RolledBack(e) if e.kind==Failure::Stale)
    );
    assert_eq!(rows(&mut editor,&format!("SELECT count(*) FROM pg_attribute WHERE attrelid='{schema}.items'::regclass AND attname='slot'")).await[0][0],Value::Int64("0".into()));
    rows(
        &mut editor,
        &format!("ALTER TABLE {schema}.items ALTER COLUMN qty SET DEFAULT 2"),
    )
    .await;
    let mut original = writer().await;
    let approved = migration::preflight(&mut original, &target, &steps)
        .await
        .unwrap();
    rows(&mut editor, &format!("DROP TABLE {schema}.items")).await;
    rows(
        &mut editor,
        &format!("CREATE TABLE {schema}.items (qty integer DEFAULT 2)"),
    )
    .await;
    assert_eq!(
        snapshot::capture(&mut editor, &schema)
            .await
            .unwrap()
            .fingerprint,
        target.fingerprint
    );
    let (_tx, rx) = watch::channel(false);
    assert!(
        matches!(migration::apply(&mut original, &target, &steps, &approved, &EXECUTION,rx,|_|ready(true)).await,Outcome::RolledBack(e) if e.kind==Failure::Stale)
    );
    rows(
        &mut editor,
        &format!("CREATE TABLE {schema}.child () INHERITS ({schema}.items)"),
    )
    .await;
    let mut inherited = target.clone();
    inherited.fingerprint = snapshot::capture(&mut editor, &schema)
        .await
        .unwrap()
        .fingerprint;
    assert_eq!(
        migration::preflight(&mut writer().await, &inherited, &steps)
            .await
            .unwrap_err()
            .kind,
        Failure::Stale
    );
}

#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn cancels_locked_native_migration_and_confirms_rollback_before_commit() {
    with_schema(cancellation).await;
}

async fn cancellation(schema: String) {
    let (target, steps) = seed(&schema).await;
    let mut blocker = writer().await;
    let mut s = writer().await;
    let id = migration::preflight(&mut s, &target, &steps).await.unwrap();
    rows(&mut blocker, "BEGIN").await;
    rows(
        &mut blocker,
        &format!("LOCK TABLE {schema}.items IN SHARE MODE"),
    )
    .await;
    let (tx, rx) = watch::channel(false);
    let pid = id.pid;
    let identity = id.clone();
    let bound = target.clone();
    let job = tokio::spawn(async move {
        migration::apply(&mut s, &bound, &steps, &identity, &EXECUTION, rx, |_| {
            ready(true)
        })
        .await
    });
    let mut inspector = writer().await;
    let wait = format!(
        "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE pid={pid} AND wait_event_type='Lock')"
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while rows(&mut inspector, &wait).await[0][0] != Value::Bool(true) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    tx.send(true).unwrap();
    let outcome = job.await.unwrap();
    assert!(
        matches!(&outcome,Outcome::RolledBack(e) if e.kind==Failure::Cancelled && e.sqlstate.as_deref()==Some("57014")),
        "{outcome:?}"
    );
    rows(&mut blocker, "ROLLBACK").await;
    let after = migration::verify(&mut writer().await, &target, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.fingerprint, target.fingerprint);
}

#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn verifies_observed_changes_with_a_received_or_lost_native_commit_reply() {
    for lose in [false, true] {
        with_schema(|schema| async move {
            let (target, steps) = seed(&schema).await;
            let (mut s, proxy) = if lose {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let port = listener.local_addr().unwrap().port();
                let proxy = tokio::spawn(commit_reply::drop_commit_reply(listener, fixture_port()));
                let s = Session::connect_loopback_fixture(writer_config(port))
                    .await
                    .unwrap();
                (s, Some(proxy))
            } else {
                (writer().await, None)
            };
            let id = migration::preflight(&mut s, &target, &steps).await.unwrap();
            let (_tx, rx) = watch::channel(false);
            let mut phases = vec![];
            let outcome = migration::apply(&mut s, &target, &steps, &id, &EXECUTION, rx, |p| {
                phases.push(p);
                ready(true)
            })
            .await;
            assert_eq!(
                phases,
                vec![
                    migration::Phase::Step(1),
                    migration::Phase::Step(2),
                    migration::Phase::Step(3),
                    migration::Phase::Committing
                ]
            );
            if let Some(proxy) = proxy {
                proxy.await.unwrap().unwrap();
                assert!(matches!(outcome, Outcome::CommitUnknown(_)), "{outcome:?}");
            } else {
                assert_eq!(outcome, Outcome::Committed);
            }
            let actual = migration::verify(&mut writer().await, &target, &id)
                .await
                .unwrap()
                .unwrap();
            assert_ne!(actual.fingerprint, target.fingerprint);
            let table = &actual.content.tables[0];
            assert_eq!(table.columns[0].default_expression.as_deref(), Some("1"));
            assert_eq!(table.columns[1].native_type, "smallint");
            assert_eq!(table.indexes[0].name, "slot lookup");
            let mut observer = writer().await;
            rows(
                &mut observer,
                &format!("INSERT INTO {schema}.items DEFAULT VALUES"),
            )
            .await;
            assert_eq!(
                rows(
                    &mut observer,
                    &format!("SELECT qty,slot IS NULL FROM {schema}.items ORDER BY qty")
                )
                .await,
                vec![
                    vec![Value::Int64("1".into()), Value::Bool(true)],
                    vec![Value::Int64("2".into()), Value::Bool(true)]
                ]
            );
        })
        .await;
    }
}

#[tokio::test]
#[ignore = "requires the project-owned PostgreSQL development fixture"]
async fn keeps_the_reviewed_namespace_locked_through_execution() {
    with_schema(|schema| async move {
        let (target, steps) = seed(&schema).await;
        let mut writer = writer().await;
        let identity = migration::preflight(&mut writer, &target, &steps)
            .await
            .unwrap();
        let pid = identity.pid;
        let (arrived, at_first_step) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel();
        let mut pause = Some((arrived, released));
        let worker = tokio::spawn(async move {
            let (_sender, rx) = watch::channel(false);
            migration::apply(&mut writer, &target, &steps, &identity, &EXECUTION, rx, |phase| {
                let pause = if phase == migration::Phase::Step(1) {
                    pause.take()
                } else {
                    None
                };
                async move {
                    if let Some((arrived, released)) = pause {
                        let _ = arrived.send(());
                        return released.await.is_ok();
                    }
                    true
                }
            })
            .await
        });
        at_first_step.await.unwrap();
        let mut admin = session().await;
        let holds_namespace = rows(
            &mut admin,
            &format!(
                "SELECT EXISTS(SELECT FROM pg_locks
            WHERE pid={pid} AND granted AND locktype='object' AND mode='AccessShareLock'
              AND classid='pg_namespace'::regclass AND objid='{schema}'::regnamespace)"
            ),
        )
        .await;
        rows(&mut admin, "BEGIN").await;
        rows(&mut admin, "SET LOCAL lock_timeout='250ms'").await;
        let rename = admin
            .operation()
            .unwrap()
            .run(
                &format!("ALTER SCHEMA {schema} RENAME TO {schema}_test"),
                &[],
                datastratum_postgres::PageLimits::default(),
                |_| ready(Ok(())),
            )
            .await;
        rows(&mut admin, "ROLLBACK").await;
        release.send(()).unwrap();
        assert!(matches!(worker.await.unwrap(), Outcome::Committed));
        assert_eq!(holds_namespace, [vec![Value::Bool(true)]]);
        assert!(matches!(rename, Err(datastratum_postgres::Error::Database { sqlstate, .. }) if sqlstate == "55P03"));
    })
    .await;
}
