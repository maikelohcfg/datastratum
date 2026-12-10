//! Immutable-after-execution storage for native editors that receive individual rows.

use crate::{DEFAULT_EDITOR_PAGE_ROWS, EditorPages, LimitedBuffer};
use datastratum_core::{Column, EditorPage, ResultPage, Row};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use thiserror::Error;

const MAX_ROWS: u64 = 2_000_000;
const MAX_RESULT_BYTES: usize = 256 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 1024 * 1024 * 1024;
const BUFFER_BYTES: usize = 128 * 1024;
static RESERVED_BYTES: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("The original result reached the capture storage limit.")]
    Quota,
    #[error("A row from the original result exceeds the capture page size.")]
    RowSize,
    #[error("The result capture could not be stored or read.")]
    Storage,
    #[error("This result page is unavailable.")]
    Page,
}

pub struct EncodedCaptureRow(Vec<u8>);

/// Rows are encoded once as line-separated, typed JSON. The backing file is
/// anonymous, and every result releases its storage charge when it is dropped.
pub struct CapturedRows {
    pages: EditorPages,
    rows: u64,
    reserved: usize,
    tail: Vec<u8>,
    spilled: usize,
    file: Option<Mutex<File>>,
    failed: bool,
}

impl CapturedRows {
    pub fn new(page_bytes: usize) -> Self {
        Self {
            pages: EditorPages::new(page_bytes),
            rows: 0,
            reserved: 0,
            tail: Vec::new(),
            spilled: 0,
            file: None,
            failed: false,
        }
    }

    pub fn push(&mut self, directory: &Path, row: &Row) -> Result<(), CaptureError> {
        let encoded = self.encode(row)?;
        self.push_encoded(directory, encoded)
    }

    pub fn encode(&self, row: &Row) -> Result<EncodedCaptureRow, CaptureError> {
        if self.failed {
            return Err(CaptureError::Storage);
        }
        let mut encoded = LimitedBuffer {
            bytes: Vec::new(),
            limit: self.pages.max_bytes.saturating_sub(2),
        };
        serde_json::to_writer(&mut encoded, row).map_err(|_| CaptureError::RowSize)?;
        encoded.bytes.push(b'\n');
        Ok(EncodedCaptureRow(encoded.bytes))
    }

    pub fn will_spill(&self, row: &EncodedCaptureRow) -> bool {
        self.tail.len() + row.0.len() > BUFFER_BYTES
    }

    pub fn push_encoded(
        &mut self,
        directory: &Path,
        row: EncodedCaptureRow,
    ) -> Result<(), CaptureError> {
        if self.failed {
            return Err(CaptureError::Storage);
        }
        let size = row.0.len() - 1;
        if size + 2 > self.pages.max_bytes {
            return Err(CaptureError::RowSize);
        }
        // The charge covers the row bytes and the amortized page indexes.
        let charge = size + 1 + 8;
        if self.rows >= MAX_ROWS || self.reserved + charge > MAX_RESULT_BYTES {
            return Err(CaptureError::Quota);
        }
        RESERVED_BYTES
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                (used + charge <= MAX_TOTAL_BYTES).then_some(used + charge)
            })
            .map_err(|_| CaptureError::Quota)?;
        if let Err(error) = self.store(directory, &row.0) {
            if self.failed {
                self.reserved += charge;
            } else {
                RESERVED_BYTES.fetch_sub(charge, Ordering::AcqRel);
            }
            return Err(error);
        }
        self.reserved += charge;
        self.pages.push(size);
        self.rows += 1;
        Ok(())
    }

    fn store(&mut self, directory: &Path, row: &[u8]) -> Result<(), CaptureError> {
        if self.tail.len() + row.len() <= BUFFER_BYTES {
            self.tail.extend_from_slice(row);
            return Ok(());
        }
        if self.file.is_none() {
            self.file = Some(Mutex::new(
                tempfile::tempfile_in(directory).map_err(|_| CaptureError::Storage)?,
            ));
        }
        let file = self
            .file
            .as_mut()
            .expect("spill file created")
            .get_mut()
            .map_err(|_| CaptureError::Storage)?;
        let tail_len = self.tail.len();
        let large_row = row.len() > BUFFER_BYTES;
        let offset = self.spilled as u64;
        file.seek(SeekFrom::Start(self.spilled as u64))
            .map_err(|_| CaptureError::Storage)?;
        let write = file.write_all(&self.tail).and_then(|()| {
            if large_row {
                file.write_all(row)
            } else {
                Ok(())
            }
        });
        if write.is_err() {
            self.failed = file.set_len(offset).is_err();
            return Err(CaptureError::Storage);
        }
        self.spilled += tail_len;
        self.tail.clear();
        if large_row {
            self.spilled += row.len();
        } else {
            self.tail.extend_from_slice(row);
        }
        Ok(())
    }

    pub fn len(&self) -> u64 {
        self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    pub fn default_pages(&self) -> u32 {
        self.pages
            .page(DEFAULT_EDITOR_PAGE_ROWS, 0)
            .expect("valid default page size")
            .page_count
    }

    pub fn page(
        &self,
        columns: &[Column],
        index: usize,
        size: Option<usize>,
    ) -> Result<EditorPage, CaptureError> {
        let range = self
            .pages
            .page(size.unwrap_or(DEFAULT_EDITOR_PAGE_ROWS), index)
            .ok_or(CaptureError::Page)?;
        let start = range.stored_bytes.start as usize;
        let end = range.stored_bytes.end as usize;
        let mut data = Vec::with_capacity(end - start);
        if start < self.spilled {
            let mut file = self
                .file
                .as_ref()
                .expect("index refers to a spill file")
                .lock()
                .map_err(|_| CaptureError::Storage)?;
            data.resize(end.min(self.spilled) - start, 0);
            file.seek(SeekFrom::Start(start as u64))
                .and_then(|_| file.read_exact(&mut data))
                .map_err(|_| CaptureError::Storage)?;
        }
        if end > self.spilled {
            data.extend_from_slice(
                &self.tail[start.saturating_sub(self.spilled)..end - self.spilled],
            );
        }
        let rows: Vec<Row> = serde_json::Deserializer::from_slice(&data)
            .into_iter::<Row>()
            .collect::<Result<_, _>>()
            .map_err(|_| CaptureError::Storage)?;
        if rows.len() as u64 != range.rows.end - range.rows.start {
            return Err(CaptureError::Storage);
        }
        Ok(EditorPage {
            columns: columns.to_vec(),
            page: ResultPage {
                rows,
                encoded_bytes: range.encoded_bytes,
            },
            first_row: (range.rows.start + 1).to_string(),
            page_count: Some(range.page_count),
        })
    }
}

