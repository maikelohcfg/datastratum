//! Observations and individually pageable definitions commit together in private SQLite storage.
use super::{
    CapturedSchema, Phase, Result, SnapshotJob, SnapshotReceipt, Switch, WorkbenchTarget, limit,
    stale, storage,
};
use datastratum_core::{
    SnapshotDefinitionsPage, SnapshotReceiptPage, SnapshotSection, SnapshotTableSummary,
    SnapshotTablesPage,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::ErrorKind,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

const APP: u32 = 0x4453534e;
const FORMAT: u32 = 1;
const ENTRIES: usize = 10_000;
pub(super) const ENTRY_BYTES: usize = 512 * 1024;
const RECEIPT_BYTES: usize = 8 * 1024;
const PAGE_BYTES: usize = 1024 * 1024 - 1024;
const PAGE_ROWS: usize = 32;

#[derive(Clone)]
pub(super) struct Store(Arc<Mutex<Connection>>);
impl Store {
    pub(super) fn open(directory: &Path) -> Result<Self> {
        let mut dirs = fs::DirBuilder::new();
        dirs.recursive(true);
        let mut options = fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            dirs.mode(0o700);
            options.mode(0o600);
        }
        dirs.create(directory).map_err(|_| storage())?;
        if !fs::symlink_metadata(directory).is_ok_and(|m| m.is_dir()) {
            return Err(storage());
        }
        let path = directory
            .canonicalize()
            .map_err(|_| storage())?
            .join("snapshots.sqlite");
        if let Err(e) = options.open(&path)
            && e.kind() != ErrorKind::AlreadyExists
        {
            return Err(storage());
        }
        let meta = fs::symlink_metadata(&path).map_err(|_| storage())?;
        if !meta.is_file() {
            return Err(storage());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(storage());
            }
        }
        let mut db = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|_| storage())?;
        db.busy_timeout(Duration::from_secs(3))
            .map_err(|_| storage())?;
        db.execute_batch(
            "PRAGMA trusted_schema = OFF; PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL;",
        )
        .map_err(|_| storage())?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| storage())?;
        let app: u32 = tx
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(|_| storage())?;
        let version: u32 = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|_| storage())?;
        if (app, version) == (0, 0) {
            let count: u32 = tx
                .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
                .map_err(|_| storage())?;
            if count != 0 {
                return Err(storage());
            }
            tx.execute_batch("CREATE TABLE captures(
               seq INTEGER PRIMARY KEY CHECK(seq BETWEEN 1 AND 4294967295), id TEXT NOT NULL UNIQUE,
               session TEXT NOT NULL, connection TEXT NOT NULL, schema_name TEXT NOT NULL, origin TEXT NOT NULL,
               sequence INTEGER NOT NULL, receipt TEXT NOT NULL CHECK(length(CAST(receipt AS BLOB)) <= 8192),
               UNIQUE(origin,sequence)
             ) STRICT;
             CREATE INDEX captured_schema ON captures(connection,schema_name,seq DESC);
             CREATE TABLE snapshot_tables(
               capture TEXT NOT NULL REFERENCES captures(id), ordinal INTEGER NOT NULL,
               name TEXT NOT NULL, columns INTEGER NOT NULL, key_count INTEGER NOT NULL, indexes INTEGER NOT NULL,
               PRIMARY KEY(capture,ordinal), UNIQUE(capture,name)
             ) STRICT;
             CREATE TABLE snapshot_entries(
               capture TEXT NOT NULL, table_name TEXT NOT NULL, section TEXT NOT NULL, ordinal INTEGER NOT NULL,
               body TEXT NOT NULL CHECK(length(CAST(body AS BLOB)) <= 524288),
               PRIMARY KEY(capture,table_name,section,ordinal),
               FOREIGN KEY(capture,table_name) REFERENCES snapshot_tables(capture,name)
             ) STRICT;").map_err(|_|storage())?;
            tx.pragma_update(None, "application_id", APP)
                .map_err(|_| storage())?;
            tx.pragma_update(None, "user_version", FORMAT)
                .map_err(|_| storage())?;
        } else if app != APP || !(1..=2).contains(&version) {
            return Err(storage());
        }
        if version < 2 {
            tx.execute_batch(include_str!("apply/journal.sql"))
                .map_err(|_| storage())?;
            tx.pragma_update(None, "user_version", 2)
                .map_err(|_| storage())?;
        }
        tx.execute_batch(include_str!("designer/journal.sql"))
            .map_err(|_| storage())?;
        tx.commit().map_err(|_| storage())?;
        Ok(Self(Arc::new(Mutex::new(db))))
    }

    pub(super) async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let db = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut connection = db.lock().map_err(|_| storage())?;
            f(&mut connection)
        })
        .await
        .map_err(|_| storage())?
    }
}

