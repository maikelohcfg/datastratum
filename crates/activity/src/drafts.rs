//! Exact, explicitly retained editor source. This store has no execution API.
use crate::Journal;
use crate::private_db::{OpenError, PrivateDatabase};
use datastratum_core::{MAX_PRIVATE_DRAFT_BYTES, PrivateDraftDocument, PrivateDraftSummary};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

const PER_REVISION: u32 = 64;
const TOTAL_COUNT: u32 = 256;
const TOTAL_BYTES: usize = 16 * 1024 * 1024;
const TITLE_BYTES: usize = 128;
const FIELDS: &str = "id,revision,title,version,updated_at_ms";
const DATABASE: PrivateDatabase = PrivateDatabase {
    file: "private-drafts.sqlite",
    application_id: 0x44534452, // DSDR
    version: 1,
    // A draft is the operator's own text. A save waits for another process's
    // commit as long as the audit journal does, instead of reporting the store
    // unavailable and the save unknown while a slow disk finishes that commit.
    busy: Duration::from_secs(3),
    schema: "
        CREATE TABLE draft (
            id TEXT PRIMARY KEY, connection TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
            request_id TEXT NOT NULL, creation_generation TEXT NOT NULL, title TEXT NOT NULL,
            version INTEGER NOT NULL CHECK(version BETWEEN 1 AND 4294967295),
            updated_at_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec')*1000 AS INTEGER)),
            source TEXT NOT NULL,
            UNIQUE(connection,revision,request_id)
        ) STRICT;
        CREATE INDEX draft_list ON draft(connection,revision,updated_at_ms DESC,id);
        CREATE TABLE creation_fence (
            connection TEXT NOT NULL, revision INTEGER NOT NULL, generation TEXT NOT NULL,
            PRIMARY KEY(connection,revision)
        ) STRICT, WITHOUT ROWID;
    ",
};

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum DraftError {
    #[error("The private draft is no longer on this device.")]
    Missing,
    #[error("The private drafts on this device changed. Review the current copy.")]
    Conflict,
    #[error("The private draft exceeds the local storage limits.")]
    Limit,
    #[error("The private draft request is invalid.")]
    Invalid,
    #[error("The private draft store is unavailable.")]
    Unavailable,
}

impl From<rusqlite::Error> for DraftError {
    fn from(error: rusqlite::Error) -> Self {
        if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) {
            Self::Limit
        } else {
            Self::Unavailable
        }
    }
}

impl From<OpenError> for DraftError {
    fn from(error: OpenError) -> Self {
        match error {
            OpenError::Storage(error) => error.into(),
            OpenError::Io(_) | OpenError::Unavailable => Self::Unavailable,
        }
    }
}

fn open_read(journal: &Journal) -> Result<Option<Connection>, DraftError> {
    match DATABASE.open(journal, false, false) {
        // SQLite needs write access to recover a hot rollback journal on the
        // first read following a killed writer. Healthy copies can be read-only.
        Err(OpenError::Storage(error))
            if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ReadOnly) =>
        {
            Ok(DATABASE.open(journal, true, false)?)
        }
        opened => Ok(opened?),
    }
}

fn check_scope(connection: Uuid, revision: u32) -> Result<(), DraftError> {
    if connection.is_nil() || revision == 0 {
        return Err(DraftError::Invalid);
    }
    Ok(())
}

fn valid_title(title: &str) -> bool {
    !title.trim().is_empty()
        && title.len() <= TITLE_BYTES
        && !title.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
}

fn check_source(source: &str) -> Result<(), DraftError> {
    if source.len() > MAX_PRIVATE_DRAFT_BYTES {
        return Err(DraftError::Limit);
    }
    Ok(())
}

fn read_summary(row: &Row<'_>) -> rusqlite::Result<PrivateDraftSummary> {
    let value = PrivateDraftSummary {
        id: row.get(0)?,
        connection_revision: row.get(1)?,
        title: row.get(2)?,
        version: row.get(3)?,
        updated_at_ms: row.get(4)?,
    };
    if Uuid::parse_str(&value.id).is_err()
        || value.connection_revision == 0
        || !valid_title(&value.title)
        || value.version == 0
        || value.updated_at_ms < 0
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(value)
}

