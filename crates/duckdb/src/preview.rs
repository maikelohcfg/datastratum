use crate::{Column, Engine, Kind, Preview, Result, Table, Value, identifier, literal};

const COLUMNS: usize = 64;
pub(super) const COLUMN_NAME_BYTES: usize = 4096;
const ROWS: usize = 25;
const BYTES: usize = 128 * 1024;
const METADATA_BYTES: usize = 64 * 1024;
pub(super) fn parquet(path: &str) -> String {
    format!("system.main.read_parquet({})", literal(path))
}

pub(super) fn parquet_columns(engine: &Engine, path: &str) -> Result<(Vec<Column>, bool)> {
    let from = parquet(path);
    columns(
        engine,
        &format!("SELECT column_name,column_type FROM (DESCRIBE SELECT * FROM {from}) LIMIT 65"),
    )
}
pub(super) fn table_columns(
    engine: &Engine,
    database: &str,
    t: &Table,
) -> Result<(Vec<Column>, bool)> {
    let query=format!("SELECT column_name,data_type,CASE WHEN column_default IS NULL THEN '0' ELSE '1' END, (column_index-1)::VARCHAR FROM system.main.duckdb_columns()
        WHERE database_oid={} AND schema_oid={} AND table_oid={} AND table_name={} AND NOT internal
        ORDER BY column_index LIMIT 65",t.database_id,t.schema_id,t.id,literal(&t.name));
    let (raw, mut limited) = engine.strings(&query, 4, COLUMNS, METADATA_BYTES)?;
    let desc = engine.description(database, &t.name)?;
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
    Uuid,
    Json,
    Blob,
    Native,
}
impl Format {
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
            Self::Temporal => Value::Temporal(value),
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
    capture(engine, from, columns, clipped, limits, false)
}
pub(super) fn query_result(engine: &Engine, query: &str) -> Result<Preview> {
    bounded_query_result(engine, query, 256, 512 * 1024)
}
pub(crate) fn bounded_query_result(
    engine: &Engine,
    query: &str,
    rows: usize,
    total: usize,
) -> Result<Preview> {
    let describe = format!("SELECT column_name, column_type FROM (DESCRIBE {query}) LIMIT 65");
    let (columns, clipped) = columns(engine, &describe)?;
    if clipped {
        return Err(Kind::Limit.into());
    }
    bounded_projection(engine, query, columns, rows, total)
}

/// Capture a generated projection with a schema already known to the caller.
pub(crate) fn bounded_projection(
    engine: &Engine,
    query: &str,
    columns: Vec<Column>,
    rows: usize,
    total: usize,
) -> Result<Preview> {
    capture(
        engine,
        &format!("({query})"),
        columns,
        false,
        Limits {
            rows,
            total,
            row: 128 * 1024,
            cell: 64 * 1024,
        },
        true,
    )
}
fn capture(
    engine: &Engine,
    from: &str,
    columns: Vec<Column>,
    clipped: bool,
    limits: Limits,
    positional: bool,
) -> Result<Preview> {
    let formats: Vec<_> = columns
        .iter()
        .map(|c| Format::parse(&c.native_type))
        .collect::<Result<_>>()?;
    let row_bytes = limits.row;
    let cell_bytes = limits.cell;
    let mut raw = Vec::with_capacity(columns.len());
    let mut sizes = Vec::with_capacity(columns.len());
    let mut kept = Vec::with_capacity(columns.len());
    for (i, (field, format)) in columns.iter().zip(&formats).enumerate() {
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
            _ => (
                format!("CAST({col} AS VARCHAR)"),
                format!("system.main.strlen(CAST({col} AS VARCHAR))"),
            ),
        };
        raw.push(format!("{text} AS v{i}"));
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
    let query = format!(
        "SELECT CASE WHEN total>{row_bytes} THEN '1' ELSE '0' END, {} FROM
        (SELECT {}, ({}) AS total FROM {} AS s{aliases} LIMIT {}) AS captured",
        kept.join(","),
        raw.join(","),
        sizes.join("+"),
        from,
        limits.rows + 1
    );
    let (rows, more) = engine.strings(
        &query,
        columns.len() + 1,
        limits.rows,
        limits.total + limits.rows,
    )?;
    let mut used = 2; // JSON array delimiters.
    let mut preview = Preview {
        columns,
        rows: Vec::with_capacity(rows.len()),
        limited: clipped || more,
    };
    for row in rows {
        let mut cells = row.into_iter();
        if cells.next().flatten().as_deref() != Some("0") {
            preview.limited = true;
            break;
        }
        let values: Vec<_> = formats
            .iter()
            .zip(cells)
            .map(|(&f, v)| f.value(v))
            .collect::<Result<_>>()?;
        let encoded = serde_json::to_vec(&values)
            .map_err(|_| Kind::Unavailable)?
            .len();
        used += encoded + usize::from(!preview.rows.is_empty());
        if encoded > limits.row || used > limits.total {
            preview.limited = true;
            break;
        }
        preview.rows.push(values);
    }
    Ok(preview)
}
