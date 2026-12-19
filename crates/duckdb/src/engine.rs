mod transfer;
use crate::{Error, Kind, Result, ffi};
use std::{
    ffi::{CStr, CString},
    ptr,
    sync::{Arc, mpsc},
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
        14 => (Kind::Invalid, "PARSER"),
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
struct Database(ffi::Handle, Option<crate::resources::Folder>);
// DuckDB supports distinct connections sharing one database instance. The final
// Arc closes the database only after every connection has disconnected.
unsafe impl Send for Database {}
unsafe impl Sync for Database {}
impl Drop for Database {
    fn drop(&mut self) {
        unsafe { ffi::duckdb_close(&mut self.0) }
        // DuckDB removes its own spill files on close. Dropping the folder releases its
        // owner lock and removes it, with a workspace's database file and anything an
        // interrupted query left behind.
        drop(self.1.take());
    }
}

/// Memory, threads and folders for one database instance.
struct Placement {
    /// DuckDB's memory limit; 64 MB when unset.
    memory_bytes: Option<u64>,
    threads: u32,
    /// The spill folder and the most it may hold.
    temp: Option<(std::path::PathBuf, u64)>,
    /// Released and removed after the database closes.
    owned: Option<crate::resources::Folder>,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            memory_bytes: None,
            threads: 1,
            temp: None,
            owned: None,
        }
    }
}

pub(crate) struct Engine {
    connection: ffi::Handle,
    database: Arc<Database>,
    file_lease: Option<Arc<crate::FileLease>>,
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
impl Chunk {
    fn text(&self, column: usize, row: u64) -> Result<Option<&str>> {
        self.bytes(column, row)?
            .map(|raw| std::str::from_utf8(raw).map_err(|_| Kind::Invalid.into()))
            .transpose()
    }

    fn bytes(&self, column: usize, row: u64) -> Result<Option<&[u8]>> {
        let vector = unsafe { ffi::duckdb_data_chunk_get_vector(self.0, column as u64) };
        let mask = unsafe { ffi::duckdb_vector_get_validity(vector) };
        if !mask.is_null() && !unsafe { ffi::duckdb_validity_row_is_valid(mask, row) } {
            return Ok(None);
        }
        // The chunk owns this VARCHAR or BLOB vector and its payloads.
        let value = unsafe {
            ffi::duckdb_vector_get_data(vector)
                .cast::<ffi::StringValue>()
                .add(row as usize)
        };
        let len = unsafe { ffi::duckdb_string_t_length(*value) } as usize;
        let data = unsafe { ffi::duckdb_string_t_data(value) };
        let raw = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
        Ok(Some(raw))
    }
}
pub type Strings = Vec<Vec<Option<String>>>;
impl Engine {
    pub(super) fn restrict_to_parquet(&self, path: &str) -> Result<()> {
        self.execute("LOAD parquet")?;
        self.execute(&format!("SET allowed_paths=[{}]", crate::literal(path)))?;
        self.execute("SET enable_external_access=false")
    }

    pub fn open(path: Option<&str>) -> Result<Self> {
        Self::open_mode(path, path.is_none())
    }

    pub(super) fn open_mode(path: Option<&str>, writable: bool) -> Result<Self> {
        Self::open_with(path, writable, Placement::default())
    }

    /// Opens a selected source with this process's browsing resources.
    pub(super) fn open_source(path: Option<&str>, writable: bool) -> Result<Self> {
        let resources = crate::resources::browsing();
        let spill = resources
            .spill
            .as_ref()
            .map(crate::resources::Spill::reserve)
            .transpose()?;
        Self::open_with(
            path,
            writable,
            Placement {
                memory_bytes: Some(resources.memory_bytes),
                threads: resources.threads,
                temp: spill
                    .as_ref()
                    .map(|(dir, budget)| (dir.path().to_path_buf(), *budget)),
                owned: spill.map(|(dir, _)| dir),
            },
        )
    }

    /// Opens a writable database file in a fresh private folder. The folder, with the
    /// database, its log and its spill files, is removed when the database closes.
    pub(crate) fn open_workspace(analytics: &crate::resources::Analytics) -> Result<Self> {
        // On failure the folder is dropped with the placement, which removes it.
        let dir = analytics.reserve()?;
        let file = dir.path().join("workspace.duckdb");
        let temp = dir.path().join("spill");
        let placement = Placement {
            memory_bytes: Some(analytics.memory_bytes),
            threads: analytics.threads,
            temp: Some((temp, analytics.disk_budget_bytes)),
            owned: Some(dir),
        };
        let path = file.to_str().ok_or(Kind::Invalid)?;
        Self::open_with(Some(path), true, placement)
    }

