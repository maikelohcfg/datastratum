use crate::{Error, Kind, Result, ffi};
use std::{
    ffi::{CStr, CString},
    ptr,
    sync::mpsc,
    time::Duration,
};

fn native_error(code: u32) -> Error {
    let (kind, class) = match code {
        1 => (Kind::Invalid, "OUT_OF_RANGE"),
        2 => (Kind::Invalid, "CONVERSION"),
        7 => (Kind::Limit, "OBJECT_SIZE"),
        8 => (Kind::Invalid, "INVALID_TYPE"),
        9 => (Kind::Invalid, "SERIALIZATION"),
        11 => (Kind::Limit, "NOT_IMPLEMENTED"),
        13 => (Kind::Stale, "CATALOG"),
        24 => (Kind::Invalid, "BINDER"),
        28 => (Kind::Invalid, "IO"),
        29 => (Kind::Limit, "INTERRUPT"),
        32 => (Kind::Invalid, "INVALID_INPUT"),
        33 => (Kind::Limit, "OUT_OF_MEMORY"),
        34 => (Kind::Permission, "PERMISSION"),
        39 => (Kind::Unavailable, "MISSING_EXTENSION"),
        n => {
            return Error {
                kind: Kind::Unavailable,
                native_type: Some(format!("DUCKDB_ERROR_{n}")),
            };
        }
    };
    Error {
        kind,
        native_type: Some(format!("DUCKDB_ERROR_{class}")),
    }
}
struct Config(ffi::Handle);
impl Drop for Config {
    fn drop(&mut self) {
        unsafe { ffi::duckdb_destroy_config(&mut self.0) }
    }
}
struct Database(ffi::Handle);
impl Drop for Database {
    fn drop(&mut self) {
        unsafe { ffi::duckdb_close(&mut self.0) }
    }
}

pub(crate) struct Engine {
    connection: ffi::Handle,
    _database: Database,
}
// Each Engine has one native owner. The only concurrent call is the documented duckdb_interrupt.
unsafe impl Send for Engine {}
impl Drop for Engine {
    fn drop(&mut self) {
        unsafe { ffi::duckdb_disconnect(&mut self.connection) }
    }
}
struct Interrupt(ffi::Handle);
unsafe impl Send for Interrupt {}
impl Interrupt {
    fn signal(&self) {
        unsafe { ffi::duckdb_interrupt(self.0) }
    }
}

