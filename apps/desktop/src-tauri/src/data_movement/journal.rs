use super::{adapter::SourceLimit, batch, recovery};
use crate::private_state::{Ownership, open_authority_store};
use datastratum_core::{
    MovementDestinationObservation, MovementHistory, MovementPhase, MovementReceipt,
    MovementTablePhase,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub(super) const ERROR: &str = "The private data movement receipt could not be opened or saved.";
const APP_ID: u32 = 0x44534d56;

pub(super) struct Journal {
    db: Mutex<Connection>,
    _owner: Ownership,
    directory: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Boundary {
    Idle = 0,
    Dispatch = 1,
    Acknowledged = 2,
    Verified = 3,
    Terminal = 4,
}

pub(super) enum Detail<'a> {
    Recovery(&'a recovery::Evidence),
    SourceLimit(&'a SourceLimit),
}

impl Journal {
    pub(super) fn open(path: &Path) -> Result<Self, String> {
        let directory = path.join("data-movement");
        let (mut db, owner) = open_authority_store(&directory, "receipts.sqlite")?;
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
        } else if application != APP_ID || !matches!(version, 1..=4) {
            return Err(ERROR.into());
        }
        if version < 2 {
            tx.execute_batch(
                "CREATE TABLE movement_batch (
                job TEXT PRIMARY KEY, state TEXT NOT NULL, resumed_by TEXT
            ) STRICT;",
            )
            .map_err(|_| ERROR)?;
            tx.pragma_update(None, "user_version", 2)
                .map_err(|_| ERROR)?;
        }
        if version < 3 {
            tx.execute_batch(
                "CREATE TABLE movement_page (
                job TEXT NOT NULL, table_index INTEGER NOT NULL, before_rows INTEGER NOT NULL,
                evidence TEXT NOT NULL, PRIMARY KEY(job,table_index,before_rows)
            ) STRICT, WITHOUT ROWID;",
            )
            .map_err(|_| ERROR)?;
            tx.pragma_update(None, "user_version", 3)
                .map_err(|_| ERROR)?;
        }
        if version < 4 {
            tx.execute_batch(&format!(
                "CREATE TABLE movement_recovery (
                  job TEXT PRIMARY KEY, evidence TEXT NOT NULL
                  CHECK(length(CAST(evidence AS BLOB)) <= {})
                ) STRICT;",
                recovery::EVIDENCE_BYTES,
            ))
            .map_err(|_| ERROR)?;
            tx.pragma_update(None, "user_version", 4)
                .map_err(|_| ERROR)?;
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
            if phase != MovementPhase::OutcomeUnknown {
                history.receipt.verification_target = None;
                tx.execute(
                    "DELETE FROM movement_recovery WHERE job=?1",
                    [&history.receipt.id],
                )
                .map_err(|_| ERROR)?;
            }
            if let Some(tables) = history.receipt.tables.as_mut() {
                let state = read_state(&tx, &history.receipt.id)?.ok_or(ERROR)?;
                for table in tables
                    .iter_mut()
                    .filter(|table| table.phase == MovementTablePhase::Running)
                {
                    table.phase = match phase {
                        MovementPhase::OutcomeUnknown => MovementTablePhase::OutcomeUnknown,
                        MovementPhase::Partial => MovementTablePhase::Partial,
                        _ => MovementTablePhase::Stopped,
                    };
                    table.message = message.into();
                }
                history.receipt.resumable = Some(
                    phase != MovementPhase::OutcomeUnknown && batch::resumable(tables, &state),
                );
                if history.receipt.resumable == Some(false) {
                    tx.execute(
                        "DELETE FROM movement_page WHERE job=?1",
                        [&history.receipt.id],
                    )
                    .map_err(|_| ERROR)?;
                }
            }
            save(&tx, &history, Boundary::Terminal)?;
        }
        tx.commit().map_err(|_| ERROR)?;
        Ok(Self {
            db: Mutex::new(db),
            _owner: owner,
            directory,
        })
    }

    #[cfg(test)]
    pub(super) fn begin(&self, owner: &str, history: &MovementHistory) -> Result<(), String> {
        self.begin_run(owner, history, None, None)
    }

    pub(super) fn begin_run(
        &self,
        owner: &str,
        history: &MovementHistory,
        state: Option<&batch::State>,
        expected_prior: Option<&batch::State>,
    ) -> Result<(), String> {
        let mut db = self.db.lock().map_err(|_| ERROR)?;
        let tx = db.transaction().map_err(|_| ERROR)?;
        let mut history = history.clone();
        history.receipt.message = "The desktop is checking the reviewed objects.".into();
        if let Some(state) = state {
            if let Some(prior) = history
                .request
                .as_ref()
                .and_then(|request| request.resume_from.as_deref())
            {
                let (mut saved, previous) = read_batch(&tx, owner, prior)?.ok_or_else(|| {
                    "The verified checkpoint expired or is already in use.".to_owned()
                })?;
                if Some(&previous) != expected_prior || saved.receipt.resumable != Some(true) {
                    return Err("The verified checkpoint expired or is already in use.".into());
                }
                tx.execute(
                    "UPDATE movement_batch SET resumed_by=?2 WHERE job=?1 AND resumed_by IS NULL",
                    params![prior, history.receipt.id],
                )
                .map_err(|_| ERROR)?;
                saved.receipt.resumable = Some(false);
                save(&tx, &saved, Boundary::Terminal)?;
                tx.execute(
                    "UPDATE movement_page SET job=?2 WHERE job=?1",
                    params![prior, history.receipt.id],
                )
                .map_err(|_| ERROR)?;
            }
            let state = serde_json::to_string(state).map_err(|_| ERROR)?;
            tx.execute(
                "INSERT INTO movement_batch VALUES (?1,?2,NULL)",
                params![history.receipt.id, state],
            )
            .map_err(|_| ERROR)?;
        }
        let receipt = serde_json::to_string(&history).map_err(|_| ERROR)?;
        tx.execute(
            "INSERT INTO movement VALUES (?1,?2,?3,?4,1)",
            params![history.receipt.id, owner, receipt, Boundary::Idle as i64],
        )
        .map_err(|_| ERROR)?;
        // Keep every receipt whose writes may be unconfirmed, with its recovery
        // evidence, however old. A receipt that cannot be read is kept as well.
        tx.execute(
            "DELETE FROM movement WHERE running=0 AND json_valid(receipt)
               AND json_extract(receipt,'$.receipt.phase') NOT IN ('outcome_unknown','partial')
               AND rowid NOT IN (SELECT rowid FROM movement ORDER BY rowid DESC LIMIT 128)",
            [],
        )
        .map_err(|_| ERROR)?;
        tx.execute(
            "DELETE FROM movement_event WHERE job NOT IN (SELECT id FROM movement)",
            [],
        )
        .map_err(|_| ERROR)?;
        tx.execute(
            "DELETE FROM movement_batch WHERE job NOT IN (SELECT id FROM movement)",
            [],
        )
        .map_err(|_| ERROR)?;
        tx.execute(
            "DELETE FROM movement_page WHERE job NOT IN (SELECT id FROM movement)",
            [],
        )
        .map_err(|_| ERROR)?;
        tx.execute(
            "DELETE FROM movement_recovery WHERE job NOT IN (SELECT id FROM movement)",
            [],
        )
        .map_err(|_| ERROR)?;
        tx.commit().map_err(|_| ERROR.into())
    }

    pub(super) fn save_with_batch(
        &self,
        history: &MovementHistory,
        boundary: Boundary,
        state: Option<&batch::State>,
        evidence: Option<&batch::VerifiedPage>,
        detail: Option<Detail<'_>>,
    ) -> Result<(), String> {
        let mut db = self.db.lock().map_err(|_| ERROR)?;
        let tx = db.transaction().map_err(|_| ERROR)?;
        // Native diagnostics can include submitted values. Persist application-generated
        // messages for the reviewed scope, write boundary and structured source limits.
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
        if let Some(tables) = history.receipt.tables.as_mut() {
            for table in tables {
                table.message = match table.phase {
                    MovementTablePhase::Pending => "Waiting to transfer.",
                    MovementTablePhase::Running => "Checking or transferring this table.",
                    MovementTablePhase::Verified => "Destination readback matched.",
                    MovementTablePhase::Failed => "The transfer could not finish this table.",
                    MovementTablePhase::Partial => "Only part of the table was verified.",
                    MovementTablePhase::Stopped => "Stopped at a write boundary.",
                    MovementTablePhase::OutcomeUnknown => {
                        "The last write acknowledgement was unconfirmed."
                    }
                    MovementTablePhase::Skipped => "Excluded from this transfer.",
                }
                .into();
            }
        }
        if let Some(Detail::SourceLimit(limit)) = &detail {
            if boundary != Boundary::Terminal
                || !matches!(
                    history.receipt.phase,
                    MovementPhase::Failed | MovementPhase::Partial
                )
            {
                return Err(ERROR.into());
            }
            let message = limit.message();
            history.receipt.message.clone_from(&message);
            if let Some(table) = history.receipt.tables.as_mut().and_then(|tables| {
                tables.iter_mut().find(|table| {
                    table.source == limit.table
                        && matches!(
                            table.phase,
                            MovementTablePhase::Failed | MovementTablePhase::Partial
                        )
                })
            }) {
                table.message = message;
            }
        }
        if let Some(state) = state {
            let state = serde_json::to_string(state).map_err(|_| ERROR)?;
            tx.execute(
                "UPDATE movement_batch SET state=?2 WHERE job=?1",
                params![history.receipt.id, state],
            )
            .map_err(|_| ERROR)?;
        }
        if let Some(page) = evidence {
            let evidence = serde_json::to_string(page).map_err(|_| ERROR)?;
            if evidence.len() > 16 * 1024 {
                return Err("The destination returned more checkpoint evidence than the transfer can retain.".into());
            }
            let index = i64::try_from(page.table).map_err(|_| ERROR)?;
            let start = i64::try_from(page.start).map_err(|_| ERROR)?;
            tx.execute(
                "INSERT INTO movement_page VALUES (?1,?2,?3,?4)",
                params![history.receipt.id, index, start, evidence],
            )
            .map_err(|_| ERROR)?;
        }
        if let Some(Detail::Recovery(recovery)) = detail {
            let evidence = serde_json::to_string(recovery).map_err(|_| ERROR)?;
            if boundary != Boundary::Dispatch || evidence.len() > recovery::EVIDENCE_BYTES {
                return Err(ERROR.into());
            }
            tx.execute(
                "INSERT OR REPLACE INTO movement_recovery VALUES (?1,?2)",
                params![history.receipt.id, evidence],
            )
            .map_err(|_| ERROR)?;
        } else if history.receipt.phase != MovementPhase::OutcomeUnknown {
            tx.execute(
                "DELETE FROM movement_recovery WHERE job=?1",
                [&history.receipt.id],
            )
            .map_err(|_| ERROR)?;
        }
        if boundary == Boundary::Terminal && history.receipt.resumable == Some(false) {
            tx.execute(
                "DELETE FROM movement_page WHERE job=?1",
                [&history.receipt.id],
            )
            .map_err(|_| ERROR)?;
        }
        save(&tx, &history, boundary)?;
        tx.commit().map_err(|_| ERROR.into())
    }

    pub(super) fn history(
        &self,
        owner: &str,
        mode: datastratum_core::MovementMode,
    ) -> Result<Vec<MovementHistory>, String> {
        let db = self.db.lock().map_err(|_| ERROR)?;
        // Receipts whose writes may be unconfirmed come first, however old, so
        // the evidence that pruning keeps stays reachable.
        let mut statement = db
            .prepare(
                "SELECT receipt FROM movement WHERE owner=?1 OR (?1='main' AND running=0)
                 ORDER BY CASE WHEN json_valid(receipt)
                   AND json_extract(receipt,'$.receipt.phase') IN ('outcome_unknown','partial')
                   THEN 0 ELSE 1 END, rowid DESC LIMIT 128",
            )
            .map_err(|_| ERROR)?;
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

    pub(super) fn read_batch(
        &self,
        owner: &str,
        id: &str,
    ) -> Result<Option<(MovementHistory, batch::State)>, String> {
        let db = self.db.lock().map_err(|_| ERROR)?;
        read_batch(&db, owner, id)
    }

    pub(super) fn recovery(&self, owner: &str, id: &str) -> Result<recovery::Evidence, String> {
        let db = self.db.lock().map_err(|_| ERROR)?;
        let (history, evidence) = recovery_record(&db, owner, id)?;
        let evidence: recovery::Evidence = serde_json::from_str(&evidence).map_err(|_| ERROR)?;
        if history.receipt.verification_target.as_ref() != Some(&evidence.target()) {
            return Err(recovery::UNAVAILABLE.into());
        }
        Ok(evidence)
    }

    pub(super) fn record_observation(
        &self,
        owner: &str,
        id: &str,
        observation: MovementDestinationObservation,
    ) -> Result<MovementReceipt, String> {
        let db = self.db.lock().map_err(|_| ERROR)?;
        let (mut history, _) = recovery_record(&db, owner, id)?;
        history.receipt.destination_observation = Some(observation);
        let encoded = serde_json::to_string(&history).map_err(|_| ERROR)?;
        db.execute(
            "UPDATE movement SET receipt=?2 WHERE id=?1",
            params![id, encoded],
        )
        .map_err(|_| ERROR)?;
        Ok(history.receipt)
    }

    pub(super) fn spool(&self) -> Result<File, String> {
        tempfile::tempfile_in(&self.directory)
            .map_err(|_| "The private transfer snapshot could not be created.".into())
    }

    pub(super) fn page(
        &self,
        id: &str,
        table: usize,
        start: u64,
    ) -> Result<batch::VerifiedPage, String> {
        let db = self.db.lock().map_err(|_| ERROR)?;
        let table = i64::try_from(table).map_err(|_| ERROR)?;
        let start = i64::try_from(start).map_err(|_| ERROR)?;
        let evidence: String = db.query_row(
            "SELECT evidence FROM movement_page WHERE job=?1 AND table_index=?2 AND before_rows=?3",
            params![id, table, start], |row| row.get(0),
        ).optional().map_err(|_| ERROR)?.ok_or_else(|| "The previous write has no retained verification evidence.".to_owned())?;
        serde_json::from_str(&evidence).map_err(|_| ERROR.into())
    }
}

