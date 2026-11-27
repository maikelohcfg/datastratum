use super::*;
use crate::{connection::Session, resp::Wire};
use datastratum_core::KeyScanEnd;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

async fn scan_request(socket: &mut DuplexStream, cursor: &str) {
    let expected = format!(
        "*4\r\n$4\r\nSCAN\r\n${}\r\n{cursor}\r\n$5\r\nCOUNT\r\n$2\r\n50\r\n",
        cursor.len()
    );
    let mut frame = vec![0; expected.len()];
    socket.read_exact(&mut frame).await.unwrap();
    assert_eq!(frame, expected.as_bytes());
}

#[tokio::test]
async fn one_step_keeps_empty_nonfinal_batches_and_duplicate_binary_keys_in_native_order() {
    let (client, mut server) = tokio::io::duplex(512);
    let scripted = tokio::spawn(async move {
        scan_request(&mut server, "0").await;
        server
            .write_all(b"*2\r\n$20\r\n18446744073709551615\r\n*0\r\n")
            .await
            .unwrap();
        scan_request(&mut server, "18446744073709551615").await;
        server
            .write_all(b"*2\r\n$1\r\n0\r\n*3\r\n$2\r\n\x00\xff\r\n$0\r\n\r\n$2\r\n\x00\xff\r\n")
            .await
            .unwrap();
    });
    let mut scan = KeyScan::new(Wire::new(client), Session::default());
    let empty = scan.next().await.unwrap();
    assert!(empty.keys.is_empty());
    assert_eq!(empty.end, KeyScanEnd::More);
    let last = scan.next().await.unwrap();
    assert_eq!(last.keys, [vec![0, 255], vec![], vec![0, 255]]);
    assert_eq!(last.end, KeyScanEnd::Complete);
    assert_eq!(scan.next().await, Err(Error::ScanEnded));
    scripted.await.unwrap();
}