struct Output(ffi::QueryResult);
impl Drop for Output {
    fn drop(&mut self) {
        unsafe { ffi::duckdb_destroy_result(&mut self.0) }
    }
}
struct Chunk(ffi::Handle);
impl Drop for Chunk {
    fn drop(&mut self) {
        unsafe { ffi::duckdb_destroy_data_chunk(&mut self.0) }
    }
}
pub type Strings = Vec<Vec<Option<String>>>;
impl Engine {
    pub fn open(path: Option<&str>) -> Result<Self> {
        datastratum_duckdb_native_sys::ensure_linked();
        let mut config = Config(ptr::null_mut());
        let mut db = Database(ptr::null_mut());
        // All config keys and values below are static and valid for the pinned DuckDB runtime.
        unsafe {
            if ffi::duckdb_create_config(&mut config.0) != 0 {
                return Err(Kind::Unavailable.into());
            }
            for (name, value) in [
                (c"threads", c"1"),
                (c"memory_limit", c"64MB"),
                (c"temp_directory", c""),
                (c"max_temp_directory_size", c"0B"),
                (c"allow_unsigned_extensions", c"false"),
                (c"allow_community_extensions", c"false"),
                (c"autoload_known_extensions", c"false"),
                (c"autoinstall_known_extensions", c"false"),
                (
                    c"access_mode",
                    if path.is_some() {
                        c"READ_ONLY"
                    } else {
                        c"READ_WRITE"
                    },
                ),
                (
                    c"enable_external_access",
                    if path.is_some() { c"false" } else { c"true" },
                ),
            ] {
                if ffi::duckdb_set_config(config.0, name.as_ptr(), value.as_ptr()) != 0 {
                    return Err(Kind::Unavailable.into());
                }
            }
        }
        let path = CString::new(path.unwrap_or(":memory:")).map_err(|_| Kind::Invalid)?;
        let mut message = ptr::null_mut();
        if unsafe { ffi::duckdb_open_ext(path.as_ptr(), &mut db.0, config.0, &mut message) } != 0 {
            let native = if message.is_null() {
                String::new()
            } else {
                let msg = unsafe { CStr::from_ptr(message) }
                    .to_string_lossy()
                    .to_lowercase();
                unsafe { ffi::duckdb_free(message.cast()) };
                msg
            };
            // duckdb_open_ext returns text, not an error enum. Never send a path or engine message to the journal.
            let kind = if native.starts_with("io error: could not set lock on file")
                || native.ends_with("the process cannot access the file because it is being used by another process.") {
                Kind::Locked
            } else if native.ends_with("permission denied") || native.ends_with("access is denied.") {
                Kind::Permission
            } else {
                Kind::Invalid
            };
            return Err(Error {
                kind,
                native_type: Some("DUCKDB_OPEN_ERROR".into()),
            });
        }
        let mut conn = ptr::null_mut();
        if unsafe { ffi::duckdb_connect(db.0, &mut conn) } != 0 {
            return Err(Kind::Unavailable.into());
        }
        Ok(Self {
            connection: conn,
            _database: db,
        })
    }
    pub fn version() -> &'static str {
        // DuckDB returns a process-lifetime, NUL-terminated constant.
        let v = unsafe { CStr::from_ptr(ffi::duckdb_library_version()) }
            .to_str()
            .unwrap_or("unknown");
        v.strip_prefix('v').unwrap_or(v)
    }
    pub fn timed<T>(&self, operation: impl FnOnce() -> Result<T>) -> Result<T> {
        self.timed_for(Duration::from_secs(5), operation)
    }
    pub(crate) fn timed_for<T>(
        &self,
        deadline: Duration,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let interrupt = Interrupt(self.connection);
        std::thread::scope(|scope| {
            let (finished, wait) = mpsc::channel::<()>();
            let alarm = scope.spawn(move || {
                if wait.recv_timeout(deadline) == Err(mpsc::RecvTimeoutError::Timeout) {
                    // Cover query boundaries during catalog and preview work too.
                    loop {
                        interrupt.signal();
                        if wait.recv_timeout(Duration::from_millis(5))
                            != Err(mpsc::RecvTimeoutError::Timeout)
                        {
                            break;
                        }
                    }
                    true
                } else {
                    false
                }
            });
            let result = operation();
            drop(finished);
            if alarm.join().map_err(|_| Kind::Unavailable)? {
                Err(Kind::Limit.into())
            } else {
                result
            }
        })
    }
    pub fn read<T>(&self, operation: impl FnOnce() -> Result<T>) -> Result<T> {
        self.execute("BEGIN TRANSACTION READ ONLY")?;
        let result = self.timed(operation);
        // Release the pinned catalog snapshot even if an interrupt stopped the query.
        self.execute("ROLLBACK")?;
        result
    }
    pub fn description(&self, database: &str, table: &str) -> Result<Description> {
        let mut out = Description(ptr::null_mut());
        let catalog = CString::new(database).map_err(|_| Kind::Invalid)?;
        let name = CString::new(table).map_err(|_| Kind::Invalid)?;
        if unsafe {
            ffi::duckdb_table_description_create_ext(
                self.connection,
                catalog.as_ptr(),
                c"main".as_ptr(),
                name.as_ptr(),
                &mut out.0,
            )
        } != 0
        {
            return Err(Kind::Stale.into());
        }
        Ok(out)
    }
    fn query(&self, sql: &str) -> Result<Output> {
        let sql = CString::new(sql).map_err(|_| Kind::Invalid)?;
        let mut out = Output(ffi::QueryResult::default());
        // The output always has a matching destructor, including the error path.
        if unsafe { ffi::duckdb_query(self.connection, sql.as_ptr(), &mut out.0) } != 0 {
            return Err(native_error(unsafe {
                ffi::duckdb_result_error_type(&mut out.0)
            }));
        }
        Ok(out)
    }
    pub fn execute(&self, sql: &str) -> Result<()> {
        self.query(sql).map(drop)
    }
    pub fn strings(
        &self,
        sql: &str,
        columns: usize,
        row_limit: usize,
        byte_limit: usize,
    ) -> Result<(Strings, bool)> {
        let mut out = self.query(sql)?;
        if unsafe { ffi::duckdb_column_count(&mut out.0) } != columns as u64 {
            return Err(Kind::Invalid.into());
        }
        for i in 0..columns {
            // duckdb_string_t vectors are valid only for VARCHAR here.
            if unsafe { ffi::duckdb_column_type(&mut out.0, i as u64) } != 17 {
                return Err(Kind::Invalid.into());
            }
        }
        let mut bytes = 0;
        let mut rows = Vec::new();
        loop {
            let chunk = Chunk(unsafe { ffi::duckdb_fetch_chunk(out.0) });
            if chunk.0.is_null() {
                break;
            }
            let size = unsafe { ffi::duckdb_data_chunk_get_size(chunk.0) };
            for r in 0..size {
                if rows.len() == row_limit {
                    return Ok((rows, true));
                }
                let mut row = Vec::with_capacity(columns);
                for c in 0..columns {
                    let vector = unsafe { ffi::duckdb_data_chunk_get_vector(chunk.0, c as u64) };
                    let mask = unsafe { ffi::duckdb_vector_get_validity(vector) };
                    if !mask.is_null() && !unsafe { ffi::duckdb_validity_row_is_valid(mask, r) } {
                        row.push(None);
                        continue;
                    }
                    // The materialized VARCHAR vector owns all storage until this chunk is destroyed.
                    let value = unsafe {
                        ffi::duckdb_vector_get_data(vector)
                            .cast::<ffi::StringValue>()
                            .add(r as usize)
                    };
                    let len = unsafe { ffi::duckdb_string_t_length(*value) } as usize;
                    bytes += len;
                    if bytes > byte_limit {
                        return Ok((rows, true));
                    }
                    let data = unsafe { ffi::duckdb_string_t_data(value) };
                    let raw = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
                    row.push(Some(
                        std::str::from_utf8(raw)
                            .map_err(|_| Kind::Invalid)?
                            .to_owned(),
                    ));
                }
                rows.push(row);
            }
        }
        Ok((rows, false))
    }
}

pub struct Description(ffi::Handle);
impl Drop for Description {
    fn drop(&mut self) {
        unsafe { ffi::duckdb_table_description_destroy(&mut self.0) }
    }
}
impl Description {
    pub fn has_default(&self, column: u64) -> Result<bool> {
        let mut value = false;
        if unsafe { ffi::duckdb_column_has_default(self.0, column, &mut value) } != 0 {
            return Err(Kind::Stale.into());
        }
        Ok(value)
    }
}
