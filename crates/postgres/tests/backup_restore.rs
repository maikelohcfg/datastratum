//! Isolated live role, cluster, utility and archive checks. Run with the sibling Python fixture.
use datastratum_postgres::{Config, Session, backup::*};
use std::{
    env, fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
async fn connect(db: &str, user: &str, port: u16, pw: &[u8], ca: &[u8]) -> Session {
    let mut c = Config::new();
    c.host("localhost")
        .hostaddr("127.0.0.1".parse().unwrap())
        .port(port)
        .user(user)
        .dbname(db)
        .password(pw);
    Session::connect(c, Some(ca)).await.unwrap()
}
// Drops only the next inbound TLS record, after the native pre-COMMIT callback.
async fn relay(port: u16) -> (u16, Arc<AtomicBool>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let p = listener.local_addr().unwrap().port();
    let arm = Arc::new(AtomicBool::new(false));
    let flag = arm.clone();
    tokio::spawn(async move {
        let (cli, _) = listener.accept().await.unwrap();
        let server = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (mut read, mut write) = cli.into_split();
        let (mut sr, mut sw) = server.into_split();
        tokio::select! {
            _=tokio::io::copy(&mut read,&mut sw)=>(),
            _=async{let mut buf=[0;16384];loop{
                let n=sr.read(&mut buf).await.unwrap_or(0);
                if n==0||flag.load(Ordering::Acquire)||write.write_all(&buf[..n]).await.is_err(){break}
            }}=>()
        }
    });
    (p, arm)
}
#[tokio::test]
#[ignore = "Run crates/postgres/tests/backup_restore_fixture.py against the disposable TLS server."]
async fn archive_restore_and_missing_acknowledgement() {
    let root = PathBuf::from(env::var_os("DS_BACKUP_NATIVE_ROOT").unwrap());
    let port = env::var("DS_BACKUP_NATIVE_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let pw = fs::read(root.join("secret")).unwrap();
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let stop = AtomicBool::new(false);
    let tools = discover(16).unwrap();
    let access = Access {
        host: "localhost",
        hostaddr: Some("127.0.0.1"),
        port,
        database: "source_origin",
        user: "ds_backup",
        password: &pw,
        ca_pem: Some(&ca),
    };
    let mut s = connect(access.database, access.user, port, &pw, &ca).await;
    let source = probe(&mut s).await.unwrap();
    let archive = dump(
        &mut s,
        &source,
        &access,
        &tools,
        &root.join("verified.dump"),
        &stop,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            archive.baseline.rows,
            archive.baseline.tables,
            archive.baseline.sampled
        ),
        (2, 1, 2)
    );
    let sample = &archive.baseline.samples[0];
    assert_eq!((sample.total, sample.sampled), (2, 2));
    assert_eq!(sample.key_columns, ["id"]);
    assert_eq!(sample.keys, [r#"["1"]"#, r#"["2"]"#]);
    assert!(!archive.baseline.unsupported.is_empty());
    assert!(
        dump(&mut s, &source, &access, &tools, &archive.path, &stop)
            .await
            .is_err()
    );
    assert!(
        prepare(&mut s, &archive, &tools)
            .await
            .unwrap_err()
            .message
            .contains("separate")
    );
    let mut s = connect("empty_target", "ds_restore", port, &pw, &ca).await;
    let target = prepare(&mut s, &archive, &tools).await.unwrap();
    let empty_view = verify(&mut s, &target, &archive).await.unwrap();
    assert_eq!(empty_view.kind, "empty");
    let refused = restore(
        &mut s,
        &target,
        &tools,
        &archive,
        "ds_rollback",
        &stop,
        &|| false,
    )
    .await
    .unwrap_err();
    assert!(!refused.dispatched);
    assert!(
        refused.message.contains("authority changed"),
        "{}",
        refused.message
    );
    assert_eq!(
        verify(&mut s, &target, &archive).await.unwrap().kind,
        "empty"
    );
    // A stop that reaches the commit step, as at exit, is reported as a stop.
    let exiting = AtomicBool::new(false);
    let refused = restore(
        &mut s,
        &target,
        &tools,
        &archive,
        "ds_exit",
        &exiting,
        &|| {
            exiting.store(true, Ordering::Release);
            false
        },
    )
    .await
    .unwrap_err();
    assert!(!refused.dispatched);
    assert_eq!(refused.message, "The restore was stopped before COMMIT.");
    assert_eq!(
        verify(&mut s, &target, &archive).await.unwrap().kind,
        "empty"
    );
    restore(
        &mut s,
        &target,
        &tools,
        &archive,
        "ds_complete",
        &stop,
        &|| true,
    )
    .await
    .unwrap();
    let mut r = connect("empty_target", "ds_restore", port, &pw, &ca).await;
    assert_eq!(
        verify(&mut r, &target, &archive).await.unwrap().kind,
        "partial"
    );
    r.operation()
        .unwrap()
        .run(
            r#"COMMENT ON COLUMN "Order;Desk".customers.notes IS 'New note'"#,
            &[],
            datastratum_postgres::PageLimits::default(),
            |_| std::future::ready(Ok(())),
        )
        .await
        .unwrap();
    let changed = verify(&mut r, &target, &archive).await.unwrap();
    assert_eq!(changed.kind, "different");
    assert!(
        changed
            .differences
            .iter()
            .any(|d| d.object.starts_with("Comment on")
                && d.expected == "Review this field"
                && d.observed == "New note")
    );
    assert!(prepare(&mut r, &archive, &tools).await.is_err());
    let (proxy, arm) = relay(port).await;
    let mut s = connect("lost_target", "ds_restore", proxy, &pw, &ca).await;
    let target = prepare(&mut s, &archive, &tools).await.unwrap();
    let msg = restore(&mut s, &target, &tools, &archive, "ds_lost", &stop, &|| {
        arm.store(true, Ordering::Release);
        true
    })
    .await
    .unwrap_err();
    assert!(msg.dispatched);
    assert_eq!(msg.exit_code, Some(0));
    drop(s);
    let mut fresh = connect("lost_target", "ds_restore", port, &pw, &ca).await;
    for _ in 0..40 {
        if !writer_active(&mut fresh, &target, "ds_lost").await.unwrap() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(!writer_active(&mut fresh, &target, "ds_lost").await.unwrap());
    assert_eq!(
        verify(&mut fresh, &target, &archive).await.unwrap().kind,
        "partial"
    );
    let mut bytes = fs::read(&archive.path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    let changed = root.join("changed.dump");
    fs::write(&changed, bytes).unwrap();
    let mut altered = archive.clone();
    altered.path = changed;
    assert!(
        prepare(&mut fresh, &altered, &tools)
            .await
            .unwrap_err()
            .message
            .contains("fingerprint")
    );
    let a = Access {
        database: "excluded_source",
        ..access
    };
    let mut s = connect(a.database, a.user, port, &pw, &ca).await;
    let origin = probe(&mut s).await.unwrap();
    let filtered = dump(
        &mut s,
        &origin,
        &a,
        &tools,
        &root.join("excluded.dump"),
        &stop,
    )
    .await
    .unwrap();
    let mut dest = connect("excluded_target", "ds_restore", port, &pw, &ca).await;
    let bound = prepare(&mut dest, &filtered, &tools).await.unwrap();
    restore(
        &mut dest,
        &bound,
        &tools,
        &filtered,
        "ds_excluded",
        &stop,
        &|| true,
    )
    .await
    .unwrap();
    let mut fresh = connect("excluded_target", "ds_restore", port, &pw, &ca).await;
    assert_eq!(
        verify(&mut fresh, &bound, &filtered).await.unwrap().kind,
        "match"
    );
}
