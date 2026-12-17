use super::{Grant, Result};
mod durable;
pub(super) mod jobs;
mod preferences;
mod sql;
use crate::private_state::open_authority_store;
use rusqlite::{Connection, params};
use std::path::Path;

#[derive(Clone)]
pub(super) struct Audit {
    pub client: String,
    pub grant: String,
    pub profile: String,
    pub revision: u32,
    pub operation: Option<String>,
    pub tool: Option<&'static str>,
}
#[derive(Clone)]
pub(super) struct RowAudit {
    pub scope: Audit,
    pub review_id: String,
    pub columns: usize,
    pub rows: u32,
    pub bytes: usize,
}
impl Audit {
    pub fn grant(client: &str, g: &Grant) -> Self {
        Self {
            client: client.into(),
            grant: g.id.clone(),
            profile: g.owner.clone(),
            revision: g.revision,
            operation: None,
            tool: None,
        }
    }
    pub fn describe(client: &str, g: &Grant) -> Self {
        Self {
            operation: Some(super::new_id()),
            tool: Some("describe_object"),
            ..Self::grant(client, g)
        }
    }
}

pub(super) const PRIVATE: &str = "The private MCP registration store is unavailable.";
pub(super) struct Store {
    db: Connection,
    key_directory: std::path::PathBuf,
    _owner: crate::private_state::Ownership,
}
impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        let directory = directory.join("external-mcp");
        let (db, lock) = open_authority_store(&directory, "grants.sqlite")?;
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
            1..=3 => (),
            _ => return Err(PRIVATE.into()),
        }
        if version < 2 {
            db.execute_batch(
                "BEGIN IMMEDIATE;
                ALTER TABLE events ADD COLUMN rows_count INTEGER;
                ALTER TABLE events ADD COLUMN bytes_count INTEGER;
                ALTER TABLE events ADD COLUMN row_review_id TEXT;
                PRAGMA user_version=2; COMMIT;",
            )
            .map_err(|_| PRIVATE)?;
        }
        if version < 3 {
            // These attempts can recur without a new disclosure or operator decision.
            // Keep a small independent window, including when upgrading an earlier journal.
            db.execute_batch(
                "BEGIN IMMEDIATE;
                 ALTER TABLE events ADD COLUMN routine INTEGER GENERATED ALWAYS AS (
                    outcome IN ('Pairing expired', 'Verified client reconnected',
                        'Tool request denied', 'Ungranted metadata request denied',
                        'describe_object denied', 'describe_object admitted',
                        'describe_object withheld', 'describe_object cancelled', 'describe_object timed out',
                        'Row request denied', 'Row request withheld pending STDIO receipts',
                        'Query request denied', 'Comparison request denied',
                        'Comparison request admitted', 'Comparison request withheld or ended')
                 ) VIRTUAL;
                 CREATE INDEX events_retention ON events(routine,seq);
                 DELETE FROM events WHERE seq IN (
                    SELECT seq FROM events WHERE routine=1 ORDER BY seq DESC LIMIT -1 OFFSET 16);
                 CREATE TRIGGER retain_mcp_activity AFTER INSERT ON events BEGIN
                    DELETE FROM events WHERE seq IN (
                        SELECT seq FROM events WHERE routine=NEW.routine ORDER BY seq DESC
                        LIMIT -1 OFFSET CASE NEW.routine WHEN 1 THEN 16 ELSE 256 END);
                 END;
                 PRAGMA user_version=3; COMMIT;",
            )
            .map_err(|_| PRIVATE)?;
        }
        Self::init_jobs(&db)?;
        Self::init_sql(&db)?;
        Self::init_preferences(&db)?;
        Self::init_persistent(&db)?;
        Ok(Self {
            db,
            _owner: lock,
            key_directory: directory.join("recovery-key"),
        })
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
    pub fn scoped_batch(&mut self, items: &[(Audit, &'static str, usize)]) -> Result<()> {
        let tx = self.db.transaction().map_err(|_| PRIVATE)?;
        for (audit, event, count) in items {
            Self::insert_event(&tx, &audit.client, event, *count, Some(audit))?;
        }
        tx.commit().map_err(|_| PRIVATE.into())
    }
    pub fn row(&mut self, a: &RowAudit, event: &'static str) -> Result<()> {
        let tx = self.db.transaction().map_err(|_| PRIVATE)?;
        Self::insert_event(&tx, &a.scope.client, event, a.columns, Some(&a.scope))?;
        tx.execute(
            "UPDATE events SET rows_count=?,bytes_count=?,row_review_id=? WHERE seq=last_insert_rowid()",
            params![a.rows, a.bytes as i64, a.review_id],
        ).map_err(|_| PRIVATE)?;
        tx.commit().map_err(|_| PRIVATE.into())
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
            params![id,event,columns as i64,a.map(|v|v.grant.as_str()),a.map(|v|v.profile.as_str()),a.map(|v|v.revision),op,a.and_then(|v|v.tool)],
        )
        .map_err(|_| PRIVATE)?;
        Ok(())
    }
    pub fn activity(&self) -> Result<Vec<String>> {
        let mut stmt=self.db.prepare("SELECT coalesce(utc,'Earlier event'),substr(client,1,8),outcome,columns_count,substr(grant_id,1,8),substr(operation_id,1,8),substr(profile_id,1,8),revision,rows_count,bytes_count FROM (SELECT * FROM events ORDER BY seq DESC LIMIT 48) ORDER BY seq").map_err(|_|PRIVATE)?;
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
            if let Some(rows) = r.get::<_, Option<u32>>(8)? {
                line.push_str(&format!(" · {rows} row(s)"));
                if let Some(bytes) = r.get::<_, Option<i64>>(9)?
                    && bytes > 0
                {
                    line.push_str(&format!(" · {bytes} bytes"));
                }
            }
            Ok(line)
        })
        .map_err(|_| PRIVATE)?
        .collect::<rusqlite::Result<_>>()
        .map_err(|_| PRIVATE.into())
    }
}
