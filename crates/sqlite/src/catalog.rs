//! Bounded, read-only metadata on the admitted main file. The native host owns page tokens.
mod ai_metadata;
mod diagram_schema;
pub(crate) mod live_diagram;
use super::Session;
pub use diagram_schema::DiagramRebuildError;
use rusqlite::{
    Connection, Row, Transaction, TransactionBehavior, config::DbConfig, ffi, limits::Limit,
    types::ValueRef,
};
use std::{
    fmt, str,
    time::{Duration, Instant},
};

const OBJECT_ROWS: usize = 25;
const COLUMN_ROWS: usize = 50;
const FIELD_BYTES: usize = 4096;
const PAGE_BYTES: usize = 64 * 1024;
const SCHEMA_OBJECTS: u32 = 2048;
const DEFINITION_BYTES: i64 = 256 * 1024;
const SCHEMA_BYTES: i64 = 4 * 1024 * 1024;
const READ_TIME: Duration = Duration::from_millis(750);
const STEP_INTERVAL: i32 = 1000;
const STEP_CALLBACKS: usize = 1000;

// Only TEMP's eponymous PRAGMA modules may supply these rows. The on-disk
// database cannot shadow them with user tables or views of the same name.
const LIST: &str = "SELECT name,type,ncol,wr,strict FROM temp.pragma_table_list
    WHERE schema='main' AND type IN ('table','view','virtual') AND name NOT GLOB 'sqlite_*'
    ORDER BY name COLLATE BINARY LIMIT 26 OFFSET ?1";
const VISIBLE: &str = "SELECT 1 FROM temp.pragma_table_list
    WHERE schema='main' AND type IN ('table','view','virtual') AND name NOT GLOB 'sqlite_*'
    AND name = ?1 COLLATE BINARY";
const COLUMNS: &str =
    "SELECT cid,name,type,\"notnull\",pk,hidden FROM temp.pragma_table_xinfo(?1,'main')
    ORDER BY cid LIMIT 51 OFFSET ?2";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub version: i32,
    pub items: Vec<T>,
    pub has_more: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    Table,
    View,
    Virtual,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    pub name: String,
    pub kind: ObjectKind,
    pub strict: bool,
    pub without_rowid: bool,
    pub column_count: u32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnKind {
    Ordinary,
    Hidden,
    GeneratedVirtual,
    GeneratedStored,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub cid: i32,
    pub name: String,
    pub declared_type: String,
    pub not_null: bool,
    pub pk_position: u32,
    pub kind: ColumnKind,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    File(super::Error),
    SchemaChanged,
    Limit,
    Busy(i32),
    ModuleUnavailable(i32),
    Unavailable(Option<i32>),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(e) => e.fmt(f),
            Self::SchemaChanged => f.write_str("The database schema changed."),
            Self::Limit => f.write_str("The catalog metadata reached its read limit."),
            Self::Busy(_) => f.write_str("The database is busy."),
            Self::ModuleUnavailable(_) => f.write_str(
                "The SQLite module required by this object is unavailable in this session.",
            ),
            Self::Unavailable(_) => {
                f.write_str("This object's metadata is unavailable in the SQLite runtime.")
            }
        }
    }
}
impl std::error::Error for Error {}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        // SQLite 3.54 reports its per-connection schema-count limit with the
        // generic SQLITE_ERROR. Keep that budget distinct from a missing module.
        if let rusqlite::Error::SqliteFailure(native, Some(message)) = &e
            && native.extended_code == ffi::SQLITE_ERROR
        {
            if message == "too many schema objects" {
                return Self::Limit;
            }
            if message.starts_with("no such module: ") {
                return Self::ModuleUnavailable(native.extended_code);
            }
        }
        let code = e.sqlite_error().map(|e| e.extended_code);
        match code {
            Some(c) => match c & 255 {
                ffi::SQLITE_BUSY | ffi::SQLITE_LOCKED => Self::Busy(c),
                ffi::SQLITE_INTERRUPT | ffi::SQLITE_TOOBIG | ffi::SQLITE_NOMEM => Self::Limit,
                ffi::SQLITE_SCHEMA => Self::SchemaChanged,
                _ => Self::Unavailable(code),
            },
            None => Self::Unavailable(None),
        }
    }
}

