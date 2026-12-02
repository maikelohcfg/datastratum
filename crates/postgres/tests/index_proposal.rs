#![cfg(feature = "fixtures")]
#[path = "support/commit_reply.rs"]
mod commit_reply;
use datastratum_postgres::{Config, PageLimits, Session, administration, index_proposal::*};
use std::{env, fs, path::PathBuf};
use tokio::net::TcpListener;

struct Fixture {
    port: u16,
    ca: Vec<u8>,
    password: Vec<u8>,
}
impl Fixture {
    async fn open(&self, owner: bool) -> Session {
        let mut c = Config::new();
        c.host("localhost")
            .hostaddr("127.0.0.1".parse().unwrap())
            .port(self.port)
            .user(if owner { "postgres" } else { "index_login" })
            .dbname("postgres");
        if owner {
            let root = PathBuf::from(env::var_os("DS_INDEX_DRIVER").unwrap());
            c.password(fs::read(root.join("server/password")).unwrap());
        } else {
            c.password(&self.password);
        }
        Session::connect(c, Some(&self.ca)).await.unwrap()
    }
}
async fn sql(s: &mut Session, query: &str) {
    s.operation()
        .unwrap()
        .run(query, &[], PageLimits::default(), |_| {
            std::future::ready(Ok(()))
        })
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "Run crates/postgres/tests/index_proposal_fixture.py against its disposable PostgreSQL server"]
async fn review_build_and_verify() {
    let root = PathBuf::from(env::var_os("DS_INDEX_DRIVER").unwrap());
    let f = Fixture {
        port: env::var("DS_INDEX_PORT").unwrap().parse().unwrap(),
        ca: fs::read(root.join("ca.crt")).unwrap(),
        password: fs::read(root.join("agent_login")).unwrap(),
    };
    let mut reader = f.open(false).await;
    let identity = administration::identity(&mut reader).await.unwrap();
    let spec = Spec {
        schema: "public".into(),
        table: "archived orders".into(),
        projection: "id".into(),
        equality: "account".into(),
        ordering: "placed".into(),
        index: "orders \"time\"".into(),
        value: 16,
    };
    let review1 = review(&mut reader, &identity, &spec).await.unwrap();
    assert_eq!(
        review1.sql,
        "CREATE INDEX \"orders \"\"time\"\"\"\nON \"public\".\"archived orders\" USING btree\n(\"account\", \"placed\" DESC);"
    );
    assert_eq!(review1.plan[0].node, "Limit");
    assert_eq!(review1.plan[0].rows, 5);
    let mut altered = review1.clone();
    altered.sql.push(' ');
    assert!(
        stage(&mut f.open(false).await, &identity, &altered, 741)
            .await
            .is_err()
    );
    let mut admin = f.open(true).await;
    sql(&mut admin, "CREATE FUNCTION public.fixture_ddl_notice() RETURNS event_trigger LANGUAGE plpgsql AS $$ BEGIN RETURN; END $$").await;
    sql(&mut admin, "CREATE EVENT TRIGGER fixture_ddl ON ddl_command_start WHEN TAG IN ('CREATE INDEX') EXECUTE FUNCTION public.fixture_ddl_notice()").await;
    let denied = review(&mut f.open(false).await, &identity, &spec)
        .await
        .unwrap_err();
    assert!(denied.contains("event triggers"), "{denied}");
    assert!(matches!(
        stage(&mut f.open(false).await, &identity, &review1, 719).await,
        Err(message) if message.contains("event triggers")
    ));
    sql(&mut admin, "ALTER EVENT TRIGGER fixture_ddl DISABLE").await;
    let mut staged = f.open(false).await;
    let writer = stage(&mut staged, &identity, &review1, 719).await.unwrap();
    sql(&mut admin, "ALTER EVENT TRIGGER fixture_ddl ENABLE").await;
    assert!(
        matches!(writer.execute().await, Outcome::RolledBack(message) if message.contains("event triggers"))
    );
    assert_eq!(
        verify(&mut reader, &identity, &review1, 719).await.unwrap(),
        Verification::Absent
    );
    sql(&mut admin, "DROP EVENT TRIGGER fixture_ddl").await;
    sql(
        &mut admin,
        "ALTER INDEX public.account_existing RENAME TO delayed_rename",
    )
    .await;
    assert!(
        stage(&mut f.open(false).await, &identity, &review1, 741)
            .await
            .is_err()
    );
    sql(
        &mut admin,
        "ALTER INDEX public.delayed_rename RENAME TO account_existing",
    )
    .await;
    let mut revoked = f.open(false).await;
    let previously_authorized = stage(&mut revoked, &identity, &review1, 740).await.unwrap();
    sql(&mut admin, "REVOKE ds_index_writer FROM index_login").await;
    assert!(matches!(
        previously_authorized.execute().await,
        Outcome::RolledBack(_)
    ));
    assert_eq!(
        verify(&mut reader, &identity, &review1, 740).await.unwrap(),
        Verification::Absent
    );
    sql(
        &mut admin,
        "GRANT ds_index_writer TO index_login WITH INHERIT FALSE, SET TRUE",
    )
    .await;
    let mut dedicated = f.open(false).await;
    let writer = stage(&mut dedicated, &identity, &review1, 741)
        .await
        .unwrap();
    assert_eq!(
        verify(&mut reader, &identity, &review1, 741).await.unwrap(),
        Verification::WriterActive
    );
    assert_eq!(writer.execute().await, Outcome::Acknowledged);
    assert_eq!(
        verify(&mut reader, &identity, &review1, 741).await.unwrap(),
        Verification::Matches
    );
    assert!(
        stage(&mut dedicated, &identity, &review1, 741)
            .await
            .is_err()
    );

    sql(&mut admin, r#"DROP INDEX public."orders ""time""""#).await;
    assert_eq!(
        verify(&mut reader, &identity, &review1, 741).await.unwrap(),
        Verification::Absent
    );
    sql(&mut admin, "SET ROLE ds_index_writer").await;
    sql(
        &mut admin,
        r#"CREATE INDEX "orders ""time""" ON public."archived orders" ("account","placed" ASC)"#,
    )
    .await;
    assert_eq!(
        verify(&mut reader, &identity, &review1, 741).await.unwrap(),
        Verification::Different
    );
    sql(&mut admin, r#"DROP INDEX public."orders ""time""""#).await;

    sql(
        &mut admin,
        r#"CREATE INDEX "orders ""time""" ON public."archived orders" ("account","placed" DESC) WHERE account>0"#,
    )
    .await;
    assert_eq!(
        verify(&mut reader, &identity, &review1, 741).await.unwrap(),
        Verification::Different
    );
    sql(&mut admin, r#"DROP INDEX public."orders ""time""""#).await;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let fault = tokio::spawn(commit_reply::drop_commit_reply(listener, f.port));
    let mut cfg = Config::new();
    cfg.host("127.0.0.1")
        .port(port)
        .user("index_login")
        .dbname("postgres")
        .password(&f.password);
    let mut connection = Session::connect_loopback_fixture(cfg).await.unwrap();
    assert_eq!(
        stage(&mut connection, &identity, &review1, 912)
            .await
            .unwrap()
            .execute()
            .await,
        Outcome::Unknown
    );
    fault.await.unwrap().unwrap();
    assert_eq!(
        verify(&mut reader, &identity, &review1, 912).await.unwrap(),
        Verification::Matches
    );
    sql(
        &mut admin,
        r#"REVOKE SELECT (placed) ON public."archived orders" FROM ds_plan_reader"#,
    )
    .await;
    assert!(verify(&mut reader, &identity, &review1, 912).await.is_err());
}
