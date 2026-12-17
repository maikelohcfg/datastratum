//! The durable family store behind the assistant endpoint's `Store` interface.
//!
//! Records hold token digests only. A revocation is durable once its family ID is in the
//! journal: the endpoint first saves the revoked marker, which writes the journal entry
//! before the database, then removes the record, which deletes the row before clearing
//! the entry. Loading applies every pending entry before returning any record, so a crash
//! at any step ends revoked, and applying an entry twice does no harm. If pending entries
//! cannot be applied, loading fails and no trust starts.
//!
//! A removal is final: family IDs are random and never used again, so the store refuses
//! any later save of a removed family. Only a write that started before the removal could
//! attempt one, so the IDs are kept in memory and not across a restart.
use super::journal::Journal;
use crate::private_state::{Ownership, open_authority_store};
use datastratum_assistant_endpoint::{FamilyRecord, Store};
use rusqlite::{Connection, params};
use std::{
    collections::HashSet,
    io,
    path::Path,
    sync::{Mutex, MutexGuard},
};

const UNAVAILABLE: &str = "The assistant trust store is unavailable.";

struct Db {
    connection: Connection,
    /// Families removed by this process, checked under the same lock as each write.
    /// This is needed, not a second check: `Endpoint::stop` waits only for its write
    /// bound, so a save that started before it can finish after a later removal.
    removed: HashSet<String>,
}
impl std::ops::Deref for Db {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.connection
    }
}

pub(crate) struct TrustStore {
    db: Mutex<Db>,
    journal: Journal,
    _owner: Ownership,
}

fn failed<E>(_: E) -> io::Error {
    io::Error::other(UNAVAILABLE)
}

impl TrustStore {
    /// Open the store in its own private directory under the application's private
    /// state, owned by this process for its lifetime.
    pub fn open(private: &Path) -> Result<Self, String> {
        let directory = private.join("assistant-trust");
        let (db, owner) = open_authority_store(&directory, "trust.sqlite")?;
        // A restore from a backup would undo revocations made after it (ADR 0027). Trust
        // that cannot be excluded is not kept at all.
        super::backup::exclude(&directory).map_err(|_| UNAVAILABLE)?;
        // fullfsync: on macOS a plain fsync leaves writes in the drive's cache, so a
        // rotation saved before a power loss could vanish and force a new sign-in.
        db.execute_batch(
            "PRAGMA trusted_schema=OFF;
             PRAGMA fullfsync=ON;
             CREATE TABLE IF NOT EXISTS families(id TEXT PRIMARY KEY, record TEXT NOT NULL);",
        )
        .map_err(|_| UNAVAILABLE)?;
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|_| UNAVAILABLE)?;
        match version {
            0 => db
                .execute_batch("PRAGMA user_version=1;")
                .map_err(|_| UNAVAILABLE)?,
            1 => (),
            _ => return Err(UNAVAILABLE.into()),
        }
        let directory = directory.canonicalize().map_err(|_| UNAVAILABLE)?;
        let journal = Journal::open(&directory).map_err(|_| UNAVAILABLE)?;
        Ok(Self {
            db: Mutex::new(Db {
                connection: db,
                removed: HashSet::new(),
            }),
            journal,
            _owner: owner,
        })
    }

    /// Revocations decided but not yet applied to the database.
    #[cfg(test)]
    pub fn pending_revocations(&self) -> io::Result<usize> {
        Ok(self.journal.pending()?.len())
    }

    fn db(&self) -> MutexGuard<'_, Db> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn delete(&self, id: &str) -> io::Result<()> {
        let mut db = self.db();
        db.execute("DELETE FROM families WHERE id=?1", params![id])
            .map_err(failed)?;
        db.removed.insert(id.to_owned());
        Ok(())
    }

    fn upsert(&self, record: &FamilyRecord) -> io::Result<()> {
        let json = serde_json::to_string(record).map_err(failed)?;
        let db = self.db();
        if db.removed.contains(&record.id) {
            return Err(io::Error::other("The family was removed."));
        }
        db.execute(
            "INSERT INTO families(id, record) VALUES(?1, ?2)
                 ON CONFLICT(id) DO UPDATE SET record=excluded.record",
            params![record.id, json],
        )
        .map(|_| ())
        .map_err(failed)
    }

    /// Delete every family with a pending revocation, then clear its entry.
    fn apply_pending(&self) -> io::Result<()> {
        for id in self.journal.pending()? {
            self.delete(&id)?;
            self.journal.clear(&id)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn full_sync(&self) -> bool {
        self.db()
            .query_row("PRAGMA fullfsync", [], |r| r.get::<_, i64>(0))
            .unwrap()
            == 1
    }

    #[cfg(test)]
    pub(super) fn journal(&self) -> &Journal {
        &self.journal
    }

    #[cfg(test)]
    pub(super) fn row(&self, id: &str) -> Option<FamilyRecord> {
        use rusqlite::OptionalExtension;
        let json: Option<String> = self
            .db()
            .query_row(
                "SELECT record FROM families WHERE id=?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        json.map(|j| serde_json::from_str(&j).unwrap())
    }

    #[cfg(test)]
    pub(super) fn delete_row(&self, id: &str) {
        self.delete(id).unwrap();
    }
}

impl Store for TrustStore {
    fn load(&self) -> io::Result<Vec<FamilyRecord>> {
        // No trust starts while a revocation is pending.
        self.apply_pending()?;
        let db = self.db();
        let mut query = db
            .prepare("SELECT id, record FROM families ORDER BY id")
            .map_err(failed)?;
        let rows = query
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(failed)?;
        let mut records = Vec::new();
        for row in rows {
            let (id, json) = row.map_err(failed)?;
            // An unreadable or mismatched record fails closed rather than being skipped.
            let record: FamilyRecord = serde_json::from_str(&json).map_err(failed)?;
            if record.id != id {
                return Err(failed(()));
            }
            records.push(record);
        }
        Ok(records)
    }

    fn save(&self, record: &FamilyRecord) -> io::Result<()> {
        if record.revoked {
            // The journal entry alone makes the revocation durable. The marker in the
            // database is a second copy and may fail.
            self.journal.add(&record.id)?;
            let _ = self.upsert(record);
            return Ok(());
        }
        // A family with a pending revocation is never written back as live.
        if self.journal.contains(&record.id)? {
            return Err(io::Error::other("The family is being revoked."));
        }
        self.upsert(record)
    }

    /// The journal entry alone. It never waits for a database write.
    fn mark_revoked(&self, family: &str) -> io::Result<()> {
        self.journal.add(family)
    }

    fn remove(&self, family: &str) -> io::Result<()> {
        self.delete(family)?;
        // The row is gone. A stale entry would only be applied again at the next start.
        let _ = self.journal.clear(family);
        Ok(())
    }
}