// Called before the admission schema read. SQLite can initialize virtual
// tables while deriving metadata, including when inspecting an unrelated view.
// Keep only bundled modules whose metadata is local to this SQLite connection.
pub(crate) fn configure(db: &Connection) -> rusqlite::Result<()> {
    // SAFETY: extension loading is only disabled, on this live connection.
    let rc = unsafe { ffi::sqlite3_enable_load_extension(db.handle(), 0) };
    if rc != ffi::SQLITE_OK {
        return Err(rusqlite::Error::SqliteFailure(ffi::Error::new(rc), None));
    }
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_CREATE, false)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_WRITE, false)?;
    db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    let mut allowed = [
        c"fts3".as_ptr(),
        c"fts4".as_ptr(),
        c"fts5".as_ptr(),
        c"rtree".as_ptr(),
        c"rtree_i32".as_ptr(),
        c"json_each".as_ptr(),
        c"json_tree".as_ptr(),
        c"jsonb_each".as_ptr(),
        c"jsonb_tree".as_ptr(),
        std::ptr::null(),
    ];
    // SAFETY: the DB is live and the array contains static C strings followed
    // by the null sentinel required by SQLite. It borrows the list for this call.
    let rc = unsafe { ffi::sqlite3_drop_modules(db.handle(), allowed.as_mut_ptr()) };
    if rc != ffi::SQLITE_OK {
        return Err(rusqlite::Error::SqliteFailure(ffi::Error::new(rc), None));
    }
    Ok(())
}

struct ReadBudget<'a> {
    db: &'a mut Connection,
    previous_busy: Duration,
    previous_limits: Vec<(Limit, i32)>,
    started: Instant,
}
impl<'a> ReadBudget<'a> {
    fn install(db: &'a mut Connection) -> Result<Self, Error> {
        let busy_ms: u32 = db.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
        let mut budget = Self {
            db,
            previous_busy: Duration::from_millis(u64::from(busy_ms)),
            previous_limits: Vec::new(),
            started: Instant::now(),
        };
        budget.db.busy_timeout(Duration::ZERO)?;
        for (limit, max) in [
            (Limit::SQLITE_LIMIT_LENGTH, 512 * 1024),
            (Limit::SQLITE_LIMIT_SQL_LENGTH, 512 * 1024),
            (Limit::SQLITE_LIMIT_VDBE_OP, 150_000),
            (Limit::SQLITE_LIMIT_SCHEMA, SCHEMA_OBJECTS as i32 + 1),
        ] {
            let previous = budget.db.limit(limit)?;
            budget.db.set_limit(limit, previous.min(max))?;
            budget.previous_limits.push((limit, previous));
        }
        let started = budget.started;
        let mut calls = 0;
        budget.db.progress_handler(
            STEP_INTERVAL,
            Some(move || {
                calls += 1;
                calls >= STEP_CALLBACKS || started.elapsed() >= READ_TIME
            }),
        )?;
        Ok(budget)
    }
}
impl Drop for ReadBudget<'_> {
    fn drop(&mut self) {
        let _ = self.db.progress_handler(0, None::<fn() -> bool>);
        // An interrupted VM can abort a rollback attempt as well. Release the
        // private read snapshot before the host returns control to an idle tab.
        if !self.db.is_autocommit() {
            let _ = self.db.execute_batch("ROLLBACK");
        }
        for (limit, max) in self.previous_limits.drain(..) {
            let _ = self.db.set_limit(limit, max);
        }
        let _ = self.db.busy_timeout(self.previous_busy);
    }
}

