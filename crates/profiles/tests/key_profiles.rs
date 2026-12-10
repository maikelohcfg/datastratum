use datastratum_core::{
    KeyProfileEngine, KeyProfileSettings, MongoProfileSettings, ProfileEnvironment, ProfileFields,
    ProfileStorage, SshSettings,
};
use datastratum_profiles::{
    Error, ProfileStore, SelectedCa, logical_database, same_credential_target, validate,
};
use rusqlite::Connection;

const PEM: &[u8] = include_bytes!("fixtures/mongo-ca.pem");

fn fields(engine: KeyProfileEngine) -> ProfileFields {
    ProfileFields {
        name: "Fixture cache".into(),
        environment: ProfileEnvironment::Development,
        host: "cache.example.invalid".into(),
        port: 6379,
        database: "3".into(),
        username: "reader".into(),
        storage: ProfileStorage::Native,
        transport: None,
        authentication: None,
        credential_scope: None,
        ssh: None,
        mongo: None,
        key: Some(KeyProfileSettings { engine, ca: None }),
        mysql: None,
        sqlserver: None,
    }
}

#[test]
fn only_standalone_settings_and_canonical_database_indices_are_accepted() {
    let mut f = fields(KeyProfileEngine::Valkey);
    for (input, value) in [("0", 0), ("3", 3), ("2147483647", i32::MAX as u32)] {
        f.database = input.into();
        assert_eq!(logical_database(input), Ok(value));
        validate(&f).unwrap();
    }
    f.database.clear();
    assert!(logical_database(&f.database).is_err());
    assert_eq!(f.initial_database(), "0");
    validate(&f).unwrap();
    for invalid in [
        "-1",
        "+1",
        "00",
        "01",
        " 2",
        "2 ",
        "2.0",
        "２",
        "2147483648",
        "10000000000",
    ] {
        f.database = invalid.into();
        assert!(logical_database(invalid).is_err());
        assert!(validate(&f).is_err());
    }
    f.database = "0".into();
    f.username = "a".repeat(255);
    validate(&f).unwrap();
    f.username.push('b');
    assert!(validate(&f).is_err());
    f.username = "reader".into();
    f.mongo = Some(MongoProfileSettings::default());
    assert!(validate(&f).is_err());
    assert!(!same_credential_target(&f, &f));
    f.mongo = None;
    f.ssh = Some(SshSettings {
        host: "jump.invalid".into(),
        port: 22,
        username: "tunnel".into(),
    });
    validate(&f).unwrap();
    assert!(same_credential_target(&f, &f));
    f.ssh.as_mut().unwrap().username = "-oProxyCommand=x".into();
    assert!(validate(&f).is_err());
}

#[test]
fn both_engines_reopen_with_their_own_trust_and_credential_target() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let selected = SelectedCa::from_bytes("ca.pem", PEM.to_vec()).unwrap();
    let renamed = SelectedCa::from_bytes("same-root.pem", PEM.to_vec()).unwrap();
    for (engine, other) in [
        (KeyProfileEngine::Redis, KeyProfileEngine::Valkey),
        (KeyProfileEngine::Valkey, KeyProfileEngine::Redis),
    ] {
        let mut f = fields(engine);
        f.key.as_mut().unwrap().ca = Some(selected.identity().clone());
        assert_eq!(
            store.save(None, f.clone(), None).unwrap_err(),
            Error::CaMismatch
        );
        let reservation = store.reserve_native().unwrap();
        let reference = reservation.reference();
        let saved = store
            .save_reserved_with_ca(None, f.clone(), &reservation, Some(&selected))
            .unwrap()
            .profile;
        drop(reservation);
        let owner = (saved.id, saved.revision);
        let mut reopened = ProfileStore::open(&path).unwrap();
        assert_eq!(reopened.get(saved.id).unwrap().fields, f);
        assert_eq!(
            reopened.adopted_native(reference).unwrap().unwrap().id,
            saved.id
        );
        assert_eq!(reopened.selected_ca(owner).unwrap().unwrap().bytes(), PEM);
        let mut wrong_engine = f.clone();
        wrong_engine.key.as_mut().unwrap().engine = other;
        assert!(!same_credential_target(&f, &wrong_engine));
        assert_eq!(
            store.save(Some(owner), wrong_engine, None).unwrap_err(),
            Error::EngineMismatch
        );
        let mut labels = f.clone();
        labels.name = "New label".into();
        labels.environment = ProfileEnvironment::Production;
        labels.key.as_mut().unwrap().ca = Some(renamed.identity().clone());
        assert!(same_credential_target(&labels, &f));
        assert_eq!(
            store.save(Some(owner), labels.clone(), None).unwrap_err(),
            Error::CaMismatch
        );
        let next = reopened
            .save_with_ca(Some(owner), labels.clone(), None, Some(&renamed))
            .unwrap()
            .profile;
        assert_eq!(next.credential, Some(reference));
        let current = (next.id, next.revision);
        assert_eq!(
            store.save(Some(owner), f, None).unwrap_err(),
            Error::RevisionConflict
        );
        assert!(matches!(
            store.selected_ca(owner),
            Err(Error::RevisionConflict)
        ));
        let mut db_changed = labels.clone();
        db_changed.database = "0".into();
        let retained = store
            .save(Some(current), db_changed, Some(reference))
            .unwrap();
        assert_eq!(retained.profile.credential, Some(reference));
        assert!(retained.retired_credential.is_none());
        let owner = (retained.profile.id, retained.profile.revision);
        let mut trust_changed = retained.profile.fields;
        trust_changed.key.as_mut().unwrap().ca = None;
        assert_eq!(
            store
                .save(Some(owner), trust_changed.clone(), Some(reference))
                .unwrap_err(),
            Error::CredentialTarget
        );
        let detached = store.save(Some(owner), trust_changed, None).unwrap();
        assert!(detached.profile.credential.is_none());
        assert_eq!(detached.retired_credential, Some(reference));
        assert!(
            store
                .pending_native_cleanup(10)
                .unwrap()
                .contains(&reference)
        );
    }
}

#[test]
fn mixed_persisted_engine_settings_do_not_resolve_to_a_credential_or_authority() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let r = store.reserve_native().unwrap();
    let p = store
        .save_reserved(None, fields(KeyProfileEngine::Redis), &r)
        .unwrap()
        .profile;
    let db = Connection::open(&path).unwrap();
    assert!(
        db.execute(
            "UPDATE server_profile SET engine='valkey' WHERE id=?1",
            [p.id.to_string()]
        )
        .is_err()
    );
    db.execute(
        "UPDATE direct_profile SET auth_database='admin' WHERE profile_id=?1",
        [p.id.to_string()],
    )
    .unwrap();
    assert!(matches!(store.get(p.id), Err(Error::Corrupt)));
    assert!(matches!(store.list(None, 10), Err(Error::Corrupt)));
    assert!(matches!(
        store.adopted_native(r.reference()),
        Err(Error::Corrupt)
    ));
    assert!(matches!(
        store.selected_ca((p.id, p.revision)),
        Err(Error::Corrupt)
    ));
}
