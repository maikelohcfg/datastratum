use crate::{
    Error, ExportItem, Identity, Kind, RESPONSE_LIMIT, Tds, Transaction, net::Budget, types,
};
use datastratum_core::{Column, EditorPage, ResultPage, Row};
use futures_util::{TryStreamExt, future::BoxFuture};
use serde::Serialize;
use std::{
    io::{self, Write},
    ops::Range,
    sync::OnceLock,
};
use tiberius::QueryItem;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub rows: usize,
    pub bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            rows: 100,
            bytes: 512 * 1024,
        }
    }
}
impl Limits {
    pub(super) fn validate(self) -> Result<(), Error> {
        if !(1..=1000).contains(&self.rows) || !(128..=2 * 1024 * 1024).contains(&self.bytes) {
            return Err(Error::new(Kind::Invalid));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerBatch")]
pub struct Batch {
    pub sets: Vec<ResultSet>,
    pub completed_batches: u16,
    pub transaction: Transaction,
}
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerResultSet")]
pub struct ResultSet {
    pub batch_index: u16,
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    pub truncated: bool,
}
const EDITOR_ROWS: usize = 50_000;
const EDITOR_BYTES: usize = 8 * 1024 * 1024;
const SET_RESERVED_ROWS: usize = 1_000;
const SET_RESERVED_BYTES: usize = 256 * 1024;
const PAGE_BYTES: usize = 2 * 1024 * 1024;
pub const DEFAULT_PAGE_SIZE: u32 = 50;

#[derive(Debug, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerExecution")]
pub struct Execution {
    pub run_id: String,
    pub sets: Vec<SetSummary>,
    pub completed_batches: u16,
    pub transaction: Transaction,
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerSetSummary")]
pub struct SetSummary {
    pub batch_index: u16,
    pub rows: String,
    pub pages: u32,
    pub limited: bool,
}

pub struct RetainedBatch {
    pub sets: Vec<RetainedSet>,
    pub completed_batches: u16,
    pub transaction: Transaction,
}

impl RetainedBatch {
    pub fn execution(&self, run_id: String) -> Execution {
        Execution {
            run_id,
            sets: self.sets.iter().map(RetainedSet::summary).collect(),
            completed_batches: self.completed_batches,
            transaction: self.transaction,
        }
    }
}

pub struct RetainedSet {
    set: ResultSet,
    row_bytes: Vec<usize>,
    default_pages: OnceLock<Vec<(Range<usize>, usize)>>,
}
impl RetainedSet {
    pub fn columns(&self) -> &[Column] {
        &self.set.columns
    }
    pub fn batch_index(&self) -> u16 {
        self.set.batch_index
    }
    pub fn limited(&self) -> bool {
        self.set.truncated
    }
    pub fn len(&self) -> usize {
        self.set.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.set.rows.is_empty()
    }
    fn pages(&self, size: usize) -> impl Iterator<Item = (Range<usize>, usize)> + '_ {
        let mut first = 0;
        let mut empty = self.is_empty();
        std::iter::from_fn(move || {
            if first == self.len() {
                return std::mem::take(&mut empty).then_some((0..0, 2));
            }
            let mut end = first;
            let mut bytes = 2;
            while end < self.len() && end - first < size {
                let next = bytes + self.row_bytes[end] + usize::from(end > first);
                if next > PAGE_BYTES {
                    break;
                }
                bytes = next;
                end += 1;
            }
            debug_assert!(end > first, "individual retained rows fit in a page");
            let range = first..end;
            first = end;
            Some((range, bytes))
        })
    }
    fn summary(&self) -> SetSummary {
        SetSummary {
            batch_index: self.batch_index(),
            rows: self.len().to_string(),
            pages: self.default_pages(),
            limited: self.limited(),
        }
    }
    fn default_layout(&self) -> &[(Range<usize>, usize)] {
        self.default_pages
            .get_or_init(|| self.pages(DEFAULT_PAGE_SIZE as usize).collect())
    }
    pub fn default_pages(&self) -> u32 {
        self.default_layout().len() as u32
    }
    pub fn page(&self, index: u32, size: u32) -> Option<EditorPage> {
        if !(1..=1000).contains(&size) || index as usize > self.len() {
            return None;
        }
        let ((range, encoded_bytes), page_count) = if size == DEFAULT_PAGE_SIZE {
            let layout = self.default_layout();
            (layout.get(index as usize)?.clone(), layout.len() as u32)
        } else {
            let mut pages = self.pages(size as usize);
            (pages.nth(index as usize)?, index + 1 + pages.count() as u32)
        };
        let first_row = (range.start + 1).to_string();
        Some(EditorPage {
            columns: self.set.columns.clone(),
            page: ResultPage {
                rows: self.set.rows[range].to_vec(),
                encoded_bytes,
            },
            page_count: Some(page_count),
            first_row,
        })
    }
}

struct Count {
    remaining: usize,
}
impl Write for Count {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.remaining = self
            .remaining
            .checked_sub(buf.len())
            .ok_or_else(|| io::Error::other("result limit"))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn encoded_len(value: &impl Serialize, limit: usize) -> Option<usize> {
    let mut count = Count { remaining: limit };
    serde_json::to_writer(&mut count, value)
        .ok()
        .map(|()| limit - count.remaining)
}

pub(super) struct Collection {
    pub sets: Vec<RetainedSet>,
    rows: usize,
    bytes: usize,
    metadata_bytes: Option<usize>,
    reserved_rows: usize,
    reserved_bytes: usize,
}
impl Collection {
    pub fn compact(limits: Limits) -> Self {
        Self {
            sets: Vec::new(),
            rows: limits.rows,
            bytes: limits.bytes,
            metadata_bytes: None,
            reserved_rows: 0,
            reserved_bytes: 0,
        }
    }
    pub fn editor() -> Self {
        Self {
            metadata_bytes: Some(PAGE_BYTES),
            ..Self::compact(Limits {
                rows: EDITOR_ROWS,
                bytes: EDITOR_BYTES,
            })
        }
    }
    pub fn set(&mut self, batch_index: u16, columns: Vec<Column>) -> Result<(), Error> {
        let budget = self.metadata_bytes.as_mut().unwrap_or(&mut self.bytes);
        let limit = budget.saturating_sub(2);
        let bytes = encoded_len(&columns, limit).ok_or_else(|| Error::new(Kind::Limit))?;
        *budget = limit - bytes;
        if self.metadata_bytes.is_some() {
            // Leave every later result set a budget of its own, even when a
            // wide or long first set exhausted the shared retention pool.
            self.reserved_rows = SET_RESERVED_ROWS;
            self.reserved_bytes = SET_RESERVED_BYTES;
        }
        self.sets.push(RetainedSet {
            set: ResultSet {
                batch_index,
                columns,
                rows: Vec::new(),
                truncated: false,
            },
            row_bytes: Vec::new(),
            default_pages: OnceLock::new(),
        });
        Ok(())
    }
    pub fn keep_row(&mut self) -> Result<bool, Error> {
        let set = self
            .sets
            .last_mut()
            .ok_or_else(|| Error::new(Kind::Connection))?;
        set.set.truncated |= self.rows == 0 && self.reserved_rows == 0;
        Ok(!set.set.truncated)
    }
    pub fn row(&mut self, row: Row) -> Result<(), Error> {
        let set = self
            .sets
            .last_mut()
            .ok_or_else(|| Error::new(Kind::Connection))?;
        let separator = usize::from(!set.set.rows.is_empty());
        let limit = (self.bytes + self.reserved_bytes)
            .saturating_sub(separator)
            .min(PAGE_BYTES - 2);
        if let Some(bytes) = encoded_len(&row, limit) {
            if self.reserved_rows > 0 {
                self.reserved_rows -= 1;
            } else {
                self.rows -= 1;
            }
            let reserved = (bytes + separator).min(self.reserved_bytes);
            self.reserved_bytes -= reserved;
            self.bytes -= bytes + separator - reserved;
            set.set.rows.push(row);
            set.row_bytes.push(bytes);
        } else {
            set.set.truncated = true;
        }
        Ok(())
    }
    pub fn into_sets(self) -> Vec<ResultSet> {
        self.sets.into_iter().map(|set| set.set).collect()
    }
}

pub(super) type ExportReceiver<'a> = dyn FnMut(ExportItem) -> BoxFuture<'static, ()> + Send + 'a;

fn decode(row: tiberius::Row) -> Result<Row, Error> {
    row.into_iter().map(types::value).collect()
}

pub(super) async fn scan(
    client: &mut Tds,
    identity: &Identity,
    batches: Vec<&str>,
    budget: &Budget,
    completed: &mut u16,
    collection: &mut Collection,
    mut receive: Option<&mut ExportReceiver<'_>>,
) -> Result<(), Error> {
    let total = batches.len();
    let mut sets = 0;
    for sql in batches {
        budget.reset_item(RESPONSE_LIMIT);
        let mut stream = client.simple_query(sql).await?;
        let mut current = None;
        while let Some(item) = stream.try_next().await? {
            // Bound one decoded result item independently of the total wire budget.
            budget.reset_item(RESPONSE_LIMIT);
            match item {
                QueryItem::Metadata(meta) => {
                    if sets >= 16 || meta.columns().len() > 256 {
                        return Err(Error::new(Kind::Limit));
                    }
                    let columns = meta
                        .columns()
                        .iter()
                        .map(|c| {
                            Ok(Column {
                                name: c.name().to_owned(),
                                native_type: types::name(c.column_type())?.to_owned(),
                            })
                        })
                        .collect::<Result<Vec<_>, Error>>()?;
                    current = Some((meta.result_index(), columns.len()));
                    sets += 1;
                    if sets == 1
                        && let Some(receive) = &mut receive
                    {
                        receive(ExportItem::Columns(columns.clone())).await;
                    }
                    collection.set(*completed, columns)?;
                }
                QueryItem::Row(row) => {
                    if current != Some((row.result_index(), row.len())) {
                        return Err(Error::new(Kind::Connection));
                    }
                    let keep = collection.keep_row()?;
                    if let Some(receive) = receive.as_mut().filter(|_| sets == 1) {
                        let row = decode(row)?;
                        if keep {
                            collection.row(row.clone())?;
                        }
                        receive(ExportItem::Row(row)).await;
                    } else if keep {
                        collection.row(decode(row)?)?;
                    }
                }
            }
        }
        drop(stream);
        *completed += 1;
        if usize::from(*completed) < total && crate::observe(client).await?.0 != *identity {
            return Err(Error::new(Kind::TargetChanged));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_core::Value;

    #[test]
    fn limits_count_binary_json_and_column_bytes_without_output_allocations() {
        let mut result = Collection::compact(Limits {
            rows: 2,
            bytes: 200,
        });
        let columns = vec![Column {
            name: "amount".into(),
            native_type: "numeric".into(),
        }];
        result.set(0, columns).unwrap();
        let after_columns = result.bytes;
        let row = vec![Value::Decimal("1.0000".into())];
        result.row(row.clone()).unwrap();
        assert_eq!(
            result.bytes,
            after_columns - serde_json::to_vec(&row).unwrap().len()
        );
        let remaining = result.bytes;
        result.row(vec![Value::Bytes(vec![255; 200])]).unwrap();
        assert!(result.sets[0].limited());
        assert_eq!(result.sets[0].set.rows, vec![row]);
        assert_eq!(result.bytes, remaining);
    }

    #[test]
    fn pages_beyond_the_former_preview_keep_exact_ranges_and_byte_bounds() {
        let mut result = Collection::editor();
        result
            .set(
                1,
                vec![Column {
                    name: "id".into(),
                    native_type: "int".into(),
                }],
            )
            .unwrap();
        for n in 1..=1_025 {
            result.row(vec![Value::Int64(n.to_string())]).unwrap();
        }
        let set = &result.sets[0];
        let page = set.page(1, 1_000).unwrap();
        assert_eq!(
            (page.first_row.as_str(), page.page_count),
            ("1001", Some(2))
        );
        assert_eq!(page.page.rows.len(), 25);
        assert_eq!(page.page.rows[0], vec![Value::Int64("1001".into())]);
        assert!(set.page(2, 1_000).is_none());
        assert!(set.page(0, 1_001).is_none());

        result
            .set(
                2,
                vec![Column {
                    name: "wide".into(),
                    native_type: "nvarchar".into(),
                }],
            )
            .unwrap();
        for _ in 0..3 {
            result
                .row(vec![Value::Text("x".repeat(1024 * 1024))])
                .unwrap();
        }
        let set = &result.sets[1];
        let page = set.page(1, 1_000).unwrap();
        assert_eq!((page.first_row.as_str(), page.page_count), ("2", Some(3)));
        assert_eq!(page.page.rows.len(), 1);
        assert!(page.page.encoded_bytes <= PAGE_BYTES);

        result.set(3, Vec::new()).unwrap();
        let page = result.sets[2].page(0, 25).unwrap();
        assert_eq!(page.page_count, Some(1));
        assert_eq!(page.page.encoded_bytes, 2);
        assert!(page.page.rows.is_empty());
    }
}
