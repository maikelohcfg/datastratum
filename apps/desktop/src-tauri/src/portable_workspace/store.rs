//! Device-local workspace decisions. The shared directory is opened read-only.
use super::*;
use crate::private_state::open_authority_store;
use rusqlite::{Connection, OptionalExtension, params};

pub(super) struct Overlay {
    db: Connection,
    _lock: crate::private_state::Ownership,
}
const FAILED: &str = "The private workspace trust store is unavailable.";
impl Overlay {
    pub fn open(directory: &Path) -> Result<Self> {
        let (db, lock) =
            open_authority_store(&directory.join("portable-workspaces"), "overlays.sqlite")?;
        db.execute_batch(
            "PRAGMA trusted_schema=off;
            CREATE TABLE IF NOT EXISTS workspace_trust (
               folder TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, valid INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS workspace_mapping (
               folder TEXT NOT NULL, reference TEXT NOT NULL, profile_id TEXT NOT NULL,
               profile_revision INTEGER NOT NULL, name TEXT NOT NULL, db_name TEXT NOT NULL,
               environment TEXT NOT NULL, driver TEXT NOT NULL,
               PRIMARY KEY(folder,reference));
            CREATE TABLE IF NOT EXISTS schedule_authorities(
               folder TEXT NOT NULL, reference TEXT NOT NULL, token TEXT NOT NULL,
               PRIMARY KEY(folder,reference));
            CREATE TRIGGER IF NOT EXISTS changed_workspace_trust AFTER UPDATE ON workspace_trust
                BEGIN DELETE FROM schedule_authorities WHERE folder=OLD.folder; END;
            CREATE TRIGGER IF NOT EXISTS removed_workspace_trust AFTER DELETE ON workspace_trust
                BEGIN DELETE FROM schedule_authorities WHERE folder=OLD.folder; END;
            CREATE TRIGGER IF NOT EXISTS changed_workspace_mapping AFTER UPDATE ON workspace_mapping
                BEGIN DELETE FROM schedule_authorities WHERE folder=OLD.folder AND reference=OLD.reference; END;",
        )
        .map_err(|_| FAILED)?;
        Ok(Self { db, _lock: lock })
    }
    pub fn status(&self, folder: &str, fingerprint: &str) -> Result<(bool, bool)> {
        // Observing a change permanently retires this decision, including if another
        // process restores earlier bytes. Only explicit consent may re-enable it.
        self.db
            .execute(
                "UPDATE workspace_trust SET valid=0 WHERE folder=? AND valid=1 AND fingerprint<>?",
                params![folder, fingerprint],
            )
            .map_err(|_| FAILED)?;
        let reviewed = self
            .db
            .query_row(
                "SELECT valid FROM workspace_trust WHERE folder=?",
                [folder],
                |r| r.get::<_, bool>(0),
            )
            .optional()
            .map_err(|_| FAILED)?;
        Ok((reviewed == Some(true), reviewed == Some(false)))
    }
    pub fn invalidate(&self, folder: &str) -> Result<()> {
        self.db
            .execute(
                "UPDATE workspace_trust SET valid=0 WHERE folder=? AND valid=1",
                [folder],
            )
            .map_err(|_| FAILED)?;
        Ok(())
    }
    pub fn trust(&self, folder: &str, fingerprint: &str) -> Result<()> {
        self.db.execute("INSERT INTO workspace_trust VALUES(?,?,1) ON CONFLICT(folder) DO UPDATE SET fingerprint=excluded.fingerprint,valid=1",params![folder,fingerprint]).map_err(|_|FAILED)?;
        Ok(())
    }
    pub fn forget(&self, folder: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM workspace_trust WHERE folder=?", [folder])
            .map_err(|_| FAILED)?;
        Ok(())
    }
    pub fn schedule_authority(&self, folder: &str, reference: &str) -> Result<String> {
        self.db.execute("INSERT INTO schedule_authorities(folder,reference,token) VALUES(?,?,?) ON CONFLICT(folder,reference) DO NOTHING",
            params![folder,reference,Uuid::new_v4().to_string()]).map_err(|_|FAILED)?;
        self.db
            .query_row(
                "SELECT token FROM schedule_authorities WHERE folder=? AND reference=?",
                params![folder, reference],
                |r| r.get(0),
            )
            .map_err(|_| FAILED.into())
    }
    pub fn mapping(&self, folder: &str, reference: &str) -> Result<Option<PortableProfile>> {
        self.db
            .query_row(
                "SELECT profile_id,profile_revision,name,db_name,environment,driver
               FROM workspace_mapping WHERE folder=? AND reference=?",
                params![folder, reference],
                |r| {
                    Ok(PortableProfile {
                        id: r.get(0)?,
                        revision: r.get(1)?,
                        name: r.get(2)?,
                        database: r.get(3)?,
                        environment: r.get(4)?,
                        driver: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(|_| FAILED.into())
    }
    pub fn map(&self, folder: &str, reference: &str, p: &PortableProfile) -> Result<()> {
        self.db.execute(
            "INSERT INTO workspace_mapping VALUES(?,?,?,?,?,?,?,?)
             ON CONFLICT(folder,reference) DO UPDATE SET profile_id=excluded.profile_id,
               profile_revision=excluded.profile_revision,name=excluded.name,db_name=excluded.db_name,
               environment=excluded.environment,driver=excluded.driver",
            params![folder,reference,p.id,p.revision,p.name,p.database,p.environment,p.driver]
        ).map_err(|_|FAILED)?;
        Ok(())
    }
}

#[cfg(test)]
impl Overlay {
    pub(super) fn read_only_for_fixture(&self, enabled: bool) {
        self.db.pragma_update(None, "query_only", enabled).unwrap();
    }
}
