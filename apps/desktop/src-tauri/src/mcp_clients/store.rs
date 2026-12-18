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
/// Journal rows are kept by age, not by count, so an assistant cannot push its
/// own disclosures out by making cheap requests. A byte cap bounds the files;
/// rows it removes are counted, and every grant keeps a summary.
const RETAIN_DAYS: u32 = 30;
const RETENTION: &str = r#"
    DROP TRIGGER IF EXISTS retain_mcp_activity;
    DROP TRIGGER IF EXISTS retain_sql_events;
    -- Three classes: 0 keeps by age and bytes, 1 (routine attempts and
    -- refusals) keeps the newest 16, 2 (repeated discovery) the newest 64.
    DROP INDEX IF EXISTS events_retention;
    ALTER TABLE events DROP COLUMN routine;
    ALTER TABLE events ADD COLUMN routine INTEGER GENERATED ALWAYS AS (
        CASE
        WHEN outcome IN ('Pairing expired', 'Verified client reconnected',
            'Tool request denied', 'Ungranted metadata request denied',
            'describe_object denied', 'describe_object admitted',
            'describe_object withheld', 'describe_object cancelled', 'describe_object timed out',
            'Row request denied', 'Row request withheld pending STDIO receipts',
            'Query request denied', 'Comparison request denied',
            'Comparison request admitted', 'Comparison request withheld or ended')
            OR outcome LIKE 'Pairing request refused: %' THEN 1
        WHEN outcome IN ('Session context admitted', 'Discovery disclosure admitted') THEN 2
        ELSE 0 END) VIRTUAL;
    CREATE INDEX events_retention ON events(routine, seq);
    ALTER TABLE events ADD COLUMN size INTEGER GENERATED ALWAYS AS (
        64 + length(client) + length(outcome) + coalesce(length(utc),0) + coalesce(length(grant_id),0)
        + coalesce(length(profile_id),0) + coalesce(length(operation_id),0) + coalesce(length(tool),0)) VIRTUAL;
    -- Deliveries to the assistant. SQL deliveries record their row count as the count.
    ALTER TABLE events ADD COLUMN disclosed INTEGER GENERATED ALWAYS AS (
        outcome IN ('describe_object delivered', 'Catalog disclosure admitted', 'Discovery disclosure admitted', 'Session context admitted', 'SQL result delivered to STDIO', 'Estimate delivered to STDIO', 'Editor receipt delivered to STDIO', 'Reviewed row page delivered to STDIO', 'Comparison request delivered')) VIRTUAL;
    ALTER TABLE events ADD COLUMN disclosed_rows INTEGER GENERATED ALWAYS AS (
        coalesce(rows_count, CASE outcome WHEN 'SQL result delivered to STDIO' THEN columns_count ELSE 0 END)) VIRTUAL;
    ALTER TABLE sql_events ADD COLUMN size INTEGER GENERATED ALWAYS AS (
        64 + length(utc) + length(client) + length(grant_id) + length(result_id) + length(profile_id)
        + length(operation) + length(statement_digest) + length(outcome) + coalesce(length(truncated),0)
        + coalesce(length(sqlstate),0)) VIRTUAL;
    CREATE TABLE journal_state(id INTEGER PRIMARY KEY CHECK (id = 1),
        event_bytes INTEGER NOT NULL, sql_bytes INTEGER NOT NULL,
        dropped_events INTEGER NOT NULL, dropped_sql INTEGER NOT NULL);
    INSERT INTO journal_state VALUES (1,
        (SELECT coalesce(sum(size),0) FROM events WHERE routine=0),
        (SELECT coalesce(sum(size),0) FROM sql_events), 0, 0);
    -- One row per grant, kept while the grant or its registration exists.
    CREATE TABLE journal_summary(grant_id TEXT PRIMARY KEY, client TEXT NOT NULL,
        disclosures INTEGER NOT NULL, rows_count INTEGER NOT NULL, bytes_count INTEGER NOT NULL,
        first_utc TEXT NOT NULL, last_utc TEXT NOT NULL);
    INSERT INTO journal_summary
        SELECT grant_id, max(client), sum(disclosed), sum(CASE WHEN disclosed THEN disclosed_rows ELSE 0 END),
            coalesce(sum(CASE WHEN disclosed THEN bytes_count END),0),
            coalesce(min(utc),'Earlier event'), coalesce(max(utc),'Earlier event')
        FROM events WHERE grant_id IS NOT NULL GROUP BY grant_id;
    CREATE TRIGGER summarize_mcp_activity AFTER INSERT ON events WHEN NEW.grant_id IS NOT NULL BEGIN
        INSERT INTO journal_summary VALUES (NEW.grant_id, NEW.client, NEW.disclosed,
            CASE WHEN NEW.disclosed THEN NEW.disclosed_rows ELSE 0 END, 0, NEW.utc, NEW.utc)
        ON CONFLICT(grant_id) DO UPDATE SET disclosures = disclosures + excluded.disclosures,
            rows_count = rows_count + excluded.rows_count, last_utc = excluded.last_utc;
    END;
    -- Row pages record their counts just after the insert.
    CREATE TRIGGER summarize_mcp_rows AFTER UPDATE OF rows_count, bytes_count ON events
        WHEN NEW.grant_id IS NOT NULL AND NEW.disclosed BEGIN
        UPDATE journal_summary SET
            rows_count = rows_count + NEW.disclosed_rows - OLD.disclosed_rows,
            bytes_count = bytes_count + coalesce(NEW.bytes_count,0) - coalesce(OLD.bytes_count,0)
        WHERE grant_id = NEW.grant_id;
    END;
    CREATE TRIGGER count_mcp_activity AFTER INSERT ON events WHEN NEW.routine = 0 BEGIN
        UPDATE journal_state SET event_bytes = event_bytes + NEW.size WHERE id = 1;
    END;
    CREATE TRIGGER drop_mcp_activity AFTER DELETE ON events WHEN OLD.routine = 0 BEGIN
        UPDATE journal_state SET event_bytes = event_bytes - OLD.size,
            dropped_events = dropped_events + 1 WHERE id = 1;
    END;
    CREATE TRIGGER count_sql_activity AFTER INSERT ON sql_events BEGIN
        UPDATE journal_state SET sql_bytes = sql_bytes + NEW.size WHERE id = 1;
    END;
    CREATE TRIGGER drop_sql_activity AFTER DELETE ON sql_events BEGIN
        UPDATE journal_state SET sql_bytes = sql_bytes - OLD.size,
            dropped_sql = dropped_sql + 1 WHERE id = 1;
    END;
    -- Routine attempts and discovery keep small windows. Other rows leave only when older
    -- than 30 days, or oldest first while the journal exceeds 4 MiB.
    CREATE TRIGGER retain_mcp_activity AFTER INSERT ON events BEGIN
        DELETE FROM events WHERE NEW.routine = 1 AND seq IN (
            SELECT seq FROM events WHERE routine = 1 ORDER BY seq DESC LIMIT -1 OFFSET 16);
        DELETE FROM events WHERE NEW.routine = 2 AND seq IN (
            SELECT seq FROM events WHERE routine = 2 ORDER BY seq DESC LIMIT -1 OFFSET 64);
        DELETE FROM events WHERE seq IN (
            SELECT seq FROM (SELECT seq, utc FROM events
                WHERE routine = 0 AND utc IS NOT NULL ORDER BY seq LIMIT 64)
            WHERE utc < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-30 days'));
        DELETE FROM events WHERE (SELECT event_bytes FROM journal_state WHERE id = 1) > 4194304
            AND seq IN (SELECT seq FROM events WHERE routine = 0 ORDER BY seq LIMIT 64);
    END;
    CREATE TRIGGER retain_sql_activity AFTER INSERT ON sql_events BEGIN
        DELETE FROM sql_events WHERE seq IN (
            SELECT seq FROM (SELECT seq, utc FROM sql_events ORDER BY seq LIMIT 64)
            WHERE utc < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-30 days'));
        DELETE FROM sql_events WHERE (SELECT sql_bytes FROM journal_state WHERE id = 1) > 4194304
            AND seq IN (SELECT seq FROM sql_events ORDER BY seq LIMIT 64);
    END;
"#;

/// Keep the assistant approval store out of Time Machine backups. Restoring
/// a backup would otherwise bring back remembered approvals and grants that
/// the operator revoked after it was taken, and the assistant still holds its
/// own key. Without the store a restore fails closed: assistants pair again.
/// This sets what `NSURLIsExcludedFromBackupKey` and `tmutil addexclusion`
/// set: the exclusion attribute with a binary property list naming backupd.
/// Other backup tools may ignore it, so the guide asks the operator to review
/// AI integrations after any restore.
pub(super) const BACKUP_NOT_EXCLUDED: &str = "Assistant approvals could not be excluded from Time Machine backups. Review AI integrations after restoring a backup.";
#[cfg(target_os = "macos")]
fn exclude_from_backup(directory: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    const NAME: &[u8] = b"com.apple.metadata:com_apple_backup_excludeItem\0";
    const VALUE: &[u8] = b"bplist00\x5f\x10\x11com.apple.backupd\x08\
        \0\0\0\0\0\0\x01\x01\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x1c";
    let path = std::ffi::CString::new(directory.as_os_str().as_bytes())?;
    // SAFETY: both strings are NUL-terminated and the value length is exact.
    let result = unsafe {
        libc::setxattr(
            path.as_ptr(),
            NAME.as_ptr().cast(),
            VALUE.as_ptr().cast(),
            VALUE.len(),
            0,
            0,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        let directory = directory.join("external-mcp");
        let (db, lock) = open_authority_store(&directory, "grants.sqlite")?;
        // A store that cannot be excluded still opens, and says so in
        // activity; the guide covers restoring from a backup.
        #[cfg(target_os = "macos")]
        let excluded = exclude_from_backup(&directory).is_ok();
        #[cfg(not(target_os = "macos"))]
        let excluded = true;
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
            1..=4 => (),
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
        if version < 4 {
            db.execute_batch(&format!(
                "BEGIN IMMEDIATE; {RETENTION} PRAGMA user_version=4; COMMIT;"
            ))
            .map_err(|_| PRIVATE)?;
        }
        let store = Self {
            db,
            _owner: lock,
            key_directory: directory.join("recovery-key"),
        };
        if !excluded {
            store.event("desktop", BACKUP_NOT_EXCLUDED, 0)?;
        }
        Ok(store)
    }
    /// Recorded totals for every grant, newest activity first, and how many
    /// journal rows retention removed. A summary outlives the rows it counts.
    pub fn journal_summary(
        &self,
        live: &std::collections::HashSet<String>,
    ) -> Result<(Vec<String>, i64, i64)> {
        let (events, sql): (i64, i64) = self
            .db
            .query_row(
                "SELECT dropped_events, dropped_sql FROM journal_state WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| PRIVATE)?;
        let mut stmt = self
            .db
            .prepare(
                "SELECT substr(grant_id,1,8),substr(client,1,8),disclosures,rows_count,bytes_count,first_utc,last_utc,grant_id
                 FROM journal_summary
                 ORDER BY (rows_count > 0 OR bytes_count > 0) DESC, disclosures > 0 DESC, last_utc DESC",
            )
            .map_err(|_| PRIVATE)?;
        // Grants that still exist come first, then those that disclosed rows
        // or SQL results, then any other disclosure, newest first. Grants that
        // only received discovery cannot push a data disclosure out of the 16.
        let mut rows: Vec<(bool, String)> = stmt
            .query_map([], |r| {
                Ok(format!(
                    "Grant {} · Client {} · {} disclosure(s) · {} row(s) · {} bytes · first {} · last {}",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
                .map(|line| (live.contains(&r.get::<_, String>(7).unwrap_or_default()), line))
            })
            .map_err(|_| PRIVATE)?
            .collect::<rusqlite::Result<_>>()
            .map_err(|_| PRIVATE)?;
        rows.sort_by_key(|(live, _)| !live);
        let lines = rows.into_iter().take(16).map(|(_, line)| line).collect();
        Ok((lines, events, sql))
    }
    /// Remove summaries of grants that ended more than the retention age ago.
    /// `live` names every grant and registration that still exists.
    pub fn prune_summaries(&self, live: &std::collections::HashSet<String>) -> Result<()> {
        let mut stmt = self
            .db
            .prepare(&format!(
                "SELECT grant_id FROM journal_summary WHERE last_utc < strftime('%Y-%m-%dT%H:%M:%fZ','now','-{RETAIN_DAYS} days')"
            ))
            .map_err(|_| PRIVATE)?;
        let stale: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .map_err(|_| PRIVATE)?
            .collect::<rusqlite::Result<_>>()
            .map_err(|_| PRIVATE)?;
        for id in stale.iter().filter(|id| !live.contains(*id)) {
            self.db
                .execute("DELETE FROM journal_summary WHERE grant_id=?", [id])
                .map_err(|_| PRIVATE)?;
        }
        Ok(())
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
    /// An event of a session trusted through the loopback endpoint (ADR 0027). Its trust
    /// family ID is kept in the reference column, which other events use for the
    /// operation, so the activity list shows which trust the session belonged to.
    pub fn trusted_event(&self, id: &str, event: &'static str, family: &str) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO events(client,outcome,columns_count,utc,operation_id)
                 VALUES(?,?,0,strftime('%Y-%m-%dT%H:%M:%fZ','now'),?)",
                params![id, event, family],
            )
            .map_err(|_| PRIVATE)?;
        Ok(())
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
    /// Grant summaries and the retention notice first, then the latest rows.
    #[cfg(test)]
    pub fn activity(&self) -> Result<Vec<String>> {
        self.activity_with(&Default::default())
    }
    /// `live` names grants that still exist; their summaries are listed first.
    pub fn activity_with(&self, live: &std::collections::HashSet<String>) -> Result<Vec<String>> {
        let (summaries, events, sql) = self.journal_summary(live)?;
        let mut lines = Vec::new();
        if events + sql > 0 {
            lines.push(format!(
                "Retention removed {events} earlier activity row(s) and {sql} SQL journal row(s), older than {RETAIN_DAYS} days or beyond 4 MiB. Grant summaries keep their totals."
            ));
        }
        lines.extend(summaries.into_iter().map(|s| format!("Summary · {s}")));
        lines.extend(self.recent_activity()?);
        Ok(lines)
    }
    fn recent_activity(&self) -> Result<Vec<String>> {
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
