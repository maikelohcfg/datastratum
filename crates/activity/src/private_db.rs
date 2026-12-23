//! Open a bounded, private SQLite sidecar belonging to an application journal.
use crate::Journal;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;
use thiserror::Error;

const PAGES: u32 = 8192; // 32 MiB at the required 4 KiB page size.

pub(super) struct PrivateDatabase {
    pub file: &'static str,
    pub application_id: u32,
    pub version: u32,
    pub schema: &'static str,
    /// How long an open or write waits for another connection's transaction, which
    /// in a rollback journal includes the syncs of its commit. Every journal task of
    /// a process waits behind this one (application::Activity runs them one at a
    /// time), so a store that is only optional for its caller keeps it short.
    pub busy: Duration,
}

#[derive(Debug, Error)]
pub(super) enum OpenError {
    #[error("private database unavailable")]
    Unavailable,
    #[error("private database I/O failed")]
    Io(#[from] std::io::Error),
    #[error("private database storage failed")]
    Storage(#[from] rusqlite::Error),
}

fn check_file(path: &Path) -> Result<bool, OpenError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(OpenError::Unavailable),
    };
    if !metadata.is_file() {
        return Err(OpenError::Unavailable);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 || metadata.nlink() != 1 {
            return Err(OpenError::Unavailable);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT, including NTFS junctions. The trusted
        // parent is the user's private application-data directory.
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(OpenError::Unavailable);
        }
    }
    Ok(true)
}

impl PrivateDatabase {
    fn initialize(&self, path: &Path, audit_name: &str) -> Result<(), OpenError> {
        let parent = path.parent().ok_or(OpenError::Unavailable)?;
        let file = tempfile::Builder::new()
            .prefix(".datastratum-private-")
            .tempfile_in(parent)?;
        let mut db = Connection::open_with_flags(
            file.path(),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.execute_batch(
            "PRAGMA page_size=4096; PRAGMA auto_vacuum=FULL; PRAGMA secure_delete=ON;",
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TABLE origin (audit_file TEXT PRIMARY KEY) STRICT")?;
        tx.execute_batch(self.schema)?;
        tx.execute("INSERT INTO origin VALUES(?1)", [audit_name])?;
        tx.pragma_update(None, "application_id", self.application_id)?;
        tx.pragma_update(None, "user_version", self.version)?;
        tx.commit()?;
        drop(db);
        file.as_file().sync_all()?;
        // Publish a fully identified store and never adopt another process's
        // unmarked or unrelated file. Close the ordinary descriptor before publish.
        match file.into_temp_path().persist_noclobber(path) {
            Ok(()) => {
                #[cfg(unix)]
                fs::File::open(parent)?.sync_all()?;
            }
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err(OpenError::Unavailable),
        }
        Ok(())
    }

    pub(super) fn open(
        &self,
        journal: &Journal,
        write: bool,
        create: bool,
    ) -> Result<Option<Connection>, OpenError> {
        let path = journal.path.with_file_name(self.file);
        let audit_name = journal
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(OpenError::Unavailable)?;
        if audit_name == self.file {
            return Err(OpenError::Unavailable);
        }
        if !check_file(&path)? {
            if !create {
                return Ok(None);
            }
            self.initialize(&path, audit_name)?;
            if !check_file(&path)? {
                return Err(OpenError::Unavailable);
            }
        }
        for suffix in ["-journal", "-wal", "-shm"] {
            check_file(&path.with_file_name(format!("{}{suffix}", self.file)))?;
        }
        let access = if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        let db = Connection::open_with_flags(&path, access | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
        db.busy_timeout(self.busy)?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;",
        )?;
        let app: u32 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
        let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if app != self.application_id || version != self.version {
            return Err(OpenError::Unavailable);
        }
        let belongs: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM origin WHERE audit_file=?1)",
            [audit_name],
            |r| r.get(0),
        )?;
        if !belongs {
            return Err(OpenError::Unavailable);
        }
        if write {
            let page_size: u32 = db.pragma_query_value(None, "page_size", |r| r.get(0))?;
            let auto_vacuum: u32 = db.pragma_query_value(None, "auto_vacuum", |r| r.get(0))?;
            let journal_mode: String = db.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
            if page_size != 4096 || auto_vacuum != 1 || journal_mode != "delete" {
                return Err(OpenError::Unavailable);
            }
            let accepted: u32 =
                db.pragma_update_and_check(None, "max_page_count", PAGES, |row| row.get(0))?;
            if accepted != PAGES {
                return Err(OpenError::Unavailable);
            }
            db.execute_batch("PRAGMA secure_delete=ON; PRAGMA journal_size_limit=0;")?;
        }
        Ok(Some(db))
    }
}
