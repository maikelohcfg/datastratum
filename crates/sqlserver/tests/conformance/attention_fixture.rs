use super::{fixture, run};
use datastratum_core::Value;
use datastratum_sqlserver::{Error, Kind, Limits, Session, Transaction};
use std::{env, net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{oneshot, watch},
    time::{Instant, sleep, timeout},
};

const WAITFOR: &str = "WAITFOR DELAY '00:00:08'; SELECT 1;";

async fn cancel_running(
    session: &mut Session,
    sql: &str,
    prepare: impl Future<Output = ()>,
) -> Error {
    let (signal, cancel) = watch::channel(false);
    let (response, ()) = tokio::join!(session.execute(sql, Limits::default(), cancel), async {
        sleep(Duration::from_millis(300)).await;
        prepare.await;
        signal.send(true).unwrap();
    });
    response.unwrap_err()
}

pub(super) async fn verify_reuse(session: &mut Session) {
    let identity = session.identity().clone();
    let active = Transaction { depth: 1, state: 1 };
    assert_eq!(
        run(session, "SET XACT_ABORT OFF; BEGIN TRANSACTION;")
            .await
            .transaction,
        active
    );
    let error = cancel_running(session, WAITFOR, async {}).await;
    assert_eq!(error.kind, Kind::Cancelled);
    assert!(!error.connection_retired);
    assert_eq!(error.transaction, Some(active));
    assert_eq!(session.identity(), &identity);
    assert_eq!(session.transaction(), Some(active));
    let result = run(
        session,
        "SELECT CONVERT(int, @@SPID), DB_NAME(), @@TRANCOUNT, XACT_STATE();",
    )
    .await;
    assert_eq!(
        result.sets[0].rows[0],
        vec![
            Value::Int64(identity.spid.to_string()),
            Value::Text(identity.database),
            Value::Int64("1".into()),
            Value::Int64("1".into()),
        ]
    );
    assert_eq!(
        run(session, "ROLLBACK TRANSACTION;").await.transaction,
        Transaction { depth: 0, state: 0 }
    );
}

#[tokio::test]
#[ignore = "requires the project-owned SQL Server fixture"]
async fn attention_with_changed_session_identity_retires_connection() {
    let mut session = Session::connect(fixture()).await.unwrap();
    let error = cancel_running(
        &mut session,
        "USE master; WAITFOR DELAY '00:00:08'; SELECT 1;",
        async {},
    )
    .await;
    assert_retired(&mut session, error).await;
}

#[tokio::test]
#[ignore = "requires the project-owned SQL Server fixture"]
async fn lost_attention_acknowledgement_retires_connection() {
    verify_lost_acknowledgement(true).await;
    if env::var("DS_SQLSERVER_FIXTURE_EXPECT_PLAIN").as_deref() == Ok("1") {
        verify_lost_acknowledgement(false).await;
    }
}

async fn assert_retired(session: &mut Session, error: Error) {
    assert_eq!(error.kind, Kind::OutcomeUnknown);
    assert!(error.connection_retired && error.may_have_effects);
    assert_eq!(error.completed_batches, 0);
    assert_eq!(error.transaction, None);
    assert!(!session.is_open());
    let (_sender, cancel) = watch::channel(false);
    let error = session
        .execute("SELECT 1;", Limits::default(), cancel)
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Closed);
}

async fn verify_lost_acknowledgement(tls: bool) {
    let mut input = fixture();
    let upstream_port = input.port;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    input.port = listener.local_addr().unwrap().port();
    if !tls {
        input.ca_pem = None;
    }
    let (arm, armed) = oneshot::channel::<oneshot::Sender<()>>();
    let proxy = tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        client.set_nodelay(true).unwrap();
        let server = TcpStream::connect((Ipv4Addr::LOCALHOST, upstream_port))
            .await
            .unwrap();
        server.set_nodelay(true).unwrap();
        let (mut client_rx, mut client_tx) = client.into_split();
        let (mut server_rx, mut server_tx) = server.into_split();
        let toward_server = tokio::io::copy(&mut client_rx, &mut server_tx);
        let hold_reply = async {
            let switched = tokio::select! {
                switched = armed => switched.unwrap(),
                _ = tokio::io::copy(&mut server_rx, &mut client_tx) => {
                    panic!("server closed before cancellation")
                }
            };
            switched.send(()).unwrap();
            if tls {
                // Switch only after login and the WAITFOR request. Leave the
                // encrypted response unread by the client, with the socket open.
                assert_eq!(server_rx.read_u8().await.unwrap(), 0x17);
            } else {
                // Forward ordinary DONE, then withhold the separate DONE_ATTN.
                let mut packet = [0; 21];
                server_rx.read_exact(&mut packet).await.unwrap();
                assert_eq!(&packet[..4], &[0x04, 0x01, 0x00, 0x15]);
                assert_eq!(&packet[8..11], &[0xfd, 0x02, 0x00]);
                client_tx.write_all(&packet).await.unwrap();
                server_rx.read_exact(&mut packet).await.unwrap();
                assert_eq!(&packet[..4], &[0x04, 0x01, 0x00, 0x15]);
                assert_eq!(&packet[8..11], &[0xfd, 0x20, 0x00]);
            }
        };
        let (sent, ()) = tokio::join!(toward_server, hold_reply);
        sent.unwrap();
    });
    let mut session = Session::connect_saved(input, None, tls).await.unwrap();
    assert_eq!(session.encrypted(), tls);
    let start = Instant::now();
    let error = cancel_running(&mut session, WAITFOR, async {
        let (switched, switch) = oneshot::channel();
        arm.send(switched).unwrap();
        switch.await.unwrap();
    })
    .await;
    assert!(start.elapsed() >= Duration::from_secs(2));
    assert_retired(&mut session, error).await;
    timeout(Duration::from_secs(5), proxy)
        .await
        .unwrap()
        .unwrap();
}
