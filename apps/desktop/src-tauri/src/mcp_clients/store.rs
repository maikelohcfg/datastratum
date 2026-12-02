use super::{Grant, Result};
use crate::private_state::{private_dir, private_file};
use rusqlite::{Connection, params};
use std::path::Path;

#[derive(Clone)]
pub(super) struct Audit {
    pub client: String,
    pub grant: String,
    pub profile: String,
    pub revision: u32,
    pub operation: Option<String>,
}
impl Audit {
    pub fn grant(client: &str, g: &Grant) -> Self {
        Self {
            client: client.into(),
            grant: g.id.clone(),
            profile: g.owner.clone(),
            revision: g.revision,
            operation: None,
        }
    }
    pub fn describe(client: &str, g: &Grant) -> Self {
        Self {
            operation: Some(super::new_id()),
            ..Self::grant(client, g)
        }
    }
}

pub(super) const PRIVATE: &str = "The private MCP registration store is unavailable.";
pub(super) struct Store {
    db: Connection,
    _owner: std::fs::File,
}
impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        let directory = directory.join("external-mcp");
        private_dir(&directory).map_err(|_| PRIVATE)?;
        let directory = directory.canonicalize().map_err(|_| PRIVATE)?;
        #[cfg(windows)]
        super::windows_acl::check(&directory, true)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let uid = unsafe { libc::geteuid() };
            // An untrusted ancestor must not be able to replace this directory.
            // Sticky system temporary directories preserve ownership of existing entries.
            for path in directory.ancestors().skip(1) {
                let info = std::fs::symlink_metadata(path).map_err(|_| PRIVATE)?;
                if (info.uid() != uid && info.uid() != 0)
                    || (info.mode() & 0o022 != 0 && info.mode() & 0o1000 == 0)
                {
                    return Err(PRIVATE.into());
                }
            }
            let meta = std::fs::symlink_metadata(&directory).map_err(|_| PRIVATE)?;
            if meta.permissions().mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
                return Err(PRIVATE.into());
            }
        }
        // Only one application may own paired sessions and their durable authority.
        let lock_path = directory.join("authority.lock");
        private_file(&lock_path).map_err(|_| PRIVATE)?;
        #[cfg(windows)]
        super::windows_acl::check(&lock_path, true)?;
        let lock = std::fs::File::options()
            .read(true)
            .write(true)
            .open(lock_path)
            .map_err(|_| PRIVATE)?;
        lock.try_lock()
            .map_err(|_| "Another DataStratum instance owns this MCP registration store.")?;
        let path = directory.join("grants.sqlite");
        private_file(&path).map_err(|_| PRIVATE)?;
        #[cfg(windows)]
        super::windows_acl::check(&path, true)?;
        let db = Connection::open(path).map_err(|_| PRIVATE)?;
        db.execute_batch("PRAGMA trusted_schema=OFF;
            CREATE TABLE IF NOT EXISTS registrations(id TEXT PRIMARY KEY, public_key TEXT NOT NULL UNIQUE, grant_json TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY, client TEXT NOT NULL, outcome TEXT NOT NULL, columns_count INTEGER NOT NULL);").map_err(|_| PRIVATE)?;
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|_| PRIVATE)?;
        match version {
            0 => db
                .execute_batch(
                    "BEGIN IMMEDIATE;
                ALTER TABLE events ADD COLUMN utc TEXT;
                ALTER TABLE events ADD COLUMN grant_id TEXT;
                ALTER TABLE events ADD COLUMN profile_id TEXT;
                ALTER TABLE events ADD COLUMN revision INTEGER;
                ALTER TABLE events ADD COLUMN operation_id TEXT;
                ALTER TABLE events ADD COLUMN tool TEXT;
                PRAGMA user_version=1; COMMIT;",
                )
                .map_err(|_| PRIVATE)?,
            1 => (),
            _ => return Err(PRIVATE.into()),
        }
        Ok(Self { db, _owner: lock })
    }
    pub fn load(&self) -> Result<Vec<(String, String, Grant)>> {
        let mut stmt = self
            .db
            .prepare("SELECT id,public_key,grant_json FROM registrations LIMIT 129")
            .map_err(|_| PRIVATE)?;
        let records = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|_| PRIVATE)?;
        records
            .map(|r| {
                let (id, key, encoded) = r.map_err(|_| PRIVATE)?;
                let grant = serde_json::from_str(&encoded).map_err(|_| PRIVATE)?;
                Ok((id, key, grant))
            })
            .collect()
    }
    pub fn issue(&mut self, id: &str, key: Option<&str>, grant: &Grant) -> Result<()> {
        let tx = self.db.transaction().map_err(|_| PRIVATE)?;
        if let Some(key) = key {
            let encoded = serde_json::to_string(grant).map_err(|_| PRIVATE)?;
            tx.execute(
                "INSERT INTO registrations (id,public_key,grant_json) VALUES(?,?,?)",
                params![id, key, encoded],
            )
            .map_err(|_| PRIVATE)?;
        }
        Self::insert_event(
            &tx,
            id,
            "Metadata grant issued",
            grant.view.columns.len(),
            Some(&Audit::grant(id, grant)),
        )?;
        tx.commit().map_err(|_| PRIVATE.into())
    }
    pub fn end(&mut self, id: &str, outcome: &str, scope: Option<&Audit>) -> Result<()> {
        let tx = self.db.transaction().map_err(|_| PRIVATE)?;
        tx.execute("DELETE FROM registrations WHERE id=?", [id])
            .map_err(|_| PRIVATE)?;
        Self::insert_event(&tx, id, outcome, 0, scope)?;
        tx.commit().map_err(|_| PRIVATE.into())
    }
    pub fn event(&self, id: &str, event: &'static str, columns: usize) -> Result<()> {
        Self::insert_event(&self.db, id, event, columns, None)
    }
    pub fn scoped(&self, a: &Audit, event: &'static str, count: usize) -> Result<()> {
        Self::insert_event(&self.db, &a.client, event, count, Some(a))
    }
    fn insert_event(
        db: &Connection,
        id: &str,
        event: &str,
        columns: usize,
        a: Option<&Audit>,
    ) -> Result<()> {
        let op = a.and_then(|a| a.operation.as_deref());
        db.execute(
            "INSERT INTO events(client,outcome,columns_count,utc,grant_id,profile_id,revision,operation_id,tool)
             VALUES(?,?,?,strftime('%Y-%m-%dT%H:%M:%fZ','now'),?,?,?,?,?)",
            params![id,event,columns as i64,a.map(|v|v.grant.as_str()),a.map(|v|v.profile.as_str()),a.map(|v|v.revision),op,op.map(|_|"describe_object")],
        )
        .map_err(|_| PRIVATE)?;
        db.execute(
            "DELETE FROM events WHERE seq <= (SELECT MAX(seq)-256 FROM events)",
            [],
        )
        .map_err(|_| PRIVATE)?;
        Ok(())
    }
    pub fn activity(&self) -> Result<Vec<String>> {
        let mut stmt=self.db.prepare("SELECT coalesce(utc,'Earlier event'),substr(client,1,8),outcome,columns_count,substr(grant_id,1,8),substr(operation_id,1,8),substr(profile_id,1,8),revision FROM (SELECT * FROM events ORDER BY seq DESC LIMIT 48) ORDER BY seq").map_err(|_|PRIVATE)?;
        stmt.query_map([], |r| {
            let mut line = format!(
                "{} · Client {} · {}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?
            );
            if let Some(grant) = r.get::<_, Option<String>>(4)? {
                line.push_str(&format!(
                    " · Grant {grant} · Profile {} r{}",
                    r.get::<_, String>(6)?,
                    r.get::<_, u32>(7)?
                ));
            }
            if let Some(op) = r.get::<_, Option<String>>(5)? {
                line.push_str(&format!(" · Request {op}"));
            }
            let count: u32 = r.get(3)?;
            if count > 0 {
                line.push_str(&format!(" · {count} column(s)"));
            }
            Ok(line)
        })
        .map_err(|_| PRIVATE)?
        .collect::<rusqlite::Result<_>>()
        .map_err(|_| PRIVATE.into())
    }
}