impl Drop for CapturedRows {
    fn drop(&mut self) {
        drop(self.file.take());
        RESERVED_BYTES.fetch_sub(self.reserved, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_core::Value;

    #[test]
    fn preserves_page_ranges_after_spill_and_releases_anonymous_files() {
        let directory = tempfile::tempdir().unwrap();
        let mut result = CapturedRows::new(512 * 1024);
        for i in 1..=101_025 {
            result
                .push(directory.path(), &vec![Value::Int64(i.to_string())])
                .unwrap();
        }
        assert_eq!(result.len(), 101_025);
        assert!(result.spilled > BUFFER_BYTES);
        assert!(result.tail.len() <= BUFFER_BYTES);
        let page = result.page(&[], 100, Some(1_000)).unwrap();
        assert_eq!(page.first_row, "100001");
        assert_eq!(page.page_count, Some(102));
        assert_eq!(page.page.rows[999][0], Value::Int64("101000".into()));
        assert_eq!(
            page.page.encoded_bytes,
            serde_json::to_vec(&page.page.rows).unwrap().len()
        );
        assert_eq!(
            result.page(&[], 101, Some(1_000)).unwrap().page.rows.len(),
            25
        );
        drop(result);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn keeps_indexed_rows_when_spill_fails_and_rejects_wide_rows() {
        let directory = tempfile::tempdir().unwrap();
        let mut result = CapturedRows::new(512 * 1024);
        let short = vec![Value::Text("first\nrow".into())];
        result.push(directory.path(), &short).unwrap();
        let wide = vec![Value::Text("x".repeat(BUFFER_BYTES))];
        assert!(matches!(
            result.push(&directory.path().join("missing"), &wide),
            Err(CaptureError::Storage)
        ));
        assert_eq!(result.len(), 1);
        assert_eq!(
            result.page(&[], 0, None).unwrap().page.rows,
            vec![short.clone()]
        );
        assert!(matches!(
            result.push(directory.path(), &vec![Value::Text("x".repeat(512 * 1024))]),
            Err(CaptureError::RowSize)
        ));
        result.push(directory.path(), &wide).unwrap();
        let mut file = result.file.take().unwrap().into_inner().unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        let mut copy = tempfile::NamedTempFile::new_in(directory.path()).unwrap();
        std::io::copy(&mut file, copy.as_file_mut()).unwrap();
        result.file = Some(Mutex::new(File::open(copy.path()).unwrap()));
        let tail = vec![Value::Int64("9007199254740993".into())];
        result.push(directory.path(), &tail).unwrap();
        assert!(matches!(
            result.push(directory.path(), &wide),
            Err(CaptureError::Storage)
        ));
        assert_eq!(result.len(), 3);
        assert_eq!(
            result.page(&[], 0, None).unwrap().page.rows,
            vec![short, wide, tail]
        );
    }
}
