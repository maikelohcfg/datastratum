use datastratum_core::{Column, QueryExportChunk, QueryExportSink, Row, Value};

const BATCH_ROWS: usize = 256;
const BATCH_BYTES: usize = 1024 * 1024;

pub(super) struct BlockingRows {
    sink: QueryExportSink,
    rows: Vec<Row>,
    bytes: usize,
    /// When the first row of the current batch arrived.
    first: Option<std::time::Instant>,
}

impl BlockingRows {
    pub(super) fn new(sink: QueryExportSink) -> Self {
        Self {
            sink,
            rows: Vec::new(),
            bytes: 0,
            first: None,
        }
    }

    pub(super) fn columns(&self, columns: &[Column]) -> Result<(), String> {
        if self.sink.is_cancelled() {
            return Err("Cancellation requested.".into());
        }
        self.sink
            .blocking_send(QueryExportChunk::Columns(columns.to_vec()))
    }

    pub(super) fn push(&mut self, row: Row) -> Result<(), String> {
        if self.sink.is_cancelled() {
            return Err("Cancellation requested.".into());
        }
        let bytes = row
            .iter()
            .map(|value| {
                use Value::*;
                std::mem::size_of::<Value>()
                    + match value {
                        Bytes(data) | NativeBinary(data) => data.len(),
                        Int64(text) | UInt64(text) | Decimal(text) | Float(text) | Text(text)
                        | Temporal(text) | Uuid(text) | Json(text) | NativeText(text) => text.len(),
                        Bool(_) | Null => 0,
                    }
            })
            .sum::<usize>();
        if !self.rows.is_empty()
            && (self.rows.len() >= BATCH_ROWS || self.bytes + bytes > BATCH_BYTES)
        {
            self.flush()?;
        }
        self.bytes += bytes;
        self.rows.push(row);
        // Rows that arrive slowly still reach the export's progress: a batch
        // whose first row has waited is sent with the next row. This loop
        // blocks in SQLite or DuckDB between rows, so a lone row waits for the
        // next row or the end of the result. That is harmless: an export never
        // stops on its own for lack of rows, and its progress says how long
        // none were written.
        if self
            .first
            .get_or_insert_with(std::time::Instant::now)
            .elapsed()
            >= datastratum_core::EXPORT_PAGE_WAIT
        {
            self.flush()?;
        }
        Ok(())
    }

    pub(super) fn flush(&mut self) -> Result<(), String> {
        if self.rows.is_empty() {
            return Ok(());
        }
        self.bytes = 0;
        self.first = None;
        self.sink
            .blocking_send(QueryExportChunk::Rows(std::mem::take(&mut self.rows)))
    }
}
