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
            CREATE INDEX IF NOT EXISTS ai_event_by_turn ON ai_turn_event(turn_id,seq);",
        )?;
        tx.execute(
            "INSERT INTO ai_turn_event(turn_id,connection_id,revision,event) VALUES(?1,?2,?3,?4)",
            params![turn.to_string(), connection.to_string(), revision, event],
        )?;
        tx.commit()?;
        Ok(())
    }
}
