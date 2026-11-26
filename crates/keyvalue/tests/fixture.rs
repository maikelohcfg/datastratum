use datastratum_core::{KeyObservation, KeyScanEnd, KeyStringPreview};
use datastratum_keyvalue::{Error, KeyConnection, KeyEngine, Transport};
use std::{collections::HashSet, env, fs, path::PathBuf, time::Duration};

const BINARY: &[u8] = b"ds:fixture:bin:\x00\xff";
const VALUE: &[u8] = b"\x00\xffA\r\n\x80\x00\x7f";
fn observed(text: &str) -> KeyObservation {
    KeyObservation::Value {
        value: text.to_owned(),
    }
}
fn denied() -> KeyObservation {
    KeyObservation::Error {
        code: "NOPERM".into(),
    }
}
fn bytes(value: &[u8], more: bool) -> KeyStringPreview {
    KeyStringPreview::Bytes {
        bytes: value.to_vec(),
        more,
    }
}

fn prefix() -> Vec<Vec<u8>> {
    let file =
        fs::read(PathBuf::from(env::var_os("DS_KEY_PROOF").unwrap()).join("prefix")).unwrap();
    let mut data = file.as_slice();
    let mut keys = Vec::new();
    while !data.is_empty() {
        let len = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
        keys.push(data[4..4 + len].to_vec());
        data = &data[4 + len..];
    }
    keys
}

async fn gate(name: &str) {
    let root = PathBuf::from(env::var_os("DS_KEY_PROOF").unwrap());
    fs::write(root.join(format!("{name}.request")), []).unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while !root.join(format!("{name}.ok")).is_file() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("fixture gate timed out");
}

