//! Interprocess ownership of an admitted PostgreSQL DDL transaction.
use super::{Result, storage};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(in crate::workbench::snapshots) struct WorkerLock {
    file: Option<fs::File>,
    path: PathBuf,
}
impl WorkerLock {
    fn path(directory: &Path, prefix: &str, run: Uuid) -> PathBuf {
        directory.join(format!("{prefix}-{run}.lock"))
    }
    pub(in crate::workbench::snapshots) fn create(
        directory: &Path,
        prefix: &str,
        run: Uuid,
    ) -> Result<Self> {
        let path = Self::path(directory, prefix, run);
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|_| storage())?;
        file.try_lock().map_err(|_| storage())?;
        Ok(Self {
            file: Some(file),
            path,
        })
    }
    pub(in crate::workbench::snapshots) fn alive(
        directory: &Path,
        prefix: &str,
        run: Uuid,
    ) -> Result<bool> {
        let path = Self::path(directory, prefix, run);
        let file = match fs::OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err(storage()),
        };
        match file.try_lock() {
            Ok(()) => Ok(false),
            Err(fs::TryLockError::WouldBlock) => Ok(true),
            Err(_) => Err(storage()),
        }
    }
}
impl Drop for WorkerLock {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}
