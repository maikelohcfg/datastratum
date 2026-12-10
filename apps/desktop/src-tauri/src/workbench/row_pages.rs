use datastratum_core::{Column, EditorPage, Row};
use datastratum_results::CapturedRows;
use std::{path::Path, sync::Arc};
use tokio::sync::Semaphore;

const PAGE_BYTES: usize = 2 * 1024 * 1024;
static PAGE_READS: Semaphore = Semaphore::const_new(8);

pub(super) struct SavedSet {
    columns: Vec<Column>,
    rows: CapturedRows,
    warning: Option<String>,
}

impl SavedSet {
    pub(super) fn new(columns: &[Column]) -> Self {
        Self {
            columns: columns.to_vec(),
            rows: CapturedRows::new(PAGE_BYTES),
            warning: None,
        }
    }

    pub(super) fn push(&mut self, directory: &Path, row: &Row) {
        if self.warning.is_none()
            && let Err(error) = self.rows.push(directory, row)
        {
            self.warning = Some(error.to_string());
        }
    }

    pub(super) fn finish(&mut self, warning: Option<&str>) {
        if self.warning.is_none() {
            self.warning = warning.map(str::to_owned);
        }
    }

    pub(super) fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub(super) fn rows(&self) -> u64 {
        self.rows.len()
    }

    pub(super) fn pages(&self) -> u32 {
        self.rows.default_pages()
    }

    pub(super) fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    pub(super) async fn page(
        self: Arc<Self>,
        page: usize,
        size: Option<usize>,
    ) -> Result<EditorPage, String> {
        let permit = PAGE_READS
            .try_acquire()
            .map_err(|_| "Result pages are busy. Try again.")?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            self.rows
                .page(&self.columns, page, size)
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|_| "The result page worker stopped.")?
    }
}
