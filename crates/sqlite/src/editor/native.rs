use super::{Error, Failure, Outcome, Stream, StreamEvent, Unit, syntax};
use datastratum_core::{Column, Row, Value};
use rusqlite::{Connection, ffi};
use std::{
    ffi::{CStr, CString},
    marker::PhantomData,
    ptr::{self, NonNull},
    slice, str,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const MAX_ROWS: usize = 10_000;
const MAX_CELL_BYTES: usize = 64 * 1024;
const MAX_BYTES: usize = 1024 * 1024;
const EXPORT_CELL_BYTES: usize = 1024 * 1024;
const EXPORT_ROW_BYTES: usize = 2 * 1024 * 1024;
const MAX_COLUMNS: usize = 256;

/// When a run started and how long it may take. `None` lets it run until it
/// ends or the operator cancels it.
#[derive(Clone, Copy)]
pub(super) struct Clock {
    pub(super) start: Instant,
    pub(super) limit: Option<Duration>,
}

impl Clock {
    pub(super) fn expired(&self) -> bool {
        self.limit
            .is_some_and(|limit| self.start.elapsed() >= limit)
    }
}

// Own exactly one prepared statement; its database outlives it. SQLite's tail
// pointer is checked before the first step without preparing any second statement.
struct Stmt<'a> {
    ptr: NonNull<ffi::sqlite3_stmt>,
    _db: PhantomData<&'a Connection>,
}
impl Drop for Stmt<'_> {
    fn drop(&mut self) {
        unsafe {
            ffi::sqlite3_finalize(self.ptr.as_ptr());
        }
    }
}
impl<'a> Stmt<'a> {
    fn new(db: &'a Connection, unit: &Unit) -> Result<Self, Error> {
        let sql = CString::new(unit.sql()).map_err(|_| Error::new(Failure::Rejected, None))?;
        let mut stmt = ptr::null_mut();
        let mut tail = ptr::null();
        // SAFETY: native SQLite borrows SQL only in this call and copies the
        // compiled program. The returned statement is finalized by Stmt.
        let rc = unsafe {
            ffi::sqlite3_prepare_v3(
                db.handle(),
                sql.as_ptr(),
                sql.as_bytes().len() as i32,
                0,
                &mut stmt,
                &mut tail,
            )
        };
        if rc != ffi::SQLITE_OK {
            return Err(Error::native(
                unsafe { ffi::sqlite3_extended_errcode(db.handle()) },
                false,
            ));
        }
        let stmt = Self {
            ptr: NonNull::new(stmt).ok_or(Error::new(Failure::Rejected, None))?,
            _db: PhantomData,
        };
        let consumed = (tail as usize)
            .checked_sub(sql.as_ptr() as usize)
            .and_then(|n| unit.sql().get(n..))
            .ok_or(Error::new(Failure::Rejected, None))?;
        if !syntax::only_trivia(consumed)
            || unsafe { ffi::sqlite3_bind_parameter_count(stmt.ptr.as_ptr()) } != 0
        {
            return Err(Error::new(Failure::Rejected, None));
        }
        Ok(stmt)
    }
    fn ptr(&self) -> *mut ffi::sqlite3_stmt {
        self.ptr.as_ptr()
    }
    fn columns(&self) -> Result<Vec<Column>, Error> {
        let count = unsafe { ffi::sqlite3_column_count(self.ptr()) };
        if count < 0 || count as usize > MAX_COLUMNS {
            return Err(Error::new(Failure::Limit, None));
        }
        let mut cols = Vec::with_capacity(count as usize);
        let mut bytes = 0;
        for i in 0..count {
            // Both C strings are owned by this statement and copied before stepping.
            let name = unsafe { metadata(ffi::sqlite3_column_name(self.ptr(), i), None) }?;
            let native_type = unsafe {
                metadata(
                    ffi::sqlite3_column_decltype(self.ptr(), i),
                    Some("SQLite value"),
                )
            }?;
            bytes += name.len() + native_type.len();
            if bytes > 64 * 1024 {
                return Err(Error::new(Failure::Limit, None));
            }
            cols.push(Column { name, native_type });
        }
        Ok(cols)
    }
    fn row(
        &self,
        cols: usize,
        budget: &mut usize,
        cell_bytes: usize,
    ) -> Result<Option<Row>, Error> {
        let mut row = Vec::with_capacity(cols);
        for i in 0..cols as i32 {
            // SQLite guarantees these values remain valid until the next step or
            // type conversion on this column; every retained value is copied now.
            let kind = unsafe { ffi::sqlite3_column_type(self.ptr(), i) };
            // Request the representation before its byte count, as required for
            // SQLite's UTF-16 to UTF-8 conversion and zero-length blob handling.
            let pointer: *const u8 = unsafe {
                match kind {
                    ffi::SQLITE_TEXT => ffi::sqlite3_column_text(self.ptr(), i),
                    ffi::SQLITE_BLOB => ffi::sqlite3_column_blob(self.ptr(), i).cast(),
                    _ => ptr::null(),
                }
            };
            let n = match kind {
                ffi::SQLITE_TEXT | ffi::SQLITE_BLOB => {
                    (unsafe { ffi::sqlite3_column_bytes(self.ptr(), i) }) as usize
                }
                _ => 24,
            };
            if n > cell_bytes || n + 32 > *budget {
                return Ok(None);
            }
            *budget -= n + 32;
            let value = unsafe {
                match kind {
                    ffi::SQLITE_NULL => Value::Null,
                    ffi::SQLITE_INTEGER => {
                        Value::Int64(ffi::sqlite3_column_int64(self.ptr(), i).to_string())
                    }
                    ffi::SQLITE_FLOAT => {
                        Value::Float(ffi::sqlite3_column_double(self.ptr(), i).to_string())
                    }
                    ffi::SQLITE_TEXT | ffi::SQLITE_BLOB => {
                        if pointer.is_null()
                            && (n != 0
                                || kind == ffi::SQLITE_TEXT
                                || ffi::sqlite3_errcode(ffi::sqlite3_db_handle(self.ptr()))
                                    == ffi::SQLITE_NOMEM)
                        {
                            return Err(Error::new(Failure::Database, Some(ffi::SQLITE_NOMEM)));
                        }
                        let raw = if n == 0 {
                            &[]
                        } else {
                            slice::from_raw_parts(pointer, n)
                        };
                        if kind == ffi::SQLITE_BLOB {
                            Value::Bytes(raw.to_vec())
                        } else {
                            match str::from_utf8(raw) {
                                Ok(text) => Value::Text(text.to_owned()),
                                Err(_) => Value::NativeBinary(raw.to_vec()),
                            }
                        }
                    }
                    _ => return Err(Error::new(Failure::Database, None)),
                }
            };
            row.push(value);
        }
        Ok(Some(row))
    }
}
unsafe fn metadata(ptr: *const std::ffi::c_char, missing: Option<&str>) -> Result<String, Error> {
    if ptr.is_null() {
        return missing
            .map(str::to_owned)
            .ok_or(Error::new(Failure::Database, Some(ffi::SQLITE_NOMEM)));
    }
    let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
    if bytes.len() > 4096 {
        return Err(Error::new(Failure::Limit, None));
    }
    str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| Error::new(Failure::Rejected, None))
}

