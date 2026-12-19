use std::io::{self, Write};
use std::time::{Duration, Instant};

use datastratum_core::{ResultPage, Row, Value};

use crate::Error;

#[derive(Clone, Copy, Debug)]
pub struct PageLimits {
    rows: usize,
    bytes: usize,
    /// When set, a page whose first row has waited this long is sent with the
    /// next row, even if it is not full.
    wait: Option<Duration>,
}

impl PageLimits {
    pub fn new(rows: usize, bytes: usize) -> Result<Self, Error> {
        if !(1..=4096).contains(&rows) || !(2..=8 * 1024 * 1024).contains(&bytes) {
            return Err(Error::InvalidLimits);
        }
        Ok(Self {
            rows,
            bytes,
            wait: None,
        })
    }

    pub fn max_bytes(self) -> usize {
        self.bytes
    }

    /// Send a partly filled page once its first row has waited `wait`, at the
    /// next row. Used where rows that arrive slowly must still be seen.
    pub fn sending_after(self, wait: Duration) -> Self {
        Self {
            wait: Some(wait),
            ..self
        }
    }
}

impl Default for PageLimits {
    fn default() -> Self {
        Self {
            rows: 500,
            bytes: 1024 * 1024,
            wait: None,
        }
    }
}

struct ByteCount(usize);

impl Write for ByteCount {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn value_size(value: &Value) -> Result<usize, Error> {
    let mut count = ByteCount(0);
    serde_json::to_writer(&mut count, value)
        .map_err(|_| Error::InvalidValue("wire value".into()))?;
    Ok(count.0)
}

pub(crate) struct Builder {
    limits: PageLimits,
    rows: Vec<Row>,
    bytes: usize,
    first: Option<Instant>,
}

impl Builder {
    pub fn new(limits: PageLimits) -> Self {
        Self {
            limits,
            rows: Vec::new(),
            bytes: 2,
            first: None,
        }
    }
    /// Whether the page's first row has waited longer than the limits allow.
    pub fn waited(&self) -> bool {
        self.limits
            .wait
            .is_some_and(|wait| self.first.is_some_and(|first| first.elapsed() >= wait))
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    pub fn full(&self) -> bool {
        self.rows.len() == self.limits.rows || self.bytes == self.limits.bytes
    }

    pub fn needs_flush(&self, row_size: usize) -> Result<bool, Error> {
        if row_size + 2 > self.limits.bytes {
            return Err(Error::RowTooLarge);
        }
        Ok(!self.is_empty() && self.bytes + 1 + row_size > self.limits.bytes)
    }

    pub fn push(&mut self, row: Row, size: usize) {
        self.bytes += usize::from(!self.rows.is_empty()) + size;
        self.rows.push(row);
        if self.limits.wait.is_some() {
            self.first.get_or_insert_with(Instant::now);
        }
    }

    pub fn take(&mut self) -> ResultPage {
        self.first = None;
        ResultPage {
            rows: std::mem::take(&mut self.rows),
            encoded_bytes: std::mem::replace(&mut self.bytes, 2),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_core::Value;

    #[test]
    fn budgets_include_json_delimiters_and_escapes() {
        let row = vec![Value::Text("\"\\\n".into()), Value::Bytes(vec![0, 255])];
        let size = row.iter().map(|v| value_size(v).unwrap()).sum::<usize>() + 3;
        let mut builder = Builder::new(PageLimits::new(2, 2 * size + 3).unwrap());
        assert!(!builder.needs_flush(size).unwrap());
        builder.push(row.clone(), size);
        assert!(!builder.needs_flush(size).unwrap());
        builder.push(row, size);
        assert!(builder.full());
        let page = builder.take();
        assert_eq!(
            page.encoded_bytes,
            serde_json::to_vec(&page.rows).unwrap().len()
        );
        assert!(builder.is_empty());
        assert!(matches!(
            builder.needs_flush(2 * size + 2),
            Err(Error::RowTooLarge)
        ));
    }
}
