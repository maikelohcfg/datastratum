use crate::Error;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const APPLICATION_ID: u32 = 0x44535046; // DSPF
const VERSION: u32 = 7;

// A v2 process can keep its SQLite handle open during an upgrade. Retiring
// its table name prevents it from resolving a MongoDB credential as PostgreSQL.
const MONGO: &str = "ALTER TABLE profile RENAME TO connection_profile;
ALTER TABLE connection_profile ADD COLUMN engine TEXT NOT NULL DEFAULT 'postgresql'
    CHECK(engine IN ('postgresql','mongodb'));
CREATE TABLE mongo_profile (
    profile_id TEXT PRIMARY KEY REFERENCES connection_profile(id) ON DELETE CASCADE,
    auth_database TEXT, ca_name TEXT, ca_sha256 TEXT, ca_pem BLOB,
    CHECK((ca_name IS NULL AND ca_sha256 IS NULL AND ca_pem IS NULL) OR
          (ca_name IS NOT NULL AND ca_sha256 IS NOT NULL AND ca_pem IS NOT NULL
           AND length(ca_sha256)=64 AND length(ca_pem) BETWEEN 1 AND 262144))
) STRICT;";

// Retire both v3 table names so an older running process cannot read a
// key profile or adopt a credential against the expanded schema. Preserve
// the engine discriminator independently of the direct transport metadata.
const KEY_PROFILES: &str = "ALTER TABLE connection_profile RENAME TO saved_profile;
ALTER TABLE mongo_profile RENAME TO direct_profile;
ALTER TABLE saved_profile RENAME COLUMN engine TO previous_engine;
ALTER TABLE saved_profile ADD COLUMN engine TEXT NOT NULL DEFAULT 'postgresql'
    CHECK(engine IN ('postgresql','mongodb','redis','valkey'));
UPDATE saved_profile SET engine=previous_engine WHERE previous_engine!='postgresql';
ALTER TABLE saved_profile DROP COLUMN previous_engine;
CREATE TRIGGER immutable_profile_engine BEFORE UPDATE OF engine ON saved_profile
    WHEN OLD.engine != NEW.engine BEGIN SELECT RAISE(ABORT,'immutable profile engine'); END;";

// A running v4 client rejects unknown engine tags before resolving credentials
// or loading a selected CA. The direct profile layout can therefore be retained.
const MYSQL_PROFILES: &str = "DROP TRIGGER immutable_profile_engine;
ALTER TABLE saved_profile RENAME COLUMN engine TO previous_engine;
ALTER TABLE saved_profile ADD COLUMN engine TEXT NOT NULL DEFAULT 'postgresql'
    CHECK(engine IN ('postgresql','mongodb','redis','valkey','mysql','mariadb'));
UPDATE saved_profile SET engine=previous_engine WHERE previous_engine!='postgresql';
ALTER TABLE saved_profile DROP COLUMN previous_engine;
CREATE TRIGGER immutable_profile_engine BEFORE UPDATE OF engine ON saved_profile
    WHEN OLD.engine != NEW.engine BEGIN SELECT RAISE(ABORT,'immutable profile engine'); END;";

// A running v5 client must never interpret the new settings as its old
// mandatory-TLS, database-bound password profile.
const SERVER_PROFILES: &str = "ALTER TABLE saved_profile RENAME TO server_profile;
ALTER TABLE server_profile ADD COLUMN transport TEXT
    CHECK(transport IN ('verified_tls','plain'));
ALTER TABLE server_profile ADD COLUMN authentication TEXT
    CHECK(authentication IN ('password','none') AND (authentication != 'none' OR native_ref IS NULL));
ALTER TABLE server_profile ADD COLUMN credential_scope TEXT
    CHECK(credential_scope IN ('database','server'));";

// Older processes reject unknown engines before obtaining trust or credentials.
const SQLSERVER_PROFILES: &str = "DROP TRIGGER immutable_profile_engine;
ALTER TABLE server_profile RENAME COLUMN engine TO previous_engine;
ALTER TABLE server_profile ADD COLUMN engine TEXT NOT NULL DEFAULT 'postgresql'
    CHECK(engine IN ('postgresql','mongodb','redis','valkey','mysql','mariadb','sqlserver'));
