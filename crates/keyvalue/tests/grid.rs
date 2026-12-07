use datastratum_core::KeyScanEnd;
use datastratum_keyvalue::{Error, GridOutcome, GridRequest, HashValue, KeyConnection, KeyEngine};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

async fn send(socket: &mut BufReader<TcpStream>, args: &[&[u8]]) -> String {
    let mut frame = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        frame.extend_from_slice(format!("${}\r\n", arg.len()).as_bytes());
        frame.extend_from_slice(arg);
        frame.extend_from_slice(b"\r\n");
    }
    socket.get_mut().write_all(&frame).await.unwrap();
    let mut line = String::new();
    socket.read_line(&mut line).await.unwrap();
    line
}

#[tokio::test]
#[ignore = "requires a disposable, empty loopback Redis or Valkey instance"]
async fn guarded_grid_on_fixture() {
    let engine = match std::env::var("DS_GRID_KEY_ENGINE").unwrap().as_str() {
        "redis" => KeyEngine::Redis,
        "valkey" => KeyEngine::Valkey,
        _ => panic!("choose a fixture engine"),
    };
    let port = std::env::var("DS_GRID_KEY_PORT").unwrap().parse().unwrap();
    let mut browser = KeyConnection::connect_saved(
        engine,
        "127.0.0.1".to_owned(),
        port,
        None,
        0,
        false,
        None,
        None,
    )
    .await
    .unwrap();
    let mut control = BufReader::new(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
    let key = b"ds-grid:test:\x00\xff".to_vec();
    let lookalike = b"ds-grid:test:\\x00\\xFF".to_vec();
    let hash = b"ds-grid:hash:\xff".to_vec();
    let field = b"\x00\xff".to_vec();
    assert_eq!(
        send(&mut control, &[b"SET", &key, b"old", b"PX", b"120000"]).await,
        "+OK\r\n"
    );
    assert_eq!(
        send(&mut control, &[b"SET", &lookalike, b"other"]).await,
        "+OK\r\n"
    );
    assert_eq!(
        send(
            &mut control,
            &[b"HSET", &hash, &field, b"original", b"keep", b"untouched"]
        )
        .await,
        ":2\r\n"
    );
    assert_eq!(
        send(&mut control, &[b"PEXPIRE", &hash, b"120000"]).await,
        ":1\r\n"
    );

    let mut scan = browser
        .scan()
        .await
        .unwrap()
        .with_pattern(Some(b"ds-grid:test:*".to_vec()))
        .unwrap();
    let page = scan.next().await.unwrap();
    assert_eq!(page.end, KeyScanEnd::Complete);
    assert!(page.keys.contains(&key) && page.keys.contains(&lookalike));
    assert!(!page.keys.contains(&hash));
    assert!(browser.grid_exact(&hash, Some(&field)).await.unwrap());

    let delete = browser
        .grid_capture(GridRequest::DeleteKeys(vec![key.clone()]))
        .await
        .unwrap();
    assert_eq!(delete.items()[0].key, key);
    assert!(delete.items()[0].expires_at.is_some());
    assert_eq!(
        send(&mut control, &[b"PEXPIRE", &key, b"190000"]).await,
        ":1\r\n"
    );
    assert!(matches!(
        browser.grid_apply(&delete, || async { true }).await,
        GridOutcome::Conflict
    ));
    assert!(browser.grid_exact(&key, None).await.unwrap());
    let delete = browser
        .grid_capture(GridRequest::DeleteKeys(vec![key.clone()]))
        .await
        .unwrap();
    assert!(matches!(
        browser.grid_apply(&delete, || async { true }).await,
        GridOutcome::Applied(1)
    ));
    assert!(!browser.grid_exact(&key, None).await.unwrap());
    assert!(browser.grid_exact(&lookalike, None).await.unwrap());

    let update = || GridRequest::Hash {
        key: hash.clone(),
        fields: vec![(field.clone(), Some(b"updated".to_vec()))],
        insert: false,
    };
    let mut edit = browser.grid_capture(update()).await.unwrap();
    if engine == KeyEngine::Redis {
        assert_eq!(
            send(
                &mut control,
                &[b"HPEXPIRE", &hash, b"120000", b"FIELDS", b"1", &field]
            )
            .await,
            "*1\r\n"
        );
        let mut reply = String::new();
        control.read_line(&mut reply).await.unwrap();
        assert_eq!(reply, ":1\r\n");
        assert!(matches!(
            browser.grid_apply(&edit, || async { true }).await,
            GridOutcome::Conflict
        ));
        assert!(matches!(
            browser.grid_capture(update()).await,
            Err(Error::HashFieldExpiry)
        ));
        assert_eq!(
            browser.hash_value(&hash, &field).await.unwrap(),
            HashValue::Bytes(b"original".to_vec())
        );
        assert_eq!(
            send(&mut control, &[b"HPERSIST", &hash, b"FIELDS", b"1", &field]).await,
            "*1\r\n"
        );
        reply.clear();
        control.read_line(&mut reply).await.unwrap();
        assert_eq!(reply, ":1\r\n");
        edit = browser.grid_capture(update()).await.unwrap();
    }
    let expires = edit.items()[0].expires_at.clone();
    assert!(matches!(
        browser.grid_apply(&edit, || async { true }).await,
        GridOutcome::Applied(1)
    ));
    assert_eq!(
        browser.hash_value(&hash, &field).await.unwrap(),
        HashValue::Bytes(b"updated".to_vec())
    );
    let delete_field = browser
        .grid_capture(GridRequest::Hash {
            key: hash.clone(),
            fields: vec![(field.clone(), None)],
            insert: false,
        })
        .await
        .unwrap();
    assert_eq!(delete_field.items()[0].expires_at, expires);
    assert!(matches!(
        browser.grid_apply(&delete_field, || async { true }).await,
        GridOutcome::Applied(1)
    ));
    assert!(!browser.grid_exact(&hash, Some(&field)).await.unwrap());
    assert!(browser.grid_exact(&hash, Some(b"keep")).await.unwrap());

    let insert = browser
        .grid_capture(GridRequest::InsertString {
            key: key.clone(),
            value: vec![],
        })
        .await
        .unwrap();
    assert!(matches!(
        browser.grid_apply(&insert, || async { true }).await,
        GridOutcome::Applied(1)
    ));
    assert!(browser.grid_exact(&key, None).await.unwrap());
    let diagram = browser.live_diagram().await.unwrap();
    assert!(diagram.relationships.is_empty());
    assert!(
        diagram
            .objects
            .iter()
            .any(|object| object.name == "string · Prefix ds-grid")
    );
    assert!(
        diagram
            .objects
            .iter()
            .any(|object| object.name == "hash · Prefix ds-grid")
    );

    assert_eq!(
        send(&mut control, &[b"DEL", &key, &lookalike, &hash]).await,
        ":3\r\n"
    );
}
