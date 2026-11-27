use datastratum_core::{Column, EditorPage, ResultPage, Row};

pub(in crate::workbench) const BATCH_BYTES: usize = 8 * 1024 * 1024;
const PAGE_BYTES: usize = 512 * 1024;
const PAGE_ROWS: usize = 50;

pub(in crate::workbench) struct SavedSet {
    columns: Vec<Column>,
    pages: Vec<(usize, ResultPage)>,
}

impl SavedSet {
    pub(in crate::workbench) fn page(&self, page: usize) -> Option<EditorPage> {
        let (first, value) = self.pages.get(page)?;
        Some(EditorPage {
            columns: self.columns.clone(),
            page: value.clone(),
            first_row: first.to_string(),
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
        pages: Vec::new(),
    };
    let mut count = 0usize;
    let header = serde_json::to_vec(&columns)
        .expect("column DTOs serialize")
        .len();
    if header + 2 > *budget || header > PAGE_BYTES {
        limited = true;
    } else {
        saved.columns = columns;
        *budget -= header + 2;
        let mut page = ResultPage {
            rows: vec![],
            encoded_bytes: 2,
        };
        let mut first = 1;
        for row in rows {
            let bytes = serde_json::to_vec(&row).expect("row DTOs serialize").len();
            if bytes + 2 > PAGE_BYTES {
                limited = true;
                break;
            }
            if page.rows.len() == PAGE_ROWS || page.encoded_bytes + bytes + 1 > PAGE_BYTES {
                if *budget < bytes + 2 {
                    limited = true;
                    break;
                }
                saved.pages.push((first, page));
                first = count + 1;
                page = ResultPage {
                    rows: vec![],
                    encoded_bytes: 2,
                };
                *budget -= 2;
            }
            let cost = bytes + usize::from(!page.rows.is_empty());
            if cost > *budget {
                limited = true;
                break;
            }
            page.rows.push(row);
            page.encoded_bytes += cost;
            *budget -= cost;
            count += 1;
        }
        saved.pages.push((first, page));
    }
    let summary = Retained {
        rows: count.to_string(),
        pages: saved.pages.len() as u32,
        limited,
    };
    (saved, summary)
}
