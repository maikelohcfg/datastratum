use std::ops::Range;

pub const DEFAULT_EDITOR_PAGE_ROWS: usize = 50;
pub const EDITOR_PAGE_SIZES: [usize; 6] = [25, 50, 100, 250, 500, 1000];

#[derive(Clone, Copy, Debug, Default)]
struct Position {
    row: u64,
    bytes: u64,
}

/// Alternate views of the same retained rows. Indexing only the page starts
/// lets reads resolve an arbitrary page without deserializing earlier rows.
#[derive(Debug)]
pub struct EditorPages {
    pub(super) max_bytes: usize,
    end: Position,
    starts: [Vec<Position>; EDITOR_PAGE_SIZES.len()],
}

pub struct EditorPageRange {
    pub rows: Range<u64>,
    pub stored_bytes: Range<u64>,
    pub page_count: u32,
    pub encoded_bytes: usize,
}

impl EditorPages {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            end: Position::default(),
            starts: Default::default(),
        }
    }

    /// The caller has checked that the row fits inside one page. The index
    /// counts one separator per row so a nonempty page needs one extra byte.
    pub fn push(&mut self, row_bytes: usize) {
        debug_assert!(row_bytes + 2 <= self.max_bytes);
        let next = Position {
            row: self.end.row + 1,
            bytes: self.end.bytes + row_bytes as u64 + 1,
        };
        for (starts, size) in self.starts.iter_mut().zip(EDITOR_PAGE_SIZES) {
            if starts.last().is_none_or(|start| {
                next.row - start.row > size as u64
                    || next.bytes - start.bytes >= self.max_bytes as u64
            }) {
                starts.push(self.end);
            }
        }
        self.end = next;
    }

    pub fn page(&self, size: usize, index: usize) -> Option<EditorPageRange> {
        let starts = &self.starts[EDITOR_PAGE_SIZES.iter().position(|&rows| rows == size)?];
        if starts.is_empty() && index == 0 {
            return Some(EditorPageRange {
                rows: 0..0,
                stored_bytes: 0..0,
                page_count: 1,
                encoded_bytes: 2,
            });
        }
        let start = starts.get(index)?;
        let end = starts.get(index + 1).copied().unwrap_or(self.end);
        Some(EditorPageRange {
            rows: start.row..end.row,
            stored_bytes: start.bytes..end.bytes,
            page_count: u32::try_from(starts.len()).ok()?,
            encoded_bytes: (end.bytes - start.bytes) as usize + 1,
        })
    }
}
