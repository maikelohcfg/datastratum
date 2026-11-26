use crate::Error;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const APPLICATION_ID: u32 = 0x44535046; // DSPF
const VERSION: u32 = 3;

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
    let temporary = tempfile::Builder::new()
        .prefix(".datastratum-profile-init-")
        .tempfile_in(parent)?;
    let mut db = Connection::open_with_flags(temporary.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA)?;
    tx.execute_batch(RESERVATIONS)?;
    tx.execute_batch(MONGO)?;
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
    let parent = fs::canonicalize(parent)?;
    let path = parent.join(name);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if !metadata.is_file() => return Err(Error::WrongDatabase),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => initialize(&parent, &path)?,
        Err(_) => return Err(Error::Storage),
    }
    let flags = OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let check = Connection::open_with_flags(&path, flags | OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check.busy_timeout(Duration::from_secs(3))?;
    let app: u32 = check.pragma_query_value(None, "application_id", |r| r.get(0))?;
    if app != APPLICATION_ID {
        return Err(Error::WrongDatabase);
    }
    let version: u32 = check.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if !matches!(version, 1 | 2 | VERSION) {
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
        old @ (1 | 2) => {
            if old == 1 {
                tx.execute_batch(RESERVATIONS)?;
            }
            tx.execute_batch(MONGO)?;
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
