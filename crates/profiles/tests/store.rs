use datastratum_core::{ProfileEnvironment, ProfileFields, ProfileStorage, SshSettings};
use datastratum_credentials::{CredentialRef, CredentialVault, SecretValue};
use datastratum_profiles::{Error, ProfileStore, fingerprint, same_credential_target, validate};
use rusqlite::Connection;
use std::fs;
use std::sync::{Arc, Barrier};
use uuid::Uuid;

fn fields() -> ProfileFields {
    ProfileFields {
        name: "Commerce staging".into(),
        environment: ProfileEnvironment::Staging,
        host: "db.example.invalid".into(),
        port: 5432,
        database: "quoted Database".into(),
        username: "database reader".into(),
        storage: ProfileStorage::Native,
        transport: None,
        authentication: None,
        credential_scope: None,
        ssh: None,
        mongo: None,
        key: None,
        mysql: None,
        sqlserver: None,
    }
}

fn native_ref() -> CredentialRef {
    format!("native:{}", Uuid::new_v4()).parse().unwrap()
}

fn route() -> SshSettings {
    SshSettings {
        host: "bastion.example.invalid".into(),
        port: 22,
        username: "jump".into(),
    }
}

#[test]
fn profiles_reopen_disconnected_and_list_by_bounded_exclusive_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private").join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let mut ids = vec![];
    for i in 0..105 {
        let mut settings = fields();
        settings.name = format!("Profile {i}");
        ids.push(store.save(None, settings, None).unwrap().profile.id);
    }
    let principal = native_ref();
    let original = store.save(None, fields(), Some(principal)).unwrap().profile;
    ids.push(original.id);
    drop(store);
    let reopened = ProfileStore::open(&path).unwrap();
    let saved = reopened.get(original.id).unwrap();
    assert_eq!(saved.revision, 1);
    assert_eq!(saved.fields, fields());
    assert_eq!(saved.credential, Some(principal));
    assert!(matches!(reopened.list(None, 0), Err(Error::InvalidLimit)));
    assert!(matches!(reopened.list(None, 101), Err(Error::InvalidLimit)));
    let first = reopened.list(None, 100).unwrap();
    let second = reopened.list(Some(first.last().unwrap().id), 100).unwrap();
    assert_eq!((first.len(), second.len()), (100, 6));
    ids.sort();
    assert_eq!(
        first
            .iter()
            .chain(&second)
            .map(|p| p.id)
            .collect::<Vec<_>>(),
        ids
    );
}

