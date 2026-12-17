//! Rust-only connection settings and public bastion trust records. The host
//! coordinates native vault operations. Saving a profile performs no network I/O.

mod ca;
mod database;
mod fields;
mod pins;
mod reservations;

pub use ca::{MAX_CA_BYTES, SelectedCa};
pub use fields::{
    canonical_host, logical_database, same_credential_target, validate, validate_transport,
};
pub use pins::fingerprint;
pub use reservations::NativeReservation;

use datastratum_core::{
    KeyProfileEngine, KeyProfileSettings, MongoProfileSettings, MysqlProfileEngine,
    MysqlProfileSettings, ProfileAuthentication, ProfileCaIdentity, ProfileCredentialScope,
    ProfileEngine, ProfileEnvironment, ProfileFields, ProfileStorage, ProfileTransport,
    SqlServerProfileSettings, SshSettings,
};
use datastratum_credentials::{CredentialRef, CredentialStorage};
use rusqlite::{Connection, TransactionBehavior, params};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum Error {
    #[error("invalid {0}")]
    InvalidField(&'static str),
    #[error(
        "Select a certificate-only PEM bundle containing valid X.509 certificates (up to 256 KiB)."
    )]
    InvalidCa,
    #[error("The selected certificate authority does not belong to this profile.")]
    CaMismatch,
    #[error("The saved profile's database engine cannot be changed.")]
    EngineMismatch,
    #[error("profile page size must be between 1 and 100")]
    InvalidLimit,
    #[error("connection profile was not found")]
    NotFound,
    #[error("connection profile changed since it was opened")]
    RevisionConflict,
    #[error("credential belongs to another target or storage mode")]
    CredentialTarget,
    #[error("credential is already assigned or retired")]
    CredentialInUse,
    #[error("another native credential save is in progress")]
    ReservationBusy,
    #[error("invalid SSH Ed25519 public key")]
    InvalidKey,
    #[error("presented SSH key differs from the pinned key for this bastion")]
    KeyMismatch,
    #[error("SSH public key does not match the independently supplied fingerprint")]
    FingerprintMismatch,
    #[error("this file is not a DataStratum profile database")]
    WrongDatabase,
    #[error("unsupported DataStratum profile database version")]
    UnsupportedVersion,
    #[error("stored connection profile is invalid")]
    Corrupt,
    #[error("local profile storage is unavailable")]
    Storage,
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Storage
    }
}

#[derive(Clone, Debug)]
pub struct StoredProfile {
    pub id: Uuid,
    pub revision: u32,
    pub fields: ProfileFields,
    pub credential: Option<CredentialRef>,
}

#[derive(Debug)]
pub struct SavedProfile {
    pub profile: StoredProfile,
    pub retired_credential: Option<CredentialRef>,
}

pub struct ProfileStore {
    db: Connection,
    path: PathBuf,
    // A revision change from another owner expires the local attachment.
    session: HashMap<Uuid, (u32, CredentialRef)>,
}

const PROFILE_SELECT: &str = "SELECT id,revision,name,environment,host,port,db_name,username,storage,ssh_host,ssh_port,ssh_user,native_ref,
    d.profile_id,d.auth_database,d.ca_name,d.ca_sha256,engine,length(d.ca_pem),p.transport,p.authentication,p.credential_scope
    FROM server_profile p LEFT JOIN direct_profile d ON d.profile_id=p.id";

/// Any stored network engine may carry an SSH route. Earlier releases treated
/// a direct-engine route as corrupt. Their list fails at the first such row,
/// so the whole page fails to load, and opening the profile fails too. The
/// profile can only be removed from a newer release, or the app upgraded.
/// They never connect it without its bastion.
fn stored_engine(
    engine: &str,
    direct: bool,
    has_auth_database: bool,
    _has_ssh: bool,
) -> Result<ProfileEngine, Error> {
    match (engine, direct, has_auth_database) {
        ("postgresql", false, false) => Ok(ProfileEngine::Postgresql),
        ("mongodb", true, _) => Ok(ProfileEngine::Mongodb),
        ("redis", true, false) => Ok(ProfileEngine::Redis),
        ("valkey", true, false) => Ok(ProfileEngine::Valkey),
        ("mysql", true, false) => Ok(ProfileEngine::Mysql),
        ("mariadb", true, false) => Ok(ProfileEngine::Mariadb),
        ("sqlserver", true, false) => Ok(ProfileEngine::Sqlserver),
        _ => Err(Error::Corrupt),
    }
}

