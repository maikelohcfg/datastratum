//! Each run has one native worker lease. SQLite persists intent before any COMMIT.
use super::*;
use crate::private_state::{private_dir, private_file};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::{
    fs::{File, TryLockError},
    path::PathBuf,
    sync::Mutex as StdMutex,
};

const STORAGE: &str = "The private transfer receipt could not be opened or saved.";
const APP: u32 = 0x44535452;
pub(super) struct Lease {
    _file: File,
}
pub(super) struct Store {
    db: StdMutex<Connection>,
    locks: PathBuf,
}
#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Pending {
    pub ordinal: u32,
    pub attempt: u32,
    pub writer: u32,
    pub keys: Vec<i64>,
    pub hashes: Vec<String>,
    pub commit_intent: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Record {
    pub status: TransferStatus,
    pub pending: Option<Pending>,
}
impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        private_dir(dir).map_err(|_| STORAGE)?;
        let dir = dir.canonicalize().map_err(|_| STORAGE)?;
        let locks = dir.join("transfer-leases");
        private_dir(&locks).map_err(|_| STORAGE)?;
        let file = dir.join("transfers.sqlite");
        private_file(&file).map_err(|_| STORAGE)?;
        let mut db = Connection::open_with_flags(
            file,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|_| STORAGE)?;
        db.busy_timeout(Duration::from_secs(3))
            .map_err(|_| STORAGE)?;
        db.pragma_update(None, "trusted_schema", false)
            .map_err(|_| STORAGE)?;
        db.pragma_update(None, "synchronous", "FULL")
            .map_err(|_| STORAGE)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORAGE)?;
        let app: u32 = tx
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .map_err(|_| STORAGE)?;
        let version: u32 = tx
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|_| STORAGE)?;
        if (app, version) == (0, 0) {
            let count: u32 = tx
                .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
                .map_err(|_| STORAGE)?;
            if count != 0 {
                return Err(STORAGE.into());
            }
            tx.execute_batch("CREATE TABLE run (
              id TEXT PRIMARY KEY,source TEXT NOT NULL,scope TEXT NOT NULL,held INTEGER NOT NULL,
              plan TEXT NOT NULL CHECK(length(CAST(plan AS BLOB))<=8388608),
              record TEXT NOT NULL CHECK(length(CAST(record AS BLOB))<=131072)) STRICT;
              CREATE INDEX source_runs ON run(source);
              CREATE UNIQUE INDEX held_target ON run(scope) WHERE held=1;
              CREATE TABLE attempt(run TEXT NOT NULL,ordinal INTEGER NOT NULL,attempt INTEGER NOT NULL,
                writer INTEGER NOT NULL,keys TEXT NOT NULL,outcome TEXT NOT NULL,observation TEXT,
                PRIMARY KEY(run,ordinal,attempt)) STRICT;").map_err(|_|STORAGE)?;
            tx.pragma_update(None, "application_id", APP)
                .map_err(|_| STORAGE)?;
            tx.pragma_update(None, "user_version", 1)
                .map_err(|_| STORAGE)?;
        } else if (app, version) != (APP, 1) {
            return Err(STORAGE.into());
        }
        tx.commit().map_err(|_| STORAGE)?;
        Ok(Self {
            db: StdMutex::new(db),
            locks,
        })
    }
    fn tx<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut db = self.db.lock().map_err(|_| STORAGE)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORAGE)?;
        let result = f(&tx)?;
        tx.commit().map_err(|_| STORAGE)?;
        Ok(result)
    }
    fn try_lease(&self, id: Uuid) -> Result<Option<Lease>> {
        let path = self.locks.join(id.to_string());
        private_file(&path).map_err(|_| STORAGE)?;
        let file = File::options()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|_| STORAGE)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Lease { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(_) => Err(STORAGE.into()),
        }
    }
    pub fn lease(&self, id: Uuid) -> Result<Lease> {
        self.try_lease(id)?
            .ok_or_else(|| "This transfer is already active in another operation.".into())
    }
    pub fn admit(&self, plan: &Plan, status: TransferStatus) -> Result<()> {
        self.tx(|tx| {
            let scope = encode(&(
                &plan.server,
                &status.destination.database,
                &status.destination.table,
            ))?;
            let source = source_scope(&status.source)?;
            let held: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM run WHERE scope=?1 AND held=1)",
                    [&scope],
                    |r| r.get(0),
                )
                .map_err(|_| STORAGE)?;
            if held {
                return Err("Reopen the active or unverified transfer on this MySQL table.".into());
            }
            let id = status.id.clone();
            let body = encode(&Record {
                status,
                pending: None,
            })?;
            tx.execute(
                "INSERT INTO run VALUES (?1,?2,?3,1,?4,?5)",
                params![id, source, scope, encode(plan)?, body],
            )
            .map_err(|_| STORAGE)?;
            Ok(())
        })
    }
    pub fn read(&self, id: Uuid) -> Result<Record> {
        self.tx(|tx| {
            let mut r = read(tx, id)?;
            if matches!(r.status.phase, Phase::Running | Phase::Stopping)
                && let Some(_lease) = self.try_lease(id)?
            {
                r.status.approval_id = None;
                if r.pending.is_some() {
                    r.status.phase = Phase::Unknown;
                    r.status.message =
                        "The desktop stopped during a chunk. Verify its destination.".into();
                } else {
                    r.status.phase = Phase::Paused;
                    r.status.message =
                        "The desktop stopped between chunks. Check its saved ranges.".into();
                }
                write(tx, &mut r)?;
            }
            Ok(r)
        })
    }
    pub fn plan(&self, id: Uuid) -> Result<Plan> {
        self.tx(|tx| {
            let body: String = tx
                .query_row("SELECT plan FROM run WHERE id=?1", [id.to_string()], |r| {
                    r.get(0)
                })
                .map_err(|_| STORAGE)?;
            serde_json::from_str(&body).map_err(|_| STORAGE.into())
        })
    }
    pub fn receipts(&self, s: &TransferEndpoint) -> Result<Vec<TransferReceiptSummary>> {
        let scope = source_scope(s)?;
        let ids = self.tx(|tx| {
            let mut q = tx
                .prepare(
                    "SELECT id FROM run WHERE source=?1 ORDER BY held DESC,rowid DESC LIMIT 100",
                )
                .map_err(|_| STORAGE)?;
            let items = q
                .query_map([scope], |r| r.get::<_, String>(0))
                .map_err(|_| STORAGE)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|_| STORAGE)?;
            Ok(items)
        })?;
        ids.into_iter()
            .map(|id| {
                let s = self.read(uuid(&id)?)?.status;
                Ok(TransferReceiptSummary {
                    id,
                    phase: s.phase,
                    destination: format!(
                        "{} · {}.{}",
                        s.destination.name, s.destination.database, s.destination.table
                    ),
                })
            })
            .collect()
    }
    pub fn edit(
        &self,
        id: Uuid,
        f: impl FnOnce(&Transaction<'_>, &mut Record) -> Result<()>,
    ) -> Result<TransferStatus> {
        self.tx(|tx| {
            let mut r = read(tx, id)?;
            f(tx, &mut r)?;
            write(tx, &mut r)?;
            Ok(r.status)
        })
    }
    pub fn intent(
        &self,
        id: Uuid,
        ordinal: u32,
        c: &Chunk,
        writer: u32,
        keys: Vec<i64>,
        hashes: Vec<String>,
    ) -> Result<TransferStatus> {
        self.edit(id, |tx, r| {
            if r.status.phase == Phase::Stopping {
                return Ok(());
            }
            if r.status.phase != Phase::Running
                || r.pending.is_some()
                || r.status.completed_chunks != ordinal
            {
                return Err(STALE.into());
            }
            let attempt: u32 = tx
                .query_row(
                    "SELECT coalesce(max(attempt),0)+1 FROM attempt WHERE run=?1 AND ordinal=?2",
                    params![id.to_string(), ordinal],
                    |r| r.get(0),
                )
                .map_err(|_| STORAGE)?;
            tx.execute(
                "INSERT INTO attempt VALUES (?1,?2,?3,?4,?5,'staging',NULL)",
                params![id.to_string(), ordinal, attempt, writer, encode(&keys)?],
            )
            .map_err(|_| STORAGE)?;
            r.pending = Some(Pending {
                ordinal,
                attempt,
                writer,
                keys,
                hashes,
                commit_intent: false,
            });
            r.status.first_key = Some(c.first.to_string());
            r.status.last_key = Some(c.last.to_string());
            Ok(())
        })
    }
}
pub(super) fn mark(
    tx: &Transaction<'_>,
    id: &str,
    p: &Pending,
    outcome: Option<&str>,
    observation: Option<&str>,
) -> Result<()> {
    let count = tx
        .execute(
            "UPDATE attempt SET outcome=coalesce(?1,outcome), observation=coalesce(?2,observation)
         WHERE run=?3 AND ordinal=?4 AND attempt=?5",
            params![outcome, observation, id, p.ordinal, p.attempt],
        )
        .map_err(|_| STORAGE)?;
    if count != 1 {
        return Err(STORAGE.into());
    }
    Ok(())
}
fn encode<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|_| STORAGE.into())
}
fn source_scope(s: &TransferEndpoint) -> Result<String> {
    encode(&(&s.profile_id, &s.database, &s.schema, &s.table))
}
fn read(tx: &Connection, id: Uuid) -> Result<Record> {
    let body: Option<String> = tx
        .query_row(
            "SELECT record FROM run WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| STORAGE)?;
    serde_json::from_str(&body.ok_or(NOT_ADMITTED)?).map_err(|_| STORAGE.into())
}
fn write(tx: &Transaction<'_>, r: &mut Record) -> Result<()> {
    if let Some(p) = &r.pending
        && p.commit_intent
        && !matches!(r.status.phase, Phase::Running | Phase::Stopping)
    {
        mark(tx, &r.status.id, p, Some("unknown"), None)?;
    }
    r.status.unknown_attempts = tx
        .query_row(
            "SELECT count(*) FROM attempt WHERE run=?1 AND outcome='unknown'",
            [&r.status.id],
            |row| row.get(0),
        )
        .map_err(|_| STORAGE)?;

    let held = r.pending.is_some() || matches!(r.status.phase, Phase::Running | Phase::Stopping);
    tx.execute(
        "UPDATE run SET held=?1,record=?2 WHERE id=?3",
        params![held, encode(r)?, r.status.id],
    )
    .map_err(|_| "Another transfer has an active or unverified chunk on this table.")?;
    Ok(())
}
