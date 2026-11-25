//! Run `python3 scripts/check-postgres-tls.py` for direct TLS. Add `--ssh`
//! to verify the remote database identity through a pinned OpenSSH bastion.

use datastratum_core::Value;
use datastratum_postgres::{Config, Error, Event, PageLimits, Session};
use std::{
    env, fs,
    future::ready,
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};

fn config(host: &str, port: u16) -> Config {
    let mut config = Config::new();
    config
        // Use the port on loopback for transport and only the logical DB host for TLS.
        .host(host)
        .hostaddr(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .port(port)
        .dbname("postgres")
        .user("postgres")
        .password(env::var("DS_TLS_FIXTURE_PASSWORD").unwrap())
        .connect_timeout(Duration::from_secs(3));
    config
}

async fn verified_peer(name: &str, port: u16, ca: &[u8]) -> String {
    let mut session = Session::connect(config(name, port), Some(ca))
        .await
        .unwrap();
    session.relations("public", None, 1).await.unwrap();
    let mut rows = Vec::new();
    session
        .operation()
        .unwrap()
        .run(
            "SELECT ssl, pg_catalog.host(pg_catalog.inet_client_addr()) \
         FROM pg_catalog.pg_stat_ssl WHERE pid = pg_catalog.pg_backend_pid()",
            &[],
            PageLimits::default(),
            |event| {
                if let Event::Page(page) = event {
                    rows.extend(page.rows);
                }
                ready(Ok(()))
            },
        )
        .await
        .unwrap();
    session.close().await.unwrap();
    let [row] = rows.as_slice() else {
        panic!("expected one PostgreSQL TLS session")
    };
    let [Value::Bool(true), Value::Text(peer)] = row.as_slice() else {
        panic!("PostgreSQL did not report an encrypted connection and a TCP peer");
    };
    peer.clone()
}

async fn check_route(port_variable: &str) -> String {
    let name = env::var("DS_TLS_FIXTURE_NAME").unwrap();
    let port = env::var(port_variable).unwrap().parse().unwrap();
    let ca = fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap();
    let unrelated_ca = fs::read(env::var("DS_TLS_FIXTURE_UNRELATED_CA").unwrap()).unwrap();
    let peer = verified_peer(&name, port, &ca).await;

    // Reuse the exact TCP route and credentials in each negative control.
    assert!(matches!(
        Session::connect(config("wrong.datastratum.test", port), Some(&ca)).await,
        Err(Error::Tls)
    ));
    assert!(matches!(
        Session::connect(config(&name, port), Some(&unrelated_ca)).await,
        Err(Error::Tls)
    ));
    assert!(matches!(
        Session::connect(config(&name, port), None).await,
        Err(Error::Tls)
    ));
    // The trusted server must also reject a nonexistent database with its own SQLSTATE.
    let mut missing_database = config(&name, port);
    missing_database.dbname("datastratum_fixture_missing");
    assert!(matches!(
        Session::connect(missing_database, Some(&ca)).await,
        Err(Error::Database { sqlstate, .. }) if sqlstate == "3D000"
    ));
    assert_eq!(verified_peer(&name, port, &ca).await, peer);
    peer
}

#[tokio::test]
#[ignore = "requires the temporary DataStratum TLS fixture"]
async fn validates_server_identity_with_the_native_connector() {
    check_route("DS_TLS_FIXTURE_PORT").await;
}

#[tokio::test]
#[ignore = "requires the temporary DataStratum TLS and OpenSSH fixtures"]
async fn validates_database_identity_through_the_pinned_bastion() {
    let expected: IpAddr = env::var("DS_TLS_FIXTURE_BASTION_IP")
        .unwrap()
        .parse()
        .unwrap();
    let peer: IpAddr = check_route("DS_TLS_FIXTURE_TUNNEL_PORT")
        .await
        .parse()
        .unwrap();
    assert_eq!(
        peer, expected,
        "PostgreSQL did not see the fixture bastion as its peer"
    );
}