fn environment(kind: &ProfileEnvironment) -> &'static str {
    match kind {
        ProfileEnvironment::Development => "development",
        ProfileEnvironment::Staging => "staging",
        ProfileEnvironment::Production => "production",
    }
}

fn storage(kind: &ProfileStorage) -> CredentialStorage {
    match kind {
        ProfileStorage::Native => CredentialStorage::Native,
        ProfileStorage::Session => CredentialStorage::SessionOnly,
    }
}

fn native_reference(text: &str) -> Result<CredentialRef, Error> {
    let reference = text.parse::<CredentialRef>().map_err(|_| Error::Corrupt)?;
    if reference.storage() != CredentialStorage::Native {
        return Err(Error::Corrupt);
    }
    Ok(reference)
}

fn decode(row: &rusqlite::Row<'_>) -> Result<StoredProfile, Error> {
    let id = Uuid::parse_str(&row.get::<_, String>(0)?).map_err(|_| Error::Corrupt)?;
    let revision: u32 = row.get(1)?;
    let environment = match row.get::<_, String>(3)?.as_str() {
        "development" => ProfileEnvironment::Development,
        "staging" => ProfileEnvironment::Staging,
        "production" => ProfileEnvironment::Production,
        _ => return Err(Error::Corrupt),
    };
    let storage = match row.get::<_, String>(8)?.as_str() {
        "native" => ProfileStorage::Native,
        "session" => ProfileStorage::Session,
        _ => return Err(Error::Corrupt),
    };
    let ssh = match (row.get(9)?, row.get(10)?, row.get(11)?) {
        (None, None, None) => None,
        (Some(host), Some(port), Some(username)) => Some(SshSettings {
            host,
            port,
            username,
        }),
        _ => return Err(Error::Corrupt),
    };
    let auth_database = row.get::<_, Option<String>>(14)?;
    let engine = stored_engine(
        &row.get::<_, String>(17)?,
        row.get::<_, Option<String>>(13)?.is_some(),
        auth_database.is_some(),
        ssh.is_some(),
    )?;
    let ca = match (row.get(15)?, row.get(16)?, row.get::<_, Option<i64>>(18)?) {
        (None, None, None) => None,
        (Some(name), Some(sha256), Some(size)) if (1..=MAX_CA_BYTES as i64).contains(&size) => {
            Some(ProfileCaIdentity { name, sha256 })
        }
        _ => return Err(Error::Corrupt),
    };
    let mut fields = ProfileFields {
        name: row.get(2)?,
        environment,
        host: row.get(4)?,
        port: row.get(5)?,
        database: row.get(6)?,
        username: row.get(7)?,
        storage,
        transport: match row.get::<_, Option<String>>(19)?.as_deref() {
            None => None,
            Some("verified_tls") => Some(ProfileTransport::VerifiedTls),
            Some("plain") => Some(ProfileTransport::Plain),
            _ => return Err(Error::Corrupt),
        },
        authentication: match row.get::<_, Option<String>>(20)?.as_deref() {
            None => None,
            Some("password") => Some(ProfileAuthentication::Password),
            Some("none") => Some(ProfileAuthentication::None),
            _ => return Err(Error::Corrupt),
        },
        credential_scope: match row.get::<_, Option<String>>(21)?.as_deref() {
            None => None,
            Some("database") => Some(ProfileCredentialScope::Database),
            Some("server") => Some(ProfileCredentialScope::Server),
            _ => return Err(Error::Corrupt),
        },
        ssh,
        mongo: None,
        key: None,
        mysql: None,
        sqlserver: None,
    };
    match engine {
        ProfileEngine::Postgresql => {}
        ProfileEngine::Sqlserver => fields.sqlserver = Some(SqlServerProfileSettings { ca }),
        ProfileEngine::Mongodb => fields.mongo = Some(MongoProfileSettings { auth_database, ca }),
        ProfileEngine::Redis | ProfileEngine::Valkey => {
            let family = if engine == ProfileEngine::Redis {
                KeyProfileEngine::Redis
            } else {
                KeyProfileEngine::Valkey
            };
            fields.key = Some(KeyProfileSettings { engine: family, ca });
        }
        ProfileEngine::Mysql | ProfileEngine::Mariadb => {
            let family = if engine == ProfileEngine::Mysql {
                MysqlProfileEngine::Mysql
            } else {
                MysqlProfileEngine::Mariadb
            };
            fields.mysql = Some(MysqlProfileSettings { engine: family, ca });
        }
    }
    validate(&fields).map_err(|_| Error::Corrupt)?;
    let credential = row
        .get::<_, Option<String>>(12)?
        .as_deref()
        .map(native_reference)
        .transpose()?;
    if revision == 0
        || (credential.is_some()
            && (fields.storage != ProfileStorage::Native || !fields.uses_password()))
    {
        return Err(Error::Corrupt);
    }
    Ok(StoredProfile {
        id,
        revision,
        fields,
        credential,
    })
}

