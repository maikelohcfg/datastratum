use crate::data_movement::adapter::{PAGE_BYTES, PAGE_ROWS, ReadError, ReadLimit};
use datastratum_core::{MovementRow, Row, Value};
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
        let bytes = row_bytes(&row);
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

fn row_bytes(row: &Row) -> usize {
    row.iter()
        .map(|value| {
            use Value::*;
            16 + match value {
                Null | Bool(_) => 8,
                Bytes(data) | NativeBinary(data) => data.len(),
                Int64(text) | UInt64(text) | Decimal(text) | Float(text) | Text(text)
                | Temporal(text) | Uuid(text) | Json(text) | NativeText(text) => text.len(),
            }
        })
        .sum()
}

#[derive(Default)]
pub(crate) struct MovementRows {
    rows: Vec<MovementRow>,
    bytes: usize,
}

impl MovementRows {
    pub(crate) fn push(
        &mut self,
        row: MovementRow,
    ) -> Result<impl Iterator<Item = Vec<MovementRow>>, ReadError> {
        let bytes = row_bytes(&row.values);
        if bytes > PAGE_BYTES {
            return Err(ReadError::Limit(ReadLimit::RowBytes(PAGE_BYTES)));
        }
        let large = !row.blobs.is_empty();
        let finished = (large || self.rows.len() >= PAGE_ROWS || self.bytes + bytes > PAGE_BYTES)
            .then(|| self.take())
            .flatten();
        let next = if large {
            Some(vec![row])
        } else {
            self.rows.push(row);
            self.bytes += bytes;
            None
        };
        Ok(finished.into_iter().chain(next))
    }

    pub(crate) fn take(&mut self) -> Option<Vec<MovementRow>> {
        self.bytes = 0;
        (!self.rows.is_empty()).then(|| std::mem::take(&mut self.rows))
    }
}
