//! Native streaming export. The job owns the open, empty private file and decides
//! whether to publish after finish succeeds. Errors never contain cell contents.
//!
//! CSV uses PostgreSQL-compatible hex text for bytea and quotes empty text.
//! JSON keeps bigint, numeric and native JSON documents as strings. This
//! retains decimal scale, duplicate document keys and the distinction between
//! SQL NULL and a JSON document containing null. Non-finite floats use strings.
//! Parquet supports declared decimal precision through 38 with nonnegative
//! scale no greater than precision. UUID, bytea and microsecond timestamps
//! retain their native representations. Unsupported OIDs or unrepresentable
//! values fail the export. Query results refuse native payloads that have no
//! text form, because their hex would read as bytea. Successful completion synchronizes the private file.
mod schema;
mod text;
mod typed;

use datastratum_core::{ExportFormat, Row, Value};
use schema::Column;
use std::fs::File;
use std::io::Seek;
use thiserror::Error;

pub const MAX_PAGE_ROWS: usize = 4096;
pub const MAX_PAGE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ROW_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_QUERY_CHUNK_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct ExportColumn {
    pub name: String,
    pub type_oid: u32,
    /// Original PostgreSQL pg_attribute.atttypmod, including the varlena header.
    pub type_modifier: i32,
    pub nullable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportProgress {
    pub rows: u64,
    pub bytes: u64,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ExportError {
    #[error("The export needs a new, empty regular file.")]
    Destination,
    #[error("The export requires distinct, nonempty column names and a supported column count.")]
    Schema,
    #[error("The query returned an unsupported number of columns or column heading.")]
    QuerySchema,
    #[error("JSON needs unique column headings. Choose CSV to preserve duplicate headings.")]
    DuplicateHeadings,
    #[error("This query result has no lossless declared schema for Parquet.")]
    ResultParquet,
    #[error(
        "Column {column} has PostgreSQL type OID {oid} without a lossless mapping to this format."
    )]
    Unsupported { column: usize, oid: u32 },
    #[error(
        "These result columns have no exact text form in this export: {columns}. Cast them to text in the query to export them."
    )]
    NoExactText { columns: String },
    #[error("A row does not match the captured export columns.")]
    RowShape,
    #[error("A value in column {column} cannot be represented with its selected export type.")]
    Value { column: usize },
    #[error("The export page, row or Parquet metadata exceeds the writer's size limit.")]
    Limit,
    #[error(
        "The Parquet file reached its limit of {groups} row groups for this many columns after {rows} rows. Export as CSV or JSON, or export fewer columns or rows per file."
    )]
    ParquetGroups { groups: usize, rows: u64 },
    #[error("The private export file could not be written.")]
    Write,
    #[error("The Parquet encoder could not complete the private file.")]
    Parquet,
    #[error("A previous write failed. This export cannot be published.")]
    Failed,
}

pub fn validate_schema(format: ExportFormat, columns: &[ExportColumn]) -> Result<(), ExportError> {
    schema::plan(format, columns).map(|_| ())
}

pub fn validate_query_schema(
    format: ExportFormat,
    columns: &[datastratum_core::Column],
) -> Result<(), ExportError> {
    schema::query_plan(format, columns).map(|_| ())
}

enum Output {
    Text(text::TextWriter),
    Parquet(Box<typed::ParquetWriter>),
}

pub struct ExportWriter {
    columns: Vec<Column>,
    output: Option<Output>,
    progress: ExportProgress,
    row_limit: usize,
    page_limit: usize,
}

impl ExportWriter {
    pub fn new(
        file: File,
        format: ExportFormat,
        columns: Vec<ExportColumn>,
    ) -> Result<Self, ExportError> {
        let columns = schema::plan(format, &columns)?;
        Self::open(file, format, columns, MAX_ROW_BYTES, MAX_PAGE_BYTES)
    }

    pub fn from_query(
        file: File,
        format: ExportFormat,
        columns: &[datastratum_core::Column],
    ) -> Result<Self, ExportError> {
        let columns = schema::query_plan(format, columns)?;
        Self::open(
            file,
            format,
            columns,
            MAX_QUERY_CHUNK_BYTES,
            MAX_QUERY_CHUNK_BYTES,
        )
    }

    fn open(
        mut file: File,
        format: ExportFormat,
        columns: Vec<Column>,
        row_limit: usize,
        page_limit: usize,
    ) -> Result<Self, ExportError> {
        let metadata = file.metadata().map_err(|_| ExportError::Destination)?;
        if !metadata.is_file()
            || metadata.len() != 0
            || file
                .stream_position()
                .map_err(|_| ExportError::Destination)?
                != 0
        {
            return Err(ExportError::Destination);
        }
        let (output, progress) = match format {
            ExportFormat::Parquet => {
                let writer = typed::ParquetWriter::new(file, &columns)?;
                let progress = writer.progress();
                (Output::Parquet(Box::new(writer)), progress)
            }
            ExportFormat::Csv | ExportFormat::SpreadsheetCsv | ExportFormat::Json => {
                let writer = text::TextWriter::new(file, format, &columns)?;
                let progress = writer.progress()?;
                (Output::Text(writer), progress)
            }
        };
        Ok(Self {
            columns,
            output: Some(output),
            progress,
            row_limit,
            page_limit,
        })
    }

    /// Flushed rows and actual file bytes. A pending Parquet group contributes
    /// only after it is written. The final count includes all delimiters/footer.
    pub fn progress(&self) -> ExportProgress {
        self.progress
    }

    pub fn write_page(&mut self, rows: &[Row]) -> Result<ExportProgress, ExportError> {
        let mut output = self.output.take().ok_or(ExportError::Failed)?;
        if rows.len() > MAX_PAGE_ROWS {
            return Err(ExportError::Limit);
        }
        let mut page_bytes = 0;
        for row in rows {
            if row.len() != self.columns.len() {
                return Err(ExportError::RowShape);
            }
            let size = row_size(row);
            if size > self.row_limit || size > self.page_limit - page_bytes {
                return Err(ExportError::Limit);
            }
            page_bytes += size;
            for (column, value) in self.columns.iter().zip(row) {
                column.check(value)?;
            }
        }
        let confirmed = match &mut output {
            Output::Text(writer) => writer.write_page(&self.columns, rows)?,
            Output::Parquet(writer) => writer.write_page(&self.columns, rows)?,
        };
        self.output = Some(output);
        self.progress = confirmed;
        Ok(confirmed)
    }

    pub fn finish(mut self) -> Result<ExportProgress, ExportError> {
        match self.output.take().ok_or(ExportError::Failed)? {
            Output::Text(writer) => writer.finish(),
            Output::Parquet(writer) => writer.finish(&self.columns),
        }
    }
}

fn row_size(row: &Row) -> usize {
    row.iter().fold(std::mem::size_of::<Row>(), |total, value| {
        use Value::*;
        let data = match value {
            Null | Bool(_) => 0,
            Text(s) | Int64(s) | UInt64(s) | Float(s) | Decimal(s) | Temporal(s) | Uuid(s)
            | Json(s) | NativeText(s) => s.len(),
            Bytes(b) | NativeBinary(b) => b.len(),
        };
        total
            .saturating_add(std::mem::size_of::<Value>())
            .saturating_add(data)
    })
}