#[test]
fn two_concurrent_writers_advance_one_revision_and_initialize_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let start = Arc::new(Barrier::new(2));
    let created: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let (path, start) = (path.clone(), start.clone());
                scope.spawn(move || {
                    start.wait();
                    ProfileStore::open(&path)
                        .unwrap()
                        .save(None, fields(), None)
                        .unwrap()
                        .profile
                        .id
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let id = created[0];
    let outcomes: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..2)
            .map(|worker| {
                let (path, start) = (path.clone(), start.clone());
                scope.spawn(move || {
                    let mut store = ProfileStore::open(&path).unwrap();
                    let original = store.get(id).unwrap();
                    let mut modified = original.fields;
                    modified.name = format!("Edited by {worker}");
                    start.wait();
                    store.save(Some((id, original.revision)), modified, None)
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .filter(|r| matches!(r, Err(Error::RevisionConflict)))
            .count(),
        1
    );
    let store = ProfileStore::open(&path).unwrap();
    assert_eq!(store.get(id).unwrap().revision, 2);
    assert_eq!(store.list(None, 100).unwrap().len(), 2);
}

#[test]
fn a_credential_is_bound_to_its_target_and_retirement_is_durable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let old = native_ref();
    let original = store.save(None, fields(), Some(old)).unwrap().profile;
    let mut renamed = original.fields.clone();
    renamed.name = "New label".into();
    renamed.environment = ProfileEnvironment::Development;
    renamed.host = "DB.EXAMPLE.INVALID".into();
    renamed.database = "other".into();
    let metadata = store
        .save(Some((original.id, 1)), renamed.clone(), None)
        .unwrap();
    assert_eq!(
        (metadata.profile.credential, metadata.retired_credential),
        (Some(old), None)
    );
    assert!(matches!(
        store.save(None, fields(), Some(old)),
        Err(Error::CredentialInUse)
    ));
    for n in 0..6 {
        let mut changed = renamed.clone();
        match n {
            0 => changed.port += 1,
            1 => changed.host = "other.invalid".into(),
            2 => changed.transport = Some(datastratum_core::ProfileTransport::Plain),
            3 => changed.username.push('2'),
            4 => changed.ssh = Some(route()),
            _ => changed.storage = ProfileStorage::Session,
        }
        assert!(!same_credential_target(&renamed, &changed));
        assert!(matches!(
            store.save(Some((original.id, 2)), changed, Some(old)),
            Err(Error::CredentialTarget)
        ));
    }
    let mut changed = renamed;
    changed.ssh = Some(route());
    let cleared = store.save(Some((original.id, 2)), changed, None).unwrap();
    assert_eq!(cleared.profile.credential, None);
    assert_eq!(cleared.retired_credential, Some(old));
    drop(store);
    let mut reopened = ProfileStore::open(&path).unwrap();
    assert_eq!(reopened.pending_native_cleanup(10).unwrap(), [old]);
    reopened.mark_native_removed(old).unwrap();
    reopened.mark_native_removed(old).unwrap();
    assert!(reopened.pending_native_cleanup(10).unwrap().is_empty());
    assert!(matches!(
        reopened.save(None, fields(), Some(old)),
        Err(Error::CredentialInUse)
    ));
    let first = reopened
        .save(None, fields(), Some(native_ref()))
        .unwrap()
        .profile;
    let rotated = reopened
        .save(
            Some((first.id, first.revision)),
            fields(),
            Some(native_ref()),
        )
        .unwrap();
    assert_eq!(rotated.retired_credential, first.credential);
    assert_eq!(
        reopened.pending_native_cleanup(10).unwrap(),
        [first.credential.unwrap()]
    );
}

#[test]
fn session_refs_and_secrets_never_enter_the_profile_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let vault = CredentialVault::session_only();
    let secret = format!("synthetic-test-credential-{}", Uuid::new_v4());
    let local = vault
        .create(&SecretValue::new(secret.as_bytes().to_vec()))
        .unwrap();
    let mut settings = fields();
    settings.storage = ProfileStorage::Session;
    assert!(matches!(
        store.save(None, fields(), Some(local)),
        Err(Error::CredentialTarget)
    ));
    let saved = store
        .save(None, settings.clone(), Some(local))
        .unwrap()
        .profile;
    assert_eq!(store.get(saved.id).unwrap().credential, Some(local));
    assert_eq!(store.list(None, 1).unwrap()[0].credential, Some(local));
    assert!(matches!(
        store.save(None, settings.clone(), Some(local)),
        Err(Error::CredentialInUse)
    ));
    let mut second = ProfileStore::open(&path).unwrap();
    assert_eq!(second.get(saved.id).unwrap().credential, None);
    settings.username.push('2');
    second.save(Some((saved.id, 1)), settings, None).unwrap();
    assert_eq!(store.get(saved.id).unwrap().credential, None);
    drop((store, second));
    let bytes = fs::read(&path).unwrap();
    for value in [secret, local.to_string()] {
        assert!(!bytes.windows(value.len()).any(|b| b == value.as_bytes()));
    }
    let reopened = ProfileStore::open(&path).unwrap();
    assert_eq!(reopened.get(saved.id).unwrap().credential, None);
    assert!(reopened.pending_native_cleanup(10).unwrap().is_empty());
}

#[test]
fn settings_reject_connection_strings_and_allow_quoted_postgres_names_and_ipv6() {
    for index in 0..5 {
        let mut input = fields();
        match index {
            0 => input.host = "postgresql://someone:synthetic@host/db".into(),
            1 => input.username = "password = 'synthetic'".into(),
            2 => input.database = "postgresql://name:synthetic@target".into(),
            3 => input.name = "dbname=db password=synthetic".into(),
            _ => {
                input.ssh = Some(SshSettings {
                    username: "jump\nuser".into(),
                    ..route()
                })
            }
        }
        let error = validate(&input).unwrap_err();
        assert!(!format!("{error:?} {error}").contains("synthetic"));
    }
    for invalid in [
        "-oSomething",
        "user@host",
        "host:5432",
        "999.0.0.1",
        "a..b",
        "/tmp/socket",
    ] {
        assert!(
            validate(&ProfileFields {
                host: invalid.into(),
                ..fields()
            })
            .is_err()
        );
    }
    let v6 = ProfileFields {
        host: "[::1]".into(),
        database: "orders \"test\"".into(),
        ..fields()
    };
    assert!(validate(&v6).is_ok());
    assert!(same_credential_target(
        &v6,
        &ProfileFields {
            host: "0:0:0:0:0:0:0:1".into(),
            ..v6.clone()
        }
    ));
}

#[test]
fn fingerprints_match_openssh_and_pins_are_immutable_per_host_and_port() {
    let record = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f";
    let expected = "SHA256:ZkAslGjFiUHdGf/WUL8rQvkib4PTvQatUV0OUQSncCA";
    assert_eq!(fingerprint(record).unwrap(), expected);
    let other = format!("{}A", &record[..record.len() - 1]);
    for invalid in [
        "ssh-ed25519 AA==",
        "ssh-rsa abc",
        &format!("{record} comment"),
        &record.replace("AAAAI", "AAAAC"),
    ] {
        assert!(matches!(fingerprint(invalid), Err(Error::InvalidKey)));
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let host = "jump.example.invalid";
    assert!(matches!(
        store.compare_install_key(host, 22, record, "bad"),
        Err(Error::FingerprintMismatch)
    ));
    assert!(store.pinned_key(host, 22).unwrap().is_none());
    store
        .compare_install_key(host, 22, record, expected)
        .unwrap();
    store
        .compare_install_key("JUMP.EXAMPLE.INVALID", 22, record, expected)
        .unwrap();
    let other_fingerprint = fingerprint(&other).unwrap();
    assert!(matches!(
        store.compare_install_key(host, 22, &other, &other_fingerprint),
        Err(Error::KeyMismatch)
    ));
    store
        .compare_install_key(host, 2222, &other, &other_fingerprint)
        .unwrap();
    drop(store);
    let reopened = ProfileStore::open(&path).unwrap();
    assert_eq!(
        reopened.pinned_key(host, 22).unwrap().as_deref(),
        Some(record)
    );
    assert_eq!(
        reopened.pinned_key(host, 2222).unwrap().as_ref(),
        Some(&other)
    );
    assert!(reopened.pinned_key("other.invalid", 22).unwrap().is_none());
    assert!(
        reopened
            .pinned_key("jump.example.invalid.", 22)
            .unwrap()
            .is_none()
    );
}

#[test]
fn unknown_files_are_unchanged_and_version_one_settings_upgrade_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let unrelated = dir.path().join("other.sqlite");
    Connection::open(&unrelated)
        .unwrap()
        .execute("CREATE TABLE private(id INTEGER)", [])
        .unwrap();
    let empty = dir.path().join("empty.sqlite");
    fs::write(&empty, []).unwrap();
    for file in [&unrelated, &empty] {
        let before = fs::read(file).unwrap();
        assert!(matches!(
            ProfileStore::open(file),
            Err(Error::WrongDatabase)
        ));
        assert_eq!(fs::read(file).unwrap(), before);
    }
    let path = dir.path().join("profiles.sqlite");
    let id = ProfileStore::open(&path)
        .unwrap()
        .save(None, fields(), None)
        .unwrap()
        .profile
        .id;
    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        "DROP TRIGGER immutable_profile_engine; DROP TABLE direct_profile; ALTER TABLE server_profile DROP COLUMN engine;
        ALTER TABLE server_profile DROP COLUMN transport; ALTER TABLE server_profile DROP COLUMN authentication;
        ALTER TABLE server_profile DROP COLUMN credential_scope;
         ALTER TABLE server_profile RENAME TO profile; DROP TABLE reserved_native; PRAGMA user_version=1;",
    )
    .unwrap();
    drop(old);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let mut reopened = ProfileStore::open(&path).unwrap();
    assert_eq!(reopened.get(id).unwrap().revision, 1);
    assert!(reopened.reserve_native().is_ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let future = Connection::open(&path).unwrap();
    future.pragma_update(None, "user_version", 99).unwrap();
    drop(future);
    assert!(matches!(
        ProfileStore::open(&path),
        Err(Error::UnsupportedVersion)
    ));
}

#[test]
fn a_failed_profile_update_rolls_back_retirement_and_preserves_the_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let original = native_ref();
    let profile = store.save(None, fields(), Some(original)).unwrap().profile;
    let next = store.reserve_native().unwrap();
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_update BEFORE UPDATE ON server_profile
        BEGIN SELECT RAISE(ABORT,'synthetic storage failure'); END;",
    )
    .unwrap();
    assert!(matches!(
        store.save_reserved(Some((profile.id, 1)), fields(), &next),
        Err(Error::Storage)
    ));
    let kept = store.get(profile.id).unwrap();
    assert_eq!((kept.revision, kept.credential), (1, Some(original)));
    assert!(store.pending_native_cleanup(10).unwrap().is_empty());
    db.execute_batch("DROP TRIGGER fail_update").unwrap();
    let saved = store
        .save_reserved(Some((profile.id, 1)), fields(), &next)
        .unwrap();
    assert_eq!(saved.profile.credential, Some(next.reference()));
    assert_eq!(store.pending_native_cleanup(10).unwrap(), [original]);
}

