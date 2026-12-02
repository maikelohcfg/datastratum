//! Local, redacted receipts. Only unresolved jobs keep an authenticated recovery envelope.
use super::*;
use crate::mcp_change_source::ChangeSource;
use datastratum_core::McpChangeReceipt;
use ring::{aead, hmac};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Serialize, Deserialize)]
pub(in crate::mcp_clients) struct Recovery {
    pub source: ChangeSource,
    pub replacement: String,
    pub original: String,
    pub writer_key: i64,
}

impl Store {
    pub(super) fn init_jobs(db: &Connection) -> Result<()> {
        db.execute_batch(
            "PRAGMA secure_delete=ON;
          CREATE TABLE IF NOT EXISTS change_jobs (
            job TEXT PRIMARY KEY, approval TEXT NOT NULL UNIQUE, phase TEXT NOT NULL,
            sqlstate TEXT, observation TEXT, recovery BLOB, cell BLOB NOT NULL);
          CREATE UNIQUE INDEX IF NOT EXISTS pending_change_cell ON change_jobs(cell)
            WHERE phase IN ('checking','dispatching') OR (phase='unknown' AND recovery IS NOT NULL);
          BEGIN IMMEDIATE;
          UPDATE change_jobs SET phase='denied',recovery=NULL WHERE phase='checking';
          UPDATE change_jobs SET phase='unknown' WHERE phase='dispatching';
          COMMIT;",
        )
        .map_err(|_| PRIVATE.into())
    }
    fn recovery_key(&self) -> Result<[u8; 32]> {
        // Reuse native ownership, ACL and exclusive-process checks. Keep key bytes outside
        // the activity/receipt journal. A missing old key can never authenticate old data.
        let (db, _lock) = open_authority_store(&self.key_directory, "recovery.sqlite")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS recovery_key(
                id INTEGER PRIMARY KEY CHECK(id=1), key BLOB NOT NULL)",
        )
        .map_err(|_| PRIVATE)?;
        if let Some(key) = db
            .query_row("SELECT key FROM recovery_key WHERE id=1", [], |r| {
                r.get::<_, Vec<u8>>(0)
            })
            .optional()
            .map_err(|_| PRIVATE)?
        {
            return key.try_into().map_err(|_| PRIVATE.into());
        }
        if self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM change_jobs WHERE recovery IS NOT NULL)",
                [],
                |r| r.get::<_, bool>(0),
            )
            .map_err(|_| PRIVATE)?
        {
            return Err(PRIVATE.into());
        }
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|_| PRIVATE)?;
        db.execute("INSERT INTO recovery_key VALUES(1,?)", [&key[..]])
            .map_err(|_| PRIVATE)?;
        Ok(key)
    }
    pub(in crate::mcp_clients) fn claim_job(
        &mut self,
        job: &str,
        approval: &str,
        cell: &[u8],
        data: &[u8],
        audit: &Audit,
    ) -> Result<()> {
        if data.len() > 32 * 1024 {
            return Err(PRIVATE.into());
        }
        let key = self.recovery_key()?;
        let key_material = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, &key),
            b"DataStratum staging cell identity v1",
        );
        let cell = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, key_material.as_ref()),
            cell,
        );
        let aes = aead::LessSafeKey::new(
            aead::UnboundKey::new(&aead::AES_256_GCM, &key).map_err(|_| PRIVATE)?,
        );
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|_| PRIVATE)?;
        let mut bytes = data.to_owned();
        aes.seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(job.as_bytes()),
            &mut bytes,
        )
        .map_err(|_| PRIVATE)?;
        let stored = [&nonce[..], &bytes].concat();
        let tx = self.db.transaction().map_err(|_| PRIVATE)?;
        tx.execute(
            "DELETE FROM change_jobs WHERE rowid IN
               (SELECT rowid FROM change_jobs WHERE recovery IS NULL ORDER BY rowid DESC LIMIT -1 OFFSET 127)", []
        ).map_err(|_|PRIVATE)?;
        let count: i64 = tx
            .query_row("SELECT count(*) FROM change_jobs", [], |r| r.get(0))
            .map_err(|_| PRIVATE)?;
        if count >= 256 {
            return Err("Resolve an outstanding staging job before admitting another.".into());
        }
        tx.execute(
            "INSERT INTO change_jobs(job,approval,phase,recovery,cell) VALUES(?,?,'checking',?,?)",
            params![job, approval, stored, cell.as_ref()],
        )
        .map_err(|_| "A staging change for this cell is running or awaits verification.")?;
        Self::insert_event(
            &tx,
            &audit.client,
            "Desktop approved one staging change",
            1,
            Some(audit),
        )?;
        tx.commit().map_err(|_| PRIVATE.into())
    }
    pub(in crate::mcp_clients) fn job_phase(&self, job: &str) -> Result<String> {
        self.db
            .query_row("SELECT phase FROM change_jobs WHERE job=?", [job], |r| {
                r.get(0)
            })
            .map_err(|_| PRIVATE.into())
    }
    pub(in crate::mcp_clients) fn advance_job(
        &mut self,
        job: &str,
        from: &str,
        to: &str,
        audit: &Audit,
        event: &str,
        code: Option<&str>,
    ) -> Result<()> {
        let tx = self.db.transaction().map_err(|_| PRIVATE)?;
        let keep = matches!(to, "dispatching" | "unknown" | "conflict");
        let n=tx.execute(
            "UPDATE change_jobs SET phase=?, sqlstate=?, recovery=CASE WHEN ? THEN recovery ELSE NULL END
               WHERE job=? AND phase=?",
            params![to,code,keep,job,from],
        ).map_err(|_|PRIVATE)?;
        if n != 1 {
            return Err("This staging operation has already advanced.".into());
        }
        Self::insert_event(&tx, &audit.client, event, 1, Some(audit))?;
        tx.commit().map_err(|_| PRIVATE.into())
    }
    pub(in crate::mcp_clients) fn recover_job(&self, job: &str) -> Result<(String, Arc<Recovery>)> {
        let (phase, mut raw): (String, Vec<u8>) = self
            .db
            .query_row(
                "SELECT phase,recovery FROM change_jobs
               WHERE job=? AND phase IN ('unknown','conflict') AND recovery IS NOT NULL",
                [job],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| "This receipt is not awaiting a fresh read.")?;
        if raw.len() > 33 * 1024 || raw.len() < 28 {
            return Err(PRIVATE.into());
        }
        let key = aead::LessSafeKey::new(
            aead::UnboundKey::new(&aead::AES_256_GCM, &self.recovery_key()?)
                .map_err(|_| PRIVATE)?,
        );
        let (nonce, body) = raw.split_at_mut(12);
        let data = key
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| PRIVATE)?,
                aead::Aad::from(job.as_bytes()),
                body,
            )
            .map_err(|_| PRIVATE)?;
        let decoded = serde_json::from_slice(data).map_err(|_| PRIVATE)?;
        Ok((phase, Arc::new(decoded)))
    }
    pub(in crate::mcp_clients) fn observe_job(
        &self,
        job: &str,
        phase: &str,
        observation: &str,
    ) -> Result<()> {
        let keep = matches!(observation, "busy" | "unavailable");
        let n=self.db.execute(
            "UPDATE change_jobs SET observation=?, recovery=CASE WHEN ? THEN recovery ELSE NULL END
               WHERE job=? AND phase=? AND recovery IS NOT NULL",params![observation,keep,job,phase]
        ).map_err(|_|PRIVATE)?;
        if n == 1 {
            Ok(())
        } else {
            Err("This verification receipt already advanced.".into())
        }
    }
    pub(in crate::mcp_clients) fn archive_job(&self, job: &str) -> Result<()> {
        let n=self.db.execute(
            "UPDATE change_jobs SET phase='archived', recovery=NULL WHERE job=? AND phase='conflict'",
            [job]
        ).map_err(|_|PRIVATE)?;
        if n == 1 {
            Ok(())
        } else {
            Err("This job has no conflict to archive.".into())
        }
    }
    pub(in crate::mcp_clients) fn change_receipts(&self) -> Result<Vec<McpChangeReceipt>> {
        let mut stmt=self.db.prepare(
            "SELECT job,approval,CASE WHEN phase IN ('checking','dispatching') THEN 'running' ELSE phase END,
                    observation, phase IN ('conflict','unknown') AND recovery IS NOT NULL, sqlstate
               FROM change_jobs ORDER BY (recovery IS NOT NULL) DESC,rowid DESC LIMIT 256"
        ).map_err(|_|PRIVATE)?;
        stmt.query_map([], |r| {
            Ok(McpChangeReceipt {
                job_id: r.get(0)?,
                approval_id: r.get(1)?,
                status: r.get(2)?,
                observation: r.get(3)?,
                can_verify: r.get(4)?,
                sqlstate: r.get(5)?,
            })
        })
        .map_err(|_| PRIVATE)?
        .collect::<rusqlite::Result<_>>()
        .map_err(|_| PRIVATE.into())
    }
}

#[cfg(test)]
impl Store {
    pub(in crate::mcp_clients) fn block_fixture_job_receipts(&self, blocked: bool) {
        let statement = if blocked {
            "CREATE TEMP TRIGGER hold_terminal_receipt BEFORE UPDATE OF phase ON change_jobs
             BEGIN SELECT raise(ABORT,'fixture receipt storage unavailable'); END"
        } else {
            "DROP TRIGGER hold_terminal_receipt"
        };
        self.db.execute_batch(statement).unwrap();
    }
}
