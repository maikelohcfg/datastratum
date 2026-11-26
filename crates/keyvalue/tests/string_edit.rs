use datastratum_core::{KeyObservation, KeyStringPreview};
use datastratum_keyvalue::{Error, KeyConnection, KeyEngine, StringConflict, StringEditOutcome};
use std::{env, fs, path::PathBuf};
use zeroize::Zeroizing;

const KEY: &[u8] = b"ds:guarded:string:\x00\xff";
const ORIGINAL: &[u8] = b"old\x00\xff";
const PROPOSED: &[u8] = b"new\x80\x00";
const LATER: &[u8] = b"competing\x00writer";

fn observed(value: &str) -> KeyObservation {
    KeyObservation::Value {
        value: value.into(),
    }
}

async fn check_snapshot(connection: &mut KeyConnection, expected: Option<&[u8]>) {
    let data = connection.inspect_for_edit(KEY).await.unwrap();
    match expected {
        Some(bytes) => {
            assert_eq!(data.key_type, observed("string"));
            assert_eq!(
                data.value,
                KeyStringPreview::Bytes {
                    bytes: bytes[..bytes.len().min(4096)].to_vec(),
                    more: bytes.len() > 4096,
                }
            );
        }
        None => {
            assert_eq!(data.key_type, observed("none"));
            assert_eq!(data.ttl, observed("-2"));
            assert_eq!(data.value, KeyStringPreview::Skipped);
        }
    }
}

