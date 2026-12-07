//! Stable DuckDB 1.4.2 C ABI. Only owned handles in engine.rs call this interface.
use std::ffi::{c_char, c_void};
pub type Handle = *mut c_void;
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct QueryResult {
    column_count: u64,
    row_count: u64,
    rows_changed: u64,
    columns: Handle,
    error_message: *mut c_char,
    internal: Handle,
}
// ABI of duckdb_string_t: 16 bytes, aligned as a pointer. DuckDB performs its decoding.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct StringValue {
    length: u32,
    prefix: [u8; 4],
    tail: usize,
}

unsafe extern "C" {
    pub fn duckdb_create_config(out: *mut Handle) -> u32;
    pub fn duckdb_destroy_config(config: *mut Handle);
    pub fn duckdb_set_config(config: Handle, name: *const c_char, value: *const c_char) -> u32;
    pub fn duckdb_open_ext(
        path: *const c_char,
        out: *mut Handle,
        config: Handle,
        error: *mut *mut c_char,
    ) -> u32;
    pub fn duckdb_free(p: Handle);
    pub fn duckdb_close(db: *mut Handle);
    pub fn duckdb_connect(db: Handle, out: *mut Handle) -> u32;
    pub fn duckdb_disconnect(connection: *mut Handle);
    pub fn duckdb_interrupt(connection: Handle);
    pub fn duckdb_table_description_create_ext(
        connection: Handle,
        catalog: *const c_char,
        schema: *const c_char,
        table: *const c_char,
        out: *mut Handle,
    ) -> u32;
    pub fn duckdb_table_description_destroy(desc: *mut Handle);
    pub fn duckdb_column_has_default(desc: Handle, index: u64, out: *mut bool) -> u32;
    pub fn duckdb_library_version() -> *const c_char;
    pub fn duckdb_extract_statements(
        connection: Handle,
        sql: *const c_char,
        out: *mut Handle,
    ) -> u64;
    pub fn duckdb_extract_statements_error(statements: Handle) -> *const c_char;
    pub fn duckdb_destroy_extracted(statements: *mut Handle);
    pub fn duckdb_prepare(connection: Handle, sql: *const c_char, out: *mut Handle) -> u32;
    pub fn duckdb_destroy_prepare(statement: *mut Handle);
    pub fn duckdb_bind_null(statement: Handle, index: u64) -> u32;
    pub fn duckdb_bind_varchar_length(
        statement: Handle,
        index: u64,
        value: *const c_char,
        length: u64,
    ) -> u32;
    pub fn duckdb_bind_blob(
        statement: Handle,
        index: u64,
        value: *const c_void,
        length: u64,
    ) -> u32;
    pub fn duckdb_execute_prepared_streaming(statement: Handle, out: *mut QueryResult) -> u32;
    pub fn duckdb_execute_prepared(statement: Handle, out: *mut QueryResult) -> u32;
    pub fn duckdb_rows_changed(result: *mut QueryResult) -> u64;
    pub fn duckdb_appender_create(
        connection: Handle,
        schema: *const c_char,
        table: *const c_char,
        out: *mut Handle,
    ) -> u32;
    pub fn duckdb_appender_close(appender: Handle) -> u32;
    pub fn duckdb_appender_destroy(appender: *mut Handle) -> u32;
    pub fn duckdb_appender_error_data(appender: Handle) -> Handle;
    pub fn duckdb_error_data_error_type(error: Handle) -> u32;
    pub fn duckdb_destroy_error_data(error: *mut Handle);
    pub fn duckdb_append_data_chunk(appender: Handle, chunk: Handle) -> u32;
    pub fn duckdb_column_logical_type(result: *mut QueryResult, col: u64) -> Handle;
    pub fn duckdb_destroy_logical_type(ty: *mut Handle);
    pub fn duckdb_create_data_chunk(types: *mut Handle, columns: u64) -> Handle;
    pub fn duckdb_data_chunk_set_size(chunk: Handle, size: u64);
    pub fn duckdb_vector_reference_vector(to: Handle, from: Handle);
    pub fn duckdb_query(connection: Handle, sql: *const c_char, result: *mut QueryResult) -> u32;
    pub fn duckdb_result_error_type(result: *mut QueryResult) -> u32;
    pub fn duckdb_destroy_result(result: *mut QueryResult);
    pub fn duckdb_column_count(result: *mut QueryResult) -> u64;
    pub fn duckdb_column_type(result: *mut QueryResult, col: u64) -> u32;
    pub fn duckdb_fetch_chunk(result: QueryResult) -> Handle;
    pub fn duckdb_data_chunk_get_size(chunk: Handle) -> u64;
    pub fn duckdb_destroy_data_chunk(chunk: *mut Handle);
    pub fn duckdb_data_chunk_get_vector(chunk: Handle, col: u64) -> Handle;
    pub fn duckdb_vector_get_data(vector: Handle) -> Handle;
    pub fn duckdb_vector_get_validity(vector: Handle) -> *mut u64;
    pub fn duckdb_validity_row_is_valid(bits: *mut u64, row: u64) -> bool;
    pub fn duckdb_string_t_length(string: StringValue) -> u32;
    pub fn duckdb_string_t_data(string: *mut StringValue) -> *const c_char;
}
