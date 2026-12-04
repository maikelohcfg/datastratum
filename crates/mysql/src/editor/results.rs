use datastratum_core::{MysqlEditorRowsPage, MysqlOmittedCell};
use mysql_async::{Column, Row, Value};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::Path,
    sync::Mutex,
};
use tokio::sync::{Semaphore, SemaphorePermit};

pub const BATCH_BYTES: usize = 64 * 1024 * 1024;
pub const PAGE_BYTES: usize = 512 * 1024;
const CELL_BYTES: usize = 64 * 1024;
const BUFFER_BYTES: usize = 1024 * 1024;
const QUOTA_UNIT: usize = 64 * 1024;
static QUOTA: Semaphore = Semaphore::const_new((512 * 1024 * 1024) / QUOTA_UNIT);
static SPILL_WRITES: Semaphore = Semaphore::const_new(8);

/// The owning editor retains this immutable row index and an anonymous spill
/// file. Only indexed bytes count as a published row, even after an I/O error.
#[derive(Debug, Default)]
pub struct RetainedRows {
    ends: Vec<u32>,
    tail: Vec<u8>,
    spill: Option<Mutex<File>>,
    spilled: usize,
    metadata: usize,
    omitted: bool,
    permit: Option<SemaphorePermit<'static>>,
}

impl RetainedRows {
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    pub fn has_omitted_cells(&self) -> bool {
        self.omitted
    }

    fn offset(&self, row: usize) -> usize {
        if row == 0 {
            0
        } else {
            self.ends[row - 1] as usize
        }
    }

    fn reserve(&self, bytes: usize) -> Option<SemaphorePermit<'static>> {
        let charge = bytes.div_ceil(QUOTA_UNIT);
        let reserved = self.permit.as_ref().map_or(0, SemaphorePermit::num_permits);
        QUOTA.try_acquire_many((charge - reserved) as u32).ok()
    }

    fn keep_permit(&mut self, extra: SemaphorePermit<'static>) {
        if let Some(permit) = &mut self.permit {
            permit.merge(extra);
        } else {
            self.permit = Some(extra);
        }
    }

    pub(super) fn reserve_metadata(&mut self, bytes: usize) -> bool {
        let Some(permit) = self.reserve(bytes) else {
            return false;
        };
        self.keep_permit(permit);
        self.metadata = bytes;
        true
    }

    pub(super) async fn append(&mut self, directory: &Path, row: EncodedRow) -> io::Result<bool> {
        let end = self.offset(self.len()) + row.bytes.len();
        let Some(extra) = self.reserve(self.metadata + end + 4 * (self.len() + 1)) else {
            return Ok(false);
        };
        if self.tail.len() + row.bytes.len() > BUFFER_BYTES {
            self.flush(directory).await?;
        }
        self.keep_permit(extra);
        self.tail.extend_from_slice(&row.bytes);
        self.ends.push(end as u32);
        self.omitted |= row.omitted;
        Ok(true)
    }

    async fn flush(&mut self, directory: &Path) -> io::Result<()> {
        let permit = SPILL_WRITES.acquire().await.map_err(io::Error::other)?;
        let directory = directory.to_owned();
        let tail = std::mem::take(&mut self.tail);
        let offset = self.spilled;
        let mut file = self.spill.take();
        let (file, tail, outcome) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let outcome = (|| {
                if file.is_none() {
                    file = Some(Mutex::new(tempfile::tempfile_in(directory)?));
                }
                let handle = file
                    .as_mut()
                    .unwrap()
                    .get_mut()
                    .map_err(|_| io::Error::other("result spill lock unavailable"))?;
                handle.seek(SeekFrom::Start(offset as u64))?;
                handle.write_all(&tail)
            })();
            (file, tail, outcome)
        })
        .await
        .map_err(io::Error::other)?;
        self.spill = file;
        if outcome.is_ok() {
            self.spilled += tail.len();
        } else {
            self.tail = tail;
        }
        outcome
    }

    /// An encoded page has separators in addition to the stored row bodies.
    /// The indexed size lets the caller count pages without reading the spool.
    pub fn pages(&self, rows_per_page: usize) -> impl Iterator<Item = Range<usize>> + '_ {
        let mut start = 0;
        std::iter::from_fn(move || {
            if start == self.len() || rows_per_page == 0 {
                return None;
            }
            let base = self.offset(start);
            let maximum = self.len().min(start + rows_per_page);
            let count = self.ends[start..maximum]
                .partition_point(|&end| (end as usize - base) < PAGE_BYTES - (maximum - start));
            let end = start + count.max(1);
            Some(std::mem::replace(&mut start, end)..end)
        })
    }

    pub fn read(&self, rows: Range<usize>) -> io::Result<MysqlEditorRowsPage> {
        if rows.start > rows.end || rows.end > self.len() {
            return Err(io::Error::other("result row range is unavailable"));
        }
        let start = self.offset(rows.start);
        let end = self.offset(rows.end);
        let encoded_bytes = end - start + rows.len().saturating_sub(1) + 2;
        if encoded_bytes > PAGE_BYTES {
            return Err(io::Error::other("result page exceeds its byte limit"));
        }
        let mut bytes = Vec::with_capacity(end - start);
        if start < self.spilled {
            let read = end.min(self.spilled) - start;
            let mut file = self
                .spill
                .as_ref()
                .unwrap()
                .lock()
                .map_err(|_| io::Error::other("result spill lock unavailable"))?;
            file.seek(SeekFrom::Start(start as u64))?;
            bytes.resize(read, 0);
            file.read_exact(&mut bytes)?;
        }
        if end > self.spilled {
            bytes.extend_from_slice(
                &self.tail[start.saturating_sub(self.spilled)..end - self.spilled],
            );
        }
        let rows = rows
            .map(|row| {
                serde_json::from_slice(
                    &bytes[self.offset(row) - start..self.offset(row + 1) - start],
                )
                .map_err(io::Error::other)
            })
            .collect::<io::Result<_>>()?;
        Ok(MysqlEditorRowsPage {
            rows,
            encoded_bytes,
        })
    }
}

