use super::schema::{Column, Kind, decimal_parts};
use super::{ExportError, ExportProgress, row_size};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use datastratum_core::{Row, Value};
use parquet::basic::{LogicalType, Repetition, TimeUnit, Type as Physical};
use parquet::data_type::{
    BoolType, ByteArray, ByteArrayType, DataType, DoubleType, FixedLenByteArray,
    FixedLenByteArrayType, FloatType, Int32Type, Int64Type,
};
use parquet::file::properties::{EnabledStatistics, WriterProperties};
use parquet::file::writer::{SerializedColumnWriter, SerializedFileWriter};
use parquet::schema::types::{Type, TypePtr};
use std::fs::File;
use std::sync::Arc;

// A row group is buffered in memory before its columns are encoded, so its
// size is bounded by the in-memory size of its rows rather than by a small row
// count. Narrow rows fill a group with hundreds of thousands of rows; a group
// of wide rows ends sooner. Either way the number of groups, and with it the
// footer metadata the writer keeps for every column chunk until the file is
// finished, grows with the size of the data and not with its row count.
const GROUP_ROWS: usize = 1 << 20;
const GROUP_BYTES: usize = 64 << 20;
// The footer metadata limit: at most this many column chunks (row groups times
// columns), a few hundred bytes each. With full groups this allows well over a
// terabyte of row data, far beyond the earlier limit of 65,536 chunks of 1,024
// rows, which ended a ten-column export near 6.7 million rows.
const MAX_COLUMN_CHUNKS: usize = 1 << 18;

pub struct ParquetWriter {
    file: SerializedFileWriter<File>,
    pending: Vec<Row>,
    pending_bytes: usize,
    rows: u64,
}

impl ParquetWriter {
    pub fn new(file: File, columns: &[Column]) -> Result<Self, ExportError> {
        let fields = columns
            .iter()
            .map(parquet_field)
            .collect::<Result<_, _>>()?;
        let schema = Type::group_type_builder("datastratum")
            .with_fields(fields)
            .build()
            .map_err(|_| ExportError::Parquet)?;
        // Statistics/dictionaries can retain the largest value for every chunk.
        // There is no loss of physical or logical type information without them.
        let properties = WriterProperties::builder()
            .set_dictionary_enabled(false)
            .set_statistics_enabled(EnabledStatistics::None)
            .set_offset_index_disabled(true)
            .set_data_page_size_limit(64 * 1024)
            .build();
        let mut file = SerializedFileWriter::new(file, Arc::new(schema), Arc::new(properties))
            .map_err(|_| ExportError::Parquet)?;
        file.flush().map_err(|_| ExportError::Write)?;
        Ok(Self {
            file,
            pending: Vec::new(),
            pending_bytes: 0,
            rows: 0,
        })
    }

    pub fn progress(&self) -> ExportProgress {
        ExportProgress {
            rows: self.rows,
            bytes: self.file.bytes_written() as u64,
        }
    }

    pub fn write_page(
        &mut self,
        columns: &[Column],
        rows: &[Row],
    ) -> Result<ExportProgress, ExportError> {
        for row in rows {
            let size = row_size(row);
            if !self.pending.is_empty() && size > GROUP_BYTES - self.pending_bytes {
                self.flush_group(columns)?;
            }
            self.pending.push(row.clone());
            self.pending_bytes += size;
            if self.pending.len() == GROUP_ROWS {
                self.flush_group(columns)?;
            }
        }
        Ok(self.progress())
    }

    fn flush_group(&mut self, columns: &[Column]) -> Result<(), ExportError> {
        if self.pending.is_empty() {
            return Ok(());
        }
        // No row count or size estimate reaches the writer before an export
        // starts (a filtered export has none), so the limit is checked as
        // groups are written. With full groups a file holds at least
        // MAX_COLUMN_CHUNKS / columns groups of GROUP_BYTES each.
        let groups = MAX_COLUMN_CHUNKS / columns.len();
        if self.file.flushed_row_groups().len() >= groups {
            return Err(ExportError::ParquetGroups {
                groups,
                rows: self.rows,
            });
        }
        let mut group = self
            .file
            .next_row_group()
            .map_err(|_| ExportError::Parquet)?;
        for (i, column) in columns.iter().enumerate() {
            let mut writer = group
                .next_column()
                .map_err(|_| ExportError::Parquet)?
                .ok_or(ExportError::Parquet)?;
            let levels = column.nullable.then(|| {
                self.pending
                    .iter()
                    .map(|row| {
                        if matches!(row[i], Value::Null) {
                            0_i16
                        } else {
                            1
                        }
                    })
                    .collect::<Vec<_>>()
            });
            encode(&mut writer, column, &self.pending, i, levels.as_deref())?;
            writer.close().map_err(|_| ExportError::Parquet)?;
        }
        let meta = group.close().map_err(|_| ExportError::Parquet)?;
        let count = u64::try_from(meta.num_rows()).map_err(|_| ExportError::Parquet)?;
        if count != self.pending.len() as u64 {
            return Err(ExportError::Parquet);
        }
        self.file.flush().map_err(|_| ExportError::Write)?;
        self.rows = self.rows.checked_add(count).ok_or(ExportError::Limit)?;
        self.pending.clear();
        self.pending_bytes = 0;
        Ok(())
    }

