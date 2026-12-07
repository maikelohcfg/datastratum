//! Native, session-scoped SQLite files. The caller obtains paths from a system picker.
pub mod catalog;
pub mod editor;
mod location;
pub mod movement;
mod platform;
pub mod private_fixture;
pub mod restricted_read;
pub mod table;

use location::Location;
use platform::{Id, Pin};
use rusqlite::{Connection, MAIN_DB, OpenFlags, ffi};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    Open,
    Create,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Missing,
    Changed,
    Occupied,
    Protected,
    MultipleLinks,
    Permission,
    Invalid,
    CreateUncertain,
    Unavailable,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: Failure,
    pub code: Option<i32>,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind {
            Failure::Missing => "The selected file or directory is missing.",
            Failure::Changed => "The selected file or directory changed. Choose it again.",
            Failure::Occupied => "The selected destination is occupied.",
            Failure::Protected => "This location or one of its related files is protected.",
            Failure::MultipleLinks => "This database has multiple hard links. SQLite requires one filename for its journals.",
            Failure::Permission => "Access to the selected file was denied.",
            Failure::Invalid => "The selection is not a readable SQLite database.",
            Failure::CreateUncertain => {
                "Creation was interrupted. Inspect the destination through Open existing."
            }
            Failure::Unavailable => "The database file is unavailable.",
        })
    }
}
impl std::error::Error for Error {}
impl From<Failure> for Error {
    fn from(kind: Failure) -> Self {
        Self { kind, code: None }
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => Failure::Missing,
            io::ErrorKind::AlreadyExists => Failure::Occupied,
            io::ErrorKind::PermissionDenied => Failure::Permission,
            _ => Failure::Unavailable,
        }
        .into()
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        let code = e.sqlite_error().map(|e| e.extended_code);
        let kind = match code.map(|c| c & 255) {
            Some(ffi::SQLITE_NOTADB | ffi::SQLITE_CORRUPT) => Failure::Invalid,
            Some(ffi::SQLITE_AUTH | ffi::SQLITE_PERM | ffi::SQLITE_READONLY) => Failure::Permission,
            _ => Failure::Unavailable,
        };
        Error { kind, code }
    }
}

fn open_handle(path: &Path, access: Access) -> Result<Connection, Error> {
    let mode = match access {
        Access::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY,
        Access::ReadWrite => OpenFlags::SQLITE_OPEN_READ_WRITE,
    };
    let db = Connection::open_with_flags(
        path,
        mode | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| {
        let mut err = Error::from(e);
        if access == Access::ReadWrite
            && err.code == Some(ffi::SQLITE_CANTOPEN)
            && fs::metadata(path).is_ok()
        {
            err.kind = Failure::Permission;
        }
        err
    })?;
    if db.is_readonly(MAIN_DB)? != (access == Access::ReadOnly) {
        return Err(Error {
            kind: Failure::Permission,
            code: Some(ffi::SQLITE_READONLY),
        });
    }
    Ok(db)
}

pub struct Selection {
    loc: Arc<Location>,
    existing: Option<(Id, Pin)>,
}
impl Selection {
    pub fn capture(path: &Path, state_dir: &Path, intent: Intent) -> Result<Self, Error> {
        let loc = Arc::new(Location::capture(path, state_dir, intent)?);
        let existing = if intent == Intent::Open {
            let id = platform::at_path(&loc.target)?.id;
            let pin = Pin::capture(&loc.target, id)?;
            loc.verify(Intent::Open)?;
            if platform::at_path(&loc.target)?.id != id {
                return Err(Failure::Changed.into());
            }
            Some((id, pin))
        } else {
            None
        };
        Ok(Self { loc, existing })
    }
    pub fn path(&self) -> &Path {
        &self.loc.display
    }
    pub fn open(&self, access: Access) -> Result<Session, Error> {
        match &self.existing {
            Some((id, _pin)) => Session::admit(self.loc.clone(), *id, access),
            None if access == Access::ReadWrite => self.create_with(|file, bytes| {
                file.write_all(bytes)?;
                file.sync_all()
            }),
            None => Err(Failure::Permission.into()),
        }
    }
    fn create_with(
        &self,
        initialize: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
    ) -> Result<Session, Error> {
        self.loc.verify(Intent::Create)?;
        // Build a complete header-bearing image before reserving the user's
        // destination. SQLite itself never opens that pathname with CREATE.
        let mut memory = Connection::open_in_memory()?;
        memory.execute_batch("VACUUM")?;
        let bytes = memory.serialize(MAIN_DB)?;
        let mut reserved = platform::reserve(&self.loc.parent, &self.loc.target)?;
        let publish = || -> Result<Session, Error> {
            let id = platform::at_file(&reserved)?.id;
            initialize(&mut reserved, &bytes)?;
            self.loc.verify(Intent::Open)?;
            if platform::at_path(&self.loc.target)?.id != id {
                return Err(Failure::Changed.into());
            }
            // Hand the reserved inode directly to a verified VFS handle, closing
            // our ordinary descriptor before SQLite starts taking record locks.
            let db = open_handle(&self.loc.target, Access::ReadWrite)?;
            platform::verify_database(&db, &self.loc.target, id)?;
            drop(reserved);
            Session::from_handle(self.loc.clone(), id, Access::ReadWrite, db)
        };
        // Once reserved, never remove or truncate by pathname on any failure.
        // Another process may have moved our file or supplied a replacement.
        publish().map_err(|e| Error {
            kind: Failure::CreateUncertain,
            code: e.code,
        })
    }
}

pub struct Session {
    db: Connection,
    loc: Arc<Location>,
    id: Id,
    access: Access,
    size: u64,
}
impl Session {
    fn admit(loc: Arc<Location>, id: Id, access: Access) -> Result<Self, Error> {
        loc.verify(Intent::Open)?;
        if platform::at_path(&loc.target)?.id != id {
            return Err(Failure::Changed.into());
        }
        let db = open_handle(&loc.target, access)?;
        Self::from_handle(loc, id, access, db)
    }
    fn from_handle(
        loc: Arc<Location>,
        id: Id,
        access: Access,
        db: Connection,
    ) -> Result<Self, Error> {
        platform::verify_database(&db, &loc.target, id)?;
        loc.verify(Intent::Open)?;
        catalog::configure(&db)?;
        // Force SQLite to parse the schema. sqlite3_open_v2 alone admits text files.
        db.prepare("SELECT 1 FROM main.sqlite_schema LIMIT 1")?
            .exists([])?;
        let size = fs::metadata(&loc.target)?.len();
        let session = Self {
            db,
            loc,
            id,
            access,
            size,
        };
        session.status()?;
        Ok(session)
    }
    pub fn path(&self) -> &Path {
        &self.loc.display
    }
    pub fn access(&self) -> Access {
        self.access
    }
    pub fn size_at_open(&self) -> u64 {
        self.size
    }
    pub fn version(&self) -> &str {
        rusqlite::version()
    }
    pub fn status(&self) -> Result<(), Error> {
        self.loc.verify(Intent::Open)?;
        platform::verify_database(&self.db, &self.loc.target, self.id)
    }
    pub fn close(self) -> Result<(), Error> {
        self.db.close().map_err(|(_, e)| e.into())
    }
}

#[cfg(test)]
mod tests;
