use datastratum_core::{
    KeyProfileEngine, KeyProfileSettings, MongoProfileSettings, MysqlProfileEngine,
    MysqlProfileSettings, ProfileEnvironment, ProfileFields, ProfileStorage, SshSettings,
};
use datastratum_profiles::{
    Error, ProfileStore, SelectedCa, same_credential_target, validate, validate_transport,
};
use rusqlite::Connection;

const CA: &[u8] = include_bytes!("fixtures/mongo-ca.pem");

fn fields(engine: MysqlProfileEngine) -> ProfileFields {
    ProfileFields {
        name: "Reporting".into(),
        environment: ProfileEnvironment::Staging,
        host: "Db.Example.invalid".into(),
        port: 3306,
        database: "sales-月".into(),
        username: "analytic reader".into(),
        storage: ProfileStorage::Native,
        transport: None,
        authentication: None,
        credential_scope: None,
        ssh: None,
        mongo: None,
        key: None,
        mysql: Some(MysqlProfileSettings { engine, ca: None }),
        sqlserver: None,
    }
}

#[test]
fn each_family_accepts_its_character_limits_and_only_direct_tls() {
    for (engine, max_user) in [
        (MysqlProfileEngine::Mysql, 32),
        (MysqlProfileEngine::Mariadb, 128),
    ] {
        let mut source = fields(engine);
        source.database = "月".repeat(64);
        source.username = "é".repeat(max_user);
        validate(&source).unwrap();
        let mut invalid = source.clone();
        invalid.username.push('a');
        assert_eq!(
            validate(&invalid),
            Err(Error::InvalidField("database user"))
        );
        invalid = source.clone();
        invalid.database.push('月');
        assert_eq!(
            validate(&invalid),
            Err(Error::InvalidField("database name"))
        );
        for invalid in [
            ProfileFields {
                mongo: Some(MongoProfileSettings::default()),
                ..source.clone()
            },
            ProfileFields {
                key: Some(KeyProfileSettings {
                    engine: KeyProfileEngine::Redis,
                    ca: None,
                }),
                ..source.clone()
            },
        ] {
            assert!(validate_transport(&invalid).is_err());
            assert!(!same_credential_target(&invalid, &invalid));
        }
        let routed = ProfileFields {
            ssh: Some(SshSettings {
                host: "jump.invalid".into(),
                port: 22,
                username: "tunnel".into(),
            }),
            ..source.clone()
        };
        validate_transport(&routed).unwrap();
        assert!(same_credential_target(&routed, &routed));
        assert!(!same_credential_target(&routed, &source));
    }
}

