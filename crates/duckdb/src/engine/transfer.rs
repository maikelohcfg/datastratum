//! Move typed DuckDB vectors directly between two isolated databases. Each chunk the
//! source query yields is appended as it is, so a copy holds one chunk in memory.
use super::{Chunk, Engine, Output, native_error};
use crate::{Error, Kind, Result, Value, ffi};
use std::{
    ffi::CString,
    ptr,
    sync::atomic::{AtomicU64, Ordering},
};

struct Statement(ffi::Handle);
impl Drop for Statement {
    fn drop(&mut self) {
        unsafe { ffi::duckdb_destroy_prepare(&mut self.0) }
    }
}

struct Appender(ffi::Handle);
impl Drop for Appender {
    fn drop(&mut self) {
        unsafe {
            ffi::duckdb_appender_destroy(&mut self.0);
        }
    }
}
impl Appender {
    fn error(&self) -> Error {
        if self.0.is_null() {
            return Kind::Unavailable.into();
        }
        let mut detail = unsafe { ffi::duckdb_appender_error_data(self.0) };
        if detail.is_null() {
            return Kind::Unavailable.into();
        }
        let code = unsafe { ffi::duckdb_error_data_error_type(detail) };
        unsafe { ffi::duckdb_destroy_error_data(&mut detail) };
        native_error(code)
    }
}

impl Engine {
    pub(super) fn streaming(&self, sql: &str) -> Result<Output> {
        self.streaming_bound(sql, &[])
    }
    pub(super) fn streaming_bound(&self, sql: &str, bindings: &[Value]) -> Result<Output> {
        self.prepared_bound(sql, bindings, true)
    }
    pub(super) fn prepared_bound(
        &self,
        sql: &str,
        bindings: &[Value],
        streaming: bool,
    ) -> Result<Output> {
        let input = CString::new(sql).map_err(|_| Kind::Invalid)?;
        let mut statement = Statement(ptr::null_mut());
        if unsafe { ffi::duckdb_prepare(self.connection, input.as_ptr(), &mut statement.0) } != 0 {
            return Err(Kind::Invalid.into());
        }
        for (index, value) in bindings.iter().enumerate() {
            let i = (index + 1) as u64;
            let bound = unsafe {
                match value {
                    Value::Null => ffi::duckdb_bind_null(statement.0, i),
                    Value::Bytes(bytes) => ffi::duckdb_bind_blob(
                        statement.0,
                        i,
                        bytes.as_ptr().cast(),
                        bytes.len() as u64,
                    ),
                    Value::Bool(value) => {
                        let text = if *value { "true" } else { "false" };
                        ffi::duckdb_bind_varchar_length(
                            statement.0,
                            i,
                            text.as_ptr().cast(),
                            text.len() as u64,
                        )
                    }
                    Value::Int64(text)
                    | Value::UInt64(text)
                    | Value::Decimal(text)
                    | Value::Float(text)
                    | Value::Text(text)
                    | Value::Temporal(text)
                    | Value::Uuid(text)
                    | Value::Json(text)
                    | Value::NativeText(text) => ffi::duckdb_bind_varchar_length(
                        statement.0,
                        i,
                        text.as_ptr().cast(),
                        text.len() as u64,
                    ),
                    Value::NativeBinary(_) => return Err(Kind::Invalid.into()),
                }
            };
            if bound != 0 {
                return Err(Kind::Invalid.into());
            }
        }
        let mut result = Output(ffi::QueryResult::default());
        let result_code = unsafe {
            if streaming {
                ffi::duckdb_execute_prepared_streaming(statement.0, &mut result.0)
            } else {
                ffi::duckdb_execute_prepared(statement.0, &mut result.0)
            }
        };
        if result_code != 0 {
            return Err(native_error(unsafe {
                ffi::duckdb_result_error_type(&mut result.0)
            }));
        }
        Ok(result)
    }

    /// Appends every row of `sql` on `reader` to `table`, chunk by chunk. `copied`
    /// counts appended rows; `check` runs before each chunk and can stop the copy.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn transfer(
        &self,
        reader: &Engine,
        sql: &str,
        table: &str,
        width: usize,
        copied: &AtomicU64,
        check: impl Fn() -> Result<()>,
        #[cfg(test)] after_chunk: Option<&(dyn Fn() + Send)>,
    ) -> Result<u64> {
        let mut output = reader.streaming(sql)?;
        if unsafe { ffi::duckdb_column_count(&mut output.0) } != width as u64 {
            return Err(Kind::Invalid.into());
        }
        let table = CString::new(table).map_err(|_| Kind::Invalid)?;
        let mut target = Appender(ptr::null_mut());
        if unsafe {
            ffi::duckdb_appender_create(
                self.connection,
                c"main".as_ptr(),
                table.as_ptr(),
                &mut target.0,
            )
        } != 0
        {
            return Err(target.error());
        }
        let mut rows = 0u64;
        loop {
            check()?;
            let input = Chunk(unsafe { ffi::duckdb_fetch_chunk(output.0) });
            if input.0.is_null() {
                let code = unsafe { ffi::duckdb_result_error_type(&mut output.0) };
                if code != 0 {
                    return Err(native_error(code));
                }
                break;
            }
            let count = unsafe { ffi::duckdb_data_chunk_get_size(input.0) };
            // The source chunk holds the typed vectors in the table's column order.
            if unsafe { ffi::duckdb_append_data_chunk(target.0, input.0) } != 0 {
                return Err(target.error());
            }
            // Hand each chunk to the table at once, so the workspace file grows a row
            // group at a time and the next check sees it.
            if unsafe { ffi::duckdb_appender_flush(target.0) } != 0 {
                return Err(target.error());
            }
            rows += count;
            copied.store(rows, Ordering::Release);
            #[cfg(test)]
            if let Some(observe) = after_chunk {
                observe();
            }
        }
        if unsafe { ffi::duckdb_appender_close(target.0) } != 0 {
            return Err(target.error());
        }
        Ok(rows)
    }
}
