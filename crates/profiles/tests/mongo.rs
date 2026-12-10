use datastratum_core::{
    MongoProfileSettings, ProfileCaIdentity, ProfileEnvironment, ProfileFields, ProfileStorage,
    SshSettings,
};
use datastratum_credentials::CredentialRef;
use datastratum_profiles::{
    Error, MAX_CA_BYTES, ProfileStore, SelectedCa, same_credential_target, validate,
};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::fs;
use uuid::Uuid;

const PEM: &[u8] = include_bytes!("fixtures/mongo-ca.pem");

fn settings() -> ProfileFields {
    ProfileFields {
        name: "Fixture".into(),
        environment: ProfileEnvironment::Development,
        host: "db.example.invalid".into(),
        port: 27017,
        database: "orders".into(),
        username: "reader".into(),
        storage: ProfileStorage::Native,
        transport: None,
        authentication: None,
        credential_scope: None,
        ssh: None,
        mongo: Some(MongoProfileSettings::default()),
        key: None,
        mysql: None,
        sqlserver: None,
    }
}

#[test]
fn capture_is_bounded_strict_and_owns_the_exact_file_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fixture.pem");
    let crlf = std::str::from_utf8(PEM)
        .unwrap()
        .replace('\n', "\r\n")
        .into_bytes();
    fs::write(&file, &crlf).unwrap();
    let selected = SelectedCa::read(&file).unwrap();
    fs::write(&file, b"changed").unwrap();
    assert_eq!(selected.bytes(), crlf);
    assert_eq!(
        selected.identity().sha256,
        format!("{:x}", Sha256::digest(&crlf))
    );
    assert_ne!(
        selected.identity().sha256,
        SelectedCa::from_bytes("fixture.pem", PEM.to_vec())
            .unwrap()
            .identity()
            .sha256
    );

    let key = b"-----BEGIN PRIVATE KEY-----\nPRIVATE MARKER\n-----END PRIVATE KEY-----\n";
    assert!(SelectedCa::from_bytes("bundle.pem", [PEM, PEM].concat()).is_ok());
    for bad in [
        vec![],
        vec![b' '; MAX_CA_BYTES + 1],
        [PEM, key].concat(),
        [key, PEM].concat(),
        [PEM, b"extraneous text"].concat(),
        b"-----BEGIN CERTIFICATE-----\nUEFTUw==\n-----END CERTIFICATE-----\n".to_vec(),
        b"-----BEGIN CERTIFICATE-----\ninvalid".to_vec(),
    ] {
        assert!(matches!(
            SelectedCa::from_bytes("bundle.pem", bad),
            Err(Error::InvalidCa)
        ));
    }
    for name in ["../ca.pem", "a\\b", "x\u{202e}pem", ""] {
        assert!(SelectedCa::from_bytes(name, PEM.to_vec()).is_err());
    }
    assert!(SelectedCa::read(dir.path()).is_err());
}

#[test]
fn selected_ca_and_reserved_credential_move_in_one_revision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let ca = SelectedCa::from_bytes("authority.pem", PEM.to_vec()).unwrap();
    let mut fields = settings();
    fields.mongo.as_mut().unwrap().ca = Some(ca.identity().clone());
    assert_eq!(
        store.save(None, fields.clone(), None).unwrap_err(),
        Error::CaMismatch
    );

    let res = store.reserve_native().unwrap();
    let reference = res.reference();
    let original = store
        .save_reserved_with_ca(None, fields.clone(), &res, Some(&ca))
        .unwrap()
        .profile;
    let owner = (original.id, original.revision);
    assert_eq!(original.credential, Some(reference));
    drop(res);
    drop(store);
    let mut store = ProfileStore::open(&path).unwrap();
    let mut stale = ProfileStore::open(&path).unwrap();
    assert_eq!(store.get(owner.0).unwrap().fields, fields);
    assert_eq!(store.selected_ca(owner).unwrap().unwrap().bytes(), PEM);
    // Selecting the same digest on another profile requires a new native selection.
    assert_eq!(
        store.save(None, fields.clone(), None).unwrap_err(),
        Error::CaMismatch
    );
    let mut renamed = fields.clone();
    renamed.name = "renamed".into();
    renamed.mongo.as_mut().unwrap().auth_database = Some("orders".into());
    let updated = store
        .save(Some(owner), renamed.clone(), None)
        .unwrap()
        .profile;
    assert_eq!(updated.credential, Some(reference));
    let second = (updated.id, updated.revision);
    assert_eq!(
        stale.save(Some(owner), fields, None).unwrap_err(),
        Error::RevisionConflict
    );
    assert!(matches!(
        stale.selected_ca(owner),
        Err(Error::RevisionConflict)
    ));
    let mut pg = renamed.clone();
    pg.mongo = None;
    assert_eq!(
        store.save(Some(second), pg, None).unwrap_err(),
        Error::EngineMismatch
    );

    let mut forged = renamed.clone();
    forged.mongo.as_mut().unwrap().ca.as_mut().unwrap().name = "forged label".into();
    assert_eq!(
        store.save(Some(second), forged, None).unwrap_err(),
        Error::CaMismatch
    );
    let mut cleared = renamed.clone();
    cleared.mongo.as_mut().unwrap().ca = None;
    let different_target = store.save(Some(second), cleared, None).unwrap();
    assert_eq!(different_target.retired_credential, Some(reference));
    let new_owner = (second.0, different_target.profile.revision);
    assert!(store.selected_ca(new_owner).unwrap().is_none());
    assert!(
        store
            .pending_native_cleanup(8)
            .unwrap()
            .contains(&reference)
    );
}