#[test]
fn configured_family_database_login_endpoint_and_trust_bind_the_saved_reference() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let selected = SelectedCa::from_bytes("office.pem", CA.to_vec()).unwrap();
    for (engine, other) in [
        (MysqlProfileEngine::Mysql, MysqlProfileEngine::Mariadb),
        (MysqlProfileEngine::Mariadb, MysqlProfileEngine::Mysql),
    ] {
        let mut f = fields(engine);
        f.mysql.as_mut().unwrap().ca = Some(selected.identity().clone());
        let reservation = store.reserve_native().unwrap();
        let reference = reservation.reference();
        assert_eq!(
            store
                .save_reserved(None, f.clone(), &reservation)
                .unwrap_err(),
            Error::CaMismatch
        );
        let saved = store
            .save_reserved_with_ca(None, f.clone(), &reservation, Some(&selected))
            .unwrap()
            .profile;
        drop(reservation);
        let owner = (saved.id, saved.revision);
        let mut second = ProfileStore::open(&path).unwrap();
        let restored = second.adopted_native(reference).unwrap().unwrap();
        assert_eq!(
            (restored.id, restored.revision, restored.fields),
            (saved.id, 1, f.clone())
        );
        assert_eq!(second.selected_ca(owner).unwrap().unwrap().bytes(), CA);

        let mut other_family = f.clone();
        other_family.mysql.as_mut().unwrap().engine = other;
        assert!(!same_credential_target(&f, &other_family));
        assert_eq!(
            second
                .save(Some(owner), other_family, Some(reference))
                .unwrap_err(),
            Error::EngineMismatch
        );
        let mut public_roots = f.clone();
        public_roots.mysql.as_mut().unwrap().ca = None;
        for changed in [
            ProfileFields {
                username: "reader".into(),
                ..f.clone()
            },
            ProfileFields {
                host: "db.example.invalid.".into(),
                ..f.clone()
            },
            ProfileFields {
                port: 3307,
                ..f.clone()
            },
            ProfileFields {
                storage: ProfileStorage::Session,
                ..f.clone()
            },
            public_roots.clone(),
        ] {
            assert!(!same_credential_target(&f, &changed));
            assert_eq!(
                second
                    .save(Some(owner), changed, Some(reference))
                    .unwrap_err(),
                Error::CredentialTarget
            );
        }
        let labels = ProfileFields {
            name: "Renamed".into(),
            database: "Sales-月".into(),
            host: "db.example.invalid".into(),
            ..f.clone()
        };
        let updated = second.save(Some(owner), labels, None).unwrap().profile;
        assert_eq!((updated.revision, updated.credential), (2, Some(reference)));
        let replacement = store.reserve_native().unwrap();
        assert_eq!(
            store
                .save_reserved(Some(owner), f, &replacement)
                .unwrap_err(),
            Error::RevisionConflict
        );
        assert!(
            second
                .adopted_native(replacement.reference())
                .unwrap()
                .is_none()
        );
        store.discard_unwritten(&replacement).unwrap();
        drop(replacement);
        assert!(matches!(
            store.selected_ca(owner),
            Err(Error::RevisionConflict)
        ));
        let detached = store.save(Some((saved.id, 2)), public_roots, None).unwrap();
        assert_eq!(
            (detached.profile.credential, detached.retired_credential),
            (None, Some(reference))
        );
        assert!(
            store
                .pending_native_cleanup(10)
                .unwrap()
                .contains(&reference)
        );
    }
}

#[test]
fn damaged_direct_metadata_cannot_return_a_reference_or_trust_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let reservation = store.reserve_native().unwrap();
    let f = fields(MysqlProfileEngine::Mariadb);
    let profile = store.save_reserved(None, f, &reservation).unwrap().profile;
    let other = Connection::open(&path).unwrap();
    // A bastion route is valid for every network engine.
    other.execute(
        "UPDATE server_profile SET ssh_host='jump.invalid',ssh_port=22,ssh_user='tunnel' WHERE id=?1",
        [profile.id.to_string()],
    ).unwrap();
    assert_eq!(store.get(profile.id).unwrap().fields.ssh.unwrap().port, 22);
    other
        .execute(
            "UPDATE server_profile SET ssh_host=NULL,ssh_port=NULL,ssh_user=NULL WHERE id=?1",
            [profile.id.to_string()],
        )
        .unwrap();
    // A MongoDB-only authentication database is not valid MariaDB metadata.
    other
        .execute(
            "UPDATE direct_profile SET auth_database='admin' WHERE profile_id=?1",
            [profile.id.to_string()],
        )
        .unwrap();
    assert!(matches!(store.get(profile.id), Err(Error::Corrupt)));
    assert!(matches!(
        store.selected_ca((profile.id, 1)),
        Err(Error::Corrupt)
    ));
    other
        .execute(
            "UPDATE direct_profile SET auth_database=NULL WHERE profile_id=?1",
            [profile.id.to_string()],
        )
        .unwrap();
    assert!(
        other
            .execute(
                "UPDATE server_profile SET engine='mysql' WHERE id=?1",
                [profile.id.to_string()]
            )
            .is_err()
    );
    other
        .execute(
            "UPDATE direct_profile SET auth_database='admin' WHERE profile_id=?1",
            [profile.id.to_string()],
        )
        .unwrap();
    assert!(matches!(store.get(profile.id), Err(Error::Corrupt)));
    assert!(matches!(
        store.adopted_native(reservation.reference()),
        Err(Error::Corrupt)
    ));
    assert!(matches!(
        store.selected_ca((profile.id, 1)),
        Err(Error::Corrupt)
    ));
    other
        .execute(
            "DELETE FROM direct_profile WHERE profile_id=?1",
            [profile.id.to_string()],
        )
        .unwrap();
    assert!(matches!(store.get(profile.id), Err(Error::Corrupt)));
    assert!(matches!(
        store.selected_ca((profile.id, 1)),
        Err(Error::Corrupt)
    ));
}