fn fetch(db: &Connection, id: Uuid) -> Result<StoredProfile, Error> {
    let mut statement = db.prepare_cached(&format!("{PROFILE_SELECT} WHERE id=?1"))?;
    let mut rows = statement.query([id.to_string()])?;
    decode(rows.next()?.ok_or(Error::NotFound)?)
}

fn attach_local(session: &HashMap<Uuid, (u32, CredentialRef)>, profile: &mut StoredProfile) {
    if profile.fields.uses_password()
        && profile.fields.storage == ProfileStorage::Session
        && let Some((revision, reference)) = session.get(&profile.id)
        && *revision == profile.revision
    {
        profile.credential = Some(*reference);
    }
}

fn page_limit(limit: u16) -> Result<u16, Error> {
    if !(1..=100).contains(&limit) {
        return Err(Error::InvalidLimit);
    }
    Ok(limit)
}

impl ProfileStore {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let (db, path) = database::open(path)?;
        let store = Self {
            db,
            path,
            session: HashMap::new(),
        };
        store.recover_reservations()?;
        Ok(store)
    }

    pub fn get(&self, id: Uuid) -> Result<StoredProfile, Error> {
        let mut profile = fetch(&self.db, id)?;
        attach_local(&self.session, &mut profile);
        Ok(profile)
    }

    /// Reconcile a possible lost save acknowledgement against the authoritative
    /// unique assignment. The caller verifies the profile, revision and fields
    /// before reporting that its particular operation succeeded.
    pub fn adopted_native(&self, reference: CredentialRef) -> Result<Option<StoredProfile>, Error> {
        if reference.storage() != CredentialStorage::Native {
            return Err(Error::CredentialTarget);
        }
        let mut statement = self
            .db
            .prepare_cached(&format!("{PROFILE_SELECT} WHERE native_ref=?1"))?;
        let mut rows = statement.query([reference.to_string()])?;
        rows.next()?.map(decode).transpose()
    }

    /// Ascending UUID keyset. The last ID is the exclusive next-page cursor.
    pub fn list(&self, after: Option<Uuid>, limit: u16) -> Result<Vec<StoredProfile>, Error> {
        let limit = page_limit(limit)?;
        let mut statement = self.db.prepare_cached(&format!(
            "{PROFILE_SELECT} WHERE id>?1 ORDER BY id LIMIT ?2"
        ))?;
        let mut rows = statement.query(params![
            after.map(|id| id.to_string()).unwrap_or_default(),
            limit
        ])?;
        let mut profiles = Vec::new();
        while let Some(row) = rows.next()? {
            let mut profile = decode(row)?;
            attach_local(&self.session, &mut profile);
            profiles.push(profile);
        }
        Ok(profiles)
    }

    /// Pass no expected revision when creating a profile. An update requires
    /// its exact ID/revision. Without a new reference, an existing credential
    /// stays attached only to the same authenticated target and storage mode.
    /// Use `save_reserved` for a newly created OS credential.
    pub fn save(
        &mut self,
        expected: Option<(Uuid, u32)>,
        fields: ProfileFields,
        credential: Option<CredentialRef>,
    ) -> Result<SavedProfile, Error> {
        self.save_with_ca(expected, fields, credential, None)
    }

    pub fn save_with_ca(
        &mut self,
        expected: Option<(Uuid, u32)>,
        fields: ProfileFields,
        credential: Option<CredentialRef>,
        selected: Option<&SelectedCa>,
    ) -> Result<SavedProfile, Error> {
        self.save_inner(expected, fields, credential, false, selected)
    }

    /// Remove only the saved profile and retire its credential in the same
    /// transaction. An interrupted native cleanup stays in the retirement queue.
    pub fn remove(&mut self, (id, revision): (Uuid, u32)) -> Result<Option<CredentialRef>, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut saved = fetch(&tx, id)?;
        if saved.revision != revision {
            return Err(Error::RevisionConflict);
        }
        attach_local(&self.session, &mut saved);
        if let Some(reference) = saved
            .credential
            .filter(|r| r.storage() == CredentialStorage::Native)
        {
            tx.execute(
                "INSERT INTO retired_native(reference,pending) VALUES(?1,1)",
                [reference.to_string()],
            )?;
        }
        tx.execute("DELETE FROM server_profile WHERE id=?1", [id.to_string()])?;
        tx.commit()?;
        self.session.remove(&id);
        Ok(saved.credential)
    }

    /// Read only this exact saved owner's authority. Listing profiles never
    /// loads certificate blobs. Re-parse and hash before any TLS consumer.
    pub fn selected_ca(&self, owner: (Uuid, u32)) -> Result<Option<SelectedCa>, Error> {
        load_ca(&self.db, owner)
    }

    fn save_inner(
        &mut self,
        expected: Option<(Uuid, u32)>,
        fields: ProfileFields,
        credential: Option<CredentialRef>,
        reserved: bool,
        selected: Option<&SelectedCa>,
    ) -> Result<SavedProfile, Error> {
        validate(&fields)?;
        if credential
            .is_some_and(|c| !fields.uses_password() || c.storage() != storage(&fields.storage))
        {
            return Err(Error::CredentialTarget);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(reference) = credential
            && reference.storage() == CredentialStorage::Native
            && reservations::contains(&tx, reference)? != reserved
        {
            return Err(Error::CredentialInUse);
        }
        let previous = if let Some((id, expected_revision)) = expected {
            let mut current = fetch(&tx, id)?;
            if current.revision != expected_revision {
                return Err(Error::RevisionConflict);
            }
            if current.fields.engine() != fields.engine() {
                return Err(Error::EngineMismatch);
            }
            attach_local(&self.session, &mut current);
            Some(current)
        } else {
            None
        };
        let id = previous.as_ref().map_or_else(Uuid::new_v4, |p| p.id);
        let requested_ca = fields.ca();
        // The unchanged selection can only come from this exact profile and
        // revision; even an identical digest on a different profile is no grant.
        let inherited_ca = if selected.is_none() && requested_ca.is_some() {
            load_ca(&tx, expected.ok_or(Error::CaMismatch)?)?
        } else {
            None
        };
        let ca = selected.or(inherited_ca.as_ref());
        if ca.map(SelectedCa::identity) != requested_ca {
            return Err(Error::CaMismatch);
        }
        let revision = previous
            .as_ref()
            .map_or(0, |p| p.revision)
            .checked_add(1)
            .ok_or(Error::RevisionConflict)?;
        let old = previous.as_ref().and_then(|p| p.credential);
        let same_target = previous
            .as_ref()
            .is_some_and(|p| same_credential_target(&p.fields, &fields));
        if credential.is_some() && credential == old && !same_target {
            return Err(Error::CredentialTarget);
        }
        let next = credential.or(if same_target { old } else { None });
        if let Some(new) = next.filter(|reference| Some(*reference) != old) {
            match new.storage() {
                CredentialStorage::Native => {
                    let used: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM server_profile WHERE native_ref=?1 UNION ALL
                                       SELECT 1 FROM retired_native WHERE reference=?1)",
                        [new.to_string()],
                        |r| r.get(0),
                    )?;
                    if used {
                        return Err(Error::CredentialInUse);
                    }
                }
                CredentialStorage::SessionOnly if self.session.values().any(|(_, r)| *r == new) => {
                    return Err(Error::CredentialInUse);
                }
                CredentialStorage::SessionOnly => {}
            }
        }
        let retired = old.filter(|old| Some(*old) != next);
        if let Some(old) = retired.filter(|r| r.storage() == CredentialStorage::Native) {
            tx.execute(
                "INSERT INTO retired_native(reference,pending) VALUES(?1,1)",
                [old.to_string()],
            )?;
        }
        let ssh = fields.ssh.as_ref();
        let mode = match fields.storage {
            ProfileStorage::Native => "native",
            ProfileStorage::Session => "session",
        };
        let native = next
            .filter(|r| r.storage() == CredentialStorage::Native)
            .map(|r| r.to_string());
        let values = params![
            id.to_string(),
            revision,
            fields.name,
            environment(&fields.environment),
            fields.host,
            fields.port,
            fields.database,
            fields.username,
            mode,
            ssh.map(|s| &s.host),
            ssh.map(|s| s.port),
            ssh.map(|s| &s.username),
            native,
            match fields.engine() {
                ProfileEngine::Postgresql => "postgresql",
                ProfileEngine::Mongodb => "mongodb",
                ProfileEngine::Redis => "redis",
                ProfileEngine::Valkey => "valkey",
                ProfileEngine::Mysql => "mysql",
                ProfileEngine::Mariadb => "mariadb",
                ProfileEngine::Sqlserver => "sqlserver",
            },
            fields.transport.map(|mode| match mode {
                ProfileTransport::VerifiedTls => "verified_tls",
                ProfileTransport::Plain => "plain",
            }),
            fields.authentication.map(|mode| match mode {
                ProfileAuthentication::Password => "password",
                ProfileAuthentication::None => "none",
            }),
            fields.credential_scope.map(|scope| match scope {
                ProfileCredentialScope::Database => "database",
                ProfileCredentialScope::Server => "server",
            }),
        ];
        if previous.is_some() {
            tx.execute("UPDATE server_profile SET revision=?2,name=?3,environment=?4,host=?5,port=?6,db_name=?7,
                username=?8,storage=?9,ssh_host=?10,ssh_port=?11,ssh_user=?12,native_ref=?13,transport=?15,authentication=?16,credential_scope=?17 WHERE id=?1 AND engine=?14", values)?;
        } else {
            tx.execute("INSERT INTO server_profile(id,revision,name,environment,host,port,db_name,username,storage,ssh_host,
                ssh_port,ssh_user,native_ref,engine,transport,authentication,credential_scope) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)", values)?;
        }
        if fields.engine() != ProfileEngine::Postgresql {
            tx.execute(
                "INSERT INTO direct_profile(profile_id,auth_database,ca_name,ca_sha256,ca_pem)
                VALUES(?1,?2,?3,?4,?5)
                ON CONFLICT(profile_id) DO UPDATE SET auth_database=excluded.auth_database,
                ca_name=excluded.ca_name,ca_sha256=excluded.ca_sha256,ca_pem=excluded.ca_pem",
                params![
                    id.to_string(),
                    fields
                        .mongo
                        .as_ref()
                        .and_then(|m| m.auth_database.as_deref()),
                    ca.map(|s| &s.identity().name),
                    ca.map(|s| &s.identity().sha256),
                    ca.map(SelectedCa::bytes)
                ],
            )?;
        }
        if reserved {
            let reference = credential.ok_or(Error::CredentialTarget)?;
            tx.execute(
                "DELETE FROM reserved_native WHERE reference=?1",
                [reference.to_string()],
            )?;
        }
        tx.commit()?;
        self.session.remove(&id);
        if let Some(local) = next.filter(|r| r.storage() == CredentialStorage::SessionOnly) {
            self.session.insert(id, (revision, local));
        }
        Ok(SavedProfile {
            profile: StoredProfile {
                id,
                revision,
                fields,
                credential: next,
            },
            retired_credential: retired,
        })
    }

    /// Return detached references and abandoned reservations. A live native
    /// writer keeps exclusive ownership until its OS call and adoption finish.
    pub fn pending_native_cleanup(&self, limit: u16) -> Result<Vec<CredentialRef>, Error> {
        let limit = page_limit(limit)?;
        self.recover_reservations()?;
        let mut statement = self.db.prepare_cached(
            "SELECT reference FROM retired_native WHERE pending=1 ORDER BY reference LIMIT ?1",
        )?;
        let mut rows = statement.query([limit])?;
        let mut refs = Vec::new();
        while let Some(row) = rows.next()? {
            refs.push(native_reference(&row.get::<_, String>(0)?)?);
        }
        Ok(refs)
    }

    /// Call only after OS deletion has been confirmed or a lookup found the
    /// item missing. The tombstone prevents subsequent reassignment.
    pub fn mark_native_removed(&mut self, reference: CredentialRef) -> Result<(), Error> {
        if reference.storage() != CredentialStorage::Native {
            return Err(Error::CredentialTarget);
        }
        let found = self.db.execute(
            "UPDATE retired_native SET pending=0 WHERE reference=?1",
            [reference.to_string()],
        )?;
        if found != 1 {
            return Err(Error::NotFound);
        }
        Ok(())
    }
}