pub(super) fn execute(
    file: &crate::Session,
    unit: &Unit,
    cancel: &AtomicBool,
    start: Clock,
    output: &mut Outcome,
    stream: Option<(&mut Stream<'_>, bool)>,
    capture_only: bool,
) -> Result<(), Error> {
    run(
        file,
        unit,
        cancel,
        start,
        output,
        stream,
        capture_only,
        |statement, cols, bytes| statement.row(cols, bytes, MAX_CELL_BYTES),
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "Pass the verified execution, capture mode and decoder together."
)]
fn run(
    file: &crate::Session,
    unit: &Unit,
    cancel: &AtomicBool,
    start: Clock,
    output: &mut Outcome,
    stream: Option<(&mut Stream<'_>, bool)>,
    capture_only: bool,
    decode: impl Fn(&Stmt<'_>, usize, &mut usize) -> Result<Option<Row>, Error>,
) -> Result<(), Error> {
    if unit.command == syntax::Command::Vacuum {
        return Err(Error::new(Failure::Rejected, Some(ffi::SQLITE_AUTH)));
    }
    let db = &file.db;
    let stmt = Stmt::new(db, unit)?;
    output.columns = stmt.columns()?;
    let readonly = unsafe { ffi::sqlite3_stmt_readonly(stmt.ptr()) } != 0;
    file.status()
        .map_err(|e| Error::new(Failure::File, e.code))?;
    if cancel.load(Ordering::Acquire) {
        return Err(Error::new(Failure::Interrupted, None));
    }
    let (mut stream, exporting) =
        stream.map_or((None, false), |(send, export)| (Some(send), export));
    if let Some(send) = stream.as_mut().filter(|_| exporting) {
        if output.columns.is_empty() {
            output.export_error = Some("This SQLite statement does not return rows.".into());
            return Ok(());
        }
        let sent = send(StreamEvent::Columns(&output.columns));
        if cancel.load(Ordering::Acquire) {
            return Err(Error::new(Failure::Interrupted, None));
        }
        if let Err(error) = sent {
            output.export_error = Some(error);
            output.columns.clear();
            return Ok(());
        }
        file.status()
            .map_err(|e| Error::new(Failure::File, e.code))?;
    }
    output.may_have_written = !readonly || unit.command == syntax::Command::Control;
    output.dispatched = true;
    let streaming = stream.is_some();
    let mut check_schema = streaming;
    let mut bytes = MAX_BYTES;
    let before = db.total_changes();
    loop {
        let rc = unsafe { ffi::sqlite3_step(stmt.ptr()) };
        // sqlite3_step may recompile a statement after a concurrent schema change.
        // The file header must match the rows from the compiled execution.
        if check_schema && matches!(rc, ffi::SQLITE_ROW | ffi::SQLITE_DONE) {
            check_schema = false;
            match stmt.columns() {
                Ok(columns) if !exporting => {
                    output.columns = columns;
                    if let Some(send) = stream.as_mut().filter(|_| !output.columns.is_empty())
                        && let Err(error) = send(StreamEvent::Columns(&output.columns))
                    {
                        output.export_error = Some(error);
                        stream = None;
                    }
                }
                Ok(columns) if columns == output.columns => (),
                Ok(columns) => {
                    output.columns = columns;
                    stream = None;
                    output.export_error =
                        Some("The SQLite result columns changed at dispatch.".into());
                }
                Err(error) => {
                    output.columns.clear();
                    output.limited = true;
                    stream = None;
                    output.export_error = Some(error.to_string());
                }
            }
        }
        match rc {
            ffi::SQLITE_DONE => {
                if unit.command == syntax::Command::Dml {
                    output.affected_rows = Some(db.changes());
                }
                return Ok(());
            }
            ffi::SQLITE_ROW => {
                if let Some(send) = stream.as_mut() {
                    let mut row_budget = EXPORT_ROW_BYTES;
                    let result = stmt
                        .row(output.columns.len(), &mut row_budget, EXPORT_CELL_BYTES)
                        .map_err(|error| error.to_string())
                        .and_then(|row| {
                            row.ok_or_else(|| {
                                "A SQLite row exceeds the export size limit.".to_owned()
                            })
                        })
                        .and_then(|row| send(StreamEvent::Row(row)));
                    if let Err(error) = result {
                        output.export_error = Some(error);
                        stream = None;
                    }
                }
                if !capture_only && !output.limited {
                    if output.rows.len() >= MAX_ROWS {
                        output.limited = true;
                    } else {
                        match decode(&stmt, output.columns.len(), &mut bytes) {
                            Ok(Some(row)) => output.rows.push(row),
                            Ok(None) => output.limited = true,
                            Err(e) if readonly => return Err(e),
                            Err(e) => {
                                output.limited = true;
                                output.retention_warning = Some(match e.code {
                                    Some(code) => format!(
                                        "Some RETURNING values could not be retained (SQLite code {code})."
                                    ),
                                    None => "Some RETURNING values could not be retained.".into(),
                                });
                            }
                        }
                    }
                }
                if output.limited && readonly && !streaming {
                    return Ok(());
                }
                // RETURNING can exceed retention. Drain to DONE or SQLite's
                // terminal error so storage limits never infer a write outcome.
                if start.expired() || cancel.load(Ordering::Acquire) {
                    unsafe {
                        ffi::sqlite3_interrupt(db.handle());
                    }
                }
            }
            _ => {
                let code = unsafe { ffi::sqlite3_extended_errcode(db.handle()) };
                if rc & 255 == ffi::SQLITE_INTERRUPT
                    && !cancel.load(Ordering::Acquire)
                    && start.expired()
                {
                    return Err(Error::new(Failure::Limit, Some(code)));
                }
                let mut error = Error::native(code, output.may_have_written);
                if unit.command == syntax::Command::Dml && code & 255 == ffi::SQLITE_CONSTRAINT {
                    // OR FAIL can retain updates that occurred before the failed
                    // row. A trigger can retain changes even with no direct count.
                    // Total changes includes trigger work and cannot prove a commit.
                    let delta = db.total_changes().saturating_sub(before);
                    let direct = db.changes();
                    error.verify_changes = delta > 0 || code == ffi::SQLITE_CONSTRAINT_TRIGGER;
                    if direct > 0 && direct <= delta {
                        output.affected_rows = Some(direct);
                    }
                }
                return Err(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Access, Intent, Selection,
        editor::{Scope, plan},
    };
    #[test]
    fn decoder_failure_on_returning_drains_to_done_and_exposes_a_retention_warning() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("decoder.db");
        let base = Selection::capture(&dest, &dir.path().join("state"), Intent::Create)
            .unwrap()
            .open(Access::ReadWrite)
            .unwrap();
        base.db.execute_batch("CREATE TABLE sample(value)").unwrap();
        let editor = base.open_editor().unwrap();
        let units = plan(
            "INSERT INTO sample VALUES(1),(2),(3) RETURNING value",
            0,
            0,
            Scope::All,
        )
        .unwrap();
        let mut outcome = Outcome::default();
        run(
            &editor.file,
            &units[0],
            &AtomicBool::new(false),
            Clock {
                start: Instant::now(),
                limit: None,
            },
            &mut outcome,
            None,
            false,
            |_, _, _| Err(Error::new(Failure::Database, Some(ffi::SQLITE_NOMEM))),
        )
        .unwrap();
        assert!(outcome.may_have_written && outcome.limited);
        assert_eq!(outcome.affected_rows, Some(3));
        assert!(outcome.retention_warning.unwrap().contains("SQLite code 7"));
        assert_eq!(
            base.db
                .query_row("SELECT count(*) FROM sample", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );
    }
}
