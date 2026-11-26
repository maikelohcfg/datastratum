//! Run `python3 scripts/check-postgres-tls.py` for direct TLS. Add `--ssh`
//! to verify the remote database identity through a pinned OpenSSH bastion.

use datastratum_core::{Row, TableQuery, Value};
use datastratum_postgres::table::{Table, TableError};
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

async fn query(session: &mut Session, sql: &str) -> Vec<Row> {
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

async fn verified_peer(name: &str, port: u16, ca: &[u8]) -> String {
    let mut session = Session::connect(config(name, port), Some(ca))
        .await
        .unwrap();
    session.relations("public", None, 1).await.unwrap();
    let rows = query(
        &mut session,
        "SELECT ssl, pg_catalog.host(pg_catalog.inet_client_addr())
        FROM pg_catalog.pg_stat_ssl WHERE pid = pg_catalog.pg_backend_pid()",
    )
    .await;
    session.close().await.unwrap();
    let [row] = rows.as_slice() else {
        panic!("expected one PostgreSQL TLS session")
    };
    let [Value::Bool(true), Value::Text(peer)] = row.as_slice() else {
        panic!("PostgreSQL did not report an encrypted connection and a TCP peer");
    };
    peer.clone()
}

fn target(port_variable: &str) -> (String, u16, Vec<u8>) {
    let name = env::var("DS_TLS_FIXTURE_NAME").unwrap();
    let port = env::var(port_variable).unwrap().parse().unwrap();
    let ca = fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap();
    (name, port, ca)
}

async fn check_route(port_variable: &str) -> String {
    let (name, port, ca) = target(port_variable);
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
    cancel_blocked_export_through_bastion(expected).await;
}

async fn cancel_blocked_export_through_bastion(bastion: IpAddr) {
    let (name, port, ca) = target("DS_TLS_FIXTURE_TUNNEL_PORT");
    let tunnel = config(&name, port);
    let mut source = Session::connect(tunnel.clone(), Some(&ca)).await.unwrap();
    let mut job = Session::connect(tunnel, Some(&ca)).await.unwrap();
    let identity = query(
        &mut job,
        "SELECT pid, version, host(inet_client_addr()) FROM pg_stat_ssl
        WHERE pid = pg_backend_pid() AND ssl",
    )
    .await;
    let [Value::Int64(pid), Value::Text(tls), Value::Text(peer)] = &identity[0][..] else {
        panic!("expected the job's TLS session and bastion peer");
    };
    assert_eq!(peer.parse::<IpAddr>().unwrap(), bastion);
    let pid: i32 = pid.parse().unwrap();
    let relation = format!("ds_tls_export_{pid}");
    let lock_class = 164173630;
    query(
        &mut source,
        &format!(
            "CREATE VIEW public.{relation} AS
        SELECT 1 AS id FROM pg_advisory_xact_lock_shared({lock_class}, {pid})"
        ),
    )
    .await;
    let table = Table::describe(&mut source, "public", &relation)
        .await
        .unwrap();
    query(
        &mut source,
        &format!("SELECT 1 FROM pg_advisory_lock({lock_class}, {pid})"),
    )
    .await;

    // The source connection independently observes its granted lock, the job's
    // wait on that exact lock, and whether the job still owns a transaction.
    let state = format!(
        "WITH gate AS (SELECT pid, granted FROM pg_locks WHERE
        locktype='advisory' AND classid={lock_class} AND objid={pid} AND objsubid=2)
        SELECT EXISTS(SELECT FROM gate WHERE pid=pg_backend_pid() AND granted),
               EXISTS(SELECT FROM gate WHERE pid={pid} AND NOT granted),
               EXISTS(SELECT FROM pg_stat_activity WHERE pid={pid} AND xact_start IS NOT NULL)"
    );
    let stop = async {
        let waiting = [vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
        ]];
        while query(&mut source, &state).await != waiting {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let result = tokio::time::timeout(
        Duration::from_secs(12),
        table.stream_export_until(&mut job, &TableQuery::default(), |_| ready(Ok(())), stop),
    )
    .await;
    let after = query(&mut source, &state).await;
    query(
        &mut source,
        &format!("SELECT pg_advisory_unlock({lock_class}, {pid})"),
    )
    .await;
    query(&mut source, &format!("DROP VIEW public.{relation}")).await;
    assert!(
        matches!(result, Ok(Err(TableError::ExportStopped))),
        "{result:?}"
    );
    assert_eq!(
        after,
        [vec![
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(false)
        ]]
    );
    source.close().await.unwrap();
    eprintln!(
        "Verified export cancellation over {tls} through the pinned bastion while the fixture held its lock."
    );
}
