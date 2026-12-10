use crate::data_movement::adapter::{PAGE_BYTES, PAGE_ROWS, ReadError, ReadLimit};
use datastratum_core::{Row, Value};
use tokio::sync::mpsc;

pub(super) struct Rows {
    output: mpsc::Sender<Vec<Row>>,
    rows: Vec<Row>,
    bytes: usize,
}

impl Rows {
    pub fn new(output: mpsc::Sender<Vec<Row>>) -> Self {
        Self {
            output,
            rows: Vec::new(),
            bytes: 0,
        }
    }

    pub fn push(&mut self, row: Row) -> Result<(), ReadError> {
        let bytes: usize = row
            .iter()
            .map(|value| {
                use Value::*;
                16 + match value {
                    Null | Bool(_) => 8,
                    Bytes(data) | NativeBinary(data) => data.len(),
                    Int64(text) | UInt64(text) | Decimal(text) | Float(text) | Text(text)
                    | Temporal(text) | Uuid(text) | Json(text) | NativeText(text) => text.len(),
                }
            })
            .sum();
        if bytes > PAGE_BYTES {
            return Err(ReadError::Limit(ReadLimit::RowBytes(PAGE_BYTES)));
        }
        if self.rows.len() >= PAGE_ROWS || self.bytes + bytes > PAGE_BYTES {
            self.flush()?;
        }
        self.rows.push(row);
        self.bytes += bytes;
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), ReadError> {
        if !self.rows.is_empty() {
            self.output
                .blocking_send(std::mem::take(&mut self.rows))
                .map_err(|_| "The data movement stopped receiving rows.".to_owned())?;
            self.bytes = 0;
        }
        Ok(())
    }
}