pub(super) fn check_schema_size(tx: &Connection) -> Result<(), Error> {
    // octet_length on a stored column uses SQLite's record header. The host
    // never copies untrusted SQL definitions or default expressions from rows.
    const SUMMARY: &str = "SELECT count(*),
        coalesce(sum(octet_length(name) + coalesce(octet_length(sql), 0)), 0),
        coalesce(max(octet_length(sql)), 0)
        FROM (SELECT name, sql FROM main.sqlite_schema LIMIT ?1)";
    let (objects, bytes, longest): (u32, i64, i64) =
        tx.query_row(SUMMARY, [SCHEMA_OBJECTS + 1], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    if objects > SCHEMA_OBJECTS || bytes > SCHEMA_BYTES || longest > DEFINITION_BYTES {
        return Err(Error::Limit);
    }
    Ok(())
}

fn bounded_text(row: &Row<'_>, i: usize, available: &mut usize) -> Result<String, Error> {
    let ValueRef::Text(value) = row.get_ref(i)? else {
        return Err(Error::Unavailable(None));
    };
    if value.len() > FIELD_BYTES {
        return Err(Error::Limit);
    }
    *available = available.checked_sub(value.len()).ok_or(Error::Limit)?;
    Ok(str::from_utf8(value)
        .map_err(|_| Error::Unavailable(None))?
        .to_owned())
}
fn object(row: &Row<'_>, available: &mut usize) -> Result<Object, Error> {
    let kind = match row.get_ref(1)? {
        ValueRef::Text(b"table") => ObjectKind::Table,
        ValueRef::Text(b"view") => ObjectKind::View,
        ValueRef::Text(b"virtual") => ObjectKind::Virtual,
        _ => return Err(Error::Unavailable(None)),
    };
    Ok(Object {
        name: bounded_text(row, 0, available)?,
        kind,
        column_count: row.get(2)?,
        without_rowid: row.get(3)?,
        strict: row.get(4)?,
    })
}
fn column(row: &Row<'_>, available: &mut usize) -> Result<Column, Error> {
    let kind = match row.get::<_, i32>(5)? {
        0 => ColumnKind::Ordinary,
        1 => ColumnKind::Hidden,
        2 => ColumnKind::GeneratedVirtual,
        3 => ColumnKind::GeneratedStored,
        _ => return Err(Error::Unavailable(None)),
    };
    Ok(Column {
        cid: row.get(0)?,
        name: bounded_text(row, 1, available)?,
        declared_type: bounded_text(row, 2, available)?,
        not_null: row.get(3)?,
        pk_position: row.get(4)?,
        kind,
    })
}
fn page<T>(
    mut rows: rusqlite::Rows<'_>,
    limit: usize,
    version: i32,
    decode: fn(&Row<'_>, &mut usize) -> Result<T, Error>,
) -> Result<Page<T>, Error> {
    let mut items = Vec::with_capacity(limit);
    let mut available = PAGE_BYTES;
    while let Some(row) = rows.next()? {
        if items.len() == limit {
            return Ok(Page {
                version,
                items,
                has_more: true,
            });
        }
        available = available.checked_sub(64).ok_or(Error::Limit)?;
        items.push(decode(row, &mut available)?);
    }
    Ok(Page {
        version,
        items,
        has_more: false,
    })
}

impl Session {
    pub fn catalog_complete(
        &mut self,
        relation: Option<&str>,
        prefix: &str,
    ) -> Result<Vec<datastratum_core::Column>, Error> {
        if prefix.len() > FIELD_BYTES || relation.is_some_and(|name| name.len() > FIELD_BYTES) {
            return Err(Error::Limit);
        }
        self.catalog_read(None, |tx, version| {
            check_schema_size(tx)?;
            if let Some(name) = relation {
                if !tx.prepare(VISIBLE)?.exists([name])? { return Ok(vec![]); }
                let mut stmt=tx.prepare("SELECT cid,name,type,\"notnull\",pk,hidden FROM temp.pragma_table_xinfo(?1,'main')
                    WHERE hidden != 1 AND instr(lower(name), lower(?2))=1 ORDER BY cid LIMIT 51")?;
                let found=page(stmt.query(rusqlite::params![name,prefix])?, COLUMN_ROWS, version, column)?;
                Ok(found.items.into_iter().map(|item| datastratum_core::Column { name:item.name, native_type:item.declared_type }).collect())
            } else {
                let mut stmt=tx.prepare("SELECT name,type,ncol,wr,strict FROM temp.pragma_table_list
                    WHERE schema='main' AND type IN ('table','view','virtual') AND name NOT GLOB 'sqlite_*'
                    AND instr(lower(name), lower(?1))=1 ORDER BY name COLLATE BINARY LIMIT 26")?;
                let found=page(stmt.query([prefix])?, OBJECT_ROWS, version, object)?;
                Ok(found.items.into_iter().map(|item| datastratum_core::Column { name:item.name, native_type:match item.kind {
                    ObjectKind::Table=>"Table", ObjectKind::View=>"View", ObjectKind::Virtual=>"Virtual table",
                }.to_owned() }).collect())
            }
        })
    }

    fn catalog_read<T>(
        &mut self,
        expected: Option<i32>,
        read: impl FnOnce(&Transaction<'_>, i32) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.status().map_err(Error::File)?;
        if !self.db.is_autocommit() {
            return Err(Error::Unavailable(None));
        }
        let result = (|| {
            let budget = ReadBudget::install(&mut self.db)?;
            let tx = budget
                .db
                .transaction_with_behavior(TransactionBehavior::Deferred)?;
            let version = tx.query_row("PRAGMA main.schema_version", [], |row| row.get(0))?;
            if expected.is_some_and(|v| v != version) {
                return Err(Error::SchemaChanged);
            }
            let result = read(&tx, version)?;
            tx.commit()?;
            if budget.started.elapsed() >= READ_TIME {
                return Err(Error::Limit);
            }
            Ok(result)
        })();
        if !self.db.is_autocommit() {
            return Err(Error::File(super::Failure::Unavailable.into()));
        }
        self.status().map_err(Error::File)?;
        result
    }
    pub fn validate_catalog_page(&mut self, version: i32) -> Result<i32, Error> {
        self.catalog_read(Some(version), |_, observed| Ok(observed))
    }
    pub fn catalog_objects(
        &mut self,
        expected_version: Option<i32>,
        offset: u32,
    ) -> Result<Page<Object>, Error> {
        if offset > SCHEMA_OBJECTS {
            return Err(Error::Limit);
        }
        self.catalog_read(expected_version, |tx, version| {
            check_schema_size(tx)?;
            let mut stmt = tx.prepare(LIST)?;
            page(stmt.query([offset])?, OBJECT_ROWS, version, object)
        })
    }
    pub fn catalog_columns(
        &mut self,
        expected_version: i32,
        name: &str,
        offset: u32,
    ) -> Result<Page<Column>, Error> {
        if offset > SCHEMA_OBJECTS || name.len() > FIELD_BYTES {
            return Err(Error::Limit);
        }
        self.catalog_read(Some(expected_version), |tx, version| {
            check_schema_size(tx)?;
            if !tx.prepare(VISIBLE)?.exists([name])? {
                return Err(Error::SchemaChanged);
            }
            let mut stmt = tx.prepare(COLUMNS)?;
            let page = page(
                stmt.query(rusqlite::params![name, offset])?,
                COLUMN_ROWS,
                version,
                column,
            )?;
            if offset == 0 && page.items.is_empty() {
                return Err(Error::Unavailable(None));
            }
            Ok(page)
        })
    }
}

#[cfg(test)]
mod tests;
