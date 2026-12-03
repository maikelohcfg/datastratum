//! One private journal row per restricted read call. It records the statement
//! digest, never the SQL text, values or native messages.
use super::{PRIVATE, Result, Store};
use datastratum_application::restricted_read::RestrictedReadAudit;
use datastratum_core::RestrictedTruncation;
use rusqlite::{Connection, params};

impl Store {
    pub(super) fn init_sql(db: &Connection) -> Result<()> {
        // A separate table keeps earlier journal versions readable by older builds.
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS sql_events(
                seq INTEGER PRIMARY KEY,
                utc TEXT NOT NULL,
                client TEXT NOT NULL,
                grant_id TEXT NOT NULL,
                result_id TEXT NOT NULL,
                profile_id TEXT NOT NULL,
                revision INTEGER NOT NULL,
                operation TEXT NOT NULL,
                statement_digest TEXT NOT NULL,
                rows_count INTEGER NOT NULL,
                truncated TEXT,
                outcome TEXT NOT NULL,
                sqlstate TEXT,
                native_code INTEGER);
             CREATE TRIGGER IF NOT EXISTS retain_sql_events AFTER INSERT ON sql_events BEGIN
                DELETE FROM sql_events WHERE seq <= NEW.seq - 512;
             END;",
        )
        .map_err(|_| PRIVATE.into())
    }

    pub fn sql_event(&self, grant: &str, result: &str, e: &RestrictedReadAudit) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO sql_events(utc,client,grant_id,result_id,profile_id,revision,operation,
                    statement_digest,rows_count,truncated,outcome,sqlstate,native_code)
                 VALUES(strftime('%Y-%m-%dT%H:%M:%fZ','now'),?,?,?,?,?,?,?,?,?,?,?,?)",
                params![
                    e.client,
                    grant,
                    result,
                    e.connection_id,
                    e.connection_revision,
                    e.operation.name(),
                    e.statement_digest,
                    e.row_count,
                    e.truncated.map(|t| match t {
                        RestrictedTruncation::Rows => "rows",
                        RestrictedTruncation::Bytes => "bytes",
                    }),
                    e.outcome,
                    e.sqlstate,
                    e.native_code,
                ],
            )
            .map_err(|_| PRIVATE)?;
        Ok(())
    }

    pub fn sql_activity(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT utc,substr(client,1,8),operation,outcome,substr(grant_id,1,8),
                    substr(result_id,1,8),substr(profile_id,1,8),revision,substr(statement_digest,1,19),
                    rows_count,truncated,sqlstate,native_code
                 FROM (SELECT * FROM sql_events ORDER BY seq DESC LIMIT 48) ORDER BY seq",
            )
            .map_err(|_| PRIVATE)?;
        stmt.query_map([], |r| {
            let mut line = format!(
                "{} · Client {} · SQL {} {} · Grant {} · Result {} · Profile {} r{} · {}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, u32>(7)?,
                r.get::<_, String>(8)?,
            );
            line.push_str(&format!(" · {} row(s)", r.get::<_, u32>(9)?));
            if let Some(t) = r.get::<_, Option<String>>(10)? {
                line.push_str(&format!(" · truncated by {t}"));
            }
            if let Some(code) = r.get::<_, Option<String>>(11)? {
                line.push_str(&format!(" · SQLSTATE {code}"));
            }
            if let Some(code) = r.get::<_, Option<i32>>(12)? {
                line.push_str(&format!(" · native {code}"));
            }
            Ok(line)
        })
        .map_err(|_| PRIVATE)?
        .collect::<rusqlite::Result<_>>()
        .map_err(|_| PRIVATE.into())
    }
}
