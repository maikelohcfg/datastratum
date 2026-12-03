//! Private, single-owner journal. The immutable request and each decision are committed separately.
use super::*;
use crate::private_state::open_authority_store;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

const STORAGE: &str = "The private index proposal journal is unavailable.";

pub(super) struct Store {
    db: Connection,
    _owner: crate::private_state::Ownership,
}
pub(super) struct Record {
    pub intent: Intent,
    pub digest: String,
    pub stage: String,
    pub message: String,
    pub acknowledged: bool,
    pub events: Vec<String>,
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        let (mut db, owner) =
            open_authority_store(&root.join("index-proposals"), "proposals.sqlite")?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA synchronous=FULL;
            CREATE TABLE IF NOT EXISTS proposals (
                id TEXT PRIMARY KEY, turn TEXT NOT NULL UNIQUE, profile TEXT NOT NULL, revision INTEGER NOT NULL,
                schema_name TEXT NOT NULL, table_name TEXT NOT NULL, digest TEXT NOT NULL, intent BLOB NOT NULL,
                stage TEXT NOT NULL, message TEXT NOT NULL, acknowledged INTEGER NOT NULL DEFAULT 0);
            CREATE INDEX IF NOT EXISTS proposals_target ON proposals(profile,revision,schema_name,table_name);
            CREATE INDEX IF NOT EXISTS proposals_pending_check ON proposals(schema_name)
                WHERE stage IN ('checking','running','ack','unknown','busy','unavailable');
            CREATE TABLE IF NOT EXISTS decisions (
                seq INTEGER PRIMARY KEY, proposal TEXT NOT NULL, timestamp TEXT NOT NULL, actor TEXT NOT NULL,
                outcome TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS decisions_for_proposal ON decisions(proposal,seq);"
        ).map_err(|_| STORAGE)?;
        let tx = db.transaction().map_err(|_| STORAGE)?;
        for (old, state, outcome) in [
            (
                "review",
                "expired",
                "The previous desktop session ended before a decision.",
            ),
            ("checking", "stale", "The desktop closed before dispatch."),
            (
                "running",
                "unknown",
                "The desktop closed before the writer outcome was recorded.",
            ),
        ] {
            tx.execute(
                "INSERT INTO decisions(proposal,timestamp,actor,outcome)
                 SELECT id,strftime('%Y-%m-%dT%H:%M:%fZ','now'),'desktop recovery',?1
                 FROM proposals WHERE stage=?2",
                params![outcome, old],
            )
            .map_err(|_| STORAGE)?;
            tx.execute(
                "UPDATE proposals SET stage=?1,message=?2 WHERE stage=?3",
                params![state, outcome, old],
            )
            .map_err(|_| STORAGE)?;
        }
        tx.commit().map_err(|_| STORAGE)?;
        Ok(Self { db, _owner: owner })
    }

    pub fn insert(&mut self, intent: &Intent) -> Result<String> {
        let blob = serde_json::to_vec(intent).map_err(|_| STORAGE)?;
        if blob.len() > 65536 {
            return Err("The bounded index review is too large.".into());
        }
        // An assistant turn may produce this one proposal once, including on lost responses.
        let prior: Option<String> = self
            .db
            .query_row(
                "SELECT id FROM proposals WHERE turn=?1",
                [&intent.turn],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| STORAGE)?;
        if let Some(id) = prior {
            let previous = self.get(&id)?.intent;
            if previous.profile != intent.profile
                || previous.revision != intent.revision
                || previous.session != intent.session
                || previous.authority != intent.authority
                || previous.environment != intent.environment
                || previous.native != intent.native
                || previous.metadata_authority != intent.metadata_authority
                || previous.policy != intent.policy
                || previous.review != intent.review
            {
                return Err("The assistant turn already has a different reviewed proposal.".into());
            }
            return Ok(id);
        }
        let (stage, note) = if intent.environment != "Staging" {
            (
                "production",
                "This operation requires a saved staging connection.",
            )
        } else if self.pending_index(intent)? {
            ("stale", CHECK_PREVIOUS)
        } else {
            ("review", "Awaiting a desktop decision.")
        };
        let digest = hash(&blob);
        let tx = self.db.transaction().map_err(|_| STORAGE)?;
        tx.execute(
            "INSERT INTO proposals(id,turn,profile,revision,schema_name,table_name,digest,intent,stage,message)
             VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![intent.id,intent.turn,intent.profile,intent.revision,intent.review.spec.schema,
                    intent.review.spec.table,digest,blob,stage,note],
        ).map_err(|_| STORAGE)?;
        Self::event(&tx, &intent.id, "embedded assistant", "Proposal registered")?;
        if stage == "production" {
            Self::event(
                &tx,
                &intent.id,
                "desktop policy",
                "Staging-only policy denied the write",
            )?;
        } else if stage == "stale" {
            Self::event(&tx, &intent.id, "desktop policy", note)?;
        }
        tx.commit().map_err(|_| STORAGE)?;
        Ok(intent.id.clone())
    }

    /// PostgreSQL index names share a schema namespace across tables. A fresh turn or a
    /// second saved route to the same database must respect the first writer's receipt.
    /// A matching database name and OID on an otherwise unidentified server is ambiguous.
    /// In that case hold the schema-wide index name until the original receipt is verified.
    pub fn pending_index(&self, intent: &Intent) -> Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(
               SELECT 1 FROM proposals WHERE id<>?1 AND schema_name=?2
               AND stage IN ('checking','running','ack','unknown','busy','unavailable')
               AND json_extract(CAST(intent AS TEXT),'$.review.spec.index')=?3
               AND ((json_extract(CAST(intent AS TEXT),'$.native.database_oid')=?4
                     AND json_extract(CAST(intent AS TEXT),'$.native.server_start')=?5)
                    OR json_extract(CAST(intent AS TEXT),'$.endpoint')=?8
                    OR (json_extract(CAST(intent AS TEXT),'$.native.database')=?7 AND
                        (profile=?6 OR json_extract(CAST(intent AS TEXT),'$.native.database_oid')=?4)))
             )",
                params![
                    intent.id,
                    intent.review.spec.schema,
                    intent.review.spec.index,
                    intent.native.database_oid,
                    intent.native.server_start,
                    intent.profile,
                    intent.native.database,
                    intent.endpoint
                ],
                |row| row.get(0),
            )
            .map_err(|_| STORAGE.into())
    }

    fn event(tx: &Transaction<'_>, id: &str, actor: &str, event: &str) -> Result<()> {
        tx.execute(
            "INSERT INTO decisions(proposal,timestamp,actor,outcome)
             VALUES(?1,strftime('%Y-%m-%dT%H:%M:%fZ','now'),?2,?3)",
            params![id, actor, event],
        )
        .map_err(|_| STORAGE)?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Record> {
        let (bytes, digest, stage, message, acknowledged): (Vec<u8>, String, String, String, bool) =
            self.db
                .query_row(
                    "SELECT intent,digest,stage,message,acknowledged FROM proposals
                 WHERE id=?1 AND length(intent)<=65536",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .map_err(|_| STORAGE)?
                .ok_or(UNAVAILABLE)?;
        if hash(&bytes) != digest {
            return Err(STORAGE.into());
        }
        let intent: Intent = serde_json::from_slice(&bytes).map_err(|_| STORAGE)?;
        if intent.id != id {
            return Err(STORAGE.into());
        }
        let mut events=self.db.prepare(
            "SELECT timestamp || ' · ' || actor || ' · ' || outcome
             FROM (SELECT * FROM decisions WHERE proposal=?1 ORDER BY seq DESC LIMIT 12) ORDER BY seq"
        ).map_err(|_| STORAGE)?;
        let events = events
            .query_map([id], |r| r.get(0))
            .map_err(|_| STORAGE)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|_| STORAGE)?;
        Ok(Record {
            intent,
            digest,
            stage,
            message,
            acknowledged,
            events,
        })
    }

    pub fn list(
        &self,
        source: &Source,
        schema: Option<&str>,
        table: Option<&str>,
    ) -> Result<Vec<String>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT id FROM proposals WHERE profile=?1 AND revision<=?2
            AND json_extract(CAST(intent AS TEXT),'$.authority')=?5
            AND (?3 IS NULL OR schema_name=?3) AND (?4 IS NULL OR table_name=?4)
            ORDER BY stage IN ('checking','running','ack','unknown','busy','unavailable') DESC,
                     rowid DESC LIMIT 32",
            )
            .map_err(|_| STORAGE)?;
        stmt.query_map(
            params![
                source.target.connection_id,
                source.target.connection_revision,
                schema,
                table,
                source.authority
            ],
            |r| r.get(0),
        )
        .map_err(|_| STORAGE)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| STORAGE.into())
    }

    pub fn advance(
        &mut self,
        id: &str,
        from: &str,
        to: &str,
        actor: &str,
        note: &str,
    ) -> Result<bool> {
        let tx = self.db.transaction().map_err(|_| STORAGE)?;
        let count = tx
            .execute(
                "UPDATE proposals SET stage=?1,message=?2,
            acknowledged=CASE WHEN ?1='ack' THEN 1 ELSE acknowledged END
            WHERE id=?3 AND stage=?4 AND (stage<>?1 OR message<>?2)",
                params![to, note, id, from],
            )
            .map_err(|_| STORAGE)?;
        if count == 1 {
            Self::event(&tx, id, actor, note)?;
        }
        tx.commit().map_err(|_| STORAGE)?;
        Ok(count == 1)
    }
}

pub(super) fn hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