    pub fn finish(mut self, columns: &[Column]) -> Result<ExportProgress, ExportError> {
        self.flush_group(columns)?;
        self.file.finish().map_err(|_| ExportError::Parquet)?;
        self.file
            .inner()
            .sync_all()
            .map_err(|_| ExportError::Write)?;
        Ok(self.progress())
    }
}

fn parquet_field(column: &Column) -> Result<TypePtr, ExportError> {
    use Kind::*;
    let (physical, logical) = match column.kind {
        Bool => (Physical::BOOLEAN, None),
        Int16 => (Physical::INT32, Some(LogicalType::integer(16, true))),
        Int32 => (Physical::INT32, None),
        Int64 => (Physical::INT64, None),
        Oid => (Physical::INT32, Some(LogicalType::integer(32, false))),
        Float32 => (Physical::FLOAT, None),
        Float64 => (Physical::DOUBLE, None),
        Numeric(Some((p, s))) => (
            if p <= 18 {
                Physical::INT64
            } else {
                Physical::FIXED_LEN_BYTE_ARRAY
            },
            Some(LogicalType::decimal(i32::from(s), i32::from(p))),
        ),
        Text => (Physical::BYTE_ARRAY, Some(LogicalType::String)),
        Bytes => (Physical::BYTE_ARRAY, None),
        Uuid => (Physical::FIXED_LEN_BYTE_ARRAY, Some(LogicalType::Uuid)),
        Json => (Physical::BYTE_ARRAY, Some(LogicalType::Json)),
        Date => (Physical::INT32, Some(LogicalType::Date)),
        Time => (
            Physical::INT64,
            Some(LogicalType::time(false, TimeUnit::MICROS)),
        ),
        Timestamp | TimestampTz => (
            Physical::INT64,
            Some(LogicalType::timestamp(
                column.kind == TimestampTz,
                TimeUnit::MICROS,
            )),
        ),
        Numeric(None) | QueryValue => return Err(column.invalid()),
    };
    // Names are supplied through the typed builder. Punctuation and whitespace
    // remain part of one field and cannot be parsed as Parquet schema syntax.
    let mut field = Type::primitive_type_builder(&column.name, physical)
        .with_logical_type(logical)
        .with_repetition(if column.nullable {
            Repetition::OPTIONAL
        } else {
            Repetition::REQUIRED
        });
    if physical == Physical::FIXED_LEN_BYTE_ARRAY {
        field = field.with_length(16);
    }
    if let Numeric(Some((p, s))) = column.kind {
        field = field.with_precision(i32::from(p)).with_scale(i32::from(s));
    }
    field
        .build()
        .map(Arc::new)
        .map_err(|_| ExportError::Parquet)
}

fn write_column<T: DataType>(
    writer: &mut SerializedColumnWriter<'_>,
    column: &Column,
    rows: &[Row],
    index: usize,
    levels: Option<&[i16]>,
    convert: impl Fn(&Value) -> Option<T::T>,
) -> Result<(), ExportError> {
    let mut values = Vec::with_capacity(rows.len());
    for row in rows {
        if !matches!(row[index], Value::Null) {
            values.push(convert(&row[index]).ok_or_else(|| column.invalid())?);
        }
    }
    let written = writer
        .typed::<T>()
        .write_batch(&values, levels, None)
        .map_err(|_| ExportError::Parquet)?;
    if written != values.len() {
        return Err(ExportError::Parquet);
    }
    Ok(())
}

