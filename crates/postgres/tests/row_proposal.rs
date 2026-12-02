#![cfg(feature = "fixtures")]
#[path = "support/commit_reply.rs"]
mod commit_reply;

use datastratum_postgres::{Config, PageLimits, Session, administration, row_proposal::*};
use std::{
    env, fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::net::TcpListener;

struct Fixture {
    root: PathBuf,
    port: u16,
}
impl Fixture {
    fn config(&self, owner: bool, port: u16) -> Config {
        let mut c = Config::new();
        c.host("localhost")
            .hostaddr("127.0.0.1".parse().unwrap())
            .port(port)
            .dbname("postgres")
            .user(if owner { "postgres" } else { "change_login" })
            .password(
                fs::read(
                    self.root
                        .join(if owner { "server/password" } else { "login" }),
                )
                .unwrap(),
            );
        c
    }
    async fn open(&self, owner: bool) -> Session {
        Session::connect(
            self.config(owner, self.port),
            Some(&fs::read(self.root.join("ca.crt")).unwrap()),
        )
        .await
        .unwrap()
    }
}
async fn change(s: &mut Session, sql: &str) {
    s.operation()
        .unwrap()
        .run(sql, &[], PageLimits::default(), |_| {
            std::future::ready(Ok(()))
        })
        .await
        .unwrap();
}
#[tokio::test]
#[ignore = "Run crates/postgres/tests/row_proposal_fixture.py against its disposable PostgreSQL server"]
async fn guarded_writer() {
    let f = Fixture {
        root: PathBuf::from(env::var_os("DS_PROPOSAL_ROOT").unwrap()),
        port: env::var("DS_PROPOSAL_PORT").unwrap().parse().unwrap(),
    };
    let mut reader = f.open(false).await;
    let mut admin = f.open(true).await;
    let id = administration::identity(&mut reader).await.unwrap();
    let cell = Cell {
        schema: "public".into(),
        table: "orders".into(),
        key_column: "id".into(),
        column: "status".into(),
        key: 1044,
    };
    let capture =
        async |s: &mut Session| datastratum_postgres::row_proposal::capture(s, &id, &cell).await;
    let original = capture(&mut reader).await.unwrap();
    assert_eq!(original.expected, "open");
    assert_eq!(
        original.sql(),
        include_str!("../../../docs/design/mcp-postgres-row-proposal-v1/operation.js")
            .split('`')
            .nth(1)
            .unwrap()
    );
    assert_eq!(
        original.next_xmin_cycle,
        u64::from(original.xmin) + (1_u64 << 32)
    );
    let encoded = serde_json::to_vec(&original).unwrap();
    assert!(serde_json::from_slice::<Guard>(&encoded).unwrap() == original);

    change(&mut admin, "CREATE TABLE public.unrelated(secret text)").await;
    change(&mut admin, "CREATE SEQUENCE public.other_sequence").await;
    for (alter, restore) in [
        (
            "GRANT UPDATE(secret) ON public.unrelated TO ds_mcp_row_writer",
            "REVOKE UPDATE(secret) ON public.unrelated FROM ds_mcp_row_writer",
        ),
        (
            "GRANT DELETE ON public.unrelated TO ds_mcp_row_writer",
            "REVOKE DELETE ON public.unrelated FROM ds_mcp_row_writer",
        ),
        (
            "ALTER TABLE public.unrelated OWNER TO ds_mcp_row_writer",
            "ALTER TABLE public.unrelated OWNER TO postgres",
        ),
        (
            "GRANT USAGE ON SEQUENCE public.other_sequence TO ds_mcp_row_writer",
            "REVOKE USAGE ON SEQUENCE public.other_sequence FROM ds_mcp_row_writer",
        ),
        (
            "GRANT USAGE ON SCHEMA public TO ds_mcp_row_writer WITH GRANT OPTION",
            "REVOKE GRANT OPTION FOR USAGE ON SCHEMA public FROM ds_mcp_row_writer",
        ),
        (
            "GRANT ds_mcp_row_writer TO change_login WITH ADMIN TRUE",
            "GRANT ds_mcp_row_writer TO change_login WITH ADMIN FALSE",
        ),
        (
            "GRANT ds_mcp_row_writer TO change_login WITH INHERIT TRUE",
            "GRANT ds_mcp_row_writer TO change_login WITH INHERIT FALSE",
        ),
        (
            "GRANT UPDATE(private_note) ON public.orders TO ds_mcp_row_writer",
            "REVOKE UPDATE(private_note) ON public.orders FROM ds_mcp_row_writer",
        ),
        (
            "GRANT SELECT(private_note) ON public.orders TO ds_mcp_row_writer",
            "REVOKE SELECT(private_note) ON public.orders FROM ds_mcp_row_writer",
        ),
        (
            "GRANT UPDATE(status) ON public.orders TO ds_mcp_row_writer WITH GRANT OPTION",
            "REVOKE GRANT OPTION FOR UPDATE(status) ON public.orders FROM ds_mcp_row_writer",
        ),
        (
            "ALTER TABLE public.orders ENABLE ROW LEVEL SECURITY",
            "ALTER TABLE public.orders DISABLE ROW LEVEL SECURITY",
        ),
        (
            "ALTER TABLE public.orders ADD constraint local_check CHECK (status <> 'no')",
            "ALTER TABLE public.orders DROP constraint local_check",
        ),
        (
            "CREATE INDEX expression_effect ON public.orders ((upper(status)))",
            "DROP INDEX public.expression_effect",
        ),
        (
            "CREATE TABLE public.child(key bigint REFERENCES public.orders(id))",
            "DROP TABLE public.child",
        ),
        (
            "CREATE RULE extra AS ON UPDATE TO public.orders DO ALSO NOTIFY rejected",
            "DROP RULE extra ON public.orders",
        ),
        (
            "ALTER TABLE public.orders ADD generated_field text GENERATED ALWAYS AS (upper(status)) STORED",
            "ALTER TABLE public.orders DROP generated_field",
        ),
        (
            "ALTER ROLE ds_mcp_row_writer LOGIN",
            "ALTER ROLE ds_mcp_row_writer NOLOGIN",
        ),
    ] {
        change(&mut admin, alter).await;
        assert!(capture(&mut f.open(false).await).await.is_err(), "{alter}");
        assert!(
            check_authority(&mut f.open(false).await, &id, &original)
                .await
                .is_err(),
            "{alter}"
        );
        change(&mut admin, restore).await;
    }
    for value in ["open", "a\0b", &"🙂".repeat(65)] {
        assert!(matches!(
            stage(&mut f.open(false).await, &id, &original, value, 731).await,
            Err(Failure::Rejected(_))
        ));
    }
    change(
        &mut admin,
        "UPDATE public.orders SET status='changed' WHERE id=1044",
    )
    .await;
    change(
        &mut admin,
        "UPDATE public.orders SET status='open' WHERE id=1044",
    )
    .await;
    check_authority(&mut reader, &id, &original).await.unwrap();

    assert!(matches!(
        stage(&mut f.open(false).await, &id, &original, "paid", 731).await,
        Err(Failure::Conflict)
    ));
    let fresh = capture(&mut reader).await.unwrap();

    // One outstanding writer excludes verification. Dropping an unapproved staged update
    // closes the transaction; wait for the *database's* actual release of the writer fence.
    let mut writer = f.open(false).await;
    let prepared = stage(&mut writer, &id, &fresh, "discard", 731)
        .await
        .unwrap();
    assert!(matches!(
        verify(&mut reader, &id, &fresh, 731).await.unwrap(),
        Observation::WriterActive
    ));
    let mut concurrent = f.open(false).await;
    let started = Instant::now();
    assert!(
        matches!(stage(&mut concurrent,&id,&fresh,"second",732).await,Err(Failure::Rejected(s)) if s.contains("55P03"))
    );
    assert!(started.elapsed() < Duration::from_secs(4));
    drop(prepared);
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        match verify(&mut reader, &id, &fresh, 731).await.unwrap() {
            Observation::WriterActive if Instant::now() < until => {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
            Observation::Value(s) if s == "open" => break,
            _ => panic!("staged update must roll back after losing approval"),
        }
    }

    // Native membership can be revoked after the UPDATE has run while the desktop still
    // owns its local approval lock. The server-side proof immediately before COMMIT catches it.
    let mut writer = f.open(false).await;
    let prepared = stage(&mut writer, &id, &fresh, "no longer authorized", 731)
        .await
        .unwrap();
    change(&mut admin, "REVOKE ds_mcp_row_writer FROM change_login").await;
    assert!(matches!(
        prepared.dispatch().unwrap().finish().await,
        Outcome::RolledBack(_)
    ));
    change(
        &mut admin,
        "GRANT ds_mcp_row_writer TO change_login WITH INHERIT FALSE, SET TRUE",
    )
    .await;
    assert!(
        matches!(verify(&mut reader,&id,&fresh,731).await.unwrap(),Observation::Value(v) if v=="open")
    );

    let mut writer = f.open(false).await;
    let committed = stage(&mut writer, &id, &fresh, "", 731)
        .await
        .unwrap()
        .dispatch()
        .unwrap()
        .finish()
        .await;
    assert_eq!(committed, Outcome::Committed);
    assert!(matches!(
        stage(&mut writer, &id, &fresh, "again", 731).await,
        Err(Failure::Conflict)
    ));
    assert!(
        matches!(verify(&mut reader,&id,&fresh,731).await.unwrap(),Observation::Value(v) if v.is_empty())
    );

    let unchanged = capture(&mut reader).await.unwrap();
    let mut expired_session = f.open(false).await;
    let expired = stage(&mut expired_session, &id, &unchanged, "too late", 733)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(5100)).await;
    assert!(expired.ready_to_dispatch().is_err());
    assert!(matches!(
        expired.dispatch(),
        Err(DispatchFailure::BeforeEnqueue(_))
    ));
    assert!(
        matches!(verify(&mut reader,&id,&unchanged,733).await.unwrap(),Observation::Value(v) if v.is_empty())
    );
    let lost = capture(&mut reader).await.unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let fault = tokio::spawn(commit_reply::drop_commit_reply(listener, f.port));
    let cfg = Config::new()
        .host("127.0.0.1")
        .port(port)
        .user("change_login")
        .dbname("postgres")
        .password(fs::read(f.root.join("login")).unwrap())
        .clone();
    let mut writer = Session::connect_loopback_fixture(cfg).await.unwrap();
    assert_eq!(
        stage(&mut writer, &id, &lost, "paid", 736)
            .await
            .unwrap()
            .dispatch()
            .unwrap()
            .finish()
            .await,
        Outcome::Unknown
    );
    fault.await.unwrap().unwrap();
    assert!(
        matches!(verify(&mut f.open(false).await,&id,&lost,736).await.unwrap(),Observation::Value(v) if v=="paid")
    );
    change(
        &mut admin,
        "UPDATE public.orders SET status=repeat('x',8388609) WHERE id=1044",
    )
    .await;
    assert!(matches!(
        verify(&mut reader, &id, &lost, 736).await.unwrap(),
        Observation::Oversized
    ));
    assert!(capture(&mut f.open(false).await).await.is_err());
    change(&mut admin, "DELETE FROM public.orders WHERE id=1044").await;
    assert!(matches!(
        verify(&mut reader, &id, &lost, 736).await.unwrap(),
        Observation::Missing
    ));
}
