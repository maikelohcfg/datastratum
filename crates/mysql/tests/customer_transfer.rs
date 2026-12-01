//! Two verified-TLS engines with scoped accounts, exercised by customer_transfer_fixture.py.
use datastratum_mysql::{Family, MysqlConnection, transfer as my};
use datastratum_postgres::{Config, Session, transfer as pg};
use std::{
    env, fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

async fn proxy(port: u16) -> (u16, Arc<AtomicBool>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let endpoint = listener.local_addr().unwrap().port();
    let armed = Arc::new(AtomicBool::new(false));
    let discard = armed.clone();
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        let server = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (mut cr, mut cw) = client.into_split();
        let (mut sr, mut sw) = server.into_split();
        // One in-flight request. Arming the fixture after the INSERT readback preserves delivery
        // of COMMIT to MySQL and discards the next inbound TLS record carrying its response.
        tokio::select! {
            _=tokio::io::copy(&mut cr,&mut sw)=>(),
            _=async {
                let mut buf=[0u8;16384];
                loop{
                    let n=sr.read(&mut buf).await.unwrap_or(0);
                    if n==0 || discard.load(Ordering::SeqCst){break}
                    if cw.write_all(&buf[..n]).await.is_err(){break}
                }
            }=>()
        }
    });
    (endpoint, armed)
}
#[tokio::test]
#[ignore = "requires the two disposable TLS engines in crates/mysql/tests/customer_transfer_fixture.py"]
async fn exact_bulk_insert_with_a_lost_commit_reply() {
    let root = PathBuf::from(env::var_os("DS_TRANSFER_TEST_DIR").unwrap());
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let password = fs::read(root.join("transfer.secret")).unwrap();
    let pg_port = env::var("DS_TRANSFER_PG_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let my_port = env::var("DS_TRANSFER_MY_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let oid = env::var("DS_TRANSFER_SOURCE_OID")
        .unwrap()
        .parse::<u32>()
        .unwrap();
    let mut cfg = Config::new();
    cfg.host("localhost")
        .port(pg_port)
        .dbname("postgres")
        .user("ds_reader")
        .password(&password);
    let mut source = Session::connect(cfg.clone(), Some(&ca)).await.unwrap();
    let pinned = pg::begin(&mut source, "public", "customers", oid)
        .await
        .unwrap();
    let open = |port| {
        MysqlConnection::connect_for_editor(
            Family::Mysql,
            "localhost",
            port,
            "datastratum_fixture",
            "ds_transfer",
            &password,
            Some(&ca),
        )
    };
    let (relay, armed) = proxy(my_port).await;
    let mut writer = open(relay).await.unwrap();
    let target = my::inspect(&mut writer, "customers", true).await.unwrap();
    let first = pg::page(&mut source, &pinned, None).await.unwrap();
    assert_eq!(first.len(), 1000);
    my::stage(&mut writer, &target, &first).await.unwrap();
    armed.store(true, Ordering::SeqCst);
    assert!(my::commit(&mut writer).await.is_err());
    drop(writer);
    let mut w = open(my_port).await.unwrap();
    let next = my::inspect(&mut w, "customers", true).await.unwrap();
    assert_eq!(target.identity, next.identity);
    timeout(Duration::from_secs(10), async {
        while my::writer_active(&mut w, &next, target.writer)
            .await
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(25)).await
        }
    })
    .await
    .unwrap();
    my::begin_read(&mut w, &next).await.unwrap();
    let ids = first.iter().map(|r| r.id).collect::<Vec<_>>();
    assert!(my::by_keys(&mut w, &next, &ids).await.unwrap() == first);
    assert!(
        my::by_emails(&mut w, &next, &[first[0].email.clone()])
            .await
            .unwrap()
            == first[..1]
    );
    my::end_read(&mut w).await.unwrap();
    let duplicate = my::stage(&mut w, &next, &first[..1]).await.unwrap_err();
    assert_eq!(
        (duplicate.code, duplicate.sqlstate.as_deref()),
        (Some(1062), Some("23000"))
    );
    my::rollback(&mut w).await.unwrap();
    let mut cursor = first.last().map(|r| r.id);
    let mut chunks = 1;
    let mut count = first.len();
    loop {
        let rows = pg::page(&mut source, &pinned, cursor).await.unwrap();
        if rows.is_empty() {
            break;
        }
        my::stage(&mut w, &next, &rows).await.unwrap();
        my::commit(&mut w).await.unwrap();
        cursor = rows.last().map(|r| r.id);
        count += rows.len();
        chunks += 1;
    }
    assert_eq!((count, chunks), (100_000, 100));
    source.close().await.unwrap();
    w.close().await.unwrap();
    let mut source = Session::connect(cfg, Some(&ca)).await.unwrap();
    let fresh = pg::begin(&mut source, "public", "customers", oid)
        .await
        .unwrap();
    assert_eq!(pinned.identity, fresh.identity);
    let mut reader = open(my_port).await.unwrap();
    let observed = my::inspect(&mut reader, "customers", false).await.unwrap();
    assert_eq!(next.identity, observed.identity);
    my::begin_read(&mut reader, &observed).await.unwrap();
    let sentinel = my::by_keys(&mut reader, &observed, &[-1]).await.unwrap();
    assert_eq!(sentinel.len(), 1);
    assert_eq!(sentinel[0].name, "Existing");
    let mut cursor = None;
    loop {
        let a = pg::page(&mut source, &fresh, cursor).await.unwrap();
        let b = my::page(&mut reader, &observed, cursor.or(Some(-1)))
            .await
            .unwrap();
        assert!(a == b);
        if a.is_empty() {
            break;
        }
        cursor = a.last().map(|r| r.id);
    }
    my::end_read(&mut reader).await.unwrap();
}
