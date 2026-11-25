//! Each registered session holds an OS lock for its lifetime. The directory
//! lock makes creation and retirement atomic with respect to a concurrent scan.

use crate::{Error, Journal};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub struct SessionLease {
    id: Uuid,
    directory: PathBuf,
    state: Mutex<LeaseState>,
}

pub(super) struct LeaseState {
    file: Option<File>,
    closing: bool,
}

impl SessionLease {
    pub fn id(&self) -> Uuid {
        self.id
    }

    pub(super) fn live(&self, directory: &Path) -> Result<MutexGuard<'_, LeaseState>, Error> {
        if self.directory != directory {
            return Err(Error::Conflict);
        }
        let state = self.state.lock().map_err(|_| Error::Conflict)?;
        if state.closing {
            return Err(Error::Conflict);
        }
        Ok(state)
    }
}

pub(super) fn directory(database: &Path) -> Result<PathBuf, Error> {
    let mut path = database.as_os_str().to_owned();
    path.push(".sessions");
    let path = PathBuf::from(path);
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&path)
    };
    #[cfg(not(unix))]
    let created = fs::create_dir(&path);
    if let Err(error) = created
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error.into());
    }
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_dir() {
        return Err(Error::WrongDatabase);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(path)
}

fn open_file(path: &Path, fresh: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(!fresh)
        .create_new(fresh);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn directory_lock(directory: &Path) -> Result<File, Error> {
    let guard = open_file(&directory.join("registry.lock"), false)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match guard.try_lock() {
            Ok(()) => return Ok(guard),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(io::Error::from(error).into()),
        }
    }
}

impl Journal {
    pub fn register_session(&self) -> Result<SessionLease, Error> {
        let _guard = directory_lock(&self.sessions)?;
        let id = Uuid::new_v4();
        let path = self.sessions.join(id.to_string());
        let file = open_file(&path, true)?;
        if let Err(error) = file.try_lock() {
            drop(file);
            fs::remove_file(path)?;
            return Err(io::Error::from(error).into());
        }
        Ok(SessionLease {
            id,
            directory: self.sessions.clone(),
            state: Mutex::new(LeaseState {
                file: Some(file),
                closing: false,
            }),
        })
    }

    /// The native owner has closed its connection. Delayed workers cannot
    /// start a new operation under this lease after it is retired.
    pub fn end_session(&mut self, lease: &SessionLease) -> Result<(), Error> {
        let _guard = directory_lock(&self.sessions)?;
        if lease.directory != self.sessions {
            return Err(Error::Conflict);
        }
        let mut state = lease.state.lock().map_err(|_| Error::Conflict)?;
        state.closing = true;
        let had_lock = state.file.is_some();
        if had_lock {
            // Keep the lease locked when SQLite fails so the owner can retry the
            // observed outcome before another journal recovers abandoned operations.
            self.reconcile_closed_session(lease.id)?;
            state.file.take();
        }
        match fs::remove_file(self.sessions.join(lease.id.to_string())) {
            Ok(()) => Ok(()),
            Err(error) if !had_lock && error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn recover_abandoned(&mut self) -> Result<(), Error> {
        let _guard = directory_lock(&self.sessions)?;
        for entry in fs::read_dir(&self.sessions)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(text) = name.to_str() else { continue };
            let Ok(id) = Uuid::parse_str(text) else {
                continue;
            };
            if id.to_string() != text || !entry.file_type()?.is_file() {
                continue;
            }
            let file = File::options().read(true).write(true).open(entry.path())?;
            match file.try_lock() {
                Ok(()) => {
                    self.reconcile_closed_session(id)?;
                    drop(file);
                    fs::remove_file(entry.path())?;
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        Ok(())
    }
}
