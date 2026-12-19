use crate::{Column, Engine, Kind, Preview, Result, Table, Value, identifier, literal};
use datastratum_core::Row;

pub(super) const COLUMNS: usize = 64;
pub(super) const DATA_CATALOG_COLUMNS: usize = 4096;
pub(super) const COLUMN_NAME_BYTES: usize = 4096;
const ROWS: usize = 25;
const BYTES: usize = 128 * 1024;
const METADATA_BYTES: usize = 64 * 1024;
const QUERY_ROWS: usize = 10_000;
const QUERY_BYTES: usize = 512 * 1024;
const QUERY_ROW_BYTES: usize = 128 * 1024;
const QUERY_CELL_BYTES: usize = 64 * 1024;
const EXPORT_ROW_BYTES: usize = 2 * 1024 * 1024;
const EXPORT_CELL_BYTES: usize = 1024 * 1024;
pub(super) fn parquet(path: &str) -> String {
    format!("system.main.read_parquet({})", literal(path))
}

pub(super) fn parquet_columns(engine: &Engine, path: &str) -> Result<(Vec<Column>, bool)> {
    parquet_columns_bounded(engine, path, COLUMNS)
}
pub(super) fn parquet_columns_bounded(
    engine: &Engine,
    path: &str,
    width: usize,
) -> Result<(Vec<Column>, bool)> {
    let from = parquet(path);
    let query = format!(
        "SELECT column_name,column_type FROM (DESCRIBE SELECT * FROM {from}) LIMIT {}",
        width + 1
    );
    let (raw, limited) = engine.strings(&query, 2, width, metadata_bytes(width))?;
    fields(raw, limited)
}
pub(super) fn table_columns(
    engine: &Engine,
    database: &str,
    t: &Table,
) -> Result<(Vec<Column>, bool)> {
    table_columns_bounded(engine, database, t, COLUMNS)
}
fn metadata_bytes(width: usize) -> usize {
    if width > COLUMNS {
        512 * 1024
    } else {
        METADATA_BYTES
    }
}
pub(super) fn table_columns_bounded(
    engine: &Engine,
    database: &str,
    t: &Table,
    width: usize,
) -> Result<(Vec<Column>, bool)> {
    let query=format!("SELECT column_name,data_type,CASE WHEN column_default IS NULL THEN '0' ELSE '1' END, (column_index-1)::VARCHAR FROM system.main.duckdb_columns()
        WHERE database_oid={} AND schema_oid={} AND table_oid={} AND table_name={} AND NOT internal
        ORDER BY column_index LIMIT {}",t.database_id,t.schema_id,t.id,literal(&t.name),width+1);
    let (raw, mut limited) = engine.strings(&query, 4, width, metadata_bytes(width))?;
    let desc = engine.description(database, &t.schema, &t.name)?;
    let mut stored = Vec::new();
    for mut row in raw {
        let index = row
            .pop()
            .flatten()
            .and_then(|i| i.parse::<u64>().ok())
            .ok_or(Kind::Stale)?;
        // DuckDB reports a catalog expression for DEFAULT and GENERATED alike.
        // Its native description marks only the former as a stored column with a default.
        if row.pop().flatten().as_deref() == Some("1") && !desc.has_default(index)? {
            limited = true;
            continue;
        }
        stored.push(row);
    }
    fields(stored, limited)
}
pub(super) fn columns(engine: &Engine, sql: &str) -> Result<(Vec<Column>, bool)> {
    let (raw, limited) = engine.strings(sql, 2, COLUMNS, METADATA_BYTES)?;
    fields(raw, limited)
}
fn fields(raw: crate::engine::Strings, limited: bool) -> Result<(Vec<Column>, bool)> {
    let mut fields = Vec::with_capacity(raw.len());
    for row in raw {
        let mut it = row.into_iter();
        let name = it.next().flatten().ok_or(Kind::Invalid)?;
        let native_type = it.next().flatten().ok_or(Kind::Invalid)?;
        if name.is_empty()
            || name.len() > COLUMN_NAME_BYTES
            || native_type.len() > 4096
            || name.contains('\0')
        {
            return Err(Kind::Limit.into());
        }
        fields.push(Column { name, native_type });
    }
    if fields.is_empty() {
        return Err(if limited { Kind::Limit } else { Kind::Stale }.into());
    }
    Ok((fields, limited))
}

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Bool,
    Int,
    UInt,
    Decimal,
    Float,
    Text,
    Temporal,
    /// A TIMESTAMPTZ rendered in UTC. Transfers use it so the text does not
    /// depend on the host time zone or its historical offsets.
    Instant,
    Uuid,
    Json,
    Blob,
    Native,
}
impl Format {
    pub(crate) fn movement(ty: &str) -> Result<Self> {
        if ty == "TIMESTAMP WITH TIME ZONE" {
            Ok(Self::Instant)
        } else {
            Self::parse(ty)
        }
    }
    pub(crate) fn parse(ty: &str) -> Result<Self> {
        Ok(match ty {
            "BOOLEAN" => Self::Bool,
            "TINYINT" | "SMALLINT" | "INTEGER" | "BIGINT" => Self::Int,
            "UTINYINT" | "USMALLINT" | "UINTEGER" | "UBIGINT" => Self::UInt,
            "FLOAT" | "DOUBLE" => Self::Float,
            "VARCHAR" => Self::Text,
            "TIMESTAMP"
            | "TIME"
            | "DATE"
            | "TIMESTAMP_S"
            | "TIMESTAMP_MS"
            | "TIMESTAMP_NS"
            | "TIME_NS"
            | "TIMESTAMP WITH TIME ZONE"
            | "TIME WITH TIME ZONE"
            | "INTERVAL" => Self::Temporal,
            "JSON" => Self::Json,
            "UUID" => Self::Uuid,
            "BLOB" => Self::Blob,
            "HUGEINT" | "UHUGEINT" | "BIGNUM" | "BIT" => Self::Native,
            v if v.starts_with("DECIMAL(") && v.ends_with(')') => Self::Decimal,
            v if v.starts_with("ENUM(") && v.ends_with(')') => Self::Native,
            // Nested values have no lossless core wire representation in this preview.
            _ => return Err(Kind::Limit.into()),
        })
    }
    pub(crate) fn value(self, native: Option<String>) -> Result<Value> {
        let Some(value) = native else {
            return Ok(Value::Null);
        };
        Ok(match self {
            Self::Bool => Value::Bool(match value.as_str() {
                "true" => true,
                "false" => false,
                _ => return Err(Kind::Invalid.into()),
            }),
            Self::Int => Value::Int64(value),
            Self::UInt => Value::UInt64(value),
            Self::Decimal => Value::Decimal(value),
            Self::Float => Value::Float(value),
            Self::Text => Value::Text(value),
            Self::Temporal | Self::Instant => Value::Temporal(value),
            Self::Uuid => Value::Uuid(value),
            Self::Json => Value::Json(value),
            Self::Native => Value::NativeText(value),
            Self::Blob => {
                let pairs = value.as_bytes().chunks_exact(2);
                if !pairs.remainder().is_empty() {
                    return Err(Kind::Invalid.into());
                }
                let bytes = pairs
                    .map(|p| {
                        std::str::from_utf8(p)
                            .ok()
                            .and_then(|n| u8::from_str_radix(n, 16).ok())
                            .ok_or(Kind::Invalid)
                    })
                    .collect::<std::result::Result<_, _>>()?;
                Value::Bytes(bytes)
            }
        })
    }
}
struct Limits {
    rows: usize,
    total: usize,
    row: usize,
    cell: usize,
}

