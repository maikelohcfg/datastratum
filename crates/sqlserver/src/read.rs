use crate::{Error, Kind, Tds, Transaction, types};
use datastratum_core::{Column, Row};
use futures_util::TryStreamExt;
use serde::Serialize;
use std::io::{self, Write};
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
struct PageBudget {
    rows: usize,
    bytes: usize,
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
impl PageBudget {
    fn charge(&mut self, item: &impl Serialize, delimiters: usize) -> bool {
        let Some(remaining) = self.bytes.checked_sub(delimiters) else {
            return false;
        };
        let mut count = Count { remaining };
        if serde_json::to_writer(&mut count, item).is_err() {
            return false;
        }
        self.bytes = count.remaining;
        true
    }
    fn push(&mut self, set: &mut ResultSet, row: Row) {
        if self.rows == 0 || !self.charge(&row, usize::from(!set.rows.is_empty())) {
            set.truncated = true;
            return;
        }
        self.rows -= 1;
        set.rows.push(row);
    }
}
pub(super) async fn collect(
    client: &mut Tds,
    identity: &crate::Identity,
    batches: Vec<&str>,
    limits: Limits,
    completed: &mut u16,
) -> Result<Vec<ResultSet>, Error> {
    let mut sets = Vec::new();
    let mut budget = PageBudget {
        rows: limits.rows,
        bytes: limits.bytes,
    };
    let total = batches.len();
    for sql in batches {
        let mut stream = client.simple_query(sql).await?;
        let mut current = None;
        while let Some(item) = stream.try_next().await? {
            match item {
                QueryItem::Metadata(meta) => {
                    if sets.len() >= 16 || meta.columns().len() > 256 {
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
                    if !budget.charge(&columns, 2) {
                        return Err(Error::new(Kind::Limit));
                    }
                    current = Some(meta.result_index());
                    sets.push(ResultSet {
                        batch_index: *completed,
                        columns,
                        rows: Vec::new(),
                        truncated: false,
                    });
                }
                QueryItem::Row(row) => {
                    let set = sets
                        .last_mut()
                        .filter(|s| {
                            s.batch_index == *completed
                                && current == Some(row.result_index())
                                && s.columns.len() == row.len()
                        })
                        .ok_or_else(|| Error::new(Kind::Connection))?;
                    if set.truncated || budget.rows == 0 {
                        set.truncated = true;
                        continue;
                    }
                    budget.push(
                        set,
                        row.into_iter()
                            .map(types::value)
                            .collect::<Result<_, _>>()?,
                    );
                }
            }
        }
        drop(stream);
        *completed += 1;
        if usize::from(*completed) < total && crate::observe(client).await?.0 != *identity {
            return Err(Error::new(Kind::TargetChanged));
        }
    }
    Ok(sets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_core::Value;
    #[test]
    fn limits_count_binary_json_and_column_bytes_without_output_allocations() {
        let mut budget = PageBudget {
            rows: 2,
            bytes: 200,
        };
        let columns = vec![Column {
            name: "amount".into(),
            native_type: "numeric".into(),
        }];
        assert!(budget.charge(&columns, 2));
        let after_columns = budget.bytes;
        let mut set = ResultSet {
            batch_index: 0,
            columns,
            rows: vec![],
            truncated: false,
        };
        let row = vec![Value::Decimal("1.0000".into())];
        budget.push(&mut set, row.clone());
        assert_eq!(
            budget.bytes,
            after_columns - serde_json::to_vec(&row).unwrap().len()
        );
        let remaining = budget.bytes;
        budget.push(&mut set, vec![Value::Bytes(vec![255; 200])]);
        assert!(set.truncated);
        assert_eq!(set.rows, vec![row]);
        assert_eq!(budget.bytes, remaining);
    }
}
