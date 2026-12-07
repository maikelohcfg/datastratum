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
            set.rows.pages(DEFAULT_ROWS).count().max(1) as u32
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
        let mut range = None;
        let mut count = 0;
        for (item, rows) in set.rows.pages(size).enumerate() {
            if item == index {
                range = Some(rows);
            }
            count = item + 1;
        }
        if count == 0 && index == 0 && !set.columns.is_empty() {
            range = Some(0..0);
            count = 1;
        }
        let range = range.ok_or("This result page is unavailable.")?;
        let first_row = (range.start + 1).to_string();
        let page = set
            .rows
            .read(range)
            .map_err(|_| "The stored result page could not be read.")?;
        Ok(MysqlEditorPage {
            columns: set.columns.clone(),
            page,
            first_row,
            page_count: count as u32,
        })
    })
    .await
    .map_err(|_| "The result page worker stopped.")?
}
