//! Scoped browsing and reviewed INTEGER changes on independently admitted SQLite connections.
mod batch;
mod query;
mod rows;
mod schema;

pub const TABLE_GRID_COLUMN_LIMIT: usize = schema::MAX_COLUMNS;
use crate::{Access, Session, catalog};
pub use batch::{BatchApply, Change};
use datastratum_core::Value;
use rusqlite::{
    Connection,
    config::DbConfig,
    ffi,
    hooks::{AuthAction, AuthContext, Authorization},
    limits::Limit,
    params_from_iter,
};
use schema::{Shape, quote};
use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Invalid,
    Denied,
    Changed,
    Limit,
    Busy,
    File,
    Unavailable,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: Failure,
    pub code: Option<i32>,
    /// A specific explanation that replaces the generic message for this kind.
    pub detail: Option<&'static str>,
}
impl Error {
    fn invalid_value(detail: &'static str) -> Self {
        Self {
            kind: Failure::Invalid,
            code: None,
            detail: Some(detail),
        }
    }
}
impl From<Failure> for Error {
    fn from(kind: Failure) -> Self {
        Self {
            kind,
            code: None,
            detail: None,
        }
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        let code = e.sqlite_error().map(|v| v.extended_code);
        let kind = match code.map(|n| n & 255) {
            Some(ffi::SQLITE_BUSY | ffi::SQLITE_LOCKED) => Failure::Busy,
            Some(ffi::SQLITE_AUTH | ffi::SQLITE_PERM | ffi::SQLITE_READONLY) => Failure::Denied,
            Some(ffi::SQLITE_TOOBIG | ffi::SQLITE_NOMEM | ffi::SQLITE_INTERRUPT) => Failure::Limit,
            Some(ffi::SQLITE_SCHEMA) => Failure::Changed,
            _ => Failure::Unavailable,
        };
        Self {
            kind,
            code,
            detail: None,
        }
    }
}
impl From<crate::Error> for Error {
    fn from(e: crate::Error) -> Self {
        Self {
            kind: match e.code.map(|n| n & 255) {
                Some(ffi::SQLITE_BUSY | ffi::SQLITE_LOCKED) => Failure::Busy,
                _ => Failure::File,
            },
            code: e.code,
            detail: None,
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(detail) = self.detail {
            return f.write_str(detail);
        }
        f.write_str(match self.kind {
            Failure::Invalid => "The row, value or Data session does not match this request.",
            Failure::Denied => "This object or value cannot be edited through this Data session.",
            Failure::Changed => {
                "The SQLite schema or object definition changed. Reopen it from the catalog."
            }
            Failure::Limit => "The SQLite Data operation reached a size or execution limit.",
            Failure::Busy => "The SQLite database is busy or locked.",
            Failure::File => "The selected SQLite file identity could not be confirmed.",
            Failure::Unavailable => "SQLite could not complete the Data operation.",
        })
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub declared_type: String,
    pub editable: bool,
    pub nullable: bool,
    pub has_default: bool,
    pub insertable: bool,
}

struct Owner {
    loc: Arc<crate::Location>,
    id: crate::Id,
    shape: Shape,
    access: Access,
}
#[derive(Clone)]
pub struct Cursor {
    owner: Arc<Owner>,
    values: Vec<Value>,
    query: Option<datastratum_core::TableQuery>,
    /// Without a unique order, a boundary this many rows from the start, or
    /// from the end when `end` is set.
    offset: Option<usize>,
    end: bool,
}

/// Where a Table Data read starts. Reads from the end and before a cursor run
/// the inverted order, so no page needs a count or a list of earlier pages.
#[derive(Clone, Copy)]
pub enum Read<'a> {
    First,
    /// Skip this many rows of the filtered order. Deep offsets are slow but cancellable.
    Seek(usize),
    After(&'a Cursor),
    Before(&'a Cursor),
    Last,
    /// Start at the row with these declared key values, or this rowid.
    Key(&'a [Value]),
}
#[derive(Clone)]
pub struct Page {
    pub columns: Vec<Column>,
    pub column_options: Vec<String>,
    pub rows: Vec<Vec<Option<Value>>>,
    pub key: Vec<usize>,
    /// Present when rows follow this page.
    pub next: Option<Cursor>,
    /// Present when rows precede this page.
    pub previous: Option<Cursor>,
    pub read_only: Option<String>,
    pub limited: bool,
    owner: Arc<Owner>,
}
impl Page {
    pub fn can_delete(&self) -> bool {
        self.read_only.is_none() && self.owner.shape.can_delete
    }
    pub fn row_reason(&self, row: usize) -> Option<&'static str> {
        let row = self.rows.get(row)?;
        if row.len() != self.owner.shape.columns.len() || row.iter().any(Option::is_none) {
            return Some("A full row could not be retained.");
        }
        self.owner
            .shape
            .key
            .iter()
            .find(|&&i| !self.owner.shape.key_type(i, row[i].as_ref().unwrap()))
            .map(|_| "The stored key has an unsupported storage class.")
    }
    pub fn review(&self, row: usize, column: usize, value: &str) -> Result<Review> {
        if self.read_only.is_some()
            || self.row_reason(row).is_some()
            || self.owner.access != Access::ReadWrite
        {
            return Err(Failure::Denied.into());
        }
        let original: Vec<Value> = self
            .rows
            .get(row)
            .ok_or(Failure::Invalid)?
            .iter()
            .cloned()
            .collect::<Option<Vec<_>>>()
            .ok_or(Failure::Limit)?;
        let sql = self.owner.shape.update_sql(column)?;
        let mut review = Review {
            owner: self.owner.clone(),
            column,
            original: original.clone(),
            proposed: original,
            sql,
        };
        review.proposed[column] = parse_integer(value)?;
        review.check()?;
        Ok(review)
    }
    pub fn matches_review(&self, review: &Review) -> bool {
        Arc::ptr_eq(&self.owner, &review.owner)
    }
}

fn parse_integer(s: &str) -> Result<Value> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty()
        || digits.len() > 19
        || (digits.len() > 1 && digits.starts_with('0'))
        || !digits.bytes().all(|d| d.is_ascii_digit())
    {
        return Err(Failure::Invalid.into());
    }
    s.parse::<i64>()
        .map(|n| Value::Int64(n.to_string()))
        .map_err(|_| Failure::Invalid.into())
}

#[derive(Clone)]
pub struct Review {
    owner: Arc<Owner>,
    column: usize,
    original: Vec<Value>,
    proposed: Vec<Value>,
    sql: String,
}
impl Review {
    pub fn key(&self) -> &[usize] {
        &self.owner.shape.key
    }
    pub fn column(&self) -> usize {
        self.column
    }
    pub fn original(&self) -> &[Value] {
        &self.original
    }
    pub fn proposed(&self) -> &[Value] {
        &self.proposed
    }
    pub fn sql(&self) -> &str {
        &self.sql
    }
    pub fn bindings(&self) -> Vec<Value> {
        std::iter::once(self.proposed[self.column].clone())
            .chain(self.key_values())
            .collect()
    }
    fn key_values(&self) -> Vec<Value> {
        self.key()
            .iter()
            .map(|&i| self.original[i].clone())
            .collect()
    }
    fn check(&self) -> Result<()> {
        if self.original.len() != self.owner.shape.columns.len()
            || self.proposed.len() != self.original.len()
            || !self
                .owner
                .shape
                .columns
                .get(self.column)
                .is_some_and(|c| c.editable)
            || !matches!(self.original[self.column], Value::Int64(_))
            || self.original[self.column] == self.proposed[self.column]
            || !self
                .key()
                .iter()
                .all(|&i| self.owner.shape.key_type(i, &self.original[i]))
        {
            return Err(Failure::Invalid.into());
        }
        Ok(())
    }
    pub fn rebase(&self, current: Vec<Value>) -> Result<Self> {
        if current.len() != self.original.len()
            || self.key().iter().any(|&i| current[i] != self.original[i])
        {
            return Err(Failure::Invalid.into());
        }
        let mut next = self.clone();
        next.original = current.clone();
        next.proposed = current;
        next.proposed[self.column] = self.proposed[self.column].clone();
        next.check()?;
        Ok(next)
    }
}
#[derive(Debug, Clone)]
pub enum Apply {
    Committed,
    Conflict(Option<Vec<Value>>),
    RolledBack(Error),
    Unknown(Error),
}
pub struct Table {
    file: Session,
    owner: Arc<Owner>,
    retired: bool,
}

fn setup(file: &mut Session) -> Result<()> {
    file.db
        .set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    file.db.busy_timeout(Duration::from_millis(150))?;
    file.db
        .execute_batch("PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY")?;
    if file.access == Access::ReadOnly {
        file.db.execute_batch("PRAGMA query_only=ON")?
    }
    for (limit, max) in [
        (Limit::SQLITE_LIMIT_LENGTH, 8 * 1024 * 1024),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, 512 * 1024),
        (Limit::SQLITE_LIMIT_VDBE_OP, 200_000),
        (Limit::SQLITE_LIMIT_SCHEMA, 2049),
    ] {
        file.db.set_limit(limit, max)?;
    }
    Ok(())
}
/// The wall-clock budget of one Data operation in the product.
const PRODUCT_MAX_TIME: Duration = Duration::from_millis(750);
/// Unit tests run beside other builds and tests, so they get more wall-clock
/// time. The 1,000,000-step budget is the same.
const MAX_TIME: Duration = if cfg!(test) {
    Duration::from_secs(10)
} else {
    PRODUCT_MAX_TIME
};
fn budget(db: &mut Connection) -> Result<Instant> {
    cancellable_budget(db, None)
}
fn cancellable_budget(db: &mut Connection, cancel: Option<Arc<AtomicBool>>) -> Result<Instant> {
    let started = Instant::now();
    let mut intervals = 0;
    db.progress_handler(
        1000,
        Some(move || {
            intervals += 1;
            intervals >= 1000
                || started.elapsed() >= MAX_TIME
                || cancel
                    .as_ref()
                    .is_some_and(|signal| signal.load(Ordering::Acquire))
        }),
    )?;
    Ok(started)
}
fn clear(db: &mut Connection) -> Result<()> {
    db.progress_handler(0, None::<fn() -> bool>)?;
    Ok(())
}
fn rollback(db: &Connection) -> Result<()> {
    if !db.is_autocommit() {
        db.execute_batch("ROLLBACK")?;
    }
    if db.is_autocommit() {
        Ok(())
    } else {
        Err(Failure::Unavailable.into())
    }
}
fn read<T>(file: &mut Session, op: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    cancellable_read(file, None, op)
}
/// SQLite memory in the whole desktop process, counting every open SQLite
/// file and query, beyond which a cancellable Table Data read stops. Sorts
/// stay in memory (`temp_store=MEMORY`), and a deep page in an unindexed
/// order keeps every row before it.
const READ_MEMORY: i64 = 512 * 1024 * 1024;
const READ_MEMORY_DETAIL: &str = "SQLite memory in the whole desktop process passed 512 MiB during this read. Sort by an indexed column, add a filter, or go to an earlier page.";

#[cfg(test)]
thread_local! {
    /// A lower bound for the reads of one test thread, so a test can reach it
    /// without other tests' reads, which keep the product bound.
    pub(crate) static TEST_READ_MEMORY: std::cell::Cell<Option<i64>> =
        const { std::cell::Cell::new(None) };
}

/// A Table Data read or count. With a cancel flag the operator can stop, it
/// has no step or time budget: it ends when it completes, when `cancel` is
/// set, or when SQLite's memory use passes `READ_MEMORY`. Without one, it
/// keeps the step and time budget of every other Data read.
fn page_read<T>(
    file: &mut Session,
    cancel: Option<Arc<AtomicBool>>,
    op: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    match cancel {
        Some(cancel) => unbounded_read(file, cancel, op),
        None => cancellable_read(file, None, op),
    }
}

fn unbounded_read<T>(
    file: &mut Session,
    cancel: Arc<AtomicBool>,
    op: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    file.status()?;
    if !file.db.is_autocommit() {
        return Err(Failure::Unavailable.into());
    }
    let exceeded = Arc::new(AtomicBool::new(false));
    let over = exceeded.clone();
    #[cfg(test)]
    let bound = TEST_READ_MEMORY
        .with(|bound| bound.get())
        .unwrap_or(READ_MEMORY);
    #[cfg(not(test))]
    let bound = READ_MEMORY;
    file.db.progress_handler(
        1000,
        Some(move || {
            if cancel.load(Ordering::Acquire) {
                return true;
            }
            // SAFETY: sqlite3_memory_used only reads SQLite's own counter.
            let used = unsafe { ffi::sqlite3_memory_used() };
            if used > bound {
                over.store(true, Ordering::Release);
                return true;
            }
            false
        }),
    )?;
    let result = (|| {
        file.db.execute_batch("BEGIN")?;
        op(&file.db)
    })();
    let cleanup = clear(&mut file.db);
    rollback(&file.db)?;
    cleanup?;
    file.status()?;
    if result.is_err() && exceeded.load(Ordering::Acquire) {
        return Err(Error {
            kind: Failure::Limit,
            code: None,
            detail: Some(READ_MEMORY_DETAIL),
        });
    }
    result
}
fn cancellable_read<T>(
    file: &mut Session,
    cancel: Option<Arc<AtomicBool>>,
    op: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    file.status()?;
    if !file.db.is_autocommit() {
        return Err(Failure::Unavailable.into());
    }
    let started = cancellable_budget(&mut file.db, cancel)?;
    let result = (|| {
        file.db.execute_batch("BEGIN")?;
        op(&file.db)
    })();
    let cleanup = clear(&mut file.db);
    rollback(&file.db)?;
    cleanup?;
    file.status()?;
    if result.is_ok() && started.elapsed() >= MAX_TIME {
        return Err(Failure::Limit.into());
    }
    result
}
impl Session {
    pub fn open_table(&self, version: i32, object: &catalog::Object) -> Result<Table> {
        self.status()?;
        let mut file = Session::admit(self.loc.clone(), self.id, self.access)?;
        setup(&mut file)?;
        let shape = read(&mut file, |db| Shape::load(db, version, object))?;
        self.status()?;
        let owner = Arc::new(Owner {
            loc: self.loc.clone(),
            id: self.id,
            shape,
            access: self.access,
        });
        Ok(Table {
            file,
            owner,
            retired: false,
        })
    }
    pub fn verify_table(&self, review: &Review) -> Result<Option<Vec<Value>>> {
        if !Arc::ptr_eq(&self.loc, &review.owner.loc) || self.id != review.owner.id {
            return Err(Failure::Invalid.into());
        }
        self.status()?;
        let mut file = Session::admit(self.loc.clone(), self.id, Access::ReadOnly)?;
        setup(&mut file)?;
        let result = read(&mut file, |db| {
            review.owner.shape.validate(db)?;
            rows::lookup(db, review)
        })?;
        file.close()?;
        self.status()?;
        Ok(result)
    }
}
impl Table {
    pub fn validate(&mut self) -> Result<()> {
        self.active()?;
        read(&mut self.file, |db| self.owner.shape.validate(db))
    }
    fn active(&self) -> Result<()> {
        if self.retired {
            Err(Failure::File.into())
        } else {
            Ok(())
        }
    }
    pub fn page(&mut self, after: Option<&Cursor>) -> Result<Page> {
        self.read_page(None, after)
    }
    pub fn page_with(
        &mut self,
        query: &datastratum_core::TableQuery,
        after: Option<&Cursor>,
    ) -> Result<Page> {
        self.read_page(Some(query), after)
    }
    pub fn page_with_columns(
        &mut self,
        query: &datastratum_core::TableQuery,
        names: &[String],
    ) -> Result<Page> {
        let page = self.preview_projection(query, names, None)?;
        self.use_projection(&page)?;
        Ok(page)
    }
    /// Read the first page of a column selection without adopting it. Like
    /// every page read, it has no budget only when it can be cancelled.
    pub fn preview_projection(
        &mut self,
        query: &datastratum_core::TableQuery,
        names: &[String],
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Page> {
        self.active()?;
        page_read(&mut self.file, cancel, |db| {
            let shape = self.owner.shape.select(db, names)?;
            let owner = Arc::new(Owner {
                loc: self.owner.loc.clone(),
                id: self.owner.id,
                shape,
                access: self.owner.access,
            });
            rows::window(db, &owner, query, Read::First, query.limit.into())
        })
    }
    pub fn use_projection(&mut self, page: &Page) -> Result<()> {
        self.active()?;
        if !Arc::ptr_eq(&self.owner.loc, &page.owner.loc)
            || self.owner.id != page.owner.id
            || self.owner.access != page.owner.access
            || !self.owner.shape.same_table(&page.owner.shape)
        {
            return Err(Failure::Invalid.into());
        }
        self.owner = page.owner.clone();
        Ok(())
    }
    fn read_page(
        &mut self,
        query: Option<&datastratum_core::TableQuery>,
        after: Option<&Cursor>,
    ) -> Result<Page> {
        self.active()?;
        read(&mut self.file, |db| {
            self.owner.shape.validate(db)?;
            match query {
                Some(query) => {
                    let read = after.map_or(Read::First, Read::After);
                    rows::window(db, &self.owner, query, read, query.limit.into())
                }
                None => rows::page(db, &self.owner, after),
            }
        })
    }
    pub fn page_window(
        &mut self,
        query: &datastratum_core::TableQuery,
        after: Option<&Cursor>,
        seek: Option<usize>,
        remaining: usize,
    ) -> Result<Page> {
        let read = match (after, seek) {
            (Some(_), Some(_)) => return Err(Failure::Invalid.into()),
            (Some(after), None) => Read::After(after),
            (None, Some(skip)) => Read::Seek(skip),
            (None, None) => Read::First,
        };
        self.read(query, read, remaining, None)
    }
    /// Read one bounded page in either direction. With a cancel flag the read
    /// has no time or step budget: it ends when it completes or when `cancel`
    /// is set. Without one it keeps the Data read budget.
    pub fn read(
        &mut self,
        query: &datastratum_core::TableQuery,
        read: Read<'_>,
        remaining: usize,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Page> {
        self.active()?;
        if remaining == 0 || remaining > usize::from(query.limit) {
            return Err(Failure::Invalid.into());
        }
        page_read(&mut self.file, cancel, |db| {
            self.owner.shape.validate(db)?;
            rows::window(db, &self.owner, query, read, remaining)
        })
    }
    pub fn count(
        &mut self,
        query: &datastratum_core::TableQuery,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<u64> {
        self.active()?;
        page_read(&mut self.file, cancel, |db| {
            self.owner.shape.validate(db)?;
            rows::count(db, &self.owner.shape, query)
        })
    }
    /// The row count recorded by ANALYZE in `sqlite_stat1`, if any. It can be stale.
    pub fn estimate(&mut self) -> Result<Option<u64>> {
        self.active()?;
        read(&mut self.file, |db| rows::estimate(db, &self.owner.shape))
    }
    pub fn close(self) -> Result<()> {
        self.file.close()?;
        Ok(())
    }
    pub fn apply(&mut self, review: &Review) -> Result<Apply> {
        self.apply_with(review, |db| {
            db.execute_batch("COMMIT")?;
            Ok(())
        })
    }
    fn apply_with(
        &mut self,
        review: &Review,
        commit: impl FnOnce(&Connection) -> Result<()>,
    ) -> Result<Apply> {
        self.active()?;
        if !Arc::ptr_eq(&self.owner, &review.owner) {
            return Err(Failure::Invalid.into());
        }
        if self.file.access != Access::ReadWrite || self.owner.shape.read_only.is_some() {
            return Err(Failure::Denied.into());
        }
        review.check()?;
        self.file.status()?;
        if !self.file.db.is_autocommit() {
            return Err(Failure::Unavailable.into());
        }
        let started = budget(&mut self.file.db)?;
        let attempt = (|| {
            self.file.db.execute_batch("BEGIN IMMEDIATE")?;
            self.owner.shape.validate(&self.file.db)?;
            let before = rows::lookup(&self.file.db, review)?;
            if before.as_deref() != Some(review.original()) {
                return Ok(Some(before));
            }
            self.file.status()?;
            update(&mut self.file.db, review)?;
            if rows::lookup(&self.file.db, review)?.as_deref() != Some(review.proposed()) {
                return Err(Failure::Unavailable.into());
            }
            self.file.status()?;
            if started.elapsed() >= MAX_TIME {
                return Err(Failure::Limit.into());
            }
            Ok(None)
        })();
        // The progress budget must never interrupt cleanup after a failed write.
        let cleared = clear(&mut self.file.db);
        match attempt.and_then(|before| cleared.map(|()| before)) {
            Ok(None) => {
                let acknowledgement = commit(&self.file.db);
                match acknowledgement {
                    Ok(()) if self.file.db.is_autocommit() && self.file.status().is_ok() => {
                        Ok(Apply::Committed)
                    }
                    Err(error)
                        if !self.file.db.is_autocommit() && rollback(&self.file.db).is_ok() =>
                    {
                        Ok(Apply::RolledBack(error))
                    }
                    result => {
                        self.retired = true;
                        Ok(Apply::Unknown(result.err().unwrap_or(Failure::File.into())))
                    }
                }
            }
            result => {
                if let Err(error) = rollback(&self.file.db) {
                    self.retired = true;
                    return Ok(Apply::Unknown(error));
                }
                self.file.status()?;
                Ok(match result {
                    Ok(Some(current)) => Apply::Conflict(current),
                    Err(e) => Apply::RolledBack(e),
                    _ => unreachable!(),
                })
            }
        }
    }
}
fn update(db: &mut Connection, review: &Review) -> Result<()> {
    let table = review.owner.shape.object.name.clone();
    let column = review.owner.shape.columns[review.column].name.clone();
    db.authorizer(Some(move |ctx: AuthContext<'_>| {
        let allow = match ctx.action {
            AuthAction::Update {
                table_name,
                column_name,
            } => {
                ctx.database_name == Some("main")
                    && ctx.accessor.is_none()
                    && table_name == table
                    && column_name == column
            }
            AuthAction::Read { .. } | AuthAction::Select | AuthAction::Function { .. } => true,
            _ => false,
        };
        if allow {
            Authorization::Allow
        } else {
            Authorization::Deny
        }
    }))?;
    let bindings = review.bindings();
    let count = rows::params(&bindings)
        .and_then(|params| Ok(db.execute(review.sql(), params_from_iter(params))?));
    db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
    if count? != 1 {
        return Err(Failure::Unavailable.into());
    }
    Ok(())
}
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_reads;