#[tokio::test]
async fn ceilings_return_the_prefix_before_reading_the_reported_element_or_array_tail() {
    for (announced, count, suffix, end) in [
        (u64::MAX, 256, b"".as_slice(), KeyScanEnd::EntryLimit),
        (9, 2, b"$18446744073709551615\r\n", KeyScanEnd::KeyLimit),
    ] {
        let (client, mut server) = tokio::io::duplex(4096);
        let scripted = tokio::spawn(async move {
            scan_request(&mut server, "0").await;
            server
                .write_all(format!("*2\r\n$1\r\n7\r\n*{announced}\r\n").as_bytes())
                .await
                .unwrap();
            server
                .write_all(&b"$1\r\nk\r\n".repeat(count))
                .await
                .unwrap();
            server.write_all(suffix).await.unwrap();
            // Intentionally never send the announced remaining bytes.
            assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
        });
        let session = Session::default();
        let mut scan = KeyScan::new(Wire::new(client), session.clone());
        let page = tokio::time::timeout(std::time::Duration::from_secs(1), scan.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(page.keys, vec![vec![b'k']; count]);
        assert_eq!(page.end, end);
        assert_eq!(scan.next().await, Err(Error::ScanEnded));
        assert!(session.start().unwrap().finish(Ok(())).is_ok());
        scripted.await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_and_abandoning_an_inflight_request_end_the_owner() {
    for external_drop in [false, true] {
        let (client, mut server) = tokio::io::duplex(512);
        let session = Session::default();
        let mut scan = KeyScan::new(Wire::new(client), session.clone());
        let worker = tokio::spawn(async move { scan.next().await });
        scan_request(&mut server, "0").await;
        if external_drop {
            worker.abort();
            assert!(worker.await.unwrap_err().is_cancelled());
        } else {
            assert_eq!(worker.await.unwrap(), Err(Error::TimedOut));
        }
        assert!(matches!(session.start(), Err(Error::SessionEnded)));
        assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
    }
}

#[tokio::test]
async fn malformed_or_unbounded_framing_ends_the_authenticated_session() {
    for response in [
        b"*2\r\n$4\r\n1x02\r\n*0\r\n".as_slice(),
        b"*2\n",
        b"$1\r\n0\r\n",
        b"*2\r\n$1\r\n0\r\n*-1\r\n",
        b"*18446744073709551616\r\n",
    ] {
        let (client, mut server) = tokio::io::duplex(512);
        let session = Session::default();
        let mut scan = KeyScan::new(Wire::new(client), session.clone());
        server.write_all(response).await.unwrap();
        assert_eq!(scan.next().await, Err(Error::Protocol));
        assert!(matches!(session.start(), Err(Error::SessionEnded)));
    }
}

#[tokio::test]
async fn native_errors_preserve_the_code_and_drop_free_text() {
    let (client, mut server) = tokio::io::duplex(512);
    let session = Session::default();
    let mut scan = KeyScan::new(Wire::new(client), session.clone());
    server
        .write_all(b"-NOPERM private argv and ACL details\r\n")
        .await
        .unwrap();
    let error = scan.next().await.unwrap_err();
    assert_eq!(error.to_string(), "SCAN returned NOPERM.");
    assert!(!error.session_lost());
    assert!(session.start().unwrap().finish(Ok(())).is_ok());
}

async fn hash_request(server: &mut DuplexStream, cursor: &str) {
    let frame = format!(
        "*6\r\n$5\r\nHSCAN\r\n$2\r\nk:\r\n${}\r\n{cursor}\r\n$5\r\nCOUNT\r\n$2\r\n50\r\n$8\r\nNOVALUES\r\n",
        cursor.len()
    );
    let mut actual = vec![0; frame.len()];
    server.read_exact(&mut actual).await.unwrap();
    assert_eq!(actual, frame.as_bytes());
}

#[tokio::test]
async fn hash_scan_keeps_empty_nonfinal_batches_and_repeated_and_zero_byte_field_names() {
    let (client, mut server) = tokio::io::duplex(512);
    let scripted = tokio::spawn(async move {
        hash_request(&mut server, "0").await;
        server
            .write_all(b"*2\r\n$20\r\n18446744073709551615\r\n*0\r\n")
            .await
            .unwrap();
        hash_request(&mut server, "18446744073709551615").await;
        server
            .write_all(b"*2\r\n$1\r\n0\r\n*3\r\n$2\r\n\x00\xff\r\n$0\r\n\r\n$2\r\n\x00\xff\r\n")
            .await
            .unwrap();
    });
    let mut scan = KeyScan::new(Wire::new(client), Session::default()).for_hash(b"k:");
    assert_eq!(
        scan.next().await.unwrap(),
        ScanBatch {
            keys: vec![],
            end: KeyScanEnd::More
        }
    );
    assert_eq!(
        scan.next().await.unwrap(),
        ScanBatch {
            keys: vec![vec![0, 255], vec![], vec![0, 255]],
            end: KeyScanEnd::Complete
        }
    );
    assert_eq!(scan.next().await, Err(Error::ScanEnded));
    scripted.await.unwrap();
}

#[tokio::test]
async fn hash_limit_delivers_the_prefix_without_waiting_for_the_unread_field() {
    for shared in [false, true] {
        let (client, mut server) = tokio::io::duplex(512);
        let scripted = tokio::spawn(async move {
            hash_request(&mut server, "0").await;
            server
                .write_all(b"*2\r\n$1\r\n9\r\n*3\r\n$1\r\na\r\n$4097\r\n")
                .await
                .unwrap();
            assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
        });
        let session = Session::default();
        let wire = Wire::new(client);
        let mut scan = if shared {
            KeyScan::shared(
                std::sync::Arc::new(tokio::sync::Mutex::new(Some(wire))),
                session.clone(),
            )
        } else {
            KeyScan::new(wire, session.clone())
        }
        .for_hash(b"k:");
        let batch = tokio::time::timeout(std::time::Duration::from_secs(1), scan.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            batch,
            ScanBatch {
                keys: vec![b"a".to_vec()],
                end: KeyScanEnd::KeyLimit
            }
        );
        assert_eq!(
            session
                .start()
                .and_then(|flight| flight.finish(Ok(())))
                .is_err(),
            shared
        );
        scripted.await.unwrap();
    }
}

#[tokio::test]
async fn hash_scan_rejection_retains_the_native_code_and_sends_no_value_returning_fallback() {
    let (client, mut server) = tokio::io::duplex(512);
    let scripted = tokio::spawn(async move {
        hash_request(&mut server, "0").await;
        server
            .write_all(b"-ERR field-only mode rejected\r\n")
            .await
            .unwrap();
        assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
    });
    let session = Session::default();
    let mut scan = KeyScan::new(Wire::new(client), session.clone()).for_hash(b"k:");
    assert_eq!(
        scan.next().await,
        Err(Error::Server {
            command: "HSCAN",
            code: "ERR".into()
        })
    );
    assert_eq!(scan.next().await, Err(Error::ScanEnded));
    session.start().unwrap().finish(Ok(())).unwrap();
    scripted.await.unwrap();
}
