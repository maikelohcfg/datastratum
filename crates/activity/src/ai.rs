//! Receipt metadata for human-approved provider turns. Request and response bodies stay in memory.
use crate::{Error, Journal};
use rusqlite::params;
use uuid::Uuid;

impl Journal {
    pub fn record_ai_event(
        &mut self,
        turn: Uuid,
        connection: Uuid,
        revision: u32,
        event: &'static str,
        local_recipient: bool,
        recipient_digest: [u8; 32],
    ) -> Result<(), Error> {
        match event {
            "first_reviewed"
            | "first_authorized"
            | "first_dispatched"
            | "tool_requested"
            | "tool_authorized"
            | "metadata_reviewed"
            | "metadata_authorized"
            | "metadata_dispatched"
            | "answered"
            | "followup_reviewed"
            | "followup_authorized"
            | "followup_dispatched"
            | "completed"
            | "declined"
            | "kept"
            | "denied"
            | "stale"
            | "unavailable"
            | "uncertain"
            | "withheld"
            | "stopped"
            | "released" => (),
            _ => return Err(Error::InvalidContext),
        }
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS ai_turn_event (
                seq INTEGER PRIMARY KEY, turn_id TEXT NOT NULL, connection_id TEXT NOT NULL,
                revision INTEGER NOT NULL, event TEXT NOT NULL,
                timestamp_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER))
            ) STRICT;
            CREATE INDEX IF NOT EXISTS ai_event_by_turn ON ai_turn_event(turn_id,seq);
            CREATE TABLE IF NOT EXISTS ai_turn_recipient (
                turn_id TEXT PRIMARY KEY, local_only_endpoint INTEGER NOT NULL CHECK(local_only_endpoint IN (0,1)),
                endpoint_model_digest BLOB NOT NULL CHECK(length(endpoint_model_digest)=32)
            ) STRICT;",
        )?;
        tx.execute(
            "INSERT INTO ai_turn_recipient(turn_id,local_only_endpoint,endpoint_model_digest) VALUES (?1,?2,?3)
             ON CONFLICT(turn_id) DO NOTHING",
            params![turn.to_string(), local_recipient, recipient_digest],
        )?;
        tx.execute(
            "INSERT INTO ai_turn_event(turn_id,connection_id,revision,event) VALUES(?1,?2,?3,?4)",
            params![turn.to_string(), connection.to_string(), revision, event],
        )?;
        tx.commit()?;
        Ok(())
    }
}
