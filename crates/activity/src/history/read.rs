use super::{Policy, database, kind_name, policy};
use crate::{Error, Journal};
use datastratum_core::{
    EditorScope, EditorState, HistoryDetail, HistoryEntry, HistoryPage, HistoryStatementKind,
};
use rusqlite::{OptionalExtension, Row, Statement, TransactionBehavior, params};
use uuid::Uuid;

// Supplied values, templates and output have no place in the summary query.
const FIELDS: &str =
    "id,session,queued_seq,accepted_ms,position,scope,ordinal,statement_count,kind,body_bytes";
const RECEIPT: &str = "
    SELECT o.state,initial.timestamp_ms,latest.timestamp_ms,latest.affected_rows,
        EXISTS(SELECT 1 FROM event WHERE operation_id=o.id AND state='running'),latest.verified_not_dispatched
    FROM operation o
    JOIN event initial ON initial.seq=?5 AND initial.operation_id=o.id AND initial.state='queued' AND initial.timestamp_ms=?6
    JOIN event latest ON latest.seq=(SELECT seq FROM event WHERE operation_id=o.id ORDER BY seq DESC LIMIT 1)
    WHERE o.id=?1 AND o.connection_id=?2 AND o.revision=?3 AND o.session_id=?4
      AND o.actor='desktop' AND o.action='sql'";

struct Metadata {
    id: String,
    session: String,
    sequence: i64,
    accepted: i64,
    position: i64,
    scope: String,
    ordinal: u16,
    count: u16,
    kind: String,
    body_bytes: u32,
}

impl Metadata {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            session: row.get(1)?,
            sequence: row.get(2)?,
            accepted: row.get(3)?,
            position: row.get(4)?,
            scope: row.get(5)?,
            ordinal: row.get(6)?,
            count: row.get(7)?,
            kind: row.get(8)?,
            body_bytes: row.get(9)?,
        })
    }

    fn summary(
        &self,
        receipt: &mut Statement<'_>,
        connection: &str,
        revision: u32,
    ) -> Result<Option<HistoryEntry>, Error> {
        let mut rows = receipt.query(params![
            self.id,
            connection,
            revision,
            self.session,
            self.sequence,
            self.accepted
        ])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let state = match row.get::<_, String>(0)?.as_str() {
            "queued" => EditorState::Queued,
            "running" => EditorState::Running,
            "streaming" => EditorState::Streaming,
            "cancelling" => EditorState::Cancelling,
            "completed" => EditorState::Completed,
            "failed" | "cancelled" if row.get::<_, bool>(5)? => EditorState::NotRun,
            "failed" => EditorState::Failed,
            "cancelled" if !row.get::<_, bool>(4)? => EditorState::NotRun,
            "cancelled" => EditorState::Cancelled,
            "outcome_unknown" => EditorState::OutcomeUnknown,
            _ => return Err(Error::HistoryUnavailable),
        };
        let scope = match self.scope.as_str() {
            "statement" => EditorScope::Statement,
            "selection" => EditorScope::Selection,
            "all" => EditorScope::All,
            _ => return Err(Error::HistoryUnavailable),
        };
        use HistoryStatementKind::*;
        let kind = [Select, Values, Insert, Update, Delete, Merge, Other]
            .into_iter()
            .find(|k| kind_name(*k) == self.kind)
            .ok_or(Error::HistoryUnavailable)?;
        let affected = row
            .get::<_, Option<String>>(3)?
            .map(|n| {
                n.parse::<u64>()
                    .map(|n| n.to_string())
                    .map_err(|_| Error::HistoryUnavailable)
            })
            .transpose()?;
        Ok(Some(HistoryEntry {
            id: self.id.clone(),
            session_id: self.session.clone(),
            scope,
            ordinal: self.ordinal,
            statement_count: self.count,
            kind,
            state,
            started_at_ms: row.get(1)?,
            updated_at_ms: row.get(2)?,
            affected_rows: affected,
            has_template: self.body_bytes > 0,
        }))
    }
}

// The cursor contains only the private revision's random generation and local
// positions. Its first-page watermark excludes later insertions, even with the
// same timestamp. Removing the previous page's last entry does not break paging.
struct Cursor {
    anchor: i64,
    time: i64,
    position: i64,
}

