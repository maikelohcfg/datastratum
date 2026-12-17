//! Private receipts and an interprocess lease for each admitted request.
use super::*;
use crate::private_state::{private_dir, private_file};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    fs::{File, TryLockError},
    sync::Mutex,
};

const STORAGE: &str = "The private backup receipt store could not be read or saved.";
const APP_ID: u32 = 0x44534252;
pub(super) struct Store {
    db: Mutex<Connection>,
    dir: PathBuf,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        private_dir(dir).map_err(|_| STORAGE)?;
        let dir = dir
            .canonicalize()
            .map_err(|_| STORAGE)?
            .join("postgres-backups");
        private_dir(&dir).map_err(|_| STORAGE)?;
        let path = dir.join("receipts.sqlite");
        private_file(&path).map_err(|_| STORAGE)?;
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|_| STORAGE)?;
        db.busy_timeout(Duration::from_secs(4))
            .map_err(|_| STORAGE)?;
        db.pragma_update(None, "trusted_schema", false)
            .map_err(|_| STORAGE)?;
        db.pragma_update(None, "synchronous", "FULL")
            .map_err(|_| STORAGE)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORAGE)?;
        let id: u32 = tx
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(|_| STORAGE)?;
        let version: u32 = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|_| STORAGE)?;
        if (id, version) == (0, 0) {
            let objects: u32 = tx
                .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
                .map_err(|_| STORAGE)?;
            if objects != 0 {
                return Err(STORAGE.into());
            }
            tx.execute_batch("CREATE TABLE receipt (
                id TEXT PRIMARY KEY, source TEXT NOT NULL, destination TEXT, saved INTEGER NOT NULL, target TEXT, held INTEGER NOT NULL,
                summary TEXT NOT NULL, body TEXT NOT NULL CHECK (length(CAST(body AS BLOB))<=33554432)
            ) STRICT;
            CREATE UNIQUE INDEX active_target ON receipt(target) WHERE held=1;
            CREATE INDEX source_receipts ON receipt(source);
            CREATE INDEX target_receipts ON receipt(destination);").map_err(|_| STORAGE)?;
            tx.pragma_update(None, "application_id", APP_ID)
                .map_err(|_| STORAGE)?;
            tx.pragma_update(None, "user_version", 1)
                .map_err(|_| STORAGE)?;
        } else if (id, version) != (APP_ID, 1) {
            return Err(STORAGE.into());
        }
        tx.commit().map_err(|_| STORAGE)?;
        Ok(Self {
            db: Mutex::new(db),
            dir,
        })
    }

    pub fn try_lease(&self, id: Uuid) -> Result<Option<File>> {
        let path = self.dir.join(format!("{id}.lock"));
        private_file(&path).map_err(|_| STORAGE)?;
        let f = File::options()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|_| STORAGE)?;
        match f.try_lock() {
            Ok(()) => Ok(Some(f)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(_) => Err(STORAGE.into()),
        }
    }
    pub fn lease(&self, id: Uuid) -> Result<File> {
        self.try_lease(id)?
            .ok_or_else(|| "This job is still active. Read its latest receipt.".into())
    }
    pub fn existing_lease(&self, id: Uuid) -> Result<File> {
        self.exists(id)?;
        self.lease(id)
    }
    pub fn exists(&self, id: Uuid) -> Result<()> {
        let db = self.db.lock().map_err(|_| STORAGE)?;
        let found: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM receipt WHERE id=?1)",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(|_| STORAGE)?;
        if found {
            Ok(())
        } else {
            Err("This backup or restore receipt is unavailable.".into())
        }
    }
    pub fn read(&self, id: Uuid) -> Result<Record> {
        let db = self.db.lock().map_err(|_| STORAGE)?;
        let body: Option<String> = db
            .query_row(
                "SELECT body FROM receipt WHERE id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| STORAGE)?;
        let mut r: Record =
            serde_json::from_str(&body.ok_or("This backup or restore receipt is unavailable.")?)
                .map_err(|_| STORAGE)?;
        // Receipts saved by an earlier version have no stored holdsTarget.
        r.status.holds_target = r.held;
        Ok(r)
    }
    // Callers hold the corresponding receipt lease for the entire read/change/write.
    // The unique index independently excludes other receipts for an unresolved target.
    pub fn save(&self, r: &mut Record) -> Result<()> {
        r.status.holds_target = r.held;
        let r = &*r;
        let body = serde_json::to_string(r).map_err(|_| STORAGE)?;
        let s = &r.status;
        let tag = match s.operation {
            Op::Backup => "Backup",
            Op::Restore => "Restore",
        };
        let db_name = s.target.as_ref().unwrap_or(&s.source);
        let label = format!("{tag} · {} · {}", db_name.name, db_name.database);
        let summary = serde_json::to_string(&BackupSummary {
            id: s.id.clone(),
            label,
            phase: s.phase,
            source: s.source.clone(),
            operation: s.operation,
        })
        .map_err(|_| STORAGE)?;
        let target = r
            .target
            .as_ref()
            .map(|t| format!("{}:{}", t.cluster, t.oid));
        let db = self.db.lock().map_err(|_| STORAGE)?;
        db.execute("INSERT INTO receipt(id,source,target,held,summary,body,destination,saved) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
            ON CONFLICT(id) DO UPDATE SET target=excluded.target,held=excluded.held,summary=excluded.summary,body=excluded.body,saved=excluded.saved",
            params![s.id,s.source.profile_id,target,r.held,summary,body,s.target.as_ref().map(|e|&e.profile_id),s.operation==Op::Backup && s.phase==Phase::Saved])
            .map_err(|e|match e {
                rusqlite::Error::SqliteFailure(ref detail,_) if detail.extended_code==rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
                    "This target has an active or unverified restore. Open its receipt and verify the outcome first.",
                _=>STORAGE,
            })?;
        Ok(())
    }
    pub fn list(
        &self,
        profile: &str,
        after: Option<&str>,
    ) -> Result<(Vec<BackupSummary>, Option<String>)> {
        const PAGE: usize = 50;
        let db = self.db.lock().map_err(|_| STORAGE)?;
        let before = match after {
            None => i64::MAX,
            Some(cursor) => {
                let (scope, last) = cursor
                    .split_once('/')
                    .ok_or("Invalid backup history cursor.")?;
                if scope != profile || uuid(last).is_err() {
                    return Err(
                        "The backup history cursor belongs to a different connection.".into(),
                    );
                }
                db.query_row("SELECT rowid FROM receipt WHERE id=?1 AND (source=?2 OR destination=?2 OR saved=1)",
                    params![last,profile],|r|r.get(0)).optional().map_err(|_|STORAGE)?.ok_or("The backup history cursor is no longer available.")?
            }
        };
        let mut stmt=db.prepare("SELECT summary FROM receipt WHERE (source=?1 OR destination=?1 OR saved=1) AND rowid < ?2 ORDER BY rowid DESC LIMIT ?3").map_err(|_|STORAGE)?;
        let raw = stmt
            .query_map(params![profile, before, (PAGE + 1) as i64], |r| {
                r.get::<_, String>(0)
            })
            .map_err(|_| STORAGE)?;
        let mut rows: Vec<BackupSummary> = raw
            .map(|s| serde_json::from_str(&s.map_err(|_| STORAGE)?).map_err(|_| STORAGE.into()))
            .collect::<Result<_>>()?;
        let next = if rows.len() > PAGE {
            rows.truncate(PAGE);
            rows.last().map(|s| format!("{profile}/{}", s.id))
        } else {
            None
        };
        Ok((rows, next))
    }
}
