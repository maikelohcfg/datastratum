use datastratum_core::{Column, EditorPage, ResultPage, Row};
use datastratum_results::{DEFAULT_EDITOR_PAGE_ROWS, EditorPages};

pub(in crate::workbench) const BATCH_BYTES: usize = 8 * 1024 * 1024;
const PAGE_BYTES: usize = 512 * 1024;

pub(in crate::workbench) struct SavedSet {
    columns: Vec<Column>,
    rows: Vec<Row>,
    pages: EditorPages,
}

impl SavedSet {
    pub(in crate::workbench) fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub(in crate::workbench) fn page(
        &self,
        page: usize,
        size: Option<usize>,
    ) -> Option<EditorPage> {
        if self.columns.is_empty() {
            return None;
        }
        let range = self
            .pages
            .page(size.unwrap_or(DEFAULT_EDITOR_PAGE_ROWS), page)?;
        Some(EditorPage {
            columns: self.columns.clone(),
            page: ResultPage {
                rows: self.rows[range.rows.start as usize..range.rows.end as usize].to_vec(),
                encoded_bytes: range.encoded_bytes,
            },
            first_row: (range.rows.start + 1).to_string(),
            page_count: Some(range.page_count),
        })
    }
}

pub(in crate::workbench) struct Retained {
    pub(in crate::workbench) rows: String,
    pub(in crate::workbench) pages: u32,
    pub(in crate::workbench) limited: bool,
}

pub(in crate::workbench) fn retain(
    columns: Vec<Column>,
    rows: Vec<Row>,
    mut limited: bool,
    budget: &mut usize,
) -> (SavedSet, Retained) {
    let mut saved = SavedSet {
        columns: Vec::new(),
        rows: Vec::new(),
        pages: EditorPages::new(PAGE_BYTES),
    };
    let header = serde_json::to_vec(&columns)
        .expect("column DTOs serialize")
        .len();
    if header + 2 > *budget || header > PAGE_BYTES {
        limited = true;
    } else {
        saved.columns = columns;
        *budget -= header + 2;
        for row in rows {
            let bytes = serde_json::to_vec(&row).expect("row DTOs serialize").len();
            let cost = bytes + usize::from(!saved.rows.is_empty());
            if bytes + 2 > PAGE_BYTES || cost > *budget {
                limited = true;
                break;
            }
            saved.pages.push(bytes);
            saved.rows.push(row);
            *budget -= cost;
        }
    }
    let summary = Retained {
        rows: saved.rows.len().to_string(),
        pages: if saved.columns.is_empty() {
            0
        } else {
            saved
                .pages
                .page(DEFAULT_EDITOR_PAGE_ROWS, 0)
                .expect("valid default page size")
                .page_count
        },
        limited,
    };
    (saved, summary)
}