fn encode<T: Serialize>(item: &T, limit_bytes: usize) -> Result<String> {
    let body = serde_json::to_string(item).map_err(|_| storage())?;
    if body.len() > limit_bytes {
        return Err(limit());
    }
    Ok(body)
}

fn receipt(body: String, id: &str) -> Result<SnapshotReceipt> {
    if body.len() > RECEIPT_BYTES {
        return Err(storage());
    }
    let value: SnapshotReceipt = serde_json::from_str(&body).map_err(|_| storage())?;
    if value.id != id || value.format_version == 0 {
        return Err(storage());
    }
    Ok(value)
}

pub(super) fn job(db: &Connection, session: Uuid, id: Uuid) -> Result<Option<SnapshotJob>> {
    let id = id.to_string();
    let saved: Option<(String, String)> = db
        .query_row(
            "SELECT session, receipt FROM captures WHERE id=?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|_| storage())?;
    let Some((owner, body)) = saved else {
        return Ok(None);
    };
    if owner != session.to_string() {
        return Err(stale());
    }
    Ok(Some(SnapshotJob {
        session_id: owner,
        receipt: Some(receipt(body, &id)?),
        request_id: id,
        phase: Phase::Completed,
        error: None,
    }))
}

pub(super) fn publish(
    db: &mut Connection,
    request: Uuid,
    target: &WorkbenchTarget,
    capture: &CapturedSchema,
    switch: &Switch,
    validate_origin: impl FnOnce() -> Result<()>,
) -> Result<SnapshotReceipt> {
    let data = &capture.content;
    let entries = data
        .tables
        .iter()
        .map(|t| t.columns.len() + t.keys.len() + t.indexes.len())
        .sum::<usize>();
    if data.format_version != FORMAT || data.tables.len() > 500 || entries > ENTRIES {
        return Err(limit());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| storage())?;
    let id = request.to_string();
    if let Some(previous) = job(&tx, super::uuid(&target.session_id)?, request)? {
        let saved = previous.receipt.ok_or_else(storage)?;
        return if saved.schema == data.schema
            && saved.connection_id == target.connection_id
            && saved.connection_revision == target.connection_revision
        {
            Ok(saved)
        } else {
            Err(stale())
        };
    }
    // Only compatible captures participate in comparison. Session UUID, table OIDs and clock time
    // vary on a legitimate recapture. The physical database and authorized role are part of its origin.
    let origin = encode(
        &(
            FORMAT,
            &target.connection_id,
            target.connection_revision,
            &target.host,
            target.port,
            &capture.server,
            capture.database_oid,
            &capture.database,
            &capture.role,
            &data.schema,
            data.coverage,
        ),
        RECEIPT_BYTES,
    )?;
    let previous:Option<(u32,String)>=tx.query_row("SELECT sequence,json_extract(receipt,'$.fingerprint') FROM captures WHERE origin=?1 ORDER BY sequence DESC LIMIT 1",[&origin],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(|_|storage())?;
    let sequence = previous
        .as_ref()
        .map_or(0, |v| v.0)
        .checked_add(1)
        .ok_or_else(limit)?;
    let captured_at = tx
        .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |r| {
            r.get(0)
        })
        .map_err(|_| storage())?;
    let receipt = SnapshotReceipt {
        id: id.clone(),
        connection_id: target.connection_id.clone(),
        connection_revision: target.connection_revision,
        connection_name: target.connection_name.clone(),
        database: capture.database.clone(),
        schema: data.schema.clone(),
        role: capture.role.clone(),
        server: capture.server.clone(),
        server_version: Some(capture.server_version.clone()),
        captured_at,
        format_version: FORMAT,
        fingerprint: capture.fingerprint.clone(),
        coverage: data.coverage,
        table_count: data.tables.len() as u32,
        definition_count: entries as u32,
        sequence,
        previous_sequence: previous.as_ref().map(|v| v.0),
        previous_fingerprint: previous.map(|v| v.1),
        table_constraints: data.table_constraints.then_some(true),
    };
    let encoded = encode(&receipt, RECEIPT_BYTES)?;
    tx.execute("INSERT INTO captures(id,session,connection,schema_name,origin,sequence,receipt,schema_oid) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![id,target.session_id,target.connection_id,data.schema,origin,sequence,encoded,capture.schema_oid]).map_err(|_|storage())?;
    {
        let mut table = tx
            .prepare("INSERT INTO snapshot_tables VALUES(?1,?2,?3,?4,?5,?6)")
            .map_err(|_| storage())?;
        let mut entry = tx
            .prepare("INSERT INTO snapshot_entries VALUES(?1,?2,?3,?4,?5)")
            .map_err(|_| storage())?;
        for (i, t) in data.tables.iter().enumerate() {
            if switch.state.load(super::Ordering::Acquire) == super::CANCELLED {
                return Err(super::interrupted());
            }
            table
                .execute(params![
                    id,
                    i as u32,
                    t.name,
                    t.columns.len() as u32,
                    t.keys.len() as u32,
                    t.indexes.len() as u32
                ])
                .map_err(|_| storage())?;
            insert_entries(&mut entry, &id, &t.name, "columns", &t.columns)?;
            insert_entries(&mut entry, &id, &t.name, "keys", &t.keys)?;
            insert_entries(&mut entry, &id, &t.name, "indexes", &t.indexes)?;
        }
    }
    validate_origin()?;
    switch.begin_publish()?;
    tx.commit().map_err(|_| storage())?;
    Ok(receipt)
}

fn insert_entries<T: Serialize>(
    statement: &mut rusqlite::Statement<'_>,
    capture: &str,
    table: &str,
    section: &str,
    entries: &[T],
) -> Result<()> {
    for (ordinal, item) in entries.iter().enumerate() {
        statement
            .execute(params![
                capture,
                table,
                section,
                ordinal as u32,
                encode(item, ENTRY_BYTES)?
            ])
            .map_err(|_| storage())?;
    }
    Ok(())
}

pub(super) fn list(
    db: &Connection,
    connection: Option<Uuid>,
    schema: Option<&str>,
    offset: u32,
) -> Result<SnapshotReceiptPage> {
    list_page(db, connection, schema, offset, PAGE_ROWS)
}

pub(super) fn list_page(
    db: &Connection,
    connection: Option<Uuid>,
    schema: Option<&str>,
    offset: u32,
    limit: usize,
) -> Result<SnapshotReceiptPage> {
    // The list is newest first. The continuation is the last returned sequence
    // so another process can add a capture without shifting the following page.
    let mut sql=db.prepare("SELECT seq,id,receipt FROM captures WHERE (?1 IS NULL OR connection=?1) AND (?2 IS NULL OR schema_name=?2) AND (?3=0 OR seq<?3) ORDER BY seq DESC LIMIT ?4").map_err(|_|storage())?;
    let mut rows = sql
        .query(params![
            connection.map(|id| id.to_string()),
            schema,
            offset,
            limit as u32 + 1
        ])
        .map_err(|_| storage())?;
    let mut items = vec![];
    let mut after = 0;
    let mut next_offset = None;
    while let Some(row) = rows.next().map_err(|_| storage())? {
        if items.len() == limit {
            next_offset = Some(after);
            break;
        }
        let id: String = row.get(1).map_err(|_| storage())?;
        let r = receipt(row.get(2).map_err(|_| storage())?, &id)?;
        items.push(r);
        after = row.get(0).map_err(|_| storage())?;
    }
    Ok(SnapshotReceiptPage {
        items,
        next_offset,
        offset,
    })
}

fn require_format(db: &Connection, id: &str) -> Result<()> {
    let version: Option<u32> = db
        .query_row(
            "SELECT json_extract(receipt,'$.formatVersion') FROM captures WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| storage())?;
    match version {
        Some(FORMAT) => Ok(()),
        Some(_) => Err(super::error(
            super::Kind::Invalid,
            "Choose a PostgreSQL format v1 capture.",
        )),
        None => Err(stale()),
    }
}

pub(super) fn tables(db: &Connection, id: Uuid, offset: u32) -> Result<SnapshotTablesPage> {
    let snapshot_id = id.to_string();
    require_format(db, &snapshot_id)?;
    let mut sql=db.prepare("SELECT name,columns,key_count,indexes FROM snapshot_tables WHERE capture=?1 AND ordinal>=?2 ORDER BY ordinal LIMIT ?3").map_err(|_|storage())?;
    let mut items = sql
        .query_map(params![snapshot_id, offset, PAGE_ROWS as u32 + 1], |r| {
            Ok(SnapshotTableSummary {
                name: r.get(0)?,
                column_count: r.get(1)?,
                key_count: r.get(2)?,
                index_count: r.get(3)?,
            })
        })
        .map_err(|_| storage())?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| storage())?;
    let next_offset = if items.len() > PAGE_ROWS {
        items.pop();
        Some(offset + PAGE_ROWS as u32)
    } else {
        None
    };
    Ok(SnapshotTablesPage {
        snapshot_id,
        offset,
        items,
        next_offset,
    })
}

fn push<T: DeserializeOwned>(dest: &mut Vec<T>, s: &str) -> Result<()> {
    dest.push(serde_json::from_str(s).map_err(|_| storage())?);
    Ok(())
}
pub(super) fn definitions(
    db: &Connection,
    id: Uuid,
    table: String,
    section: SnapshotSection,
    offset: u32,
) -> Result<SnapshotDefinitionsPage> {
    let snapshot_id = id.to_string();
    require_format(db, &snapshot_id)?;
    let exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM snapshot_tables WHERE capture=?1 AND name=?2)",
            params![snapshot_id, table],
            |r| r.get(0),
        )
        .map_err(|_| storage())?;
    if !exists {
        return Err(stale());
    }
    let label = match section {
        SnapshotSection::Columns => "columns",
        SnapshotSection::Keys => "keys",
        SnapshotSection::Indexes => "indexes",
    };
    let mut query=db.prepare("SELECT ordinal,body FROM snapshot_entries WHERE capture=?1 AND table_name=?2 AND section=?3 AND ordinal>=?4 ORDER BY ordinal LIMIT ?5").map_err(|_|storage())?;
    let mut rows = query
        .query(params![
            snapshot_id,
            table,
            label,
            offset,
            PAGE_ROWS as u32 + 1
        ])
        .map_err(|_| storage())?;
    let mut out = SnapshotDefinitionsPage {
        snapshot_id,
        table,
        section,
        offset,
        columns: vec![],
        keys: vec![],
        indexes: vec![],
        next_offset: None,
    };
    let mut bytes = 0;
    let mut count = 0;
    while let Some(r) = rows.next().map_err(|_| storage())? {
        let ordinal: u32 = r.get(0).map_err(|_| storage())?;
        let s = r
            .get_ref(1)
            .map_err(|_| storage())?
            .as_str()
            .map_err(|_| storage())?;
        if s.len() > ENTRY_BYTES {
            return Err(storage());
        }
        bytes += s.len() + 1;
        if count == PAGE_ROWS || bytes > PAGE_BYTES {
            out.next_offset = Some(ordinal);
            break;
        }
        match section {
            SnapshotSection::Columns => push(&mut out.columns, s)?,
            SnapshotSection::Keys => push(&mut out.keys, s)?,
            SnapshotSection::Indexes => push(&mut out.indexes, s)?,
        }
        count += 1;
    }
    Ok(out)
}