    fn open_with(path: Option<&str>, writable: bool, placement: Placement) -> Result<Self> {
        datastratum_duckdb_native_sys::ensure_linked();
        let mut config = Config(ptr::null_mut());
        let mut db = Database(ptr::null_mut(), None);
        let memory = CString::new(
            placement
                .memory_bytes
                .map_or("64MB".to_owned(), |bytes| format!("{bytes}B")),
        )
        .map_err(|_| Kind::Invalid)?;
        let threads = CString::new(placement.threads.to_string()).map_err(|_| Kind::Invalid)?;
        let (temp, temp_size) = match &placement.temp {
            Some((dir, budget)) => (
                CString::new(dir.to_str().ok_or(Kind::Invalid)?).map_err(|_| Kind::Invalid)?,
                CString::new(format!("{budget}B")).map_err(|_| Kind::Invalid)?,
            ),
            None => (c"".to_owned(), c"0B".to_owned()),
        };
        db.1 = placement.owned;
        // All config keys and values below are static and valid for the pinned DuckDB runtime.
        unsafe {
            if ffi::duckdb_create_config(&mut config.0) != 0 {
                return Err(Kind::Unavailable.into());
            }
            for (name, value) in [
                (c"threads", threads.as_c_str()),
                (c"memory_limit", memory.as_c_str()),
                (c"temp_directory", temp.as_c_str()),
                (c"max_temp_directory_size", temp_size.as_c_str()),
                (c"allow_unsigned_extensions", c"false"),
                (c"allow_community_extensions", c"false"),
                (c"autoload_known_extensions", c"false"),
                (c"autoinstall_known_extensions", c"false"),
                (
                    c"access_mode",
                    if writable {
                        c"READ_WRITE"
                    } else {
                        c"READ_ONLY"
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
        Self::connect(Arc::new(db))
    }
    /// The private folder this database owns and removes when it closes.
    pub(crate) fn folder(&self) -> Option<&std::path::Path> {
        self.database.1.as_ref().map(crate::resources::Folder::path)
    }
    pub fn sibling(&self) -> Result<Self> {
        Ok(Self::connect(self.database.clone())?.with_file_lease(self.file_lease.clone()))
    }
    pub(super) fn with_file_lease(mut self, lease: Option<Arc<crate::FileLease>>) -> Self {
        self.file_lease = lease;
        self
    }
    fn connect(database: Arc<Database>) -> Result<Self> {
        let mut conn = ptr::null_mut();
        if unsafe { ffi::duckdb_connect(database.0, &mut conn) } != 0 {
            return Err(Kind::Unavailable.into());
        }
        Ok(Self {
            connection: conn,
            database,
            file_lease: None,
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
        self.read_for(Duration::from_secs(5), operation)
    }
    pub(crate) fn read_for<T>(
        &self,
        deadline: Duration,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.execute("BEGIN TRANSACTION READ ONLY")?;
        let result = self.timed_for(deadline, operation);
        // Release the pinned catalog snapshot even if an interrupt stopped the query.
        self.execute("ROLLBACK")?;
        result
    }
    /// A read-only transaction that `stop` ends: a flag a person can set, or a deadline.
    pub(crate) fn read_until<T>(
        &self,
        stop: crate::data::Stop<'_>,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        match stop {
            crate::data::Stop::Cancel(cancel) => self.read_cancellable(cancel, operation),
            crate::data::Stop::After(deadline) => self.read_for(deadline, operation),
        }
    }
    /// A read-only transaction with no deadline. Setting `cancel` interrupts DuckDB.
    pub(crate) fn read_cancellable<T>(
        &self,
        cancel: &std::sync::atomic::AtomicBool,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err(native_error(29));
        }
        self.execute("BEGIN TRANSACTION READ ONLY")?;
        let result = self.interruptible(cancel, operation);
        self.execute("ROLLBACK")?;
        result
    }
    pub fn statement_count(&self, sql: &str) -> Result<usize> {
        let input = CString::new(sql).map_err(|_| Kind::Invalid)?;
        let mut extracted = ptr::null_mut();
        let count = unsafe {
            ffi::duckdb_extract_statements(self.connection, input.as_ptr(), &mut extracted)
        };
        let failed = extracted.is_null()
            || !unsafe { ffi::duckdb_extract_statements_error(extracted) }.is_null();
        unsafe { ffi::duckdb_destroy_extracted(&mut extracted) };
        if failed {
            Err(native_error(14))
        } else {
            Ok(count as usize)
        }
    }
    pub fn interruptible<T>(
        &self,
        requested: &std::sync::atomic::AtomicBool,
        run: impl FnOnce() -> T,
    ) -> T {
        let interrupt = Interrupt(self.connection);
        std::thread::scope(|scope| {
            let (done, wait) = mpsc::channel::<()>();
            scope.spawn(move || {
                while wait.recv_timeout(Duration::from_millis(4))
                    == Err(mpsc::RecvTimeoutError::Timeout)
                {
                    if requested.load(std::sync::atomic::Ordering::Acquire) {
                        interrupt.signal();
                    }
                }
            });
            let result = run();
            drop(done);
            result
        })
    }
    pub fn description(&self, database: &str, schema: &str, table: &str) -> Result<Description> {
        let mut out = Description(ptr::null_mut());
        let catalog = CString::new(database).map_err(|_| Kind::Invalid)?;
        let schema = CString::new(schema).map_err(|_| Kind::Invalid)?;
        let name = CString::new(table).map_err(|_| Kind::Invalid)?;
        if unsafe {
            ffi::duckdb_table_description_create_ext(
                self.connection,
                catalog.as_ptr(),
                schema.as_ptr(),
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
    pub(super) fn changed(&self, sql: &str, bindings: &[crate::Value]) -> Result<u64> {
        let mut output = self.prepared_bound(sql, bindings, false)?;
        Ok(unsafe { ffi::duckdb_rows_changed(&mut output.0) })
    }
    pub fn strings(
        &self,
        sql: &str,
        columns: usize,
        row_limit: usize,
        byte_limit: usize,
    ) -> Result<(Strings, bool)> {
        self.collect_strings(self.query(sql)?, columns, row_limit, byte_limit)
    }
    pub(crate) fn bound_strings(
        &self,
        sql: &str,
        bindings: &[crate::Value],
        columns: usize,
        row_limit: usize,
        byte_limit: usize,
    ) -> Result<(Strings, bool)> {
        let output = self.streaming_bound(sql, bindings)?;
        self.collect_strings(output, columns, row_limit, byte_limit)
    }
    fn collect_strings(
        &self,
        mut out: Output,
        columns: usize,
        row_limit: usize,
        byte_limit: usize,
    ) -> Result<(Strings, bool)> {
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
                let code = unsafe { ffi::duckdb_result_error_type(&mut out.0) };
                if code != 0 {
                    return Err(native_error(code));
                }
                break;
            }
            let size = unsafe { ffi::duckdb_data_chunk_get_size(chunk.0) };
            for r in 0..size {
                if rows.len() == row_limit {
                    return Ok((rows, true));
                }
                let mut row = Vec::with_capacity(columns);
                for c in 0..columns {
                    let text = chunk.text(c, r)?;
                    if let Some(value) = text {
                        bytes += value.len();
                        if bytes > byte_limit {
                            return Ok((rows, true));
                        }
                    }
                    row.push(text.map(str::to_owned));
                }
                rows.push(row);
            }
        }
        Ok((rows, false))
    }
    pub(super) fn stream_strings(
        &self,
        sql: &str,
        columns: usize,
        mut visit: impl FnMut(Vec<Option<&str>>) -> Result<()>,
    ) -> Result<()> {
        let mut output = self.streaming(sql)?;
        if unsafe { ffi::duckdb_column_count(&mut output.0) } != columns as u64 {
            return Err(Kind::Invalid.into());
        }
        for i in 0..columns {
            if unsafe { ffi::duckdb_column_type(&mut output.0, i as u64) } != 17 {
                return Err(Kind::Invalid.into());
            }
        }
        loop {
            let chunk = Chunk(unsafe { ffi::duckdb_fetch_chunk(output.0) });
            if chunk.0.is_null() {
                let code = unsafe { ffi::duckdb_result_error_type(&mut output.0) };
                return if code == 0 {
                    Ok(())
                } else {
                    Err(native_error(code))
                };
            }
            let rows = unsafe { ffi::duckdb_data_chunk_get_size(chunk.0) };
            for row in 0..rows {
                let strings = (0..columns)
                    .map(|column| chunk.text(column, row))
                    .collect::<Result<_>>()?;
                visit(strings)?;
            }
        }
    }

    pub(super) fn stream_movement_bytes(
        &self,
        sql: &str,
        bindings: &[crate::Value],
        binary: &[bool],
        mut visit: impl FnMut(Vec<Option<&[u8]>>) -> Result<()>,
    ) -> Result<()> {
        let mut output = self.streaming_bound(sql, bindings)?;
        if unsafe { ffi::duckdb_column_count(&mut output.0) } != binary.len() as u64 {
            return Err(Kind::Invalid.into());
        }
        for (i, blob) in binary.iter().enumerate() {
            let expected = if *blob { 18 } else { 17 };
            if unsafe { ffi::duckdb_column_type(&mut output.0, i as u64) } != expected {
                return Err(Kind::Invalid.into());
            }
        }
        loop {
            let chunk = Chunk(unsafe { ffi::duckdb_fetch_chunk(output.0) });
            if chunk.0.is_null() {
                let code = unsafe { ffi::duckdb_result_error_type(&mut output.0) };
                return if code == 0 {
                    Ok(())
                } else {
                    Err(native_error(code))
                };
            }
            let count = unsafe { ffi::duckdb_data_chunk_get_size(chunk.0) };
            for row in 0..count {
                let values = (0..binary.len())
                    .map(|column| chunk.bytes(column, row))
                    .collect::<Result<_>>()?;
                visit(values)?;
            }
        }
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
