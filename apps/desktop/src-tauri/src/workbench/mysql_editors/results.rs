use datastratum_core::{MysqlEditorPage, MysqlResultSummary};
use datastratum_mysql::NativeSet;
use std::sync::Arc;
use tokio::sync::Semaphore;

pub(super) type SavedSet = Arc<NativeSet>;
const DEFAULT_ROWS: usize = 50;
static PAGE_READS: Semaphore = Semaphore::const_new(8);

pub(super) fn summary(set: &NativeSet) -> MysqlResultSummary {
    MysqlResultSummary {
        rows: set.rows.len().to_string(),
        pages: if set.columns.is_empty() {
            0
        } else {
            set.rows
                .page_range(0, DEFAULT_ROWS)
                .expect("valid default page size")
                .page_count
        },
        limited: set.limited,
        incomplete: set.incomplete,
        storage_unavailable: set.storage_unavailable,
    }
}

pub(super) async fn page(
    set: SavedSet,
    index: usize,
    size: Option<usize>,
) -> Result<MysqlEditorPage, String> {
    let size = size.unwrap_or(DEFAULT_ROWS);
    if !matches!(size, 25 | 50 | 100 | 250 | 500 | 1000) {
        return Err("Choose a supported number of rows per page.".into());
    }
    let permit = PAGE_READS
        .try_acquire()
        .map_err(|_| "Result pages are busy. Try again.")?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let range = set
            .rows
            .page_range(index, size)
            .filter(|_| !set.columns.is_empty())
            .ok_or("This result page is unavailable.")?;
        let first_row = (range.rows.start + 1).to_string();
        let page = set
            .rows
            .read(range.rows.start as usize..range.rows.end as usize)
            .map_err(|_| "The stored result page could not be read.")?;
        Ok(MysqlEditorPage {
            columns: set.columns.clone(),
            page,
            first_row,
            page_count: range.page_count,
        })
    })
    .await
    .map_err(|_| "The result page worker stopped.")?
}