UPDATE server_profile SET engine=previous_engine WHERE previous_engine!='postgresql';
ALTER TABLE server_profile DROP COLUMN previous_engine;
CREATE TRIGGER immutable_profile_engine BEFORE UPDATE OF engine ON server_profile
    WHEN OLD.engine != NEW.engine BEGIN SELECT RAISE(ABORT,'immutable profile engine'); END;";

const RESERVATIONS: &str = "CREATE TABLE reserved_native (
    reference TEXT PRIMARY KEY CHECK(reference GLOB 'native:*')
) STRICT;";

const SCHEMA: &str = "
    CREATE TABLE profile (
        id TEXT PRIMARY KEY, revision INTEGER NOT NULL CHECK(revision BETWEEN 1 AND 4294967295),
        name TEXT NOT NULL, environment TEXT NOT NULL CHECK(environment IN ('development','staging','production')),
        host TEXT NOT NULL, port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535),
        db_name TEXT NOT NULL, username TEXT NOT NULL, storage TEXT NOT NULL CHECK(storage IN ('native','session')),
        ssh_host TEXT, ssh_port INTEGER, ssh_user TEXT,
        native_ref TEXT UNIQUE,
        CHECK((ssh_host IS NULL AND ssh_port IS NULL AND ssh_user IS NULL) OR
              (ssh_host IS NOT NULL AND ssh_port IS NOT NULL AND ssh_port BETWEEN 1 AND 65535 AND ssh_user IS NOT NULL)),
        CHECK(native_ref IS NULL OR (storage='native' AND native_ref GLOB 'native:*'))
    ) STRICT;
    CREATE TABLE retired_native (
        reference TEXT PRIMARY KEY CHECK(reference GLOB 'native:*'),
        pending INTEGER NOT NULL CHECK(pending IN (0,1))
    ) STRICT;
    CREATE INDEX pending_retirement ON retired_native(reference) WHERE pending=1;
    CREATE TABLE bastion_key (
        host TEXT NOT NULL, port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535),
        public_key TEXT NOT NULL, PRIMARY KEY(host,port)
    ) STRICT;
";

// Publish a fully identified empty store atomically. Existing empty/unrelated
// files are never adopted, even when two processes open the same path at once.
fn initialize(parent: &Path, path: &Path) -> Result<(), Error> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".datastratum-profile-init-");
    #[cfg(not(windows))]
    let temporary = builder.tempfile_in(parent)?;
    #[cfg(windows)]
    let temporary = builder.make_in(parent, |path| {
        datastratum_workspace::windows_acl::create_private_file(path, false)
    })?;
    let mut db = Connection::open_with_flags(temporary.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA)?;
    tx.execute_batch(RESERVATIONS)?;
    tx.execute_batch(MONGO)?;
    tx.execute_batch(KEY_PROFILES)?;
    tx.execute_batch(MYSQL_PROFILES)?;
    tx.execute_batch(SERVER_PROFILES)?;
    tx.execute_batch(SQLSERVER_PROFILES)?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.pragma_update(None, "user_version", VERSION)?;
    tx.commit()?;
    drop(db);
    temporary.as_file().sync_all()?;
    // Close the initializer's ordinary file descriptor before a second
    // SQLite connection can open the published inode and acquire POSIX locks.
    match temporary.into_temp_path().persist_noclobber(path) {
        Ok(()) => {
            #[cfg(unix)]
            fs::File::open(parent)?.sync_all()?;
            Ok(())
        }
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) => Err(Error::Storage),
    }
}

#[cfg(windows)]
fn check_private_directory(parent: &Path) -> Result<(), Error> {
    use datastratum_workspace::windows_acl;
    // Inspect the supplied path before canonicalization can hide a junction.
    windows_acl::check_private_file_directory(&std::path::absolute(parent)?)
        .map_err(|_| Error::Storage)?;
    // SQLite creates its own sidecars. If there are no inheritable permissions,
    // Windows can use the creating token's default DACL. Check that result too.
    let probe = tempfile::NamedTempFile::new_in(parent)?;
    windows_acl::check(&std::path::absolute(probe.path())?, true).map_err(|_| Error::Storage)?;
    probe.close()?;
    Ok(())
}

