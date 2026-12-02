use crate::{Package, Result, Summary};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{fs::File, path::Path};

const STORE: &str = "The private plugin installation store is unavailable.";
const STALE: &str = "The reviewed plugin is missing, disabled or has changed.";
#[derive(Clone)]
pub struct Installed {
    pub plugin: Summary,
    pub enabled: bool,
}
pub struct Registry {
    db: Connection,
    _host_lock: File,
}
impl Registry {
    pub fn open(path: &Path) -> Result<Self> {
        // One live host coordinates launches, removal and disable for this store.
        // A second desktop cannot grant itself a stale worker lease.
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("session-lock"))
            .map_err(|_| STORE)?;
        lock.try_lock()
            .map_err(|_| "Another desktop is using this plugin store.")?;
        let db = Connection::open(path).map_err(|_| STORE)?;
        db.execute_batch("PRAGMA secure_delete=ON; CREATE TABLE IF NOT EXISTS package_v1(id TEXT PRIMARY KEY NOT NULL, fingerprint TEXT NOT NULL, info TEXT NOT NULL, archive BLOB NOT NULL, enabled INTEGER NOT NULL CHECK(enabled IN (0,1)))").map_err(|_|STORE)?;
        Ok(Self {
            db,
            _host_lock: lock,
        })
    }
    pub fn install(&mut self, p: Package, reviewed: &str, consent: bool) -> Result<Installed> {
        if !consent || p.summary.fingerprint != reviewed {
            return Err("Trust the exact reviewed native package before installation.");
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORE)?;
        let existing: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM package_v1 WHERE id=?)",
                [&p.summary.id],
                |r| r.get(0),
            )
            .map_err(|_| STORE)?;
        if existing {
            return Err(
                "Remove the existing plugin before installing another package with its ID.",
            );
        }
        if tx
            .query_row("SELECT count(*) FROM package_v1", [], |r| {
                r.get::<_, u32>(0)
            })
            .map_err(|_| STORE)?
            >= 8
        {
            return Err("Remove a plugin before installing another. The limit is eight.");
        }
        let info = serde_json::to_string(&p.summary).map_err(|_| STORE)?;
        tx.execute(
            "INSERT INTO package_v1 VALUES(?,?,?,?,1)",
            params![p.summary.id, p.summary.fingerprint, info, p.archive],
        )
        .map_err(|_| STORE)?;
        tx.commit().map_err(|_| STORE)?;
        Ok(Installed {
            plugin: p.summary,
            enabled: true,
        })
    }
    pub fn list(&self) -> Result<Vec<Installed>> {
        let mut stmt = self
            .db
            .prepare("SELECT info, enabled FROM package_v1 ORDER BY id LIMIT 9")
            .map_err(|_| STORE)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)))
            .map_err(|_| STORE)?;
        let mut out = vec![];
        for row in rows {
            let (info, enabled) = row.map_err(|_| STORE)?;
            out.push(Installed {
                plugin: serde_json::from_str(&info).map_err(|_| STORE)?,
                enabled,
            });
        }
        if out.len() > 8 {
            return Err(STORE);
        }
        Ok(out)
    }
    pub fn enable(&mut self, id: &str, digest: &str, enabled: bool) -> Result<Installed> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORE)?;
        let info: Option<String> = tx
            .query_row(
                "UPDATE package_v1 SET enabled=? WHERE id=? AND fingerprint=? RETURNING info",
                params![enabled, id, digest],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| STORE)?;
        let plugin = serde_json::from_str(&info.ok_or(STALE)?).map_err(|_| STORE)?;
        tx.commit().map_err(|_| STORE)?;
        Ok(Installed { plugin, enabled })
    }
    pub fn remove(&mut self, id: &str, digest: &str) -> Result<()> {
        if self
            .db
            .execute(
                "DELETE FROM package_v1 WHERE id=? AND fingerprint=?",
                params![id, digest],
            )
            .map_err(|_| STORE)?
            != 1
        {
            return Err(STALE);
        }
        Ok(())
    }
    pub fn load(&self, id: &str, digest: &str) -> Result<Package> {
        // Read and hash the entire installed package again. The executable, signature
        // and raw manifest are recovered together from the atomic installation record.
        let raw:Option<Vec<u8>>=self.db.query_row("SELECT archive FROM package_v1 WHERE id=? AND fingerprint=? AND enabled=1 AND length(archive)<=16908288",params![id,digest],|r|r.get(0)).optional().map_err(|_|STORE)?;
        let package = Package::parse(raw.ok_or(STALE)?)?;
        if package.summary.id != id || package.summary.fingerprint != digest {
            return Err(STALE);
        }
        Ok(package)
    }
}
