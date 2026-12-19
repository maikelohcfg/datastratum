//! Bounded decoding of a single explicitly selected PostgreSQL import source.
mod csv;
mod json;
mod stream;
use datastratum_core::ExportFormat;
#[cfg(feature = "parquet")]
use datastratum_core::Value;
#[cfg(feature = "parquet")]
use std::path::Path;
use std::{collections::HashSet, fmt};
pub use stream::{MAX_FIELDS, MAX_ROW_BYTES, read_rows};

pub const MAX_ROWS: usize = 100_000;
pub const MAX_SOURCE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_FIELD_BYTES: usize = 64 * 1024;
pub const MAX_COLUMNS: usize = 64;
const MAX_DECODED: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub row: Option<usize>,
    pub field: Option<String>,
    pub message: String,
    pub sqlstate: Option<String>,
}
impl Problem {
    pub fn new(message: &str) -> Self {
        Self {
            row: None,
            field: None,
            message: message.into(),
            sqlstate: None,
        }
    }
    pub fn at(mut self, row: usize, field: Option<&str>) -> Self {
        self.row = Some(row);
        self.field = field.map(str::to_owned);
        self
    }
}
impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(row) = self.row {
            write!(f, "Row {row} · ")?;
        }
        if let Some(field) = &self.field {
            write!(f, "{field} · ")?;
        }
        f.write_str(&self.message)
    }
}
impl std::error::Error for Problem {}
pub type Result<T> = std::result::Result<T, Problem>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceField {
    pub name: String,
    pub native_type: String,
}
#[derive(Clone)]
pub enum Cell {
    Null,
    Text(String),
    Unsupported,
}
#[derive(Clone)]
pub struct Input {
    pub fields: Vec<SourceField>,
    pub format: ExportFormat,
    rows: Vec<Vec<Cell>>,
    bytes: usize,
}
impl Input {
    fn new(format: ExportFormat, fields: Vec<SourceField>) -> Result<Self> {
        if fields.is_empty() || fields.len() > MAX_COLUMNS {
            return Err(Problem::new("Choose a source with 1 to 64 columns."));
        }
        let mut seen = HashSet::new();
        for field in &fields {
            if field.name.is_empty()
                || field.name.len() > 1024
                || field.name.contains('\0')
                || !seen.insert(&field.name)
            {
                return Err(Problem::new(
                    "Source field names must be unique, nonempty and at most 1,024 bytes.",
                ));
            }
        }
        Ok(Self {
            format,
            fields,
            rows: vec![],
            bytes: 0,
        })
    }
    fn push(&mut self, row: Vec<Cell>) -> Result<()> {
        let index = self.rows.len() + 1;
        if row.len() != self.fields.len() {
            return Err(
                Problem::new("The source row has a different number of fields.").at(index, None),
            );
        }
        if index > MAX_ROWS {
            return Err(Problem::new("The source exceeds 100,000 rows."));
        }
        self.bytes += std::mem::size_of::<Vec<Cell>>() + row.len() * std::mem::size_of::<Cell>();
        for (field, cell) in self.fields.iter().zip(&row) {
            if let Cell::Text(s) = cell {
                if s.len() > MAX_FIELD_BYTES {
                    return Err(Problem::new("The source field exceeds 64 KiB.")
                        .at(index, Some(&field.name)));
                }
                self.bytes += s.capacity();
            }
        }
        if self.bytes > MAX_DECODED {
            return Err(Problem::new("The source exceeds the 64 MiB decoded limit."));
        }
        self.rows.push(row);
        Ok(())
    }
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }
    pub fn rows(&self) -> impl Iterator<Item = &[Cell]> {
        self.rows.iter().map(Vec::as_slice)
    }
}
pub fn decode(format: ExportFormat, bytes: &[u8]) -> Result<Input> {
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(Problem::new("The selected source exceeds 32 MiB."));
    }
    match format {
        ExportFormat::Csv | ExportFormat::SpreadsheetCsv => csv::decode(bytes, format),
        ExportFormat::Json => json::decode(bytes),
        ExportFormat::Parquet => Err(Problem::new("Choose the local Parquet file again.")),
    }
}

#[cfg(feature = "parquet")]
pub fn decode_parquet(path: &Path, private_state: &Path, bytes: &[u8]) -> Result<Input> {
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(Problem::new("The selected source exceeds 32 MiB."));
    }
    let mut input = None;
    let result =
        datastratum_duckdb::read_import_parquet(path, private_state, bytes, |columns, row| {
            let table = match &mut input {
                Some(t) => t,
                None => input.insert(Input::new(
                    ExportFormat::Parquet,
                    columns
                        .iter()
                        .map(|c| SourceField {
                            name: c.name.clone(),
                            native_type: c.native_type.clone(),
                        })
                        .collect(),
                )?),
            };
            if let Some(row) = row {
                let cells = row
                    .into_iter()
                    .map(|cell| match cell {
                        Value::Null => Cell::Null,
                        Value::Text(s) | Value::Int64(s) | Value::Decimal(s) => Cell::Text(s),
                        _ => Cell::Unsupported,
                    })
                    .collect();
                table.push(cells)?;
            }
            Ok::<_, Problem>(())
        })
        .map_err(|e| Problem::new(&e.to_string()))?;
    result?;
    input.ok_or_else(|| Problem::new("The selected Parquet file has no readable schema."))
}