pub(super) fn sample(
    engine: &Engine,
    from: &str,
    columns: Vec<Column>,
    clipped: bool,
) -> Result<Preview> {
    let limits = Limits {
        rows: ROWS,
        total: BYTES,
        row: BYTES,
        cell: BYTES,
    };
    capture(engine, from, columns, clipped, limits, false, &[], false)
}
pub(super) fn query_result(engine: &Engine, query: &str) -> Result<Preview> {
    bounded_query_result(engine, query, QUERY_ROWS, QUERY_BYTES)
}
pub(crate) fn bounded_query_result(
    engine: &Engine,
    query: &str,
    rows: usize,
    total: usize,
) -> Result<Preview> {
    bounded_projection(engine, query, query_columns(engine, query)?, rows, total)
}

fn query_columns(engine: &Engine, query: &str) -> Result<Vec<Column>> {
    let describe = format!("SELECT column_name, column_type FROM (DESCRIBE {query}) LIMIT 65");
    let (columns, clipped) = columns(engine, &describe)?;
    if clipped {
        return Err(Kind::Limit.into());
    }
    Ok(columns)
}

/// Capture a generated projection with a schema already known to the caller.
pub(crate) fn bounded_projection(
    engine: &Engine,
    query: &str,
    columns: Vec<Column>,
    rows: usize,
    total: usize,
) -> Result<Preview> {
    bounded_projection_with(engine, query, columns, rows, total, &[])
}