pub(super) struct EncodedRow {
    pub bytes: Vec<u8>,
    omitted: bool,
}

pub(super) fn raw_bytes(value: &Value) -> usize {
    match value {
        Value::Bytes(bytes) => bytes.len(),
        _ => 0,
    }
}

pub(super) fn encode(row: Row, fields: &[Column]) -> EncodedRow {
    let cells = row
        .unwrap()
        .into_iter()
        .zip(fields)
        .map(|(value, field)| (raw_bytes(&value), (value, field)));
    encode_cells(cells, |out, (value, field)| {
        serde_json::to_writer(out, &super::values::cell(value, field))
    })
}

pub(super) fn encode_typed(row: &datastratum_core::Row, sizes: &[usize]) -> EncodedRow {
    encode_cells(sizes.iter().copied().zip(row), |out, value| {
        serde_json::to_writer(out, value)
    })
}

fn encode_cells<T>(
    cells: impl ExactSizeIterator<Item = (usize, T)>,
    mut write: impl FnMut(&mut Vec<u8>, T) -> serde_json::Result<()>,
) -> EncodedRow {
    let count = cells.len();
    let mut encoded = vec![b'['];
    let mut omitted = false;
    for (index, (raw_bytes, value)) in cells.enumerate() {
        if index != 0 {
            encoded.push(b',');
        }
        let start = encoded.len();
        if raw_bytes <= CELL_BYTES {
            write(&mut encoded, value).expect("native SQL value serializes");
        }
        // Reserve room for lossless scalar values or omission markers for the
        // remaining columns, plus the row and page delimiters.
        let remaining = (count - index - 1) * 128 + 3;
        if raw_bytes > CELL_BYTES || encoded.len() + remaining > PAGE_BYTES {
            omitted = true;
            encoded.truncate(start);
            let cell = MysqlOmittedCell::Omitted {
                bytes: raw_bytes as u32,
            };
            serde_json::to_writer(&mut encoded, &cell).expect("omission marker serializes");
        }
    }
    encoded.push(b']');
    EncodedRow {
        bytes: encoded,
        omitted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_core::{MysqlEditorCell, Value};

    fn row(index: usize) -> Vec<u8> {
        serde_json::to_vec(&[MysqlEditorCell::Value(Value::Text(format!(
            "{index} {}",
            "x".repeat(64 * 1024)
        )))])
        .unwrap()
    }

    fn encoded(index: usize) -> EncodedRow {
        EncodedRow {
            bytes: row(index),
            omitted: false,
        }
    }

    #[tokio::test]
    async fn reads_both_sides_of_the_spill_boundary_and_keeps_rows_after_write_failure() {
        let root = tempfile::tempdir().unwrap();
        let mut rows = RetainedRows::default();
        for index in 0..20 {
            assert!(rows.append(root.path(), encoded(index)).await.unwrap());
        }
        let boundary = rows
            .ends
            .partition_point(|&end| end as usize <= rows.spilled);
        assert!(boundary > 0 && boundary < rows.len());
        let range = boundary - 1..boundary + 1;
        let view = rows.read(range.clone()).unwrap();
        let all = [row(boundary - 1), row(boundary)];
        for (visible, encoded) in view.rows.iter().zip(&all) {
            assert_eq!(&serde_json::to_vec(visible).unwrap(), encoded);
        }
        assert_eq!(
            view.encoded_bytes,
            all.iter().map(Vec::len).sum::<usize>() + 3
        );

        // Swap the backing file for a read-only copy. A later spill fails, and
        // the previously indexed file segment and in-memory tail stay readable.
        let mut existing = rows.spill.take().unwrap().into_inner().unwrap();
        existing.seek(SeekFrom::Start(0)).unwrap();
        let mut readonly = tempfile::NamedTempFile::new_in(root.path()).unwrap();
        io::copy(&mut existing, readonly.as_file_mut()).unwrap();
        rows.spill = Some(Mutex::new(File::open(readonly.path()).unwrap()));
        loop {
            let last = rows.len();
            if rows.append(root.path(), encoded(last)).await.is_err() {
                assert_eq!(rows.len(), last);
                let tail = rows.read(last - 1..last).unwrap();
                assert_eq!(serde_json::to_vec(&tail.rows[0]).unwrap(), row(last - 1));
                break;
            }
            assert!(rows.len() < 40);
        }
        assert_eq!(rows.read(range).unwrap().rows, view.rows);
    }
}