#[tokio::test]
#[ignore = "requires scripts/check-key-string-edit-native.py and its disposable TLS fixture"]
async fn native_guarded_string_edit() {
    use StringEditOutcome::*;
    let root = PathBuf::from(env::var_os("DS_KEY_EDIT_ROOT").unwrap());
    let case = env::var("DS_KEY_EDIT_CASE").unwrap();
    let case = case.as_str();
    let user = if case.contains("noinfo") {
        "noinfo"
    } else {
        "reader"
    };
    let mut password = Zeroizing::new(fs::read(root.join(user)).unwrap());
    assert_eq!(password.pop(), Some(b'\n'));
    let engine = match env::var("DS_KEY_EDIT_ENGINE").unwrap().as_str() {
        "redis" => KeyEngine::Redis,
        "valkey" => KeyEngine::Valkey,
        _ => panic!("Unknown fixture engine"),
    };
    let mut connection = KeyConnection::from_profile(
        engine,
        "127.0.0.1".into(),
        env::var("DS_KEY_EDIT_PORT").unwrap().parse().unwrap(),
        format!("ds_{user}"),
        &password,
        3,
        Some(&fs::read(root.join("ca.crt")).unwrap()),
    )
    .await
    .unwrap();
    let run_id = connection.run_id().map(ToOwned::to_owned);
    assert_eq!(run_id.is_some(), user != "noinfo");
    assert!(connection.verified_tls());
    let large = vec![0xfa; 4096];
    let original = match case {
        "boundary" => large.as_slice(),
        "from-empty" => b"",
        _ => ORIGINAL,
    };
    let replacement = match case {
        "boundary" | "to-empty" => b"".as_slice(),
        "from-empty" => large.as_slice(),
        _ => PROPOSED,
    };

    if case == "cancel-before-exec" {
        let (entered, signal) = tokio::sync::oneshot::channel();
        let mut edit = Box::pin(
            connection.guarded_replace(KEY, original, replacement, || async {
                entered.send(()).unwrap();
                std::future::pending().await
            }),
        );
        tokio::select! {
            _ = signal => (),
            _ = &mut edit => panic!("Edit dispatched before host admission"),
        }
        drop(edit);
        assert!(connection.is_ended());
        assert_eq!(connection.inspect(KEY).await, Err(Error::SessionEnded));
        return;
    }
    if case == "invalid-bytes" {
        for (source, target) in [
            (ORIGINAL.to_vec(), ORIGINAL.to_vec()),
            (vec![0; 4097], vec![]),
            (vec![], vec![0; 4097]),
        ] {
            assert_eq!(
                connection
                    .guarded_replace(KEY, &source, &target, || async {
                        panic!("Unexpected dispatch")
                    })
                    .await,
                Rejected(Error::InvalidEdit)
            );
        }
        assert_eq!(
            connection
                .guarded_replace(&vec![0; 4097], ORIGINAL, PROPOSED, || async { false })
                .await,
            Rejected(Error::InvalidKey)
        );
        return;
    }
    if case == "snapshot-denied" {
        assert_eq!(
            connection.inspect_for_edit(KEY).await,
            Err(Error::Server {
                command: "GETRANGE",
                code: "NOPERM".into()
            })
        );
        assert!(!connection.is_ended());
        return;
    }
    if case == "ttl-denied-empty" {
        let denied = KeyObservation::Error {
            code: "NOPERM".into(),
        };
        let captured = connection.inspect_for_edit(KEY).await.unwrap();
        assert_eq!(captured.ttl, denied);
        assert_eq!(captured.key_type, observed("string"));
        assert_eq!(
            captured.value,
            KeyStringPreview::Bytes {
                bytes: vec![],
                more: false
            }
        );
        assert_eq!(
            connection
                .guarded_replace(KEY, b"", PROPOSED, || async { true })
                .await,
            Applied
        );
        let mut fresh = connection
            .fresh_for_verification(run_id.as_deref())
            .await
            .unwrap();
        let verified = fresh.inspect_for_edit(KEY).await.unwrap();
        assert_eq!(verified.ttl, denied);
        assert_eq!(
            verified.value,
            KeyStringPreview::Bytes {
                bytes: PROPOSED.to_vec(),
                more: false
            }
        );
        return;
    }
    if case == "snapshot-type" {
        let data = connection.inspect_for_edit(KEY).await.unwrap();
        assert_eq!(data.key_type, observed("hash"));
        assert_eq!(data.value, KeyStringPreview::Skipped);
        assert_eq!(data.ttl, observed("-1"));
        return;
    }

    let outcome = connection
        .guarded_replace(KEY, original, replacement, || async { case != "admission" })
        .await;
    let conflict = match case {
        "changed" | "unwatch-denied" => Some(StringConflict::OriginalChanged),
        "missing" => Some(StringConflict::Missing),
        "type" => Some(StringConflict::TypeChanged),
        "oversize" => Some(StringConflict::OriginalTooLarge),
        c if c.starts_with("watched-") => Some(StringConflict::Watched),
        _ => None,
    };
    if let Some(reason) = conflict {
        assert_eq!(outcome, Conflict(reason));
        assert_eq!(connection.is_ended(), case == "unwatch-denied");
        if case == "oversize" {
            check_snapshot(&mut connection, Some(&vec![b'x'; 4097])).await;
        }
        return;
    }
    if let Some(cmd) = match case {
        "watch-denied" => Some("WATCH"),
        "multi-denied" => Some("MULTI"),
        "set-denied" | "discard-denied" | "revoked-member" => Some("SET"),
        "exec-denied" => Some("EXEC"),
        _ => None,
    } {
        assert_eq!(
            outcome,
            Rejected(Error::Server {
                command: cmd,
                code: if case == "exec-denied" {
                    "EXECABORT"
                } else {
                    "NOPERM"
                }
                .into()
            })
        );
        assert_eq!(
            connection.is_ended(),
            matches!(case, "exec-denied" | "discard-denied")
        );
        return;
    }
    match case {
        "admission" => {
            assert_eq!(outcome, Rejected(Error::EditAdmission));
            assert!(!connection.is_ended());
            check_snapshot(&mut connection, Some(ORIGINAL)).await;
        }
        "lost-queued" => {
            assert_eq!(outcome, Rejected(Error::Connection));
            assert!(connection.is_ended());
        }
        c if c.starts_with("lost-") || c == "changed-server" => {
            assert_eq!(outcome, Unconfirmed(Error::Connection));
            assert!(connection.is_ended());
            assert_eq!(connection.inspect(KEY).await, Err(Error::SessionEnded));
            let fresh = connection.fresh_for_verification(run_id.as_deref()).await;
            if c == "changed-server" {
                assert!(matches!(fresh, Err(Error::IdentityChanged)));
                return;
            }
            let mut fresh = fresh.unwrap();
            assert_eq!(fresh.run_id(), run_id.as_deref());
            let expected = match c {
                "lost-original" => Some(ORIGINAL),
                "lost-later" => Some(LATER),
                "lost-missing" => None,
                _ => Some(PROPOSED),
            };
            check_snapshot(&mut fresh, expected).await;
            assert!(connection.is_ended());
        }
        "ttl" | "persistent" | "noinfo" | "boundary" | "to-empty" | "from-empty" => {
            assert_eq!(outcome, Applied);
            assert!(!connection.is_ended());
            check_snapshot(&mut connection, Some(replacement)).await;
        }
        _ => panic!("Unknown case"),
    }
}