fn lexeme(value: &Value) -> Option<&str> {
    match value {
        Value::Int64(s)
        | Value::UInt64(s)
        | Value::Decimal(s)
        | Value::Float(s)
        | Value::Temporal(s)
        | Value::Uuid(s)
        | Value::Json(s)
        | Value::Text(s) => Some(s),
        _ => None,
    }
}

fn encode(
    writer: &mut SerializedColumnWriter<'_>,
    column: &Column,
    rows: &[Row],
    i: usize,
    levels: Option<&[i16]>,
) -> Result<(), ExportError> {
    macro_rules! write_as {
        ($physical:ty,$convert:expr) => {
            write_column::<$physical>(writer, column, rows, i, levels, $convert)
        };
    }
    use Kind::*;
    match column.kind {
        Bool => write_as!(BoolType, |v| if let Value::Bool(b) = v {
            Some(*b)
        } else {
            None
        }),
        Int16 | Int32 => write_as!(Int32Type, |v| lexeme(v)?.parse().ok()),
        Int64 => write_as!(Int64Type, |v| lexeme(v)?.parse().ok()),
        Oid => write_as!(Int32Type, |v| Some(lexeme(v)?.parse::<u32>().ok()? as i32)),
        Float32 => write_as!(FloatType, |v| lexeme(v)?.parse().ok()),
        Float64 => write_as!(DoubleType, |v| lexeme(v)?.parse().ok()),
        Numeric(Some((p, s))) if p <= 18 => {
            write_as!(Int64Type, |v| i64::try_from(unscaled(lexeme(v)?, p, s)?)
                .ok())
        }
        Numeric(Some((p, s))) => write_as!(FixedLenByteArrayType, |v| Some(
            FixedLenByteArray::from(unscaled(lexeme(v)?, p, s)?.to_be_bytes().to_vec())
        )),
        Numeric(None) | QueryValue => Err(column.invalid()),
        Text | Json => write_as!(ByteArrayType, |v| Some(ByteArray::from(
            lexeme(v)?.as_bytes().to_vec()
        ))),
        Bytes => write_as!(ByteArrayType, |v| if let Value::Bytes(b) = v {
            Some(ByteArray::from(b.clone()))
        } else {
            None
        }),
        Uuid => write_as!(FixedLenByteArrayType, |v| Some(FixedLenByteArray::from(
            uuid::Uuid::parse_str(lexeme(v)?).ok()?.as_bytes().to_vec()
        ))),
        Date => write_as!(Int32Type, |v| {
            let day = NaiveDate::parse_from_str(lexeme(v)?, "%Y-%m-%d").ok()?;
            i32::try_from((day - chrono::DateTime::UNIX_EPOCH.date_naive()).num_days()).ok()
        }),
        Time => write_as!(Int64Type, |v| {
            let s = lexeme(v)?;
            let time = NaiveTime::parse_from_str(s, "%H:%M:%S%.f").ok()?;
            if !exact_micros(s, time.nanosecond()) {
                return None;
            }
            Some(
                i64::from(time.num_seconds_from_midnight()) * 1_000_000
                    + i64::from(time.nanosecond() / 1000),
            )
        }),
        Timestamp | TimestampTz => write_as!(Int64Type, |v| {
            let s = lexeme(v)?;
            let local = if column.kind == TimestampTz {
                s.strip_suffix('Z')?
            } else {
                s
            };
            let t = NaiveDateTime::parse_from_str(local, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
            if !exact_micros(local, t.nanosecond()) {
                return None;
            }
            Some(t.and_utc().timestamp_micros())
        }),
    }
}

fn exact_micros(s: &str, nanos: u32) -> bool {
    nanos < 1_000_000_000
        && nanos.is_multiple_of(1000)
        && s.rsplit_once('.').is_none_or(|(_, f)| f.len() <= 6)
}

fn unscaled(s: &str, precision: u8, scale: u8) -> Option<i128> {
    let (negative, integer, fraction) = decimal_parts(s)?;
    let integer = integer.trim_start_matches('0');
    if fraction.len() > usize::from(scale)
        || integer.len() + usize::from(scale) > usize::from(precision)
    {
        return None;
    }
    let mut number = 0_i128;
    for digit in integer.bytes().chain(fraction.bytes()) {
        number = number
            .checked_mul(10)?
            .checked_add(i128::from(digit - b'0'))?;
    }
    for _ in fraction.len()..usize::from(scale) {
        number = number.checked_mul(10)?;
    }
    Some(if negative { -number } else { number })
}
