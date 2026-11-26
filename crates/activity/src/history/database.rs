use crate::{Error, Journal};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

const ID: u32 = 0x44534849; // DSHI
const VERSION: u32 = 1;
const PAGES: u32 = 8192; // 32 MiB at the store's fixed 4 KiB page size.
const FILE: &str = "query-history.sqlite";
const SCHEMA: &str = "
    CREATE TABLE origin (audit_file TEXT PRIMARY KEY) STRICT;
    CREATE TABLE policy (
        connection TEXT NOT NULL, revision INTEGER NOT NULL,
        enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
        days INTEGER NOT NULL CHECK(days IN (1,7,30)), generation TEXT NOT NULL,
        last_position INTEGER NOT NULL DEFAULT 0 CHECK(last_position>=0),
        PRIMARY KEY(connection,revision)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE entry (
        id TEXT PRIMARY KEY, connection TEXT NOT NULL, revision INTEGER NOT NULL,
        session TEXT NOT NULL, queued_seq INTEGER NOT NULL, accepted_ms INTEGER NOT NULL,
        position INTEGER NOT NULL CHECK(position>0),
        scope TEXT NOT NULL CHECK(scope IN ('statement','selection','all')),
        ordinal INTEGER NOT NULL, statement_count INTEGER NOT NULL, kind TEXT NOT NULL,
        body_bytes INTEGER NOT NULL CHECK(body_bytes BETWEEN 0 AND 16384),
        CHECK(statement_count BETWEEN 1 AND 128 AND ordinal BETWEEN 1 AND statement_count),
        FOREIGN KEY(connection,revision) REFERENCES policy(connection,revision)
    ) STRICT;
    CREATE INDEX entry_scope ON entry(connection,revision,accepted_ms DESC,position DESC);
    CREATE INDEX entry_age ON entry(accepted_ms,queued_seq,id);
    CREATE TABLE template (
        id TEXT PRIMARY KEY REFERENCES entry(id) ON DELETE CASCADE, body TEXT NOT NULL
    ) STRICT;
";

fn check_file(path: &Path) -> Result<bool, Error> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(Error::HistoryUnavailable),
    };
    if !metadata.is_file() {
        return Err(Error::HistoryUnavailable);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 || metadata.nlink() != 1 {
            return Err(Error::HistoryUnavailable);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT, including NTFS junctions. The trusted
        // parent is the user's private application-data directory.
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(Error::HistoryUnavailable);
        }
    }
    Ok(true)
}

fn initialize(path: &Path, audit_name: &str) -> Result<(), Error> {
    let parent = path.parent().ok_or(Error::HistoryUnavailable)?;
    let file = tempfile::Builder::new()
        .prefix(".datastratum-history-")
        .tempfile_in(parent)?;
    let mut db = Connection::open_with_flags(
        file.path(),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.execute_batch("PRAGMA page_size=4096; PRAGMA auto_vacuum=FULL; PRAGMA secure_delete=ON;")?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA)?;
    tx.execute("INSERT INTO origin VALUES(?1)", [audit_name])?;
    tx.pragma_update(None, "application_id", ID)?;
    tx.pragma_update(None, "user_version", VERSION)?;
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
        Err(_) => return Err(Error::HistoryUnavailable),
    }
    Ok(())
}

pub(super) fn open(
    journal: &Journal,
    write: bool,
    create: bool,
) -> Result<Option<Connection>, Error> {
    let path = journal.path.with_file_name(FILE);
    let audit_name = journal
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(Error::HistoryUnavailable)?;
    if audit_name == FILE {
        return Err(Error::HistoryUnavailable);
    }
    if !check_file(&path)? {
        if !create {
            return Ok(None);
        }
        initialize(&path, audit_name)?;
        if !check_file(&path)? {
            return Err(Error::HistoryUnavailable);
        }
    }
    for suffix in ["-journal", "-wal", "-shm"] {
        check_file(&path.with_file_name(format!("{FILE}{suffix}")))?;
    }
    let access = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(&path, access | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    db.busy_timeout(Duration::from_millis(350))?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;",
    )?;
    let app: u32 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if app != ID || version != VERSION {
        return Err(Error::HistoryUnavailable);
    }
    let belongs: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM origin WHERE audit_file=?1)",
        [audit_name],
        |r| r.get(0),
    )?;
    if !belongs {
        return Err(Error::HistoryUnavailable);
    }
    if write {
        let page_size: u32 = db.pragma_query_value(None, "page_size", |r| r.get(0))?;
        let auto_vacuum: u32 = db.pragma_query_value(None, "auto_vacuum", |r| r.get(0))?;
        let journal_mode: String = db.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
        if page_size != 4096 || auto_vacuum != 1 || journal_mode != "delete" {
            return Err(Error::HistoryUnavailable);
        }
        db.pragma_update(None, "max_page_count", PAGES)?;
        db.execute_batch("PRAGMA secure_delete=ON; PRAGMA journal_size_limit=0;")?;
    }
    Ok(Some(db))
}

pub(super) fn expire(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM entry WHERE EXISTS(
           SELECT 1 FROM policy p WHERE p.connection=entry.connection AND p.revision=entry.revision
           AND (p.enabled=0 OR entry.accepted_ms <= CAST(unixepoch('subsec')*1000 AS INTEGER)-p.days*86400000))",
        [],
    )?;
    Ok(())
}

pub(super) fn bound(db: &Connection, connection: &str, revision: u32) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM entry WHERE id IN (SELECT id FROM entry WHERE connection=?1 AND revision=?2
         ORDER BY accepted_ms DESC,queued_seq DESC,id DESC LIMIT -1 OFFSET 1000)",
        params![connection, revision],
    )?;
    let (count, bytes): (i64, i64) = db.query_row(
        "SELECT count(*),coalesce(sum(body_bytes),0) FROM entry",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if count > 4096 || bytes > 8 * 1024 * 1024 {
        db.execute_batch(
            "DELETE FROM entry WHERE id IN (
             SELECT id FROM (
               SELECT id,row_number() OVER newest AS pos,sum(body_bytes) OVER newest AS total
               FROM entry WINDOW newest AS (ORDER BY accepted_ms DESC,queued_seq DESC,id DESC)
             ) WHERE pos>4096 OR total>8388608)",
        )?;
    }
    Ok(())
}
