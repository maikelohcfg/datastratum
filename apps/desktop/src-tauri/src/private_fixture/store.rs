//! Private metadata for vault references and restart verification. Sample rows stay in memory.
use super::*;
use crate::private_state::{private_dir, private_file};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::fs::{File, TryLockError};

const STORAGE: &str = "The private fixture metadata is unavailable.";
const APP: i64 = 0x44534658;

pub(super) struct Lease(File);

impl Drop for Lease {
    fn drop(&mut self) {
        // A concurrent process launch can temporarily inherit this open file
        // description. Release ownership when this operation has finished.
        let _ = self.0.unlock();
    }
}

pub(super) struct Store {
    db: Connection,
    dir: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub(super) struct Record {
    pub session: String,
    pub scope: String,
    pub path: PathBuf,
    pub digest: String,
    pub grant: String,
    pub receipt: FixtureReceipt,
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        private_dir(root).map_err(|_| STORAGE)?;
        let dir = root
            .canonicalize()
            .map_err(|_| STORAGE)?
            .join("private-fixtures");
        private_dir(&dir).map_err(|_| STORAGE)?;
        let path = dir.join("metadata.sqlite");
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
        let app: i64 = tx
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(|_| STORAGE)?;
        let v: i64 = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|_| STORAGE)?;
        if (app, v) == (0, 0) {
            let n: i64 = tx
                .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
                .map_err(|_| STORAGE)?;
            if n != 0 {
                return Err(STORAGE.into());
            }
            tx.execute_batch("CREATE TABLE device_key(profile TEXT NOT NULL, id TEXT PRIMARY KEY,
                label TEXT NOT NULL COLLATE NOCASE, ready INTEGER NOT NULL, UNIQUE(profile,label)) STRICT;
                CREATE TABLE run(id TEXT PRIMARY KEY, scope TEXT NOT NULL, grant TEXT NOT NULL, pending INTEGER NOT NULL,
                body TEXT NOT NULL CHECK(length(CAST(body AS BLOB)) <= 131072)) STRICT;
                CREATE INDEX run_scope ON run(scope,pending);
                CREATE INDEX visible_keys ON device_key(profile,ready);
                CREATE INDEX pending_destination ON run(grant) WHERE pending=1;").map_err(|_| STORAGE)?;
            tx.pragma_update(None, "application_id", APP)
                .map_err(|_| STORAGE)?;
            tx.pragma_update(None, "user_version", 1)
                .map_err(|_| STORAGE)?;
        } else if (app, v) != (APP, 1) {
            return Err(STORAGE.into());
        }
        tx.commit().map_err(|_| STORAGE)?;
        Ok(Self { db, dir })
    }

    pub fn lease(&self, name: &str) -> Result<Option<Lease>> {
        // Each operation has a fixed lock filename supplied by its native caller.
        let path = self.dir.join(name);
        private_file(&path).map_err(|_| STORAGE)?;
        let file = File::options()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|_| STORAGE)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Lease(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(_) => Err(STORAGE.into()),
        }
    }

    pub fn keys(&self, profile: &str, before: Option<&str>) -> Result<FixtureKeyPage> {
        let before = match before {
            Some(id) => self
                .db
                .query_row(
                    "SELECT rowid FROM device_key WHERE profile=? AND id=? AND ready=1",
                    params![profile, parse(id)?.to_string()],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .map_err(|_| STORAGE)?
                .ok_or("The device key cursor belongs to another profile.")?,
            None => i64::MAX,
        };
        let mut q=self.db.prepare("SELECT id,label FROM device_key WHERE profile=? AND ready=1 AND rowid<? ORDER BY rowid DESC LIMIT 65").map_err(|_| STORAGE)?;
        let mut keys = q
            .query_map(params![profile, before], |r| {
                Ok(FixtureKey {
                    id: r.get(0)?,
                    label: r.get(1)?,
                })
            })
            .map_err(|_| STORAGE)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|_| STORAGE)?;
        let next = if keys.len() > 64 {
            keys.pop();
            keys.last().map(|k| k.id.clone())
        } else {
            None
        };
        Ok(FixtureKeyPage { keys, next })
    }
    pub fn key(&self, profile: &str, id: &str) -> Result<FixtureKey> {
        self.db
            .query_row(
                "SELECT label FROM device_key WHERE profile=? AND id=? AND ready=1",
                params![profile, id],
                |r| {
                    Ok(FixtureKey {
                        id: id.to_owned(),
                        label: r.get(0)?,
                    })
                },
            )
            .optional()
            .map_err(|_| STORAGE)?
            .ok_or_else(|| KEY.into())
    }
    pub fn reserve_key(&self, profile: &str, label: &str) -> Result<(FixtureKey, bool)> {
        if let Some((id, label, ready)) = self
            .db
            .query_row(
                "SELECT id,label,ready FROM device_key WHERE profile=? AND label=? COLLATE NOCASE",
                params![profile, label],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|_| STORAGE)?
        {
            return Ok((FixtureKey { id, label }, ready));
        }
        let key = FixtureKey {
            id: Uuid::new_v4().to_string(),
            label: label.to_owned(),
        };
        self.db
            .execute(
                "INSERT INTO device_key(profile,id,label,ready) VALUES (?,?,?,0)",
                params![profile, key.id, label],
            )
            .map_err(|_| STORAGE)?;
        Ok((key, false))
    }
    pub fn mark_key_ready(&self, key: &FixtureKey) -> Result<()> {
        self.db
            .execute("UPDATE device_key SET ready=1 WHERE id=?", [&key.id])
            .map_err(|_| STORAGE)?;
        Ok(())
    }
    pub fn get(&self, id: Uuid) -> Result<Option<Record>> {
        self.db
            .query_row("SELECT body FROM run WHERE id=?", [id.to_string()], |r| {
                r.get::<_, String>(0)
            })
            .optional()
            .map_err(|_| STORAGE)?
            .map(|s| serde_json::from_str(&s).map_err(|_| STORAGE.into()))
            .transpose()
    }
    pub fn latest(&self, scope: &str) -> Result<Option<FixtureReceipt>> {
        self.db
            .query_row(
                "SELECT body FROM run WHERE scope=? ORDER BY rowid DESC LIMIT 1",
                [scope],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| STORAGE)?
            .map(|s| {
                serde_json::from_str::<Record>(&s)
                    .map(|r| r.receipt)
                    .map_err(|_| STORAGE.into())
            })
            .transpose()
    }
    pub fn history(&self, scope: &str, before: Option<&str>) -> Result<FixtureHistoryPage> {
        let before = match before {
            Some(id) => self
                .db
                .query_row(
                    "SELECT rowid FROM run WHERE scope=? AND id=?",
                    params![scope, parse(id)?.to_string()],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .map_err(|_| STORAGE)?
                .ok_or("The fixture history cursor belongs to another source.")?,
            None => i64::MAX,
        };
        let mut q=self.db.prepare("SELECT body FROM run WHERE scope=? AND pending=1 AND rowid<? ORDER BY rowid DESC LIMIT 33").map_err(|_| STORAGE)?;
        let rows = q
            .query_map(params![scope, before], |r| r.get::<_, String>(0))
            .map_err(|_| STORAGE)?;
        let mut records = rows
            .map(|s| {
                serde_json::from_str::<Record>(&s.map_err(|_| STORAGE)?)
                    .map_err(|_| STORAGE.to_owned())
            })
            .collect::<Result<Vec<_>>>()?;
        drop(q);
        let next = if records.len() > 32 {
            records.pop();
            records.last().map(|r| r.receipt.id.clone())
        } else {
            None
        };
        let receipts = records
            .into_iter()
            .map(|r| self.recovered(r).map(|r| r.receipt))
            .collect::<Result<Vec<_>>>()?;
        Ok(FixtureHistoryPage { receipts, next })
    }
    pub fn admit(&mut self, r: &Record) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORAGE)?;
        let occupied: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM run WHERE grant=? AND pending=1)",
                [&r.grant],
                |row| row.get(0),
            )
            .map_err(|_| STORAGE)?;
        if occupied {
            return Err("This destination belongs to an earlier unverified fixture. Verify it or choose a different destination.".into());
        }
        let body = serde_json::to_string(r).map_err(|_| STORAGE)?;
        tx.execute(
            "INSERT INTO run(id,scope,grant,pending,body) VALUES(?,?,?,1,?)",
            params![r.receipt.id, r.scope, r.grant, body],
        )
        .map_err(|_| STORAGE)?;
        tx.commit().map_err(|_| STORAGE)?;
        Ok(())
    }
    pub fn save(&self, r: &Record) -> Result<()> {
        let pending = matches!(
            r.receipt.phase,
            FixturePhase::Writing | FixturePhase::Published | FixturePhase::Unverified
        );
        let body = serde_json::to_string(r).map_err(|_| STORAGE)?;
        let n = self
            .db
            .execute(
                "UPDATE run SET pending=?,body=? WHERE id=? AND scope=?",
                params![pending, body, r.receipt.id, r.scope],
            )
            .map_err(|_| STORAGE)?;
        if n != 1 {
            return Err(STORAGE.into());
        }
        Ok(())
    }
    pub fn recovered(&self, mut r: Record) -> Result<Record> {
        if r.receipt.phase == FixturePhase::Writing
            && let Some(_lease) = self.lease("writer.lock")?
        {
            // A process can die either side of no-replace publication. Never rerun it.
            r = self.get(parse(&r.receipt.id)?)?.ok_or(STORAGE)?;
            if r.receipt.phase == FixturePhase::Writing {
                r.set(
                    FixturePhase::Unverified,
                    "The writer closed before confirming publication. Verify the selected file.",
                );
                self.save(&r)?;
            }
        }
        Ok(r)
    }
}

impl Record {
    pub fn set(&mut self, phase: FixturePhase, message: &str) {
        self.receipt.phase = phase;
        self.receipt.message = message.into();
    }
}

#[cfg(all(test, unix))]
#[test]
fn persistent_lease_releases_while_a_duplicate_description_is_still_open() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let lease = store.lease("key-creation.lock").unwrap().unwrap();
    let inherited = lease.0.try_clone().unwrap();
    assert!(store.lease("key-creation.lock").unwrap().is_none());
    drop(lease);
    assert!(store.lease("key-creation.lock").unwrap().is_some());
    drop(inherited);
}
