//! Dormant operator preferences in the existing private, exclusively owned store.
use super::{Connection, Result, Store, params};
use crate::mcp_clients::preferences::{validate_id, validate_profile};
use datastratum_core::McpAccessProfile;

const UNAVAILABLE: &str = "The private saved access preferences are unavailable.";
const MAX_PROFILES: usize = 32;
const MAX_PROFILE_BYTES: usize = 256 * 1024;
const MAX_TOTAL_BYTES: usize = 1024 * 1024;

impl Store {
    pub(super) fn init_preferences(db: &Connection) -> Result<()> {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS access_preferences (
                id TEXT PRIMARY KEY NOT NULL,
                name_key TEXT NOT NULL UNIQUE,
                payload TEXT NOT NULL CHECK(length(CAST(payload AS BLOB))<=262144)
            )",
        )
        .map_err(|_| UNAVAILABLE.into())
    }

    pub(in crate::mcp_clients) fn save_preference(
        &mut self,
        profile: &McpAccessProfile,
    ) -> Result<()> {
        validate_profile(profile)?;
        let payload = serde_json::to_string(profile).map_err(|_| UNAVAILABLE)?;
        if payload.len() > MAX_PROFILE_BYTES {
            return Err("These settings are too large to save in one preference.".into());
        }
        let key = profile.name.to_lowercase();
        let tx = self.db.transaction().map_err(|_| UNAVAILABLE)?;
        let duplicate: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM access_preferences WHERE name_key=?)",
                [&key],
                |row| row.get(0),
            )
            .map_err(|_| UNAVAILABLE)?;
        if duplicate {
            return Err("A saved access preference already uses this name.".into());
        }
        let (count, bytes) = usage(&tx)?;
        if count >= MAX_PROFILES || bytes.saturating_add(payload.len()) > MAX_TOTAL_BYTES {
            return Err(
                "Saved access preferences are full. Remove an existing preference first.".into(),
            );
        }
        tx.execute(
            "INSERT INTO access_preferences (id,name_key,payload) VALUES(?,?,?)",
            params![profile.id, key, payload],
        )
        .map_err(|_| UNAVAILABLE)?;
        tx.commit().map_err(|_| UNAVAILABLE.into())
    }

    pub(in crate::mcp_clients) fn list_preferences(&self) -> Result<Vec<McpAccessProfile>> {
        let (count, bytes) = usage(&self.db)?;
        if count > MAX_PROFILES || bytes > MAX_TOTAL_BYTES {
            return Err(UNAVAILABLE.into());
        }
        let mut statement = self
            .db
            .prepare(
                "SELECT id,name_key,payload FROM access_preferences ORDER BY name_key,id LIMIT 33",
            )
            .map_err(|_| UNAVAILABLE)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|_| UNAVAILABLE)?;
        rows.map(|row| {
            let (id, key, payload) = row.map_err(|_| UNAVAILABLE)?;
            if payload.len() > MAX_PROFILE_BYTES {
                return Err(UNAVAILABLE.into());
            }
            let profile: McpAccessProfile =
                serde_json::from_str(&payload).map_err(|_| UNAVAILABLE)?;
            if profile.id != id || profile.name.to_lowercase() != key {
                return Err(UNAVAILABLE.into());
            }
            validate_profile(&profile).map_err(|_| UNAVAILABLE)?;
            Ok(profile)
        })
        .collect()
    }

    pub(in crate::mcp_clients) fn remove_preference(&mut self, id: &str) -> Result<()> {
        validate_id(id)?;
        self.db
            .execute("DELETE FROM access_preferences WHERE id=?", [id])
            .map_err(|_| UNAVAILABLE)?;
        Ok(())
    }
}

fn usage(db: &Connection) -> Result<(usize, usize)> {
    let (count, bytes) = db
        .query_row(
            "SELECT count(*),coalesce(sum(length(CAST(payload AS BLOB))),0) FROM access_preferences",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(|_| UNAVAILABLE)?;
    Ok((
        usize::try_from(count).map_err(|_| UNAVAILABLE)?,
        usize::try_from(bytes).map_err(|_| UNAVAILABLE)?,
    ))
}
