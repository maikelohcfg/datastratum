use super::super::row_pages;
use datastratum_core::MysqlResultSummary;
use datastratum_mysql::NativeSet;
pub(super) use row_pages::{BATCH_BYTES, SavedSet};

pub(super) fn retain(set: NativeSet, budget: &mut usize) -> (SavedSet, MysqlResultSummary) {
    let (pages, summary) = row_pages::retain(set.columns, set.rows, set.limited, budget);
    (
        pages,
        MysqlResultSummary {
            rows: summary.rows,
            pages: summary.pages,
            limited: summary.limited,
        },
    )
}
