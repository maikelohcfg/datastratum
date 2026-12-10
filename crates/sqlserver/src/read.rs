use crate::{
    Error, ExportItem, Identity, Kind, RESPONSE_LIMIT, Tds, Transaction, net::Budget, types,
};
use datastratum_core::{Column, EditorPage, Row};
use datastratum_results::{CapturedRows, DEFAULT_EDITOR_PAGE_ROWS};
use futures_util::{TryStreamExt, future::BoxFuture};
use serde::Serialize;
use std::{
    io::{self, Write},
    path::PathBuf,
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
const PAGE_BYTES: usize = 2 * 1024 * 1024;
pub const DEFAULT_PAGE_SIZE: u32 = DEFAULT_EDITOR_PAGE_ROWS as u32;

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
    capture: Option<CapturedRows>,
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
        self.capture
            .as_ref()
            .map_or(self.set.rows.len(), |capture| capture.len() as usize)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn summary(&self) -> SetSummary {
        SetSummary {
            batch_index: self.batch_index(),
            rows: self.len().to_string(),
            pages: self.default_pages(),
            limited: self.limited(),
        }
    }
    pub fn default_pages(&self) -> u32 {
        self.capture.as_ref().map_or(0, CapturedRows::default_pages)
    }
    pub fn page(&self, index: u32, size: u32) -> Option<EditorPage> {
        self.capture
            .as_ref()?
            .page(&self.set.columns, index as usize, Some(size as usize))
            .ok()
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
    directory: Option<PathBuf>,
}
impl Collection {
    pub fn compact(limits: Limits) -> Self {
        Self {
            sets: Vec::new(),
            rows: limits.rows,
            bytes: limits.bytes,
            directory: None,
        }
    }
    pub fn editor(directory: PathBuf) -> Self {
        Self {
            sets: Vec::new(),
            rows: 0,
            bytes: PAGE_BYTES,
            directory: Some(directory),
        }
    }
    pub fn set(&mut self, batch_index: u16, columns: Vec<Column>) -> Result<(), Error> {
        let limit = self.bytes.saturating_sub(2);
        let bytes = encoded_len(&columns, limit).ok_or_else(|| Error::new(Kind::Limit))?;
        self.bytes = limit - bytes;
        self.sets.push(RetainedSet {
            set: ResultSet {
                batch_index,
                columns,
                rows: Vec::new(),
                truncated: false,
            },
            capture: self
                .directory
                .as_ref()
                .map(|_| CapturedRows::new(PAGE_BYTES)),
        });
        Ok(())
    }
    pub fn keep_row(&mut self) -> Result<bool, Error> {
        let set = self
            .sets
            .last_mut()
            .ok_or_else(|| Error::new(Kind::Connection))?;
        set.set.truncated |= self.directory.is_none() && self.rows == 0;
        Ok(!set.set.truncated)
    }
    pub async fn row(&mut self, row: Row) -> Result<(), Error> {
        let set = self
            .sets
            .last_mut()
            .ok_or_else(|| Error::new(Kind::Connection))?;
        if let (Some(capture), Some(directory)) = (&mut set.capture, &self.directory) {
            if let Ok(encoded) = capture.encode(&row) {
                if capture.will_spill(&encoded) {
                    let mut capture = set.capture.take().expect("capture is present");
                    let directory = directory.clone();
                    if let Ok((capture, partial)) = tokio::task::spawn_blocking(move || {
                        let partial = capture.push_encoded(&directory, encoded).is_err();
                        (capture, partial)
                    })
                    .await
                    {
                        set.capture = Some(capture);
                        set.set.truncated = partial;
                    } else {
                        set.set.truncated = true;
                    }
                } else {
                    set.set.truncated = capture.push_encoded(directory, encoded).is_err();
                }
            } else {
                set.set.truncated = true;
            }
            return Ok(());
        }
        let separator = usize::from(!set.set.rows.is_empty());
        let limit = self.bytes.saturating_sub(separator).min(PAGE_BYTES - 2);
        if let Some(bytes) = encoded_len(&row, limit) {
            self.rows -= 1;
            self.bytes -= bytes + separator;
            set.set.rows.push(row);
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
                            collection.row(row.clone()).await?;
                        }
                        receive(ExportItem::Row(row)).await;
                    } else if keep {
                        collection.row(decode(row)?).await?;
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

    #[tokio::test]
    async fn limits_count_binary_json_and_column_bytes_without_output_allocations() {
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
        result.row(row.clone()).await.unwrap();
        assert_eq!(
            result.bytes,
            after_columns - serde_json::to_vec(&row).unwrap().len()
        );
        let remaining = result.bytes;
        result
            .row(vec![Value::Bytes(vec![255; 200])])
            .await
            .unwrap();
        assert!(result.sets[0].limited());
        assert_eq!(result.sets[0].set.rows, vec![row]);
        assert_eq!(result.bytes, remaining);
    }

    #[tokio::test]
    async fn pages_beyond_the_former_preview_keep_exact_ranges_and_byte_bounds() {
        let mut result = Collection::editor(std::env::temp_dir());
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
            result.row(vec![Value::Int64(n.to_string())]).await.unwrap();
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
                .await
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
