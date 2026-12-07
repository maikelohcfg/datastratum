use crate::private_state::{Ownership, open_authority_store};
use datastratum_core::{MovementHistory, MovementPhase};
use rusqlite::{Connection, OptionalExtension, params};
use std::{path::Path, sync::Mutex};

pub(super) const ERROR: &str = "The private data movement receipt could not be opened or saved.";
const APP_ID: u32 = 0x44534d56;

pub(super) struct Journal {
    db: Mutex<Connection>,
    _owner: Ownership,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Boundary {
    Idle = 0,
    Dispatch = 1,
    Acknowledged = 2,
    Verified = 3,
    Terminal = 4,
}

impl Journal {
    pub(super) fn open(path: &Path) -> Result<Self, String> {
        let (mut db, owner) = open_authority_store(&path.join("data-movement"), "receipts.sqlite")?;
        db.pragma_update(None, "trusted_schema", false)
            .map_err(|_| ERROR)?;
        db.pragma_update(None, "synchronous", "FULL")
            .map_err(|_| ERROR)?;
        let tx = db.transaction().map_err(|_| ERROR)?;
        let application: u32 = tx
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .map_err(|_| ERROR)?;
        let version: u32 = tx
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|_| ERROR)?;
        if (application, version) == (0, 0) {
            tx.execute_batch("CREATE TABLE movement (
              id TEXT PRIMARY KEY, owner TEXT NOT NULL, receipt TEXT NOT NULL,
              boundary INTEGER NOT NULL, running INTEGER NOT NULL
            ) STRICT;
            CREATE TABLE movement_event (
              job TEXT NOT NULL, boundary INTEGER NOT NULL, rows_committed TEXT NOT NULL,
              rows_verified TEXT NOT NULL, steps_committed INTEGER NOT NULL, steps_verified INTEGER NOT NULL
            ) STRICT;
            CREATE INDEX movement_event_job ON movement_event(job);").map_err(|_| ERROR)?;
            tx.pragma_update(None, "application_id", APP_ID)
                .map_err(|_| ERROR)?;
            tx.pragma_update(None, "user_version", 1)
                .map_err(|_| ERROR)?;
        } else if (application, version) != (APP_ID, 1) {
            return Err(ERROR.into());
        }
        let unsettled = {
            let mut statement = tx
                .prepare("SELECT receipt, boundary FROM movement WHERE running=1")
                .map_err(|_| ERROR)?;
            statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .map_err(|_| ERROR)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| ERROR)?
        };
        for (record, boundary) in unsettled {
            let mut history: MovementHistory = serde_json::from_str(&record).map_err(|_| ERROR)?;
            let (phase, message) = if boundary == Boundary::Dispatch as i64 {
                (
                    MovementPhase::OutcomeUnknown,
                    "The desktop ended after dispatching a write, before receiving its acknowledgement. Check the destination before making a new write decision.",
                )
            } else if boundary == Boundary::Acknowledged as i64
                || history.receipt.rows_committed != history.receipt.rows_verified
                || history.receipt.steps_committed != history.receipt.steps_verified
            {
                (
                    MovementPhase::Partial,
                    "The desktop ended before independently verifying its last acknowledged write. Check the destination before making a new write decision.",
                )
            } else {
                (
                    MovementPhase::Stopped,
                    "The desktop ended between writes. The receipt shows its last confirmed progress.",
                )
            };
            history.receipt.phase = phase;
            history.receipt.message = message.into();
            save(&tx, &history, Boundary::Terminal)?;
        }
        tx.commit().map_err(|_| ERROR)?;
        Ok(Self {
            db: Mutex::new(db),
            _owner: owner,
        })
    }

    pub(super) fn begin(&self, owner: &str, history: &MovementHistory) -> Result<(), String> {
        let mut db = self.db.lock().map_err(|_| ERROR)?;
        let tx = db.transaction().map_err(|_| ERROR)?;
        let mut history = history.clone();
        history.receipt.message = "The desktop is checking the reviewed objects.".into();
        let receipt = serde_json::to_string(&history).map_err(|_| ERROR)?;
        tx.execute(
            "INSERT INTO movement VALUES (?1,?2,?3,?4,1)",
            params![history.receipt.id, owner, receipt, Boundary::Idle as i64],
        )
        .map_err(|_| ERROR)?;
        tx.execute("DELETE FROM movement WHERE running=0 AND rowid NOT IN (SELECT rowid FROM movement ORDER BY rowid DESC LIMIT 128)", []).map_err(|_| ERROR)?;
        tx.execute(
            "DELETE FROM movement_event WHERE job NOT IN (SELECT id FROM movement)",
            [],
        )
        .map_err(|_| ERROR)?;
        tx.commit().map_err(|_| ERROR.into())
    }

    pub(super) fn save(&self, history: &MovementHistory, boundary: Boundary) -> Result<(), String> {
        let mut db = self.db.lock().map_err(|_| ERROR)?;
        let tx = db.transaction().map_err(|_| ERROR)?;
        // Native diagnostics can include submitted values. Keep detailed messages only
        // in the live workbench and persist the reviewed scope and write boundary.
        let mut history = history.clone();
        history.receipt.message = match history.receipt.phase {
            MovementPhase::Running => match boundary {
                Boundary::Dispatch => "The desktop recorded dispatch intent for a write.",
                Boundary::Acknowledged => "The destination acknowledged a write. Independent verification is pending.",
                Boundary::Verified => "The last destination readback matched.",
                _ => "The desktop is checking the reviewed objects.",
            },
            MovementPhase::Verified => "The destination confirmed the writes and independent readback matched.",
            MovementPhase::Failed => "The desktop ended the operation after a failure.",
            MovementPhase::Partial => "Some writes were acknowledged before the operation ended. The receipt shows how much the desktop independently verified.",
            MovementPhase::Stopped => "Stopped at a write boundary. The receipt includes any committed and verified work.",
            MovementPhase::OutcomeUnknown => "The last acknowledgement was unconfirmed. Check the destination before making a new write decision.",
        }.into();
        save(&tx, &history, boundary)?;
        tx.commit().map_err(|_| ERROR.into())
    }

    pub(super) fn history(
        &self,
        owner: &str,
        mode: datastratum_core::MovementMode,
    ) -> Result<Vec<MovementHistory>, String> {
        let db = self.db.lock().map_err(|_| ERROR)?;
        let mut statement = db.prepare("SELECT receipt FROM movement WHERE owner=?1 OR (?1='main' AND running=0) ORDER BY rowid DESC LIMIT 128").map_err(|_| ERROR)?;
        let rows = statement
            .query_map([owner], |row| row.get::<_, String>(0))
            .map_err(|_| ERROR)?;
        let entries = rows.map(|row| {
            serde_json::from_str::<MovementHistory>(&row.map_err(|_| ERROR)?).map_err(|_| ERROR)
        });
        let mut matches = Vec::new();
        for history in entries {
            let history = history?;
            if history.mode == mode {
                matches.push(history);
            }
            if matches.len() == 30 {
                break;
            }
        }
        Ok(matches)
    }

    pub(super) fn read(&self, owner: &str, id: &str) -> Result<Option<MovementHistory>, String> {
        let db = self.db.lock().map_err(|_| ERROR)?;
        let receipt = db.query_row("SELECT receipt FROM movement WHERE id=?1 AND (owner=?2 OR (?2='main' AND running=0))",
            [id, owner], |row| row.get::<_, String>(0)).optional().map_err(|_| ERROR)?;
        receipt
            .map(|receipt| serde_json::from_str(&receipt).map_err(|_| ERROR.into()))
            .transpose()
    }
}

fn save(db: &Connection, history: &MovementHistory, boundary: Boundary) -> Result<(), String> {
    let receipt = &history.receipt;
    let running = receipt.phase == MovementPhase::Running;
    let encoded = serde_json::to_string(history).map_err(|_| ERROR)?;
    db.execute(
        "UPDATE movement SET receipt=?2,boundary=?3,running=?4 WHERE id=?1",
        params![receipt.id, encoded, boundary as i64, running],
    )
    .map_err(|_| ERROR)?;
    db.execute(
        "INSERT INTO movement_event VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            receipt.id,
            boundary as i64,
            receipt.rows_committed,
            receipt.rows_verified,
            receipt.steps_committed,
            receipt.steps_verified
        ],
    )
    .map_err(|_| ERROR)?;
    db.execute("DELETE FROM movement_event WHERE job=?1 AND rowid NOT IN (SELECT rowid FROM movement_event WHERE job=?1 ORDER BY rowid DESC LIMIT 256)",
        [&receipt.id]).map_err(|_| ERROR)?;
    Ok(())
}