fn load_ca(db: &Connection, (id, revision): (Uuid, u32)) -> Result<Option<SelectedCa>, Error> {
    let mut stmt = db.prepare_cached(
        "SELECT revision, m.ca_name, m.ca_sha256,
           CASE WHEN length(m.ca_pem) BETWEEN 1 AND ?2 THEN m.ca_pem END,
           p.engine,m.profile_id,m.auth_database IS NOT NULL,length(m.ca_pem),
           (p.ssh_host IS NOT NULL OR p.ssh_port IS NOT NULL OR p.ssh_user IS NOT NULL)
         FROM server_profile p LEFT JOIN direct_profile m ON p.id=m.profile_id WHERE p.id=?1",
    )?;
    let mut rows = stmt.query(params![id.to_string(), MAX_CA_BYTES as i64])?;
    let row = rows.next()?.ok_or(Error::NotFound)?;
    if row.get::<_, u32>(0)? != revision {
        return Err(Error::RevisionConflict);
    }
    stored_engine(
        &row.get::<_, String>(4)?,
        row.get::<_, Option<String>>(5)?.is_some(),
        row.get(6)?,
        row.get(8)?,
    )?;
    match (
        row.get::<_, Option<String>>(1)?,
        row.get::<_, Option<String>>(2)?,
        row.get::<_, Option<Vec<u8>>>(3)?,
        row.get::<_, Option<i64>>(7)?,
    ) {
        (None, None, None, None) => Ok(None),
        (Some(name), Some(digest), Some(pem), Some(_)) => {
            let selected = SelectedCa::from_bytes(&name, pem).map_err(|_| Error::Corrupt)?;
            if selected.identity().sha256 != digest {
                return Err(Error::Corrupt);
            }
            Ok(Some(selected))
        }
        _ => Err(Error::Corrupt),
    }
}
