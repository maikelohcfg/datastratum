//! Store serialized result rows under per-page and aggregate quotas. The
//! synchronous store belongs on a bounded worker outside the WebView thread.

use datastratum_core::{OperationContext, OperationState, ResultPage};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;

mod editor_pages;
mod row_capture;
pub use editor_pages::{DEFAULT_EDITOR_PAGE_ROWS, EDITOR_PAGE_SIZES, EditorPageRange, EditorPages};
pub use row_capture::{CaptureError, CapturedRows, EncodedCaptureRow};

#[derive(Debug, Copy, Clone)]
pub struct Limits {
    pub max_results: usize,
    pub max_pages: usize,
    pub max_page_rows: usize,
    pub max_page_bytes: usize,
    pub memory_bytes: usize,
    pub memory_per_result: usize,
    pub spill_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_results: 64,
            max_pages: 65_536,
            max_page_rows: 4096,
            max_page_bytes: 8 << 20,
            memory_bytes: 512 << 20,
            memory_per_result: 128 << 20,
            spill_bytes: 2_000_000_000,
        }
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("result handle is unavailable for this connection and session")]
    Unavailable,
    #[error("result operation is already registered")]
    Duplicate,
    #[error("result storage quota reached")]
    Quota,
    #[error("page size disagrees with its serialized rows")]
    InvalidPage,
    #[error("page is outside the retained result")]
    PageMissing,
    #[error("result has reached a terminal state")]
    Finished,
    #[error("a terminal operation outcome is required")]
    InvalidOutcome,
    #[error("result spill file I/O failed")]
    Storage(#[from] io::Error),
}

enum StoredPage {
    Memory(Box<[u8]>),
    Disk { offset: u64, length: usize },
}

