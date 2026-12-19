//! SQL executes on a private connection to the admitted file. Preview and formatting run offline.
mod native;
mod policy;
mod syntax;
use crate::{Access, Session};
use datastratum_core::{Column, Row};
pub use rusqlite::InterruptHandle;
use rusqlite::ffi;
use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
pub use syntax::{Scope, SyntaxError, Unit, format_sql, plan, validate_format};
pub(crate) use syntax::{rebuild_body, schema_has_clause};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Rejected,
    Database,
    Interrupted,
    Limit,
    File,
    Unknown,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: Failure,
    pub code: Option<i32>,
    pub verify_changes: bool,
}
impl Error {
    fn new(kind: Failure, code: Option<i32>) -> Self {
        Self {
            kind,
            code,
            verify_changes: false,
        }
    }
    fn native(code: i32, dispatched_write: bool) -> Self {
        let kind = match code & 255 {
            ffi::SQLITE_INTERRUPT => Failure::Interrupted,
            ffi::SQLITE_AUTH => Failure::Rejected,
            ffi::SQLITE_IOERR | ffi::SQLITE_PROTOCOL | ffi::SQLITE_CANTOPEN if dispatched_write => {
                Failure::Unknown
            }
            _ => Failure::Database,
        };
        Self::new(kind, Some(code))
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.verify_changes {
            return f.write_str("SQLite reported a constraint error. Earlier changes from this statement may remain. Verify the affected data before retrying.");
        }
        f.write_str(match (self.kind, self.code) {
            (Failure::Rejected, Some(_)) => {
                "This command is outside the selected SQLite file scope."
            }
            (Failure::Rejected, _) => {
                "Select one verified SQLite statement without unbound parameters."
            }
            (Failure::Database, Some(c)) if c & 255 == ffi::SQLITE_READONLY => {
                "SQLite refused the write on this read-only database."
            }
            (Failure::Database, Some(c))
                if matches!(c & 255, ffi::SQLITE_BUSY | ffi::SQLITE_LOCKED) =>
            {
                "The SQLite database is busy or locked."
            }
            (Failure::Database, _) => "SQLite rejected this statement.",
            (Failure::Interrupted, None) => "Cancellation stopped this statement before dispatch.",
            (Failure::Interrupted, Some(_)) => "SQLite interrupted the statement.",
            (Failure::Limit, _) => "This statement reached an editor limit.",
            (Failure::File, _) => "The editor's file identity could not be verified.",
            (Failure::Unknown, _) => {
                "The dispatched operation's outcome is unknown. Verify it through a fresh session."
            }
        })
    }
}
impl std::error::Error for Error {}
#[derive(Debug, Default)]
pub struct Outcome {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    pub limited: bool,
    pub affected_rows: Option<u64>,
    pub autocommit: bool,
    pub error: Option<Error>,
    pub retention_warning: Option<String>,
    pub export_error: Option<String>,
    pub dispatched: bool,
    may_have_written: bool,
}
pub enum StreamEvent<'a> {
    Columns(&'a [Column]),
    Row(Row),
}
type Stream<'a> = dyn FnMut(StreamEvent<'_>) -> Result<(), String> + 'a;

pub struct Editor {
    file: Session,
    denied: Arc<AtomicBool>,
    time_limit: Option<std::time::Duration>,
}
impl Session {
    pub fn open_editor(&self) -> Result<Editor, crate::Error> {
        self.status()?;
        let mut file = Self::admit(self.loc.clone(), self.id, self.access)?;
        let denied = policy::install(&mut file.db, self.access == Access::ReadOnly)?;
        file.status()?;
        self.status()?;
        Ok(Editor {
            file,
            denied,
            time_limit: None,
        })
    }
}
impl Editor {
    pub fn autocommit(&self) -> bool {
        self.file.db.is_autocommit()
    }
    pub fn interrupt_handle(&self) -> Arc<InterruptHandle> {
        Arc::new(self.file.db.get_interrupt_handle())
    }
    pub fn status(&self) -> Result<(), crate::Error> {
        self.file.status()
    }
    pub fn close(self) -> Result<(), crate::Error> {
        self.file.close()
    }
    /// Set the statement time limit for later runs. `None` lets a statement run
    /// until it ends or is cancelled. An export has no time limit.
    pub fn set_time_limit(&mut self, limit: Option<std::time::Duration>) {
        self.time_limit = limit;
    }
    pub fn execute(&mut self, unit: &Unit, cancelled: Arc<AtomicBool>) -> Outcome {
        self.execute_with(unit, cancelled, None, false, self.time_limit)
    }
    pub fn execute_streaming(
        &mut self,
        unit: &Unit,
        cancelled: Arc<AtomicBool>,
        mut stream: impl FnMut(StreamEvent<'_>) -> Result<(), String>,
    ) -> Outcome {
        self.execute_with(unit, cancelled, Some((&mut stream, true)), false, None)
    }
    /// Capture the original execution without collecting an in-memory preview.
    pub fn execute_captured(
        &mut self,
        unit: &Unit,
        cancelled: Arc<AtomicBool>,
        exporting: bool,
        mut stream: impl FnMut(StreamEvent<'_>) -> Result<(), String>,
    ) -> Outcome {
        let limit = if exporting { None } else { self.time_limit };
        self.execute_with(unit, cancelled, Some((&mut stream, exporting)), true, limit)
    }
    fn execute_with(
        &mut self,
        unit: &Unit,
        cancelled: Arc<AtomicBool>,
        stream: Option<(&mut Stream<'_>, bool)>,
        capture_only: bool,
        limit: Option<std::time::Duration>,
    ) -> Outcome {
        let mut output = Outcome::default();
        let start = native::Clock {
            start: Instant::now(),
            limit,
        };
        let result = (|| {
            self.status()
                .map_err(|e| Error::new(Failure::File, e.code))?;
            if cancelled.load(Ordering::Acquire) {
                return Err(Error::new(Failure::Interrupted, None));
            }
            let probe = cancelled.clone();
            self.file
                .db
                .progress_handler(
                    256,
                    Some(move || probe.load(Ordering::Acquire) || start.expired()),
                )
                .map_err(|e| {
                    Error::new(Failure::Rejected, e.sqlite_error().map(|e| e.extended_code))
                })?;
            self.denied.store(false, Ordering::Relaxed);
            let result = native::execute(
                &self.file,
                unit,
                &cancelled,
                start,
                &mut output,
                stream,
                capture_only,
            );
            let cleanup = self.file.db.progress_handler(0, None::<fn() -> bool>);
            if cleanup.is_err() || self.status().is_err() {
                return Err(Error::new(
                    if output.may_have_written {
                        Failure::Unknown
                    } else {
                        Failure::File
                    },
                    None,
                ));
            }
            result.map_err(|mut e| {
                if self.denied.load(Ordering::Relaxed)
                    && matches!(e.kind, Failure::Database | Failure::Rejected)
                {
                    e.kind = Failure::Rejected;
                }
                if e.kind == Failure::Interrupted
                    && e.code.is_some()
                    && !cancelled.load(Ordering::Acquire)
                    && start.expired()
                {
                    e.kind = Failure::Limit;
                }
                e
            })
        })();
        output.autocommit = self.autocommit();
        if let Err(e) = result {
            output.retention_warning = None;
            output.rows.clear();
            output.columns.clear();
            if !e.verify_changes {
                output.affected_rows = None;
            }
            output.limited = false;
            output.error = Some(e);
        }
        output
    }
}

#[cfg(test)]
mod tests;
