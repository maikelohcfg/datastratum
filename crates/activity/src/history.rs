//! Optional per-revision query history. Only ordinary editor admission can
//! mint a capture ticket. Journal completion and recovery never recreate one.
mod database;
mod read;

use super::{Action, Actor, Error, Journal};
use datastratum_core::{
    EditorScope, HistoryPolicy, HistoryStatementKind, MAX_HISTORY_TEMPLATE_BYTES, OperationContext,
    OperationState,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::path::PathBuf;
use uuid::Uuid;

pub(super) struct Queued {
    pub(super) id: Uuid,
    pub(super) sequence: i64,
    pub(super) timestamp: i64,
}

enum Grant {
    Off,
    Enabled(Uuid),
    Unavailable,
}

/// Non-cloneable proof of a freshly committed ordinary SQL batch. Its order,
/// owner and timestamps come from the audit transaction that reserved the IDs.
pub struct HistoryAdmission {
    path: PathBuf,
    connection: Uuid,
    revision: u32,
    session: Uuid,
    operations: Vec<Queued>,
    grant: Grant,
}

/// Only the native SQL text projector supplies this optional template. Bound
/// values, server messages, results and unrelated draft text have no field.
pub struct HistoryProjection {
    pub kind: HistoryStatementKind,
    pub template: Option<String>,
}

struct Policy {
    value: HistoryPolicy,
    generation: Uuid,
    last_position: i64,
}

fn policy(db: &Connection, connection: &str, revision: u32) -> Result<Option<Policy>, Error> {
    let row: Option<(bool, u16, String, i64)> = db.query_row(
        "SELECT enabled,days,generation,last_position FROM policy WHERE connection=?1 AND revision=?2",
        params![connection,revision], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional()?;
    row.map(|(enabled, retention_days, generation, last_position)| {
        if !matches!(retention_days, 1 | 7 | 30) {
            return Err(Error::HistoryUnavailable);
        }
        Ok(Policy {
            value: HistoryPolicy {
                enabled,
                retention_days,
            },
            last_position,
            generation: Uuid::parse_str(&generation).map_err(|_| Error::HistoryUnavailable)?,
        })
    })
    .transpose()
}

fn scope_name(scope: EditorScope) -> &'static str {
    match scope {
        EditorScope::Statement => "statement",
        EditorScope::Selection => "selection",
        EditorScope::All => "all",
    }
}

fn kind_name(kind: HistoryStatementKind) -> &'static str {
    use HistoryStatementKind::*;
    match kind {
        Select => "select",
        Values => "values",
        Insert => "insert",
        Update => "update",
        Delete => "delete",
        Merge => "merge",
        Other => "other",
    }
}

impl Journal {
    pub fn history_policy(&self, connection: Uuid, revision: u32) -> Result<HistoryPolicy, Error> {
        let Some(db) = database::open(self, false, false)? else {
            return Ok(HistoryPolicy::default());
        };
        Ok(policy(&db, &connection.to_string(), revision)?
            .map_or_else(HistoryPolicy::default, |p| p.value))
    }