pub(crate) fn bounded_projection_with(
    engine: &Engine,
    query: &str,
    columns: Vec<Column>,
    rows: usize,
    total: usize,
    bindings: &[Value],
) -> Result<Preview> {
    capture(
        engine,
        &format!("({query})"),
        columns,
        false,
        Limits {
            rows,
            total,
            row: QUERY_ROW_BYTES,
            cell: QUERY_CELL_BYTES,
        },
        true,
        bindings,
        false,
    )
}

pub(super) fn bounded_grid_projection(
    engine: &Engine,
    query: &str,
    columns: Vec<Column>,
    rows: usize,
    total: usize,
    bindings: &[Value],
) -> Result<Preview> {
    if columns.len() <= COLUMNS {
        return bounded_projection_with(engine, query, columns, rows, total, bindings);
    }

    let formats = formats(&columns, false)?;
    let aliases = (0..columns.len())
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>();
    let values = aliases
        .iter()
        .zip(&formats)
        .map(|(name, format)| {
            if matches!(format, Format::Blob) {
                // Avoid expanding oversized blobs. '!' cannot be a hex value.
                format!(
                    "CASE WHEN system.main.octet_length(s.{name})>{} THEN '!' ELSE system.main.hex(s.{name}) END",
                    QUERY_CELL_BYTES / 2
                )
            } else {
                format!("CAST(s.{name} AS VARCHAR)")
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    // The usual per-column row guard allocates too many native expression vectors
    // for a wide projection. Stream the values with the same byte bounds instead.
    let sql = format!(
        "SELECT {values} FROM ({query}) s({}) LIMIT {}",
        aliases.join(","),
        rows + 1
    );
    let (raw, limited) = engine.bound_strings(&sql, bindings, columns.len(), rows, total)?;
    let mut page = Preview {
        columns,
        rows: Vec::with_capacity(raw.len()),
        limited,
        oversized: false,
    };
    let mut used = 2;
    for row in raw {
        if formats.iter().zip(&row).any(|(format, cell)| {
            cell.as_ref().is_some_and(|cell| {
                cell.len() > QUERY_CELL_BYTES || matches!(format, Format::Blob) && cell == "!"
            })
        }) || row.iter().flatten().map(String::len).sum::<usize>() > QUERY_ROW_BYTES
        {
            page.limited = true;
            page.oversized = true;
            break;
        }
        let decoded = formats
            .iter()
            .zip(row)
            .map(|(&format, cell)| format.value(cell))
            .collect::<Result<_>>()?;
        if !retain(&mut page, decoded, &mut used, QUERY_ROW_BYTES, total)? {
            break;
        }
    }
    Ok(page)
}

#[allow(clippy::too_many_arguments)]
fn capture(
    engine: &Engine,
    from: &str,
    columns: Vec<Column>,
    clipped: bool,
    limits: Limits,
    positional: bool,
    bindings: &[Value],
    movement: bool,
) -> Result<Preview> {
    let formats = formats(&columns, movement)?;
    let query = projection(
        from,
        &columns,
        &formats,
        (limits.row, limits.cell),
        positional,
        Some(limits.rows + 1),
        false,
    );
    let (rows, more) = engine.bound_strings(
        &query,
        bindings,
        columns.len() + 1,
        limits.rows,
        limits.total + limits.rows,
    )?;
    let mut used = 2; // JSON array delimiters.
    let mut preview = Preview {
        columns,
        rows: Vec::with_capacity(rows.len()),
        limited: clipped || more,
        oversized: false,
    };
    for row in rows {
        let mut cells = row.into_iter();
        if cells.next().flatten().as_deref() != Some("0") {
            preview.limited = true;
            preview.oversized = true;
            break;
        }
        let values: Vec<_> = formats
            .iter()
            .zip(cells)
            .map(|(&f, v)| f.value(v))
            .collect::<Result<_>>()?;
        if !retain(&mut preview, values, &mut used, limits.row, limits.total)? {
            break;
        }
    }
    Ok(preview)
}

fn formats(columns: &[Column], movement: bool) -> Result<Vec<Format>> {
    columns
        .iter()
        .map(|c| {
            if movement {
                Format::movement(&c.native_type)
            } else {
                Format::parse(&c.native_type)
            }
        })
        .collect()
}

/// The exact UTC text of a TIMESTAMPTZ column, independent of the session's
/// time zone. Infinite values keep their native spelling.
pub(super) fn utc_text(column: &str) -> String {
    format!(
        "CASE WHEN system.main.isfinite({column}) THEN CAST(system.main.timezone('UTC', {column}) AS VARCHAR) || 'Z' ELSE CAST({column} AS VARCHAR) END"
    )
}

pub(super) fn stream_movement(
    engine: &Engine,
    from: &str,
    columns: &[Column],
    mut send: impl FnMut(Row) -> Result<()>,
    mut on_limit: impl FnMut(super::movement::StreamError),
) -> Result<()> {
    let formats = formats(columns, true)?;
    let sql = projection(
        from,
        columns,
        &formats,
        (EXPORT_ROW_BYTES, EXPORT_CELL_BYTES),
        false,
        None,
        true,
    );
    engine.stream_strings(&sql, formats.len() + 1, |row| {
        let mut cells = row.into_iter();
        let marker = cells.next().flatten();
        if marker != Some("0") {
            if marker == Some("-1") {
                on_limit(super::movement::StreamError::RowBytes(EXPORT_ROW_BYTES));
            } else if let Some(index) = marker
                .and_then(|value| value.parse::<usize>().ok())
                .and_then(|value| value.checked_sub(1))
                .filter(|&i| i < columns.len())
            {
                let bytes = if matches!(formats[index], Format::Blob) {
                    EXPORT_CELL_BYTES / 2
                } else {
                    EXPORT_CELL_BYTES
                };
                on_limit(super::movement::StreamError::Cell {
                    column: columns[index].name.clone(),
                    bytes,
                });
            }
            return Err(Kind::Limit.into());
        }
        let decoded = formats
            .iter()
            .zip(cells)
            .map(|(&format, text)| format.value(text.map(str::to_owned)))
            .collect::<Result<Row>>()?;
        send(decoded)
    })
}

pub(super) fn movement_lookup(
    engine: &Engine,
    query: &str,
    columns: Vec<Column>,
    bindings: &[Value],
) -> Result<Option<Row>> {
    let result = capture(
        engine,
        &format!("({query})"),
        columns,
        false,
        Limits {
            rows: 2,
            total: 8 * 1024 * 1024,
            row: 8 * 1024 * 1024,
            cell: EXPORT_CELL_BYTES,
        },
        true,
        bindings,
        true,
    )?;
    if result.limited || result.rows.len() > 1 {
        return Err(Kind::Limit.into());
    }
    Ok(result.rows.into_iter().next())
}

fn projection(
    from: &str,
    columns: &[Column],
    formats: &[Format],
    (row_bytes, cell_bytes): (usize, usize),
    positional: bool,
    limit: Option<usize>,
    report_cell: bool,
) -> String {
    let mut raw = Vec::with_capacity(columns.len());
    let mut sizes = Vec::with_capacity(columns.len());
    let mut kept = Vec::with_capacity(columns.len());
    let mut exceeded_cell = Vec::new();
    for (i, (field, format)) in columns.iter().zip(formats).enumerate() {
        let col = if positional {
            format!("s.c{i}")
        } else {
            format!("s.{}", identifier(&field.name))
        };
        let (text, len) = match format {
            Format::Blob => (
                format!(
                    "CASE WHEN system.main.octet_length({col})<={} THEN system.main.hex({col}) END",
                    cell_bytes / 2
                ),
                format!("2*system.main.octet_length({col})"),
            ),
            Format::Instant => {
                let text = utc_text(&col);
                let len = format!("system.main.strlen({text})");
                (text, len)
            }
            _ => (
                format!("CAST({col} AS VARCHAR)"),
                format!("system.main.strlen(CAST({col} AS VARCHAR))"),
            ),
        };
        raw.push(format!("{text} AS v{i}"));
        if report_cell {
            exceeded_cell.push(format!("WHEN {len}>{cell_bytes} THEN {}", i + 1));
        }
        if cell_bytes == row_bytes {
            sizes.push(format!("coalesce({len},0)::BIGINT"));
        } else {
            // A single over-budget cell discards the whole row, preserving its position.
            sizes.push(format!(
                "CASE WHEN {len}>{cell_bytes} THEN {} ELSE coalesce({len},0)::BIGINT END",
                row_bytes + 1
            ));
        }
        kept.push(format!("CASE WHEN total<={row_bytes} THEN v{i} END"));
    }
    // Emit a bounded row even for oversized source values. The extra row detects a truncated sample.
    let aliases = if positional {
        format!(
            "({})",
            (0..columns.len())
                .map(|i| format!("c{i}"))
                .collect::<Vec<_>>()
                .join(",")
        )
    } else {
        String::new()
    };
    let limit = limit.map_or_else(String::new, |rows| format!(" LIMIT {rows}"));
    let (marker, diagnostic) = if report_cell {
        (
            "CAST(exceeded_cell AS VARCHAR)",
            format!(
                ", CASE {} ELSE -1 END AS exceeded_cell",
                exceeded_cell.join(" ")
            ),
        )
    } else {
        ("'1'", String::new())
    };
    format!(
        "SELECT CASE WHEN total>{row_bytes} THEN {marker} ELSE '0' END, {} FROM
        (SELECT {}, ({}) AS total{diagnostic} FROM {} AS s{aliases}{limit}) AS captured",
        kept.join(","),
        raw.join(","),
        sizes.join("+"),
        from,
    )
}

fn retain(
    preview: &mut Preview,
    row: Row,
    used: &mut usize,
    row_limit: usize,
    total_limit: usize,
) -> Result<bool> {
    let size = serde_json::to_vec(&row)
        .map_err(|_| Kind::Unavailable)?
        .len();
    *used += size + usize::from(!preview.rows.is_empty());
    if size > row_limit || *used > total_limit {
        preview.limited = true;
        preview.oversized |= size > row_limit;
        return Ok(false);
    }
    preview.rows.push(row);
    Ok(true)
}

pub(super) fn stream_query(
    engine: &Engine,
    query: &str,
    callback: &mut super::editor::Stream<'_>,
    retain_preview: bool,
    dispatch: impl FnOnce() -> std::result::Result<(), super::editor::QueryError>,
) -> std::result::Result<super::editor::StreamOutcome, super::editor::QueryError> {
    use super::editor::{QueryError, StreamEvent, StreamOutcome};
    let columns = query_columns(engine, query).map_err(QueryError::native)?;
    let formats = formats(&columns, false).map_err(QueryError::native)?;
    let query = projection(
        &format!("({query})"),
        &columns,
        &formats,
        (EXPORT_ROW_BYTES, EXPORT_CELL_BYTES),
        true,
        None,
        false,
    );
    if let Err(error) = callback(StreamEvent::Columns(&columns)) {
        return Ok(StreamOutcome {
            preview: None,
            export_error: Some(error),
        });
    }
    dispatch()?;
    let mut preview = Preview {
        columns,
        rows: Vec::new(),
        limited: false,
        oversized: false,
    };
    let mut export_error = None;
    let mut used = 2;
    engine
        .stream_strings(&query, formats.len() + 1, |row| {
            let mut cells = row.into_iter();
            if cells.next().flatten() != Some("0") {
                preview.limited = true;
                export_error
                    .get_or_insert_with(|| "A DuckDB row exceeds the export size limit.".into());
                return Ok(());
            }
            if (!retain_preview || preview.limited) && export_error.is_some() {
                return Ok(());
            }
            let retain_row = retain_preview
                && !preview.limited
                && preview.rows.len() < QUERY_ROWS
                && cells
                    .clone()
                    .flatten()
                    .all(|text| text.len() <= QUERY_CELL_BYTES);
            let decoded: Row = formats
                .iter()
                .zip(cells)
                .map(|(&format, text)| format.value(text.map(str::to_owned)))
                .collect::<Result<_>>()?;
            if retain_row {
                retain(
                    &mut preview,
                    decoded.clone(),
                    &mut used,
                    QUERY_ROW_BYTES,
                    QUERY_BYTES,
                )?;
            } else if retain_preview {
                preview.limited = true;
            }
            if export_error.is_none()
                && let Err(error) = callback(StreamEvent::Row(decoded))
            {
                export_error = Some(error);
            }
            Ok(())
        })
        .map_err(QueryError::native)?;
    Ok(StreamOutcome {
        preview: Some(preview),
        export_error,
    })
}