#[test]
fn material_rejects_corrupted_persisted_pem_even_with_a_valid_metadata_digest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let selected = SelectedCa::from_bytes("fixture.pem", PEM.to_vec()).unwrap();
    let mut f = settings();
    f.mongo.as_mut().unwrap().ca = Some(selected.identity().clone());
    let p = store
        .save_with_ca(None, f.clone(), None, Some(&selected))
        .unwrap()
        .profile;
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE direct_profile SET ca_pem=?1",
            [[PEM, b"\n"].concat()],
        )
        .unwrap();
    assert!(matches!(
        store.selected_ca((p.id, p.revision)),
        Err(Error::Corrupt)
    ));
    assert_eq!(
        store.save(Some((p.id, p.revision)), f, None).unwrap_err(),
        Error::Corrupt
    );
    assert_eq!(store.get(p.id).unwrap().revision, p.revision);
    // A damaged identity tuple must never silently downgrade a private CA to default roots.
    let damaged = Connection::open(&path).unwrap();
    damaged.execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE direct_profile SET ca_name=NULL,ca_sha256=NULL;").unwrap();
    assert!(matches!(store.get(p.id), Err(Error::Corrupt)));
    assert!(matches!(store.list(None, 1), Err(Error::Corrupt)));
    // Partial local state cannot make a Mongo credential visible to PostgreSQL.
    Connection::open(&path)
        .unwrap()
        .execute(
            "DELETE FROM direct_profile WHERE profile_id=?1",
            [p.id.to_string()],
        )
        .unwrap();
    assert!(matches!(store.get(p.id), Err(Error::Corrupt)));
    assert!(matches!(
        store.selected_ca((p.id, p.revision)),
        Err(Error::Corrupt)
    ));
    assert!(matches!(store.list(None, 1), Err(Error::Corrupt)));
}

#[test]
fn failed_trust_update_rolls_back_credential_adoption_and_can_retry_the_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut store = ProfileStore::open(&path).unwrap();
    let mut f = settings();
    let first = SelectedCa::from_bytes("original.pem", PEM.to_vec()).unwrap();
    f.mongo.as_mut().unwrap().ca = Some(first.identity().clone());
    let previous: CredentialRef = format!("native:{}", Uuid::new_v4()).parse().unwrap();
    let p = store
        .save_with_ca(None, f.clone(), Some(previous), Some(&first))
        .unwrap()
        .profile;
    let owner = (p.id, p.revision);
    let new = SelectedCa::from_bytes("replacement.pem", [PEM, b"\n"].concat()).unwrap();
    f.mongo.as_mut().unwrap().ca = Some(new.identity().clone());
    let reservation = store.reserve_native().unwrap();
    let database = Connection::open(&path).unwrap();
    database.execute_batch("CREATE TRIGGER fail_ca BEFORE INSERT ON direct_profile BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert_eq!(
        store
            .save_reserved_with_ca(Some(owner), f.clone(), &reservation, Some(&new))
            .unwrap_err(),
        Error::Storage
    );
    let kept = store.get(p.id).unwrap();
    assert_eq!(
        (kept.revision, kept.credential),
        (p.revision, Some(previous))
    );
    assert_eq!(
        store.selected_ca(owner).unwrap().unwrap().bytes(),
        first.bytes()
    );
    assert!(store.pending_native_cleanup(10).unwrap().is_empty());
    assert!(
        store
            .adopted_native(reservation.reference())
            .unwrap()
            .is_none()
    );
    database.execute_batch("DROP TRIGGER fail_ca;").unwrap();
    let recovered = store
        .save_reserved_with_ca(Some(owner), f, &reservation, Some(&new))
        .unwrap();
    assert_eq!(recovered.retired_credential, Some(previous));
    assert_eq!(recovered.profile.credential, Some(reservation.reference()));
    assert_eq!(
        store
            .selected_ca((p.id, recovered.profile.revision))
            .unwrap()
            .unwrap()
            .bytes(),
        new.bytes()
    );
}