fn create_generation(db: &Connection, connection: &str, revision: u32) -> Result<Uuid, DraftError> {
    let stored = db
        .query_row(
            "SELECT generation FROM creation_fence WHERE connection=?1 AND revision=?2",
            params![connection, revision],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    match stored {
        Some(value) => Uuid::parse_str(&value).map_err(|_| DraftError::Unavailable),
        None => Ok(Uuid::nil()),
    }
}

fn load(
    db: &Connection,
    connection: &str,
    revision: u32,
    id: Uuid,
) -> Result<PrivateDraftDocument, DraftError> {
    db.query_row(
        &format!("SELECT {FIELDS},source FROM draft WHERE connection=?1 AND revision=?2 AND id=?3"),
        params![connection, revision, id.to_string()],
        |row| {
            let source = row.get_ref(5)?.as_str()?;
            if source.len() > MAX_PRIVATE_DRAFT_BYTES {
                return Err(rusqlite::Error::InvalidQuery);
            }
            Ok(PrivateDraftDocument {
                summary: read_summary(row)?,
                source: source.to_owned(),
            })
        },
    )
    .optional()?
    .ok_or(DraftError::Missing)
}

/// Read and reserve capacity in the same immediate transaction as the write.
fn check_capacity(
    db: &Connection,
    connection: &str,
    revision: u32,
    previous: Option<usize>,
    bytes: usize,
) -> Result<(), DraftError> {
    let (count, scoped, used): (u32, u32, u32) = db.query_row(
        "SELECT count(*),coalesce(sum(connection=?1 AND revision=?2),0),coalesce(sum(octet_length(source)),0) FROM draft",
        params![connection, revision], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if previous.is_none() && (count >= TOTAL_COUNT || scoped >= PER_REVISION) {
        return Err(DraftError::Limit);
    }
    let remaining = (used as usize)
        .checked_sub(previous.unwrap_or(0))
        .ok_or(DraftError::Unavailable)?;
    if remaining.saturating_add(bytes) > TOTAL_BYTES {
        return Err(DraftError::Limit);
    }
    Ok(())
}

impl Journal {
    /// Capture this once for an explicit creation attempt, including its retries.
    /// Removal changes only that saved profile revision's creation generation.
    pub fn draft_create_generation(
        &self,
        connection: Uuid,
        revision: u32,
    ) -> Result<Uuid, DraftError> {
        check_scope(connection, revision)?;
        let Some(db) = open_read(self)? else {
            return Ok(Uuid::nil());
        };
        create_generation(&db, &connection.to_string(), revision)
    }

    /// A stable request ID recovers a lost create acknowledgement. Each actual
    /// creation gets its own native ID so old writers cannot address a replacement.
    pub fn draft_create(
        &self,
        connection: Uuid,
        revision: u32,
        request_id: Uuid,
        generation: Uuid,
        title: &str,
        source: &str,
    ) -> Result<PrivateDraftSummary, DraftError> {
        check_scope(connection, revision)?;
        if request_id.is_nil() || !valid_title(title) {
            return Err(DraftError::Invalid);
        }
        check_source(source)?;
        let mut db = DATABASE
            .open(self, true, generation.is_nil())?
            .ok_or(DraftError::Conflict)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let connection = connection.to_string();
        let request = request_id.to_string();
        let generation_key = generation.to_string();
        let existing = tx
            .query_row(
                &format!(
                    "SELECT {FIELDS},source=?4 AND creation_generation=?5 FROM draft
                      WHERE connection=?1 AND revision=?2 AND request_id=?3"
                ),
                params![connection, revision, request, source, generation_key],
                |row| Ok((read_summary(row)?, row.get::<_, bool>(5)?)),
            )
            .optional()?;
        if let Some((summary, same_request)) = existing {
            return if summary.version == 1 && same_request && summary.title == title {
                Ok(summary)
            } else {
                Err(DraftError::Conflict)
            };
        }
        if create_generation(&tx, &connection, revision)? != generation {
            return Err(DraftError::Conflict);
        }
        check_capacity(&tx, &connection, revision, None, source.len())?;
        let summary = tx.query_row(
            &format!(
                "INSERT INTO draft(id,connection,revision,request_id,creation_generation,title,version,source)
                      VALUES(?1,?2,?3,?4,?5,?6,1,?7) RETURNING {FIELDS}"
            ),
            params![
                Uuid::new_v4().to_string(),
                connection,
                revision,
                request,
                generation_key,
                title,
                source
            ],
            read_summary,
        )?;
        tx.commit()?;
        Ok(summary)
    }

    pub fn draft_list(
        &self,
        connection: Uuid,
        revision: u32,
    ) -> Result<Vec<PrivateDraftSummary>, DraftError> {
        self.list_drafts(connection, revision, false)
    }

    /// Earlier sources require a separate, explicit read for their exact revision.
    pub fn draft_earlier(
        &self,
        connection: Uuid,
        current_revision: u32,
    ) -> Result<Vec<PrivateDraftSummary>, DraftError> {
        self.list_drafts(connection, current_revision, true)
    }

    fn list_drafts(
        &self,
        connection: Uuid,
        revision: u32,
        earlier: bool,
    ) -> Result<Vec<PrivateDraftSummary>, DraftError> {
        check_scope(connection, revision)?;
        let Some(db) = open_read(self)? else {
            return Ok(Vec::new());
        };
        let (operator, bound) = if earlier {
            ("<", TOTAL_COUNT)
        } else {
            ("=", PER_REVISION)
        };
        let mut query = db.prepare(&format!(
            "SELECT {FIELDS} FROM draft WHERE connection=?1 AND revision{operator}?2
             ORDER BY updated_at_ms DESC,id LIMIT ?3"
        ))?;
        let rows = query
            .query_map(
                params![connection.to_string(), revision, bound + 1],
                read_summary,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if rows.len() > bound as usize {
            return Err(DraftError::Unavailable);
        }
        Ok(rows)
    }

    /// Reconcile an unacknowledged creation without issuing another write.
    pub fn draft_by_request(
        &self,
        connection: Uuid,
        revision: u32,
        request: Uuid,
    ) -> Result<Option<PrivateDraftDocument>, DraftError> {
        check_scope(connection, revision)?;
        if request.is_nil() {
            return Err(DraftError::Invalid);
        }
        let Some(mut db) = open_read(self)? else {
            return Ok(None);
        };
        let tx = db.transaction()?;
        let owner = connection.to_string();
        let found: Option<String> = tx
            .query_row(
                "SELECT id FROM draft WHERE connection=?1 AND revision=?2 AND request_id=?3",
                params![owner, revision, request.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        found
            .map(|value| {
                load(
                    &tx,
                    &owner,
                    revision,
                    Uuid::parse_str(&value).map_err(|_| DraftError::Unavailable)?,
                )
            })
            .transpose()
    }

    pub fn draft_load(
        &self,
        connection: Uuid,
        revision: u32,
        id: Uuid,
    ) -> Result<PrivateDraftDocument, DraftError> {
        check_scope(connection, revision)?;
        if id.is_nil() {
            return Err(DraftError::Invalid);
        }
        let db = open_read(self)?.ok_or(DraftError::Missing)?;
        load(&db, &connection.to_string(), revision, id)
    }

    pub fn draft_update(
        &self,
        connection: Uuid,
        revision: u32,
        id: Uuid,
        expected_version: u32,
        source: &str,
    ) -> Result<PrivateDraftSummary, DraftError> {
        check_scope(connection, revision)?;
        if id.is_nil() || expected_version == 0 {
            return Err(DraftError::Invalid);
        }
        check_source(source)?;
        let mut db = DATABASE
            .open(self, true, false)?
            .ok_or(DraftError::Missing)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let connection = connection.to_string();
        let previous = load(&tx, &connection, revision, id)?;
        let version = previous.summary.version;
        if previous.source == source
            && (version == expected_version || Some(version) == expected_version.checked_add(1))
        {
            return Ok(previous.summary);
        }
        if version != expected_version {
            return Err(DraftError::Conflict);
        }
        let next = version.checked_add(1).ok_or(DraftError::Limit)?;
        check_capacity(
            &tx,
            &connection,
            revision,
            Some(previous.source.len()),
            source.len(),
        )?;
        let summary = tx.query_row(
            &format!("UPDATE draft SET source=?4,version=?5,updated_at_ms=max(updated_at_ms,CAST(unixepoch('subsec')*1000 AS INTEGER))
                      WHERE connection=?1 AND revision=?2 AND id=?3 RETURNING {FIELDS}"),
            params![connection, revision, id.to_string(), source, next],
            read_summary,
        )?;
        tx.commit()?;
        Ok(summary)
    }

    pub fn draft_remove(
        &self,
        connection: Uuid,
        revision: u32,
        id: Uuid,
        expected_version: u32,
    ) -> Result<(), DraftError> {
        check_scope(connection, revision)?;
        if id.is_nil() || expected_version == 0 {
            return Err(DraftError::Invalid);
        }
        let Some(mut db) = DATABASE.open(self, true, false)? else {
            return Ok(());
        };
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let connection = connection.to_string();
        let id = id.to_string();
        let version: Option<u32> = tx
            .query_row(
                "SELECT version FROM draft WHERE connection=?1 AND revision=?2 AND id=?3",
                params![connection, revision, id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(version) = version else {
            return Ok(());
        };
        if version != expected_version {
            return Err(DraftError::Conflict);
        }
        tx.execute(
            "DELETE FROM draft WHERE connection=?1 AND revision=?2 AND id=?3",
            params![connection, revision, id],
        )?;
        tx.execute(
            "INSERT INTO creation_fence(connection,revision,generation) VALUES(?1,?2,?3)
             ON CONFLICT(connection,revision) DO UPDATE SET generation=excluded.generation",
            params![connection, revision, Uuid::new_v4().to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }
}