#[tokio::test]
#[ignore = "requires scripts/check-key-browser-native.py and its disposable TLS ACL fixture"]
async fn native_key_browser() {
    let engine = match env::var("DS_KEY_TEST_ENGINE").as_deref() {
        Ok("redis") => KeyEngine::Redis,
        Ok("valkey") => KeyEngine::Valkey,
        _ => panic!("choose fixture engine"),
    };
    let case = env::var("DS_KEY_CASE").unwrap();
    let opened = KeyConnection::from_environment(engine, Transport::VerifiedTls).await;
    match case.as_str() {
        "wrong-engine" => {
            assert!(matches!(opened, Err(Error::EngineMismatch)));
            return;
        }
        "wrong-ca" | "wrong-host" => {
            assert!(matches!(opened, Err(Error::Tls)));
            return;
        }
        "wrong-password" => {
            assert!(matches!(opened,Err(Error::Server{command:"AUTH",code}) if code=="WRONGPASS"));
            return;
        }
        _ => (),
    }
    let mut connection = opened.unwrap();
    assert_eq!(connection.engine(), engine);
    if case.starts_with("noinfo") {
        assert!(!connection.identity_verified());
        assert_eq!(connection.version(), None);
    } else {
        assert!(connection.identity_verified());
        assert_eq!(
            connection.version(),
            Some(env::var("DS_KEY_VERSION").unwrap().as_str())
        );
    }
    if case == "moved-endpoint" {
        assert!(matches!(
            connection.scan().await,
            Err(Error::IdentityChanged)
        ));
        assert!(connection.is_ended());
        let mut fresh = connection.reopen().await.unwrap();
        let page = fresh.scan().await.unwrap().next().await.unwrap();
        assert!(page.keys.contains(&b"only-on-spare".to_vec()));
        assert_eq!(
            fresh.inspect(b"only-on-spare").await.unwrap().value,
            bytes(b"second-server", false)
        );
        return;
    }
    if case == "identity-changed" {
        gate("revoke-info").await;
        assert!(matches!(
            connection.scan().await,
            Err(Error::IdentityChanged)
        ));
        assert!(connection.is_ended());
        let new = connection.reopen().await.unwrap();
        assert!(!new.identity_verified());
        assert_eq!(
            new.scan().await.unwrap().next().await.unwrap().end,
            KeyScanEnd::Complete
        );
        return;
    }
    let mut scan = connection.scan().await.unwrap();
    if case == "denyscan" {
        assert!(
            matches!(scan.next().await,Err(Error::Server{command:"SCAN",code}) if code=="NOPERM")
        );
        assert_eq!(scan.next().await, Err(Error::ScanEnded));
        assert!(!connection.is_ended());
        return;
    }
    if case == "noinfo-unbounded" {
        assert_eq!(scan.next().await, Err(Error::SessionEnded));
        assert!(connection.is_ended());
        assert_eq!(connection.inspect(BINARY).await, Err(Error::SessionEnded));
        return;
    }
    let first = scan.next().await.unwrap();
    match case.as_str() {
        "key-limit" | "byte-limit" | "noinfo-key-limit" | "noinfo-byte-limit" => {
            assert_eq!(
                first.end,
                if case.ends_with("key-limit") {
                    KeyScanEnd::KeyLimit
                } else {
                    KeyScanEnd::ByteLimit
                }
            );
            assert!(!first.keys.is_empty());
            assert!(
                first.keys == prefix(),
                "bounded prefix diverged from the real SCAN reply order"
            );
            assert_eq!(scan.next().await, Err(Error::ScanEnded));
            let info = connection.inspect(&first.keys[0]).await.unwrap();
            assert_eq!(info.key_type, observed("string"));
            let restarted = connection.scan().await.unwrap().next().await.unwrap();
            assert_eq!(restarted.end, first.end);
            assert!(
                restarted.keys == prefix(),
                "restarted scan must match its own wire response"
            );
        }
        "multiple" | "disconnect" | "noinfo-socket" => {
            assert_eq!(first.end, KeyScanEnd::More);
            if case == "disconnect" || case == "noinfo-socket" {
                gate(&case).await;
                assert!(scan.next().await.unwrap_err().session_lost());
                assert!(connection.is_ended());
                assert_eq!(connection.inspect(BINARY).await, Err(Error::SessionEnded));
                let new = connection.reopen().await.unwrap();
                assert_eq!(
                    new.scan().await.unwrap().next().await.unwrap().end,
                    KeyScanEnd::More
                );
            } else {
                let mut unique: HashSet<_> = first.keys.iter().cloned().collect();
                loop {
                    let page = scan.next().await.unwrap();
                    unique.extend(page.keys);
                    if page.end == KeyScanEnd::Complete {
                        break;
                    }
                    assert_eq!(page.end, KeyScanEnd::More);
                }
                assert_eq!(unique.len(), 210);
                assert_eq!(
                    connection.scan().await.unwrap().next().await.unwrap().end,
                    KeyScanEnd::More
                );
            }
        }
        "race-type" | "race-missing" => {
            let result = connection.inspect(BINARY).await.unwrap();
            assert_eq!(result.key_type, observed("string"));
            assert_eq!(result.ttl, observed("-1"));
            if case == "race-type" {
                assert_eq!(
                    result.value,
                    KeyStringPreview::Error {
                        code: "WRONGTYPE".into()
                    }
                );
                assert_eq!(
                    connection.inspect(BINARY).await.unwrap().key_type,
                    observed("hash")
                );
            } else {
                assert_eq!(result.value, bytes(b"", false));
                assert_eq!(
                    connection.inspect(BINARY).await.unwrap().key_type,
                    observed("none")
                );
            }
        }
        role => {
            assert_eq!(first.end, KeyScanEnd::Complete);
            assert_eq!(first.keys.len(), 10);
            assert!(first.keys.contains(&Vec::new()) && first.keys.contains(&BINARY.to_vec()));
            assert!(!first.keys.contains(&b"db-one-only".to_vec()));
            let result = connection.inspect(BINARY).await.unwrap();
            assert_eq!(
                result.key_type,
                if role == "denytype" {
                    denied()
                } else {
                    observed("string")
                }
            );
            assert_eq!(
                result.ttl,
                if role == "denyttl" {
                    denied()
                } else {
                    observed("-1")
                }
            );
            assert_eq!(
                result.value,
                match role {
                    "denyvalue" => KeyStringPreview::Error {
                        code: "NOPERM".into()
                    },
                    "denytype" => KeyStringPreview::Skipped,
                    _ => bytes(VALUE, false),
                }
            );
            if role == "reader" {
                assert_eq!(
                    connection.inspect(b"").await.unwrap().value,
                    bytes(b"empty-key", false)
                );
                assert_eq!(
                    connection.inspect(b"ds:fixture:empty").await.unwrap().value,
                    bytes(&[], false)
                );
                assert_eq!(
                    connection
                        .inspect(b"ds:fixture:preview")
                        .await
                        .unwrap()
                        .value,
                    bytes(&vec![b'p'; 4096], true)
                );
                let first = connection.inspect(b"ds:fixture:data:000001").await.unwrap();
                assert!(
                    matches!(first.ttl,KeyObservation::Value{value} if value.parse::<i64>().unwrap()>0)
                );
                for (index, kind) in ["hash", "list", "set", "zset", "stream"].iter().enumerate() {
                    let key = format!("ds:fixture:data:{:06}", index + 2);
                    let item = connection.inspect(key.as_bytes()).await.unwrap();
                    assert_eq!(item.key_type, observed(kind));
                    assert_eq!(item.value, KeyStringPreview::Skipped);
                }
                let absent = connection.inspect(b"db-one-only").await.unwrap();
                assert_eq!(absent.key_type, observed("none"));
                assert_eq!(absent.ttl, observed("-2"));
                assert_eq!(absent.value, KeyStringPreview::Skipped);
            }
        }
    }
}
