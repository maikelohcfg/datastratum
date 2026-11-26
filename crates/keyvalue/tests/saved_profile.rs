use datastratum_core::{KeyScanEnd, KeyStringPreview};
use datastratum_keyvalue::{Error, KeyConnection, KeyEngine};
use std::{collections::BTreeSet, env, fs, path::PathBuf};
use zeroize::Zeroizing;

const SHARED: &[u8] = b"profile:logical:\x00\xff";
const ONLY_THREE: &[u8] = b"profile:only:3";

async fn check_db_three(connection: &mut KeyConnection) {
    assert_eq!(connection.database(), 3);
    let mut scan = connection.scan().await.unwrap();
    let mut keys = BTreeSet::new();
    loop {
        let batch = scan.next().await.unwrap();
        keys.extend(batch.keys);
        match batch.end {
            KeyScanEnd::Complete => break,
            KeyScanEnd::More => (),
            _ => panic!("Unexpected truncation of a two-key fixture"),
        }
    }
    assert_eq!(keys, BTreeSet::from([SHARED.to_vec(), ONLY_THREE.to_vec()]));
    let record = connection.inspect(SHARED).await.unwrap();
    assert_eq!(
        record.value,
        KeyStringPreview::Bytes {
            bytes: b"\x00\xffthree\r\n".to_vec(),
            more: false
        }
    );
}

#[tokio::test]
#[ignore = "requires scripts/check-key-profile-native.py and its disposable TLS ACL fixture"]
async fn native_saved_key_profile() {
    let engine = match env::var("DS_PROFILE_ENGINE").unwrap().as_str() {
        "redis" => KeyEngine::Redis,
        "valkey" => KeyEngine::Valkey,
        _ => panic!("Unknown fixture engine"),
    };
    let root = PathBuf::from(env::var_os("DS_PROFILE_ROOT").unwrap());
    let case = env::var("DS_PROFILE_CASE").unwrap();
    let case = case.as_str();
    let configured_engine = match (case, engine) {
        ("wrong-engine", KeyEngine::Redis) => KeyEngine::Valkey,
        ("wrong-engine", KeyEngine::Valkey) => KeyEngine::Redis,
        _ => engine,
    };
    let user = match case {
        "test-zero" => "probe_zero",
        "test-three" => "probe_three",
        "noinfo-three" => "noinfo",
        "select-denied" => "denyscan",
        _ => "reader",
    };
    let mut password = Zeroizing::new(fs::read(root.join(user)).unwrap());
    if !user.starts_with("probe_") {
        // Existing fixture credentials use exactly one file separator.
        assert_eq!(password.pop(), Some(b'\n'));
    }
    if case == "wrong-password" {
        password.push(0);
    }
    let imported = root.join("profile-ca.pem");
    let ca = match case {
        "public-roots" => None,
        "wrong-ca" => Some(fs::read(root.join("unrelated.crt")).unwrap()),
        "verified-three" => Some(fs::read(&imported).unwrap()),
        _ => Some(fs::read(root.join("ca.crt")).unwrap()),
    };
    let host = if case == "wrong-host" {
        "localhost"
    } else {
        "127.0.0.1"
    };
    let port = env::var("DS_PROFILE_PORT").unwrap().parse().unwrap();
    let database = match case {
        "test-zero" => 0,
        "out-of-range" => i32::MAX as u32,
        "invalid-index" => i32::MAX as u32 + 1,
        _ => 3,
    };
    let result = KeyConnection::from_profile(
        configured_engine,
        host.to_owned(),
        port,
        format!("ds_{user}"),
        &password,
        database,
        ca.as_deref(),
    )
    .await;
    drop(password);
    drop(ca);
    let expected_error = match case {
        "wrong-ca" | "wrong-host" | "public-roots" => Some(Error::Tls),
        "wrong-engine" => Some(Error::EngineMismatch),
        "wrong-password" => Some(Error::Server {
            command: "AUTH",
            code: "WRONGPASS".into(),
        }),
        "select-denied" => Some(Error::Server {
            command: "SELECT",
            code: "NOPERM".into(),
        }),
        "out-of-range" => Some(Error::Server {
            command: "SELECT",
            code: "ERR".into(),
        }),
        "invalid-index" => Some(Error::Setting("logical database")),
        _ => None,
    };
    if let Some(error) = expected_error {
        assert_eq!(result.err(), Some(error));
        return;
    }
    let mut connection = result.unwrap();
    assert_eq!(connection.engine(), engine);
    assert_eq!(connection.host(), host);
    assert_eq!(connection.port(), port);
    assert_eq!(connection.username(), format!("ds_{user}"));
    assert_eq!(connection.database(), database);
    let verified = case != "noinfo-three";
    let version = env::var("DS_PROFILE_VERSION").unwrap();
    assert_eq!(connection.identity_verified(), verified);
    assert_eq!(connection.version(), verified.then_some(version.as_str()));
    match case {
        "test-zero" | "test-three" => return,
        "verified-three" => fs::remove_file(imported).unwrap(),
        "noinfo-three" => (),
        _ => panic!("Unknown fixture case"),
    }
    check_db_three(&mut connection).await;
    let mut reopened = connection.reopen().await.unwrap();
    assert!(connection.is_ended());
    assert_eq!(reopened.version(), verified.then_some(version.as_str()));
    check_db_three(&mut reopened).await;
}