impl Cursor {
    fn decode(value: Option<&str>, policy: &Policy) -> Result<Self, Error> {
        let Some(value) = value else {
            return Ok(Self {
                anchor: policy.last_position,
                time: i64::MAX,
                position: i64::MAX,
            });
        };
        if value.len() > 96 {
            return Err(Error::HistoryCursor);
        }
        let mut parts = value.split('.');
        if parts.next() != Some(policy.generation.simple().to_string().as_str()) {
            return Err(Error::HistoryCursor);
        }
        let mut number = || {
            parts
                .next()
                .and_then(|s| s.parse::<i64>().ok())
                .ok_or(Error::HistoryCursor)
        };
        let anchor = number()?;
        let time = number()?;
        let position = number()?;
        if parts.next().is_some()
            || anchor > policy.last_position
            || position <= 0
            || position > anchor
        {
            return Err(Error::HistoryCursor);
        }
        Ok(Self {
            anchor,
            time,
            position,
        })
    }

    fn next(&self, policy: &Policy, time: i64, position: i64) -> String {
        format!(
            "{}.{}.{}.{}",
            policy.generation.simple(),
            self.anchor,
            time,
            position
        )
    }
}

fn empty(before: Option<&str>) -> Result<HistoryPage, Error> {
    if before.is_some() {
        return Err(Error::HistoryCursor);
    }
    Ok(HistoryPage {
        entries: Vec::new(),
        next: None,
    })
}

impl Journal {
    pub fn history_list(
        &self,
        connection: Uuid,
        revision: u32,
        before: Option<&str>,
        limit: u16,
    ) -> Result<HistoryPage, Error> {
        if !(1..=100).contains(&limit) {
            return Err(Error::HistoryLimit);
        }
        let Some(mut db) = database::open(self, true, false)? else {
            return empty(before);
        };
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        database::expire(&tx)?;
        let connection = connection.to_string();
        let Some(policy) = policy(&tx, &connection, revision)?.filter(|p| p.value.enabled) else {
            tx.commit()?;
            return empty(before);
        };
        let cursor = Cursor::decode(before, &policy)?;
        let audit = self.db.unchecked_transaction()?;
        let mut entries = Vec::with_capacity(usize::from(limit));
        let mut next = None;
        let mut last = (0, 0);
        {
            let mut receipt = audit.prepare(RECEIPT)?;
            let mut list=tx.prepare(&format!("SELECT {FIELDS} FROM entry WHERE connection=?1 AND revision=?2
                AND position<=?3 AND (accepted_ms,position)<(?4,?5) ORDER BY accepted_ms DESC,position DESC"))?;
            let rows = list.query_map(
                params![
                    connection,
                    revision,
                    cursor.anchor,
                    cursor.time,
                    cursor.position
                ],
                Metadata::read,
            )?;
            for row in rows {
                let meta = row?;
                if let Some(entry) = meta.summary(&mut receipt, &connection, revision)? {
                    if entries.len() == limit as usize {
                        next = Some(cursor.next(&policy, last.0, last.1));
                        break;
                    }
                    last = (meta.accepted, meta.position);
                    entries.push(entry);
                }
            }
        }
        audit.commit()?;
        tx.commit()?;
        Ok(HistoryPage { entries, next })
    }

    pub fn history_detail(
        &self,
        connection: Uuid,
        revision: u32,
        id: Uuid,
    ) -> Result<Option<HistoryDetail>, Error> {
        let Some(mut db) = database::open(self, true, false)? else {
            return Ok(None);
        };
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        database::expire(&tx)?;
        let connection = connection.to_string();
        let meta = tx
            .query_row(
                &format!(
                    "SELECT {FIELDS} FROM entry WHERE connection=?1 AND revision=?2 AND id=?3"
                ),
                params![connection, revision, id.to_string()],
                Metadata::read,
            )
            .optional()?;
        let detail = if let Some(meta) = meta {
            let mut receipt = self.db.prepare(RECEIPT)?;
            if let Some(entry) = meta.summary(&mut receipt, &connection, revision)? {
                let template = if entry.has_template {
                    // SQLite can inspect the on-disk UTF-8 byte count without
                    // materializing a damaged oversized TEXT value in Rust.
                    let body: String = tx.query_row(
                        "SELECT body FROM template WHERE id=?1 AND ?2 BETWEEN 1 AND ?3 AND octet_length(body)=?2",
                        params![meta.id, meta.body_bytes, datastratum_core::MAX_HISTORY_TEMPLATE_BYTES as i64], |r| r.get(0),
                    ).optional()?.ok_or(Error::HistoryUnavailable)?;
                    if body.len() != meta.body_bytes as usize
                        || body.contains('\0')
                        || body.trim().is_empty()
                    {
                        return Err(Error::HistoryUnavailable);
                    }
                    Some(body)
                } else {
                    None
                };
                Some(HistoryDetail { entry, template })
            } else {
                None
            }
        } else {
            None
        };
        tx.commit()?;
        Ok(detail)
    }
}