    pub fn set_history_policy(
        &self,
        connection: Uuid,
        revision: u32,
        value: HistoryPolicy,
    ) -> Result<HistoryPolicy, Error> {
        if !matches!(value.retention_days, 1 | 7 | 30) {
            return Err(Error::HistoryRetention);
        }
        let Some(mut db) = database::open(self, true, value != HistoryPolicy::default())? else {
            return Ok(value);
        };
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let connection = connection.to_string();
        let previous = policy(&tx, &connection, revision)?;
        let generation = previous
            .filter(|p| p.value.enabled == value.enabled)
            .map_or_else(Uuid::new_v4, |p| p.generation);
        tx.execute(
            "INSERT INTO policy(connection,revision,enabled,days,generation) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(connection,revision) DO UPDATE SET
             enabled=excluded.enabled,days=excluded.days,generation=excluded.generation",
            params![connection,revision,value.enabled,value.retention_days,generation.to_string()],
        )?;
        database::expire(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    pub(super) fn expire_history(&self) -> Result<(), Error> {
        if let Some(db) = database::open(self, true, false)? {
            database::expire(&db)?;
        }
        Ok(())
    }

    fn history_grant(&self, connection: Uuid, revision: u32) -> Result<Grant, Error> {
        let Some(db) = database::open(self, false, false)? else {
            return Ok(Grant::Off);
        };
        Ok(policy(&db, &connection.to_string(), revision)?
            .filter(|p| p.value.enabled)
            .map_or(Grant::Off, |p| Grant::Enabled(p.generation)))
    }

    /// Atomically reserve every desktop SQL statement. Optional history storage
    /// can fail independently; a successful audit admission always yields a ticket.
    pub fn begin_editor_batch(
        &mut self,
        contexts: &[OperationContext],
    ) -> Result<HistoryAdmission, Error> {
        let first = contexts.first().ok_or(Error::InvalidContext)?;
        if contexts.len() > 128 {
            return Err(Error::InvalidContext);
        }
        let parse = |value: &str| Uuid::parse_str(value).map_err(|_| Error::InvalidContext);
        let connection = parse(&first.connection_id)?;
        let session = parse(&first.session_id)?;
        let revision = first.connection_revision;
        let grant = self
            .history_grant(connection, revision)
            .unwrap_or(Grant::Unavailable);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut operations = Vec::with_capacity(contexts.len());
        for context in contexts {
            if parse(&context.connection_id)? != connection
                || parse(&context.session_id)? != session
                || context.connection_revision != revision
            {
                return Err(Error::InvalidContext);
            }
            operations.push(Self::reserve(
                &tx,
                context,
                Actor::Desktop,
                Action::Sql,
                OperationState::Queued,
            )?);
        }
        tx.commit()?;
        Ok(HistoryAdmission {
            path: self.path.clone(),
            connection,
            revision,
            session,
            operations,
            grant,
        })
    }

    /// Consume the ticket once. Clearing or disabling history while projection
    /// is in progress changes its generation and discards the whole batch.
    pub fn history_capture(
        &self,
        ticket: HistoryAdmission,
        scope: EditorScope,
        project: impl FnOnce() -> Vec<HistoryProjection>,
    ) -> Result<(), Error> {
        if self.path != ticket.path {
            return Err(Error::InvalidContext);
        }
        let generation = match ticket.grant {
            Grant::Off => return Ok(()),
            Grant::Unavailable => return Err(Error::HistoryUnavailable),
            Grant::Enabled(generation) => generation,
        };
        let Some(mut db) = database::open(self, true, false)? else {
            return Err(Error::HistoryUnavailable);
        };
        let connection = ticket.connection.to_string();
        let consent = |db: &Connection| -> Result<bool, Error> {
            Ok(policy(db, &connection, ticket.revision)?
                .is_some_and(|p| p.value.enabled && p.generation == generation))
        };
        if !consent(&db)? {
            return Ok(());
        }
        let projections = project();
        if projections.len() != ticket.operations.len() {
            return Err(Error::HistoryUnavailable);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !consent(&tx)? {
            return Ok(());
        }
        let audit = self.db.unchecked_transaction()?;
        let session = ticket.session.to_string();
        let count = ticket.operations.len() as u16;
        let base: i64 = tx.query_row(
            "UPDATE policy SET last_position=last_position+?3
            WHERE connection=?1 AND revision=?2 RETURNING last_position-?3",
            params![connection, ticket.revision, count],
            |r| r.get(0),
        )?;
        {
            let mut verify = audit.prepare(
                "SELECT EXISTS(SELECT 1 FROM operation o JOIN event e ON e.operation_id=o.id
                 WHERE o.id=?1 AND o.connection_id=?2 AND o.revision=?3 AND o.session_id=?4
                 AND o.actor='desktop' AND o.action='sql' AND e.state='queued' AND e.seq=?5 AND e.timestamp_ms=?6)",
            )?;
            let mut entry =
                tx.prepare("INSERT INTO entry VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)")?;
            let mut template = tx.prepare("INSERT INTO template VALUES(?1,?2)")?;
            for (index, (queued, projection)) in
                ticket.operations.into_iter().zip(projections).enumerate()
            {
                let id = queued.id.to_string();
                if !verify.query_row(
                    params![
                        id,
                        connection,
                        ticket.revision,
                        session,
                        queued.sequence,
                        queued.timestamp
                    ],
                    |r| r.get::<_, bool>(0),
                )? {
                    return Err(Error::InvalidContext);
                }
                let body = projection.template.filter(|text| {
                    text.len() <= MAX_HISTORY_TEMPLATE_BYTES
                        && !text.trim().is_empty()
                        && !text.contains('\0')
                });
                entry.execute(params![
                    id,
                    connection,
                    ticket.revision,
                    session,
                    queued.sequence,
                    queued.timestamp,
                    base + index as i64 + 1,
                    scope_name(scope),
                    index as u16 + 1,
                    count,
                    kind_name(projection.kind),
                    body.as_ref().map_or(0, String::len) as u32
                ])?;
                if let Some(text) = body {
                    template.execute(params![id, text])?;
                }
            }
        }
        audit.commit()?;
        database::expire(&tx)?;
        database::bound(&tx, &connection, ticket.revision)?;
        tx.commit()?;
        Ok(())
    }

    pub fn history_delete(
        &self,
        connection: Uuid,
        revision: u32,
        entry: Uuid,
    ) -> Result<bool, Error> {
        let Some(db) = database::open(self, true, false)? else {
            return Ok(false);
        };
        Ok(db.execute(
            "DELETE FROM entry WHERE connection=?1 AND revision=?2 AND id=?3",
            params![connection.to_string(), revision, entry.to_string()],
        )? == 1)
    }

    /// Remove only the selected connection revision and invalidate pending
    /// captures and page cursors for that revision. The audit remains intact.
    pub fn history_clear(&self, connection: Uuid, revision: u32) -> Result<usize, Error> {
        let Some(mut db) = database::open(self, true, false)? else {
            return Ok(0);
        };
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let connection = connection.to_string();
        let count = tx.execute(
            "DELETE FROM entry WHERE connection=?1 AND revision=?2",
            params![connection, revision],
        )?;
        tx.execute(
            "UPDATE policy SET generation=?3 WHERE connection=?1 AND revision=?2",
            params![connection, revision, Uuid::new_v4().to_string()],
        )?;
        tx.commit()?;
        Ok(count)
    }
}