#[test]
fn removing_a_saved_profile_requires_its_revision_and_retires_the_native_reference() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private").join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let reference = native_ref();
    let profile = store.save(None, fields(), Some(reference)).unwrap().profile;
    let mut renamed = profile.fields.clone();
    renamed.name = "Renamed staging".into();
    let saved = store
        .save(Some((profile.id, profile.revision)), renamed.clone(), None)
        .unwrap();
    assert_eq!(saved.profile.fields, renamed);
    assert_eq!(saved.profile.credential, Some(reference));
    assert_eq!(saved.retired_credential, None);
    assert!(matches!(
        store.remove((profile.id, profile.revision)),
        Err(Error::RevisionConflict)
    ));
    assert!(store.pending_native_cleanup(10).unwrap().is_empty());
    assert_eq!(
        store.remove((profile.id, saved.profile.revision)).unwrap(),
        Some(reference)
    );
    drop(store);

    let mut reopened = ProfileStore::open(&path).unwrap();
    assert!(matches!(reopened.get(profile.id), Err(Error::NotFound)));
    assert_eq!(
        reopened.pending_native_cleanup(10).unwrap(),
        vec![reference]
    );
    reopened.mark_native_removed(reference).unwrap();
    assert!(reopened.pending_native_cleanup(10).unwrap().is_empty());
    assert!(matches!(
        reopened.save(None, fields(), Some(reference)),
        Err(Error::CredentialInUse)
    ));
}