#[test]
fn credential_targets_compare_effective_auth_source_and_exact_trust_digest() {
    let mut fields = settings();
    let mut compared = fields.clone();
    compared.host = "DB.EXAMPLE.INVALID".into();
    compared.environment = ProfileEnvironment::Production;
    compared.mongo.as_mut().unwrap().auth_database = Some("orders".into());
    assert!(same_credential_target(&fields, &compared));
    compared.mongo.as_mut().unwrap().auth_database = Some("admin".into());
    assert!(!same_credential_target(&fields, &compared));
    compared.mongo.as_mut().unwrap().auth_database = None;
    compared.mongo.as_mut().unwrap().ca = Some(ProfileCaIdentity {
        name: "a.pem".into(),
        sha256: "a".repeat(64),
    });
    assert!(!same_credential_target(&fields, &compared));
    fields.mongo.as_mut().unwrap().ca = Some(ProfileCaIdentity {
        name: "b.pem".into(),
        sha256: "a".repeat(64),
    });
    assert!(same_credential_target(&fields, &compared));
    compared.mongo.as_mut().unwrap().ca.as_mut().unwrap().sha256 = "b".repeat(64);
    assert!(!same_credential_target(&fields, &compared));
    compared.mongo.as_mut().unwrap().auth_database = Some("db.invalid".into());
    assert!(validate(&compared).is_err());
    compared = fields.clone();
    compared.ssh = Some(SshSettings {
        host: "jump".into(),
        port: 22,
        username: "test".into(),
    });
    validate(&compared).unwrap();
    assert!(!same_credential_target(&fields, &compared));
    compared.ssh.as_mut().unwrap().port = 0;
    assert!(validate(&compared).is_err());
}

#[test]
fn v2_upgrade_keeps_postgres_and_a_live_reserved_reference() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let mut old = ProfileStore::open(&path).unwrap();
    let mut pg = settings();
    pg.mongo = None;
    pg.ssh = Some(SshSettings {
        host: "jump".into(),
        port: 22,
        username: "test".into(),
    });
    let existing: CredentialRef = format!("native:{}", Uuid::new_v4()).parse().unwrap();
    let first = old.save(None, pg.clone(), Some(existing)).unwrap().profile;
    let reservation = old.reserve_native().unwrap();
    let v2_reader = Connection::open(&path).unwrap();
    v2_reader
        .execute_batch(
            "DROP TRIGGER immutable_profile_engine; DROP TABLE direct_profile; ALTER TABLE server_profile DROP COLUMN engine;
        ALTER TABLE server_profile DROP COLUMN transport; ALTER TABLE server_profile DROP COLUMN authentication;
        ALTER TABLE server_profile DROP COLUMN credential_scope;
        ALTER TABLE server_profile RENAME TO profile; PRAGMA user_version=2;",
        )
        .unwrap();
    let mut old_query = v2_reader
        .prepare("SELECT native_ref FROM profile WHERE id=?1")
        .unwrap();
    assert_eq!(
        old_query
            .query_row([first.id.to_string()], |r| r.get::<_, String>(0))
            .unwrap(),
        existing.to_string()
    );
    let mut new = ProfileStore::open(&path).unwrap();
    let mongo_profile = new.save(None, settings(), None).unwrap().profile;
    assert!(matches!(
        old_query.query_row([mongo_profile.id.to_string()], |r| r.get::<_, String>(0)),
        Err(rusqlite::Error::SqliteFailure(..))
    ));
    let saved = new.get(first.id).unwrap();
    assert_eq!(
        (saved.revision, saved.credential, &saved.fields),
        (first.revision, Some(existing), &pg)
    );
    assert!(new.pending_native_cleanup(2).unwrap().is_empty());
    assert!(matches!(new.reserve_native(), Err(Error::ReservationBusy)));
    assert!(
        old.save_reserved(Some((first.id, first.revision)), pg, &reservation)
            .is_ok()
    );
}

#[test]
fn failed_upgrade_rolls_back_all_intermediate_v1_ddl() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    drop(ProfileStore::open(&path).unwrap());
    let db = Connection::open(&path).unwrap();
    // The conflicting object represents a damaged database claiming to be v1.
    db.execute_batch("DROP TABLE reserved_native; PRAGMA user_version=1;")
        .unwrap();
    assert!(ProfileStore::open(&path).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        1
    );
    assert!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?1)",
            params!["reserved_native"],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
}
