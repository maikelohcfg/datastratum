//! Persistent operation metadata. The native application owns the private
//! directory and calls this synchronous store from its blocking worker.

mod ai;
mod drafts;
mod history;
mod leases;
mod private_db;
pub use drafts::DraftError;
pub use history::{HistoryAdmission, HistoryProjection};
pub use leases::SessionLease;

use datastratum_core::{OperationContext, OperationState};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

const APPLICATION_ID: u32 = 0x44534143; // DSAC
const VERSION: u32 = 2;

#[derive(Debug, Copy, Clone)]
pub enum Actor {
    Desktop,
    Cli,
}

#[derive(Debug, Copy, Clone)]
pub enum Action {
    Metadata,
    Sql,
    Estimate,
    TableBrowse,
    TableApply,
    DocumentBrowse,
    DocumentEdit,
    DocumentVerify,
    DocumentValidator,
    DocumentAggregate,
    AnalyticsCopy,
    AnalyticsJoin,
    KeyScan,
    KeyInspect,
    KeyHashScan,
    KeyHashRead,
    KeyEditApply,
    KeyEditVerify,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("activity store could not be opened")]
    Open(#[from] std::io::Error),
    #[error("activity storage error")]
    Storage(#[from] rusqlite::Error),
    #[error("this file is not a supported DataStratum activity database")]
    WrongDatabase,
    #[error("operation context requires opaque UUID identifiers")]
    InvalidContext,
    #[error("operation was already registered")]
    AlreadyRegistered,
    #[error("invalid or stale operation state transition")]
    Conflict,
    #[error("private query history is unavailable")]
    HistoryUnavailable,
    #[error("query history retention must be 1, 7 or 30 days")]
    HistoryRetention,
    #[error("query history page size must be between 1 and 100")]
    HistoryLimit,
    #[error("this history page position is no longer valid for the connection revision")]
    HistoryCursor,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Event {
    pub state: OperationState,
    pub timestamp_ms: i64,
    pub affected_rows: Option<u64>,
    /// Present only when the owner positively identified an unexecuted command.
    /// An unmarked event gives no assurance that dispatch took place.
    pub verified_not_dispatched: bool,
}

pub struct Journal {
    db: Connection,
    path: PathBuf,
    sessions: PathBuf,
}

fn label(state: OperationState) -> &'static str {
    use OperationState::*;
    match state {
        Queued => "queued",
        Running => "running",
        Streaming => "streaming",
        Cancelling => "cancelling",
        Completed => "completed",
        Cancelled => "cancelled",
        Failed => "failed",
        OutcomeUnknown => "outcome_unknown",
    }
}

fn state(label_text: &str) -> Option<OperationState> {
    use OperationState::*;
    [
        Queued,
        Running,
        Streaming,
        Cancelling,
        Completed,
        Cancelled,
        Failed,
        OutcomeUnknown,
    ]
    .into_iter()
    .find(|s| label(*s) == label_text)
}

impl Journal {
    /// The caller chooses its own app-data file, separate from user databases.
    pub fn open(path: &Path) -> Result<Self, Error> {
        // macOS can supply an app-data or temporary directory via a symlink.
        // SQLite's no-follow check should apply to the journal entry itself.
        let name = path.file_name().ok_or(Error::WrongDatabase)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let path = std::fs::canonicalize(parent)?.join(name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        if let Err(e) = options.open(&path)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        let metadata = std::fs::symlink_metadata(&path)?;
        if !metadata.is_file() {
            return Err(Error::WrongDatabase);
        }
        let mut db = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.pragma_update(None, "foreign_keys", true)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let app: u32 = tx.pragma_query_value(None, "application_id", |r| r.get(0))?;
        let version: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if app == 0 && version == 0 {
            let existing: bool =
                tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                    r.get(0)
                })?;
            if existing {
                return Err(Error::WrongDatabase);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // A shared empty file has no marker to establish ownership.
                // A freshly created DataStratum journal starts private.
                if metadata.permissions().mode() & 0o077 != 0 {
                    return Err(Error::WrongDatabase);
                }
            }
            tx.execute_batch("
                CREATE TABLE operation (
                    id TEXT PRIMARY KEY, connection_id TEXT NOT NULL, revision INTEGER NOT NULL,
                    session_id TEXT NOT NULL, actor TEXT NOT NULL, action TEXT NOT NULL, state TEXT NOT NULL
                ) STRICT;
                CREATE TABLE event (
                    seq INTEGER PRIMARY KEY, operation_id TEXT NOT NULL REFERENCES operation(id) ON DELETE CASCADE,
                    state TEXT NOT NULL, timestamp_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER)),
                    affected_rows TEXT,
                    verified_not_dispatched INTEGER NOT NULL DEFAULT 0 CHECK(verified_not_dispatched IN (0,1))
                ) STRICT;
                CREATE INDEX event_by_operation ON event(operation_id, seq);
            ")?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.pragma_update(None, "user_version", VERSION)?;
        } else if app == APPLICATION_ID && version == 1 {
            // Existing event rows carry no new evidence about prior dispatch.
            tx.execute_batch("ALTER TABLE event ADD COLUMN verified_not_dispatched INTEGER NOT NULL DEFAULT 0 CHECK(verified_not_dispatched IN (0,1))")?;
            tx.pragma_update(None, "user_version", VERSION)?;
        } else if app != APPLICATION_ID || version != VERSION {
            return Err(Error::WrongDatabase);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Restore private permissions before recovery can write an
            // event. Avoid opening an extra descriptor on SQLite's file.
            if app == APPLICATION_ID && metadata.permissions().mode() & 0o077 != 0 {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            }
        }
        tx.commit()?;
        let mut journal = Self {
            db,
            sessions: leases::directory(&path)?,
            path,
        };
        journal.recover_abandoned()?;
        // Optional private history can fail independently of the operation journal.
        let _ = journal.expire_history();
        Ok(journal)
    }

    /// The audit schema accepts identifiers and enumerated actions only.
    /// Raw statements, parameters, connection strings and native messages
    /// have no input field here.
    pub fn begin(
        &mut self,
        ctx: &OperationContext,
        actor: Actor,
        action: Action,
    ) -> Result<Uuid, Error> {
        self.insert_operation(ctx, actor, action, OperationState::Queued)
    }

    /// Record both pre-dispatch events atomically while the native session
    /// owner is alive. A queued operation cannot be left by a partial start.
    pub fn begin_running(
        &mut self,
        lease: &SessionLease,
        ctx: &OperationContext,
        actor: Actor,
        action: Action,
    ) -> Result<Uuid, Error> {
        let _alive = lease.live(&self.sessions)?;
        if ctx.session_id != lease.id().to_string() {
            return Err(Error::InvalidContext);
        }
        self.insert_operation(ctx, actor, action, OperationState::Running)
    }

    fn insert_operation(
        &mut self,
        ctx: &OperationContext,
        actor: Actor,
        action: Action,
        initial: OperationState,
    ) -> Result<Uuid, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let queued = Self::reserve(&tx, ctx, actor, action, initial)?;
        if initial == OperationState::Running {
            tx.execute(
                "INSERT INTO event(operation_id,state) VALUES(?1,'running')",
                [queued.id.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(queued.id)
    }

    fn reserve(
        tx: &rusqlite::Transaction<'_>,
        ctx: &OperationContext,
        actor: Actor,
        action: Action,
        initial: OperationState,
    ) -> Result<history::Queued, Error> {
        let parse = |s: &str| Uuid::parse_str(s).map_err(|_| Error::InvalidContext);
        let id = parse(&ctx.operation_id)?;
        let connection_id = parse(&ctx.connection_id)?;
        let session_id = parse(&ctx.session_id)?;
        let actor = match actor {
            Actor::Desktop => "desktop",
            Actor::Cli => "cli",
        };
        let action = match action {
            Action::Metadata => "metadata",
            Action::Sql => "sql",
            Action::Estimate => "estimate",
            Action::TableBrowse => "table_browse",
            Action::TableApply => "table_apply",
            Action::DocumentBrowse => "document_browse",
            Action::DocumentEdit => "document_edit",
            Action::DocumentVerify => "document_verify",
            Action::DocumentValidator => "document_validator",
            Action::AnalyticsCopy => "analytics_copy",
            Action::AnalyticsJoin => "analytics_join",
            Action::DocumentAggregate => "document_aggregate",
            Action::KeyScan => "key_scan",
            Action::KeyInspect => "key_inspect",
            Action::KeyHashScan => "key_hash_scan",
            Action::KeyHashRead => "key_hash_read",
            Action::KeyEditApply => "key_edit_apply",
            Action::KeyEditVerify => "key_edit_verify",
        };
        let changed = tx.execute(
            "INSERT INTO operation VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(id) DO NOTHING",
            params![
                id.to_string(),
                connection_id.to_string(),
                ctx.connection_revision,
                session_id.to_string(),
                actor,
                action,
                label(initial)
            ],
        )?;
        if changed != 1 {
            return Err(Error::AlreadyRegistered);
        }
        Ok(tx.query_row(
            "INSERT INTO event(operation_id,state) VALUES(?1,'queued') RETURNING seq,timestamp_ms",
            [id.to_string()],
            |r| {
                Ok(history::Queued {
                    id,
                    sequence: r.get(0)?,
                    timestamp: r.get(1)?,
                })
            },
        )?)
    }

    /// The compare-and-swap and its event commit atomically. A second caller
    /// expecting the old state cannot append a contradictory terminal event.
    pub fn transition(
        &mut self,
        id: Uuid,
        expected: OperationState,
        next: OperationState,
        affected_rows: Option<u64>,
    ) -> Result<(), Error> {
        self.write_transition(id, expected, next, affected_rows, false)
    }

    /// The native editor confirmed that this user statement never reached
    /// Bind/Execute, even if Parse/Describe had already started. Commit the
    /// observation together with its terminal audit state.
    pub fn finish_without_dispatch(
        &mut self,
        id: Uuid,
        expected: OperationState,
        terminal: OperationState,
    ) -> Result<(), Error> {
        if !matches!(
            expected,
            OperationState::Queued | OperationState::Running | OperationState::Cancelling
        ) || !matches!(terminal, OperationState::Failed | OperationState::Cancelled)
        {
            return Err(Error::Conflict);
        }
        self.write_transition(id, expected, terminal, None, true)
    }

    fn write_transition(
        &mut self,
        id: Uuid,
        expected: OperationState,
        next: OperationState,
        affected_rows: Option<u64>,
        verified_not_dispatched: bool,
    ) -> Result<(), Error> {
        if !expected.permits(next) || (affected_rows.is_some() && !next.is_terminal()) {
            return Err(Error::Conflict);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE operation SET state=?1 WHERE id=?2 AND state=?3
             AND (?4=0 OR (actor='desktop' AND action='sql'))",
            params![
                label(next),
                id.to_string(),
                label(expected),
                verified_not_dispatched
            ],
        )?;
        if changed != 1 {
            return Err(Error::Conflict);
        }
        tx.execute(
            "INSERT INTO event(operation_id,state,affected_rows,verified_not_dispatched) VALUES(?1,?2,?3,?4)",
            params![
                id.to_string(),
                label(next),
                affected_rows.map(|v| v.to_string()),
                verified_not_dispatched,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn events(&self, id: Uuid) -> Result<Vec<Event>, Error> {
        let mut stmt = self.db.prepare(
            "SELECT state,timestamp_ms,affected_rows,verified_not_dispatched FROM event WHERE operation_id=?1 ORDER BY seq",
        )?;
        let mut rows = stmt.query([id.to_string()])?;
        let mut events = Vec::new();
        while let Some(row) = rows.next()? {
            events.push(Event {
                state: state(&row.get::<_, String>(0)?).ok_or(Error::WrongDatabase)?,
                timestamp_ms: row.get(1)?,
                affected_rows: row
                    .get::<_, Option<String>>(2)?
                    .map(|v| v.parse().map_err(|_| Error::WrongDatabase))
                    .transpose()?,
                verified_not_dispatched: row.get(3)?,
            });
        }
        Ok(events)
    }

    pub fn current(&self, id: Uuid) -> Result<Option<OperationState>, Error> {
        let value: Option<String> = self
            .db
            .query_row(
                "SELECT state FROM operation WHERE id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        value
            .map(|s| state(&s).ok_or(Error::WrongDatabase))
            .transpose()
    }

    /// Call only after the native owner has established that this session
    /// ended. Other running desktop/CLI sessions keep their own histories.
    pub fn reconcile_closed_session(&mut self, session: Uuid) -> Result<usize, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "INSERT INTO event(operation_id,state)
             SELECT id, CASE state WHEN 'queued' THEN 'cancelled' ELSE 'outcome_unknown' END
             FROM operation WHERE session_id=?1 AND state IN ('queued','running','streaming','cancelling')",
            [session.to_string()],
        )?;
        tx.execute(
            "UPDATE operation SET state=CASE state WHEN 'queued' THEN 'cancelled' ELSE 'outcome_unknown' END
             WHERE session_id=?1 AND state IN ('queued','running','streaming','cancelling')",
            [session.to_string()],
        )?;
        tx.commit()?;
        Ok(changed)
    }

    /// Delete only completed histories older than the user's retention cutoff.
    pub fn purge_finished_before(&mut self, timestamp_ms: i64) -> Result<usize, Error> {
        Ok(self.db.execute("DELETE FROM operation WHERE state IN ('completed','failed','cancelled','outcome_unknown')
            AND (SELECT MAX(timestamp_ms) FROM event WHERE operation_id=operation.id) < ?1",[timestamp_ms])?)
    }
}
