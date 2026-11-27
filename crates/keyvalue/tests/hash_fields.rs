use datastratum_core::KeyScanEnd;
use datastratum_keyvalue::{Error, HashValue, KeyConnection, KeyEngine};
use std::{env, fs, path::PathBuf};
use zeroize::Zeroizing;

const KEY: &[u8] = b"ds:hash:\x00\xff";
const FIELD: &[u8] = b"sku:\x00\xff";
const VALUE: &[u8] = b"\x00\xffA\r\n";

fn denied(command: &'static str, code: &str) -> Error {
    Error::Server {
        command,
        code: code.into(),
    }
}

fn bytes(value: &[u8]) -> HashValue {
    HashValue::Bytes(value.to_vec())
}

#[tokio::test]
#[ignore = "requires scripts/check-key-hash-native.py and its disposable TLS ACL fixtures"]
async fn native_hash_fields() {
    let role = env::var("DS_HASH_USER").unwrap();
    let shared = role == "noinfo";
    let engine = match env::var("DS_HASH_ENGINE").unwrap().as_str() {
        "redis" => KeyEngine::Redis,
        "valkey" => KeyEngine::Valkey,
        _ => panic!("unknown fixture engine"),
    };
    let case = env::var("DS_HASH_CASE").unwrap();
    let root = PathBuf::from(env::var_os("DS_HASH_ROOT").unwrap());
    let mut secret = Zeroizing::new(fs::read(root.join(&role)).unwrap());
    assert_eq!(secret.pop(), Some(b'\n'));
    let conn = KeyConnection::from_profile(
        engine,
        "127.0.0.1".into(),
        env::var("DS_HASH_PORT").unwrap().parse().unwrap(),
        format!("ds_{role}"),
        &secret,
        3,
        Some(&fs::read(root.join("ca.crt")).unwrap()),
    )
    .await
    .unwrap();
    drop(secret);
    assert_eq!(conn.identity_verified(), !shared);
    assert_eq!(conn.database(), 3);
    match case.as_str() {
        "values" => {
            let mut scan = conn.hash_scan(KEY).await.unwrap();
            let page = scan.next().await.unwrap();
            assert_eq!(page.end, KeyScanEnd::Complete);
            assert_eq!(page.keys, [FIELD, b"", b"max", b"large", b"gone"]);
            assert_eq!(scan.next().await, Err(Error::ScanEnded));
            assert_eq!(conn.hash_value(KEY, FIELD).await.unwrap(), bytes(VALUE));
            assert_eq!(conn.hash_value(KEY, b"").await.unwrap(), bytes(b""));
            assert_eq!(
                conn.hash_value(KEY, b"max").await.unwrap(),
                HashValue::Bytes(vec![0xa1; 4096])
            );
            assert_eq!(
                conn.hash_value(KEY, b"missing").await.unwrap(),
                HashValue::Nil
            );
            assert_eq!(
                conn.hash_value(b"missing parent", b"").await.unwrap(),
                HashValue::Nil
            );
            let empty = conn
                .hash_scan(b"missing parent")
                .await
                .unwrap()
                .next()
                .await
                .unwrap();
            assert_eq!(empty.end, KeyScanEnd::Complete);
            assert!(empty.keys.is_empty());
            assert!(!conn.is_ended());
        }
        "oversize" => {
            let mut fields = conn.hash_scan(b"ds:hash:many").await.unwrap();
            let first = fields.next().await.unwrap();
            assert_eq!(first.end, KeyScanEnd::More);
            assert_eq!(
                conn.hash_value(KEY, b"large").await.unwrap(),
                HashValue::Oversize(4097)
            );
            assert_eq!(conn.is_ended(), shared);
            if shared {
                assert_eq!(fields.next().await, Err(Error::SessionEnded));
                assert_eq!(conn.hash_value(KEY, FIELD).await, Err(Error::SessionEnded));
                let fresh = conn.reopen().await.unwrap();
                assert_eq!(fresh.hash_value(KEY, FIELD).await.unwrap(), bytes(VALUE));
            } else {
                assert_ne!(fields.next().await.unwrap().keys, first.keys);
                assert_eq!(conn.hash_value(KEY, FIELD).await.unwrap(), bytes(VALUE));
            }
        }
        "entry-limit" | "field-limit" | "byte-limit" => {
            let mut scan = conn.hash_scan(case.as_bytes()).await.unwrap();
            let page = scan.next().await.unwrap();
            let (count, end) = match case.as_str() {
                "entry-limit" => (256, KeyScanEnd::EntryLimit),
                "byte-limit" => (32, KeyScanEnd::ByteLimit),
                _ => (1, KeyScanEnd::KeyLimit),
            };
            assert_eq!(page.end, end);
            assert_eq!(page.keys.len(), count);
            for (i, name) in page.keys.iter().enumerate() {
                let mut expected = format!("{i:03}").into_bytes();
                if case == "byte-limit" {
                    expected.resize(4096, b'z');
                }
                assert_eq!(*name, expected);
            }
            assert_eq!(scan.next().await, Err(Error::ScanEnded));
            assert_eq!(conn.is_ended(), shared);
            if !shared {
                assert_eq!(
                    conn.hash_value(case.as_bytes(), &page.keys[0])
                        .await
                        .unwrap(),
                    bytes(b"ok")
                );
            }
        }
        "read-denied" => {
            let names = conn.hash_scan(KEY).await.unwrap().next().await.unwrap();
            assert!(names.keys.contains(&FIELD.to_vec()));
            assert_eq!(
                conn.hash_value(KEY, FIELD).await,
                Err(denied("HGET", "NOPERM"))
            );
            assert!(!conn.is_ended());
            assert_eq!(
                conn.hash_scan(KEY)
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .keys,
                names.keys
            );
        }
        "scan-denied" => {
            let mut scan = conn.hash_scan(KEY).await.unwrap();
            assert_eq!(scan.next().await, Err(denied("HSCAN", "NOPERM")));
            assert_eq!(scan.next().await, Err(Error::ScanEnded));
            assert_eq!(conn.hash_value(KEY, FIELD).await.unwrap(), bytes(VALUE));
        }
        "deleted-field" | "deleted-parent" | "changed-type" => {
            let prior = conn.hash_scan(KEY).await.unwrap().next().await.unwrap();
            assert!(prior.keys.contains(&b"gone".to_vec()));
            fs::write(root.join("scanned"), []).unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(8), async {
                while !root.join("changed").exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            if case == "changed-type" {
                assert_eq!(
                    conn.hash_value(KEY, b"gone").await,
                    Err(denied("HGET", "WRONGTYPE"))
                );
                assert_eq!(
                    conn.hash_scan(KEY).await.unwrap().next().await,
                    Err(denied("HSCAN", "WRONGTYPE"))
                );
            } else {
                assert_eq!(conn.hash_value(KEY, b"gone").await.unwrap(), HashValue::Nil);
            }
            assert!(!conn.is_ended());
        }
        "new-server-read" | "new-server-scan" => {
            if case == "new-server-read" {
                assert_eq!(
                    conn.hash_value(KEY, FIELD).await,
                    Err(Error::IdentityChanged)
                );
            } else {
                assert!(matches!(
                    conn.hash_scan(KEY).await,
                    Err(Error::IdentityChanged)
                ));
            }
            assert!(conn.is_ended());
        }
        _ => panic!("unknown fixture scenario"),
    }
}
