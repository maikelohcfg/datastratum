//! Private, bounded registrations. An operator decision and its receipts either
//! reach disk together, or the live access map stays as it was.
use super::{Audit, Connection, PRIVATE, Result, Store, params};
use crate::mcp_clients::durable::Registration;

const MAX_RECORDS: usize = 256;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_SINGLE: usize = 1024 * 1024;
const FULL: &str =
    "Remembered access is full. Revoke an unused approval or choose the current session.";

impl Store {
    pub(super) fn init_persistent(db: &Connection) -> Result<()> {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS remembered_access_v1 (
                id TEXT PRIMARY KEY NOT NULL,
                payload BLOB NOT NULL CHECK(length(payload)<=1048576)
            )",
        )
        .map_err(|_| PRIVATE.into())
    }

    pub(in crate::mcp_clients) fn registrations(&self) -> Result<Vec<Registration>> {
        check_usage(&self.db)?;
        let mut stmt = self
            .db
            .prepare("SELECT id, payload FROM remembered_access_v1")
            .map_err(|_| PRIVATE)?;
        let mut rows = stmt.query([]).map_err(|_| PRIVATE)?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next().map_err(|_| PRIVATE)? {
            let bytes = row
                .get_ref(1)
                .map_err(|_| PRIVATE)?
                .as_blob()
                .map_err(|_| PRIVATE)?;
            if bytes.len() > MAX_SINGLE {
                return Err(PRIVATE.into());
            }
            let item: Registration = serde_json::from_slice(bytes).map_err(|_| PRIVATE)?;
            if row.get::<_, String>(0).map_err(|_| PRIVATE)? != item.id {
                return Err(PRIVATE.into());
            }
            entries.push(item);
        }
        Ok(entries)
    }

    pub(in crate::mcp_clients) fn commit_registrations(
        &mut self,
        remove: &[&str],
        add: &[Registration],
        events: &[(Audit, &'static str, usize)],
    ) -> Result<()> {
        if remove.is_empty() && add.is_empty() {
            return self.scoped_batch(events);
        }
        let tx = self.db.transaction().map_err(|_| PRIVATE)?;
        for id in remove {
            if tx
                .execute("DELETE FROM remembered_access_v1 WHERE id=?", [id])
                .map_err(|_| PRIVATE)?
                != 1
            {
                return Err(PRIVATE.into());
            }
        }
        for item in add {
            let bytes = serde_json::to_vec(item).map_err(|_| PRIVATE)?;
            if bytes.len() > MAX_SINGLE {
                return Err(FULL.into());
            }
            tx.execute(
                "INSERT INTO remembered_access_v1(id,payload) VALUES (?,?)",
                params![item.id, bytes],
            )
            .map_err(|_| PRIVATE)?;
        }
        check_usage(&tx)?;
        for (audit, event, count) in events {
            Self::insert_event(&tx, &audit.client, event, *count, Some(audit))?;
        }
        tx.commit().map_err(|_| PRIVATE.into())
    }
}

fn check_usage(db: &Connection) -> Result<()> {
    let (count, bytes): (i64, i64) = db
        .query_row(
            "SELECT count(*),coalesce(sum(length(payload)),0) FROM remembered_access_v1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| PRIVATE)?;
    if count > MAX_RECORDS as i64 || bytes > MAX_BYTES as i64 {
        return Err(FULL.into());
    }
    Ok(())
}
