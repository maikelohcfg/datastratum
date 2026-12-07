//! Move typed DuckDB vectors directly between two isolated databases. The second half
//! of the source projection contains bounded VARCHAR representations for counting the
//! exact encoded rows. Only the original typed vectors are appended.
use super::{Chunk, Engine, Output, native_error};
use crate::{Error, Kind, Result, Value, analytics, ffi, preview::Format};
use std::{ffi::CString, ptr};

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

struct Types(Vec<ffi::Handle>);
impl Drop for Types {
    fn drop(&mut self) {
        for ty in &mut self.0 {
            unsafe { ffi::duckdb_destroy_logical_type(ty) };
        }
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

    pub(crate) fn transfer(
        &self,
        reader: &Engine,
        sql: &str,
        table: &str,
        formats: &[Format],
        check: impl Fn() -> Result<()>,
        #[cfg(test)] after_chunk: Option<&(dyn Fn() + Send)>,
    ) -> Result<(usize, usize)> {
        let mut output = reader.streaming(sql)?;
        let width = formats.len();
        if unsafe { ffi::duckdb_column_count(&mut output.0) } != (2 * width) as u64 {
            return Err(Kind::Invalid.into());
        }
        let mut types = Types(Vec::with_capacity(width));
        for col in 0..width {
            // The copy projection uses the first half as native scalars, the second as VARCHAR.
            if unsafe { ffi::duckdb_column_type(&mut output.0, (col + width) as u64) } != 17 {
                return Err(Kind::Invalid.into());
            }
            let ty = unsafe { ffi::duckdb_column_logical_type(&mut output.0, col as u64) };
            if ty.is_null() {
                return Err(Kind::Invalid.into());
            }
            types.0.push(ty);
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
        let mut rows = 0usize;
        let mut encoded = 2usize; // JSON array delimiters.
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
            if rows + count as usize > analytics::COPY_ROWS {
                return Err(Kind::Limit.into());
            }
            let native =
                Chunk(unsafe { ffi::duckdb_create_data_chunk(types.0.as_mut_ptr(), width as u64) });
            if native.0.is_null() {
                return Err(Kind::Unavailable.into());
            }
            let mut columns = Vec::with_capacity(width);
            for (index, format) in formats.iter().enumerate() {
                let column = index as u64;
                let vector = unsafe { ffi::duckdb_data_chunk_get_vector(input.0, column) };
                let text =
                    unsafe { ffi::duckdb_data_chunk_get_vector(input.0, column + width as u64) };
                let copied = unsafe { ffi::duckdb_data_chunk_get_vector(native.0, column) };
                // All three vectors are owned by their respective chunks for this iteration.
                unsafe { ffi::duckdb_vector_reference_vector(copied, vector) };
                columns.push((
                    *format,
                    unsafe { ffi::duckdb_vector_get_validity(vector) },
                    unsafe { ffi::duckdb_vector_get_validity(text) },
                    unsafe { ffi::duckdb_vector_get_data(text).cast::<ffi::StringValue>() },
                ));
            }
            for row in 0..count {
                let mut values = Vec::with_capacity(width);
                let mut raw_bytes = 0;
                for &(format, valid, text_valid, strings) in &columns {
                    let present = |mask: *mut u64| {
                        mask.is_null() || unsafe { ffi::duckdb_validity_row_is_valid(mask, row) }
                    };
                    let value = if present(valid) {
                        if !present(text_valid) {
                            return Err(Kind::Invalid.into());
                        }
                        let string = unsafe { strings.add(row as usize) };
                        let len = unsafe { ffi::duckdb_string_t_length(*string) } as usize;
                        raw_bytes += len;
                        if len > analytics::CELL_BYTES || raw_bytes > analytics::ROW_BYTES {
                            return Err(Kind::Limit.into());
                        }
                        let data = unsafe { ffi::duckdb_string_t_data(string) };
                        let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
                        Some(
                            std::str::from_utf8(bytes)
                                .map_err(|_| Kind::Invalid)?
                                .to_owned(),
                        )
                    } else if present(text_valid) {
                        return Err(Kind::Limit.into());
                    } else {
                        None
                    };
                    values.push(format.value(value)?);
                }
                let size = serde_json::to_vec(&values)
                    .map_err(|_| Kind::Invalid)?
                    .len();
                encoded += size + usize::from(rows > 0);
                if size > analytics::ROW_BYTES || encoded > analytics::COPY_BYTES {
                    return Err(Kind::Limit.into());
                }
                rows += 1;
            }
            unsafe { ffi::duckdb_data_chunk_set_size(native.0, count) };
            if unsafe { ffi::duckdb_append_data_chunk(target.0, native.0) } != 0 {
                return Err(target.error());
            }
            #[cfg(test)]
            if let Some(observe) = after_chunk {
                observe();
            }
        }
        if unsafe { ffi::duckdb_appender_close(target.0) } != 0 {
            return Err(target.error());
        }
        Ok((rows, encoded))
    }
}
