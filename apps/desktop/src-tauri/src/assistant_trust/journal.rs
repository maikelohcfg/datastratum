//! The revocation journal: family IDs whose revocation is decided but whose record may
//! still be in the store. It lives in its own file, beside the database, so a revocation
//! can become durable even when the database refuses writes.
//!
//! Every change rewrites the whole file through a private temporary file, `fsync` and
//! rename, so a crash leaves either the old list or the new one.
use crate::private_state::private_file;
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

const NAME: &str = "revocations.journal";
const TEMPORARY: &str = "revocations.journal.tmp";
/// Family IDs are 16 random bytes in lowercase hex.
const ID_LENGTH: usize = 32;

pub(super) struct Journal {
    directory: PathBuf,
    /// Writes from different threads read, change and replace the whole file.
    changing: Mutex<()>,
}

fn valid(id: &str) -> bool {
    id.len() == ID_LENGTH && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn unreadable() -> io::Error {
    io::Error::other("The assistant revocation journal is unreadable.")
}

impl Journal {
    pub fn open(directory: &Path) -> io::Result<Self> {
        private_file(&directory.join(NAME))?;
        Ok(Self {
            directory: directory.to_owned(),
            changing: Mutex::new(()),
        })
    }

    /// Pending revocations, oldest first. Anything but well-formed IDs fails closed.
    pub fn pending(&self) -> io::Result<Vec<String>> {
        let text = fs::read_to_string(self.directory.join(NAME))?;
        let mut ids: Vec<String> = Vec::new();
        for line in text.lines() {
            if !valid(line) {
                return Err(unreadable());
            }
            if !ids.iter().any(|i| i == line) {
                ids.push(line.to_owned());
            }
        }
        Ok(ids)
    }

    pub fn contains(&self, id: &str) -> io::Result<bool> {
        Ok(self.pending()?.iter().any(|i| i == id))
    }

    /// Record a revocation. Adding one that is already pending changes nothing.
    pub fn add(&self, id: &str) -> io::Result<()> {
        if !valid(id) {
            return Err(io::Error::other("Not a family ID."));
        }
        let _changing = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let mut ids = self.pending()?;
        if ids.iter().any(|i| i == id) {
            return Ok(());
        }
        ids.push(id.to_owned());
        self.replace(&ids)
    }

    /// Forget a revocation once its record is gone. Clearing one that is not pending
    /// changes nothing.
    pub fn clear(&self, id: &str) -> io::Result<()> {
        let _changing = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let mut ids = self.pending()?;
        let before = ids.len();
        ids.retain(|i| i != id);
        if ids.len() == before {
            return Ok(());
        }
        self.replace(&ids)
    }

    fn replace(&self, ids: &[String]) -> io::Result<()> {
        let temporary = self.directory.join(TEMPORARY);
        private_file(&temporary)?;
        let mut file = File::options()
            .write(true)
            .truncate(true)
            .open(&temporary)?;
        let mut text = String::with_capacity(ids.len() * (ID_LENGTH + 1));
        for id in ids {
            text.push_str(id);
            text.push('\n');
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, self.directory.join(NAME))?;
        // Make the rename itself durable.
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}
