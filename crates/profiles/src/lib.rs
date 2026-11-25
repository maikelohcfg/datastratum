//! Rust-only connection settings and public bastion trust records. The host
//! coordinates native vault operations. Saving a profile performs no network I/O.

mod database;
mod fields;
mod pins;
mod reservations;

pub use fields::{canonical_host, same_credential_target, validate};
pub use pins::fingerprint;
pub use reservations::NativeReservation;

use datastratum_core::{ProfileEnvironment, ProfileFields, ProfileStorage, SshSettings};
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

const COLUMNS: &str = "id,revision,name,environment,host,port,db_name,username,storage,ssh_host,ssh_port,ssh_user,native_ref";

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
    let fields = ProfileFields {
        name: row.get(2)?,
        environment,
        host: row.get(4)?,
        port: row.get(5)?,
        database: row.get(6)?,
        username: row.get(7)?,
        storage,
        ssh,
    };
    validate(&fields).map_err(|_| Error::Corrupt)?;
    let credential = row
        .get::<_, Option<String>>(12)?
        .as_deref()
        .map(native_reference)
        .transpose()?;
    if revision == 0 || (credential.is_some() && fields.storage != ProfileStorage::Native) {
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
    let mut statement = db.prepare_cached(&format!("SELECT {COLUMNS} FROM profile WHERE id=?1"))?;
    let mut rows = statement.query([id.to_string()])?;
    decode(rows.next()?.ok_or(Error::NotFound)?)
}

fn attach_local(session: &HashMap<Uuid, (u32, CredentialRef)>, profile: &mut StoredProfile) {
    if profile.fields.storage == ProfileStorage::Session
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
        let mut statement = self.db.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM profile WHERE native_ref=?1"
        ))?;
        let mut rows = statement.query([reference.to_string()])?;
        rows.next()?.map(decode).transpose()
    }

    /// Ascending UUID keyset. The last ID is the exclusive next-page cursor.
    pub fn list(&self, after: Option<Uuid>, limit: u16) -> Result<Vec<StoredProfile>, Error> {
        let limit = page_limit(limit)?;
        let mut statement = self.db.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM profile WHERE id>?1 ORDER BY id LIMIT ?2"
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
        self.save_inner(expected, fields, credential, false)
    }

    fn save_inner(
        &mut self,
        expected: Option<(Uuid, u32)>,
        fields: ProfileFields,
        credential: Option<CredentialRef>,
        reserved: bool,
    ) -> Result<SavedProfile, Error> {
        validate(&fields)?;
        if credential.is_some_and(|c| c.storage() != storage(&fields.storage)) {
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
            attach_local(&self.session, &mut current);
            Some(current)
        } else {
            None
        };
        let id = previous.as_ref().map_or_else(Uuid::new_v4, |p| p.id);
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
                        "SELECT EXISTS(SELECT 1 FROM profile WHERE native_ref=?1 UNION ALL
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
            native
        ];
        if previous.is_some() {
            tx.execute("UPDATE profile SET revision=?2,name=?3,environment=?4,host=?5,port=?6,db_name=?7,
                username=?8,storage=?9,ssh_host=?10,ssh_port=?11,ssh_user=?12,native_ref=?13 WHERE id=?1", values)?;
        } else {
            tx.execute("INSERT INTO profile(id,revision,name,environment,host,port,db_name,username,storage,ssh_host,
                ssh_port,ssh_user,native_ref) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)", values)?;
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