#[cfg(windows)]
fn check_private_sidecars(path: &Path) -> Result<(), Error> {
    use datastratum_workspace::windows_acl;
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let sidecar = Path::new(&name);
        match fs::symlink_metadata(sidecar) {
            Ok(meta) if meta.is_file() => {
                // Another legitimate connection can finish and remove its journal.
                if windows_acl::check(sidecar, true).is_err()
                    && !fs::symlink_metadata(sidecar)
                        .is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
                {
                    return Err(Error::Storage);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(Error::Storage),
        }
    }
    Ok(())
}

pub(crate) fn open(path: &Path) -> Result<(Connection, PathBuf), Error> {
    let name = path.file_name().ok_or(Error::WrongDatabase)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(parent)?;
    #[cfg(windows)]
    check_private_directory(parent)?;
    let parent = fs::canonicalize(parent)?;
    let path = parent.join(name);
    #[cfg(windows)]
    check_private_sidecars(&path)?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) if !metadata.is_file() => return Err(Error::WrongDatabase),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => initialize(&parent, &path)?,
        Err(_) => return Err(Error::Storage),
    }
    #[cfg(windows)]
    datastratum_workspace::windows_acl::check(&path, true).map_err(|_| Error::Storage)?;
    let flags = OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let check = Connection::open_with_flags(&path, flags | OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check.busy_timeout(Duration::from_secs(3))?;
    let app: u32 = check.pragma_query_value(None, "application_id", |r| r.get(0))?;
    if app != APPLICATION_ID {
        return Err(Error::WrongDatabase);
    }
    let version: u32 = check.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if !(1..=VERSION).contains(&version) {
        return Err(Error::UnsupportedVersion);
    }
    drop(check);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::symlink_metadata(&path)?.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
    }
    let mut db = Connection::open_with_flags(&path, flags | OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_secs(3))?;
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let app: u32 = tx.pragma_query_value(None, "application_id", |row| row.get(0))?;
    if app != APPLICATION_ID {
        return Err(Error::WrongDatabase);
    }
    match tx.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))? {
        old @ 1..=6 => {
            if old == 1 {
                tx.execute_batch(RESERVATIONS)?;
            }
            if old < 3 {
                tx.execute_batch(MONGO)?;
            }
            if old < 4 {
                tx.execute_batch(KEY_PROFILES)?;
            }
            if old < 5 {
                tx.execute_batch(MYSQL_PROFILES)?;
            }
            if old < 6 {
                tx.execute_batch(SERVER_PROFILES)?;
            }
            tx.execute_batch(SQLSERVER_PROFILES)?;
            tx.pragma_update(None, "user_version", VERSION)?;
        }
        VERSION => {}
        _ => return Err(Error::UnsupportedVersion),
    }
    tx.commit()?;
    // Every update uses an immediate transaction and the default rollback
    // journal. Sensitive credential material never enters either SQLite file.
    Ok((db, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProfileStore, SelectedCa};
    use datastratum_core::{
        KeyProfileEngine, KeyProfileSettings, ProfileAuthentication, ProfileCredentialScope,
        ProfileEngine, ProfileTransport,
    };
    use rusqlite::params;
    use uuid::Uuid;

    #[test]
    fn version_five_keeps_the_same_server_credential_during_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.sqlite");
        let mut old = Connection::open(&path).unwrap();
        let id = Uuid::new_v4();
        let reference = format!("native:{}", Uuid::new_v4());
        let tx = old.transaction().unwrap();
        for ddl in [SCHEMA, RESERVATIONS, MONGO, KEY_PROFILES, MYSQL_PROFILES] {
            tx.execute_batch(ddl).unwrap();
        }
        tx.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        tx.pragma_update(None, "user_version", 5).unwrap();
        tx.execute(
            "INSERT INTO saved_profile(id,revision,name,environment,host,port,db_name,username,storage,native_ref)
             VALUES(?1,3,'Legacy','staging','pg.invalid',5432,'old','reader','native',?2)",
            params![id.to_string(), reference],
        )
        .unwrap();
        tx.commit().unwrap();
        let mut store = ProfileStore::open(&path).unwrap();
        let legacy = store.get(id).unwrap();
        assert!(legacy.fields.uses_tls());
        assert!(legacy.fields.uses_password());
        assert!(legacy.fields.allows_database("old"));
        assert!(legacy.fields.allows_database("other"));
        assert_eq!(legacy.credential.unwrap().to_string(), reference);
        assert!(
            old.query_row("SELECT native_ref FROM saved_profile", [], |row| row
                .get::<_, String>(0))
                .is_err()
        );

        let mut updated = legacy.fields;
        updated.transport = Some(ProfileTransport::Plain);
        let mut broadened = updated.clone();
        broadened.credential_scope = Some(ProfileCredentialScope::Server);
        assert!(crate::same_credential_target(&broadened, &updated));
        let mut verified = updated.clone();
        verified.transport = Some(ProfileTransport::VerifiedTls);
        assert!(!crate::same_credential_target(&verified, &updated));
        updated.authentication = Some(ProfileAuthentication::None);
        updated.credential_scope = Some(ProfileCredentialScope::Server);
        updated.database.clear();
        assert!(
            store
                .save(Some((id, 3)), updated.clone(), legacy.credential)
                .is_err()
        );
        let saved = store.save(Some((id, 3)), updated.clone(), None).unwrap();
        assert_eq!(saved.retired_credential, legacy.credential);
        assert!(saved.profile.credential.is_none());
        assert_eq!(store.get(id).unwrap().fields, updated);
        assert!(updated.allows_database("other"));
        assert_eq!(updated.initial_database(), "postgres");
        assert_eq!(
            store.pending_native_cleanup(1).unwrap(),
            [legacy.credential.unwrap()]
        );
    }

    #[test]
    fn version_four_preserves_key_profiles_authorities_and_pending_native_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.sqlite");
        let mut old = Connection::open(&path).unwrap();
        let ca = SelectedCa::from_bytes(
            "office.pem",
            include_bytes!("../tests/fixtures/mongo-ca.pem").to_vec(),
        )
        .unwrap();
        let reference = format!("native:{}", Uuid::new_v4());
        let pending = format!("native:{}", Uuid::new_v4());
        let retired = format!("native:{}", Uuid::new_v4());
        let redis = Uuid::new_v4();
        let valkey = Uuid::new_v4();
        let tx = old.transaction().unwrap();
        for ddl in [SCHEMA, RESERVATIONS, MONGO, KEY_PROFILES] {
            tx.execute_batch(ddl).unwrap();
        }
        tx.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        tx.pragma_update(None, "user_version", 4).unwrap();
        for (id, engine, credential) in
            [(redis, "redis", Some(&reference)), (valkey, "valkey", None)]
        {
            tx.execute("INSERT INTO saved_profile(id,revision,name,environment,host,port,db_name,username,storage,engine,native_ref)
                VALUES(?1,9,'Caches','staging','cache.invalid',6379,'2','reader','native',?2,?3)",
                params![id.to_string(), engine, credential]).unwrap();
            tx.execute("INSERT INTO direct_profile(profile_id,ca_name,ca_sha256,ca_pem) VALUES(?1,?2,?3,?4)",
                params![id.to_string(), ca.identity().name, ca.identity().sha256, ca.bytes()]).unwrap();
        }
        tx.execute("INSERT INTO reserved_native VALUES(?1)", [&pending])
            .unwrap();
        tx.execute("INSERT INTO retired_native VALUES(?1,1)", [&retired])
            .unwrap();
        tx.commit().unwrap();
        let store = ProfileStore::open(&path).unwrap();
        assert_eq!(
            old.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            VERSION
        );
        for (id, family) in [
            (redis, ProfileEngine::Redis),
            (valkey, ProfileEngine::Valkey),
        ] {
            let current = store.get(id).unwrap();
            assert_eq!(
                (
                    current.fields.engine(),
                    current.revision,
                    current.fields.database.as_str()
                ),
                (family, 9, "2")
            );
            assert_eq!(
                store.selected_ca((id, 9)).unwrap().unwrap().bytes(),
                ca.bytes()
            );
        }
        assert_eq!(
            store
                .adopted_native(reference.parse().unwrap())
                .unwrap()
                .unwrap()
                .id,
            redis
        );
        let cleanup = store.pending_native_cleanup(10).unwrap();
        assert_eq!(cleanup.len(), 2);
        assert!(
            cleanup.contains(&pending.parse().unwrap())
                && cleanup.contains(&retired.parse().unwrap())
        );
        assert!(
            old.execute(
                "UPDATE saved_profile SET engine='mysql' WHERE id=?1",
                [redis.to_string()]
            )
            .is_err()
        );
    }

    #[test]
    fn version_three_upgrade_preserves_owners_trust_and_retirement_and_blocks_older_queries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.sqlite");
        let mut old = Connection::open(&path).unwrap();
        let mongo = Uuid::new_v4();
        let postgres = Uuid::new_v4();
        let reference = format!("native:{}", Uuid::new_v4());
        let retired = format!("native:{}", Uuid::new_v4());
        let ca = SelectedCa::from_bytes(
            "internal.pem",
            include_bytes!("../tests/fixtures/mongo-ca.pem").to_vec(),
        )
        .unwrap();
        let tx = old.transaction().unwrap();
        for ddl in [SCHEMA, RESERVATIONS, MONGO] {
            tx.execute_batch(ddl).unwrap();
        }
        tx.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        tx.pragma_update(None, "user_version", 3).unwrap();
        tx.execute("INSERT INTO connection_profile(id,revision,name,environment,host,port,db_name,username,storage,engine,native_ref)
            VALUES(?1,7,'Mongo','development','mongo.invalid',27017,'data','reader','native','mongodb',?2)",
            params![mongo.to_string(), reference]).unwrap();
        tx.execute(
            "INSERT INTO mongo_profile VALUES (?1,'admin',?2,?3,?4)",
            params![
                mongo.to_string(),
                ca.identity().name,
                ca.identity().sha256,
                ca.bytes()
            ],
        )
        .unwrap();
        tx.execute("INSERT INTO connection_profile(id,revision,name,environment,host,port,db_name,username,storage,ssh_host,ssh_port,ssh_user)
            VALUES(?1,2,'PG','staging','pg.invalid',5432,'data','reader','session','bastion.invalid',2222,'tunnel')",
            [postgres.to_string()]).unwrap();
        tx.execute(
            "INSERT INTO retired_native(reference,pending) VALUES(?1,1)",
            [&retired],
        )
        .unwrap();
        tx.commit().unwrap();
        let mut old_lookup = old
            .prepare("SELECT native_ref FROM connection_profile WHERE id=?1")
            .unwrap();
        assert_eq!(
            old_lookup
                .query_row([mongo.to_string()], |r| r.get::<_, String>(0))
                .unwrap(),
            reference
        );
        let mut store = ProfileStore::open(&path).unwrap();
        let saved = store.get(mongo).unwrap();
        assert_eq!(
            (
                saved.revision,
                saved.fields.engine(),
                saved.fields.authentication_database()
            ),
            (7, ProfileEngine::Mongodb, "admin")
        );
        assert_eq!(saved.credential.unwrap().to_string(), reference);
        assert_eq!(
            store.selected_ca((mongo, 7)).unwrap().unwrap().bytes(),
            ca.bytes()
        );
        let pg = store.get(postgres).unwrap();
        assert_eq!(
            (pg.revision, pg.fields.engine(), pg.fields.ssh.unwrap().port),
            (2, ProfileEngine::Postgresql, 2222)
        );
        assert_eq!(
            store.pending_native_cleanup(10).unwrap()[0].to_string(),
            retired
        );
        let mut f = saved.fields;
        f.mongo = None;
        f.key = Some(KeyProfileSettings {
            engine: KeyProfileEngine::Redis,
            ca: None,
        });
        f.database = "0".into();
        let key = store.save(None, f, None).unwrap().profile;
        assert!(matches!(
            old_lookup.query_row([key.id.to_string()], |r| r.get::<_, String>(0)),
            Err(rusqlite::Error::SqliteFailure(..))
        ));
    }
}