struct ResultSet {
    owner: OperationContext,
    pages: Vec<StoredPage>,
    file: Option<File>,
    memory: usize,
    disk: usize,
    spill_failed: bool,
    rows: u64,
    state: OperationState,
    editor_pages: Option<EditorPages>,
    stored_page_starts: Vec<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Summary {
    pub pages: usize,
    pub rows: u64,
    pub memory_bytes: usize,
    pub spill_bytes: usize,
    pub state: OperationState,
}

pub struct ResultStore {
    directory: PathBuf,
    limits: Limits,
    results: HashMap<String, ResultSet>,
    memory: usize,
    disk: usize,
    pages: usize,
}

struct LimitedBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for LimitedBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.bytes.len() {
            return Err(io::Error::other("page exceeds byte limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl ResultStore {
    /// The native caller provides a private application-owned directory. Each
    /// spilled result uses one anonymous temporary file that closes on drop.
    pub fn new(directory: &Path, limits: Limits) -> Self {
        Self {
            directory: directory.to_owned(),
            limits,
            results: HashMap::new(),
            memory: 0,
            disk: 0,
            pages: 0,
        }
    }

    pub fn open(&mut self, owner: OperationContext) -> Result<(), Error> {
        self.open_result(owner, None)
    }

    pub fn open_paged(&mut self, owner: OperationContext, max_bytes: usize) -> Result<(), Error> {
        self.open_result(owner, Some(EditorPages::new(max_bytes)))
    }

    fn open_result(
        &mut self,
        owner: OperationContext,
        editor_pages: Option<EditorPages>,
    ) -> Result<(), Error> {
        if self.results.contains_key(&owner.operation_id) {
            return Err(Error::Duplicate);
        }
        if self.results.len() >= self.limits.max_results {
            return Err(Error::Quota);
        }
        self.results.insert(
            owner.operation_id.clone(),
            ResultSet {
                owner,
                pages: Vec::new(),
                file: None,
                memory: 0,
                disk: 0,
                spill_failed: false,
                rows: 0,
                state: OperationState::Streaming,
                editor_pages,
                stored_page_starts: Vec::new(),
            },
        );
        Ok(())
    }

    fn owned(&mut self, owner: &OperationContext) -> Result<&mut ResultSet, Error> {
        self.results
            .get_mut(&owner.operation_id)
            .filter(|s| s.owner == *owner)
            .ok_or(Error::Unavailable)
    }

    pub fn append(&mut self, owner: &OperationContext, page: ResultPage) -> Result<(), Error> {
        let set = self.owned(owner)?;
        if set.state.is_terminal() {
            return Err(Error::Finished);
        }
        if set.spill_failed {
            return Err(io::Error::other("the result spill cannot accept more data").into());
        }
        let editor_max_bytes = set.editor_pages.as_ref().map(|pages| pages.max_bytes);
        if self.pages >= self.limits.max_pages
            || page.rows.len() > self.limits.max_page_rows
            || page.encoded_bytes > self.limits.max_page_bytes
        {
            return Err(Error::Quota);
        }
        let mut buffer = LimitedBuffer {
            bytes: Vec::new(),
            limit: self.limits.max_page_bytes,
        };
        let mut row_sizes = Vec::new();
        if let Some(max_bytes) = editor_max_bytes {
            buffer.write_all(b"[").map_err(|_| Error::Quota)?;
            for (index, row) in page.rows.iter().enumerate() {
                if index > 0 {
                    buffer.write_all(b",").map_err(|_| Error::Quota)?;
                }
                let start = buffer.bytes.len();
                serde_json::to_writer(&mut buffer, row).map_err(|_| Error::Quota)?;
                let size = buffer.bytes.len() - start;
                if size + 2 > max_bytes {
                    return Err(Error::Quota);
                }
                row_sizes.push(size);
            }
            buffer.write_all(b"]").map_err(|_| Error::Quota)?;
        } else {
            serde_json::to_writer(&mut buffer, &page.rows).map_err(|_| Error::Quota)?;
        }
        let bytes = buffer.bytes;
        let size = bytes.len();
        if page.rows.is_empty() || size != page.encoded_bytes {
            return Err(Error::InvalidPage);
        }
        let set = self
            .results
            .get_mut(&owner.operation_id)
            .expect("ownership checked");
        if size <= self.limits.memory_bytes.saturating_sub(self.memory)
            && size <= self.limits.memory_per_result.saturating_sub(set.memory)
        {
            set.pages.push(StoredPage::Memory(bytes.into_boxed_slice()));
            set.memory += size;
            self.memory += size;
        } else {
            if size > self.limits.spill_bytes.saturating_sub(self.disk) {
                return Err(Error::Quota);
            }
            if set.file.is_none() {
                set.file = Some(tempfile::tempfile_in(&self.directory)?);
            }
            let file = set.file.as_mut().expect("spill file created");
            let offset = set.disk as u64;
            file.seek(SeekFrom::Start(offset))?;
            if let Err(error) = file.write_all(&bytes) {
                // A failed append never publishes a page. Keep the indexed
                // prefix readable and charge any suffix the OS cannot reclaim.
                if file.set_len(offset).is_err() {
                    set.spill_failed = true;
                    set.disk += size;
                    self.disk += size;
                }
                return Err(Error::Storage(error));
            }
            set.pages.push(StoredPage::Disk {
                offset,
                length: size,
            });
            set.disk += size;
            self.disk += size;
        }
        if let Some(editor_pages) = set.editor_pages.as_mut() {
            set.stored_page_starts.push(set.rows);
            for size in row_sizes {
                editor_pages.push(size);
            }
        }
        set.rows += page.rows.len() as u64;
        self.pages += 1;
        Ok(())
    }

    pub fn page(&mut self, owner: &OperationContext, index: usize) -> Result<ResultPage, Error> {
        self.owned(owner)?.page(index)
    }

    pub fn editor_page(
        &mut self,
        owner: &OperationContext,
        index: usize,
        size: usize,
    ) -> Result<(EditorPageRange, ResultPage), Error> {
        let set = self.owned(owner)?;
        let range = set
            .editor_pages
            .as_ref()
            .and_then(|indexing| indexing.page(size, index))
            .ok_or(Error::PageMissing)?;
        let mut rows = Vec::with_capacity((range.rows.end - range.rows.start) as usize);
        if !range.rows.is_empty() {
            let first = set
                .stored_page_starts
                .partition_point(|&row| row <= range.rows.start)
                - 1;
            for physical in first..set.stored_page_starts.len() {
                let offset = set.stored_page_starts[physical];
                if offset >= range.rows.end {
                    break;
                }
                let page = set.page(physical)?;
                let skip = range.rows.start.saturating_sub(offset) as usize;
                let take = (range.rows.end - range.rows.start.max(offset)) as usize;
                rows.extend(page.rows.into_iter().skip(skip).take(take));
            }
        }
        let page = ResultPage {
            rows,
            encoded_bytes: range.encoded_bytes,
        };
        Ok((range, page))
    }

    pub fn finish(
        &mut self,
        owner: &OperationContext,
        outcome: OperationState,
    ) -> Result<(), Error> {
        if !outcome.is_terminal() {
            return Err(Error::InvalidOutcome);
        }
        let set = self.owned(owner)?;
        if set.state.is_terminal() && set.state != outcome {
            return Err(Error::Finished);
        }
        set.state = outcome;
        Ok(())
    }

    pub fn summary(&mut self, owner: &OperationContext) -> Result<Summary, Error> {
        let set = self.owned(owner)?;
        Ok(Summary {
            pages: set.pages.len(),
            rows: set.rows,
            memory_bytes: set.memory,
            spill_bytes: set.disk,
            state: set.state,
        })
    }

    pub fn release(&mut self, owner: &OperationContext) -> Result<(), Error> {
        self.owned(owner)?;
        let set = self
            .results
            .remove(&owner.operation_id)
            .expect("ownership checked");
        self.memory -= set.memory;
        self.disk -= set.disk;
        self.pages -= set.pages.len();
        Ok(())
    }
}

impl ResultSet {
    fn page(&mut self, index: usize) -> Result<ResultPage, Error> {
        let disk_page;
        let bytes: &[u8] = match self.pages.get(index).ok_or(Error::PageMissing)? {
            StoredPage::Memory(bytes) => bytes,
            StoredPage::Disk { offset, length } => {
                let file = self.file.as_mut().expect("index refers to a spill file");
                file.seek(SeekFrom::Start(*offset))?;
                let mut data = vec![0; *length];
                file.read_exact(&mut data)?;
                disk_page = data;
                &disk_page
            }
        };
        Ok(ResultPage {
            rows: serde_json::from_slice(bytes).map_err(|_| Error::InvalidPage)?,
            encoded_bytes: bytes.len(),
        })
    }
}