fn recovery_record(
    db: &Connection,
    owner: &str,
    id: &str,
) -> Result<(MovementHistory, String), String> {
    let row = db
        .query_row(
            "SELECT receipt,evidence FROM movement JOIN movement_recovery ON job=id
         WHERE id=?1 AND running=0 AND (owner=?2 OR ?2='main')",
            [id, owner],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(|_| ERROR)?
        .ok_or(recovery::UNAVAILABLE)?;
    let history: MovementHistory = serde_json::from_str(&row.0).map_err(|_| ERROR)?;
    if history.receipt.phase != MovementPhase::OutcomeUnknown
        || history.receipt.verification_target.is_none()
    {
        return Err(recovery::UNAVAILABLE.into());
    }
    Ok((history, row.1))
}

fn read_state(db: &Connection, id: &str) -> Result<Option<batch::State>, String> {
    let state = db
        .query_row(
            "SELECT state FROM movement_batch WHERE job=?1",
            [id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| ERROR)?;
    state
        .map(|state| serde_json::from_str(&state).map_err(|_| ERROR.into()))
        .transpose()
}

fn read_batch(
    db: &Connection,
    owner: &str,
    id: &str,
) -> Result<Option<(MovementHistory, batch::State)>, String> {
    let record = db.query_row(
        "SELECT receipt,state FROM movement JOIN movement_batch ON job=id WHERE id=?1 AND running=0 AND resumed_by IS NULL AND (owner=?2 OR ?2='main')",
        [id, owner], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ).optional().map_err(|_| ERROR)?;
    record
        .map(|(receipt, state)| {
            Ok((
                serde_json::from_str(&receipt).map_err(|_| ERROR)?,
                serde_json::from_str(&state).map_err(|_| ERROR)?,
            ))
        })
        .transpose()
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
