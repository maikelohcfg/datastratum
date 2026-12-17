use super::{ExportColumn, ExportError};
use datastratum_core::{ExportFormat, Value};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    QueryValue,
    Bool,
    Int16,
    Int32,
    Int64,
    Oid,
    Float32,
    Float64,
    Numeric(Option<(u8, u8)>),
    Text,
    Bytes,
    Uuid,
    Json,
    Date,
    Time,
    Timestamp,
    TimestampTz,
}

pub fn query_plan(
    format: ExportFormat,
    columns: &[datastratum_core::Column],
) -> Result<Vec<Column>, ExportError> {
    if format == ExportFormat::Parquet {
        return Err(ExportError::ResultParquet);
    }
    if columns.is_empty() || columns.len() > 1600 {
        return Err(ExportError::QuerySchema);
    }
    let mut names = HashSet::with_capacity(columns.len());
    columns
        .iter()
        .enumerate()
        .map(|(i, column)| {
            if column.name.len() > 1024 || column.name.contains('\0') {
                return Err(ExportError::QuerySchema);
            }
            if format == ExportFormat::Json && !names.insert(column.name.as_str()) {
                return Err(ExportError::DuplicateHeadings);
            }
            Ok(Column {
                name: column.name.clone(),
                native_type: column.native_type.clone(),
                kind: Kind::QueryValue,
                nullable: true,
                ordinal: i + 1,
            })
        })
        .collect()
}

pub struct Column {
    pub name: String,
    /// The engine's type name for query results. Table plans use type OIDs.
    pub native_type: String,
    pub kind: Kind,
    pub nullable: bool,
    pub ordinal: usize,
}

pub fn plan(format: ExportFormat, columns: &[ExportColumn]) -> Result<Vec<Column>, ExportError> {
    if columns.is_empty() || columns.len() > 1600 {
        return Err(ExportError::Schema);
    }
    let mut names = HashSet::with_capacity(columns.len());
    columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if c.name.is_empty()
                || c.name.len() > 1024
                || c.name.contains('\0')
                || !names.insert(c.name.as_str())
            {
                return Err(ExportError::Schema);
            }
            let unsupported = || ExportError::Unsupported {
                column: i + 1,
                oid: c.type_oid,
            };
            let kind = match c.type_oid {
                16 => Kind::Bool,
                17 => Kind::Bytes,
                19 | 25 | 1042 | 1043 => Kind::Text,
                20 => Kind::Int64,
                21 => Kind::Int16,
                23 => Kind::Int32,
                26 => Kind::Oid,
                700 => Kind::Float32,
                701 => Kind::Float64,
                114 | 3802 => Kind::Json,
                1082 => Kind::Date,
                1083 => Kind::Time,
                1114 => Kind::Timestamp,
                1184 => Kind::TimestampTz,
                2950 => Kind::Uuid,
                1700 => {
                    let decimal = decimal_type(c.type_modifier);
                    if format == ExportFormat::Parquet && decimal.is_none() {
                        return Err(unsupported());
                    }
                    Kind::Numeric(decimal)
                }
                _ => return Err(unsupported()),
            };
            Ok(Column {
                name: c.name.clone(),
                native_type: String::new(),
                kind,
                nullable: c.nullable,
                ordinal: i + 1,
            })
        })
        .collect()
}

/// PostgreSQL encodes precision in the upper sixteen bits and signed scale in
/// the lower eleven. Negative scale and scale > precision have no direct
/// Parquet decimal mapping. Text exports retain arbitrary PostgreSQL numerics.
fn decimal_type(typmod: i32) -> Option<(u8, u8)> {
    let raw = typmod.checked_sub(4).filter(|v| *v >= 0)?;
    let precision = raw >> 16;
    let scale = ((raw & 0x7ff) ^ 0x400) - 0x400;
    (raw & 0xf800 == 0 && (1..=38).contains(&precision) && (0..=precision).contains(&scale))
        .then_some((precision as u8, scale as u8))
}

impl Column {
    pub fn invalid(&self) -> ExportError {
        ExportError::Value {
            column: self.ordinal,
        }
    }

    pub fn describe(&self) -> String {
        format!("{} \"{}\" ({})", self.ordinal, self.name, self.native_type)
    }

    pub fn check(&self, value: &Value) -> Result<(), ExportError> {
        use Kind::*;
        let valid = match (self.kind, value) {
            // An engine payload without a text form would be written as hex,
            // which cannot be told apart from a real binary value.
            (QueryValue, Value::NativeBinary(_)) => {
                return Err(ExportError::NoExactText {
                    columns: self.describe(),
                });
            }
            (QueryValue, _) => true,
            (_, Value::Null) => self.nullable,
            (Bool, Value::Bool(_))
            | (Bytes, Value::Bytes(_))
            | (Text, Value::Text(_))
            | (Date | Time | Timestamp, Value::Temporal(_)) => true,
            (Uuid, Value::Uuid(s)) => uuid::Uuid::parse_str(s).is_ok(),
            (Json, Value::Json(s)) => serde_json::from_str::<serde::de::IgnoredAny>(s).is_ok(),
            (TimestampTz, Value::Temporal(s)) => {
                s.ends_with('Z') || matches!(s.as_str(), "infinity" | "-infinity")
            }
            (Int16, Value::Int64(s)) => s.parse::<i16>().is_ok(),
            (Int32, Value::Int64(s)) => s.parse::<i32>().is_ok(),
            (Int64, Value::Int64(s)) => s.parse::<i64>().is_ok(),
            (Oid, Value::UInt64(s)) => s.parse::<u32>().is_ok(),
            (Float32, Value::Float(s)) => s
                .parse::<f32>()
                .is_ok_and(|n| n.is_finite() || special_float(s)),
            (Float64, Value::Float(s)) => s
                .parse::<f64>()
                .is_ok_and(|n| n.is_finite() || special_float(s)),
            (Numeric(_), Value::Decimal(s)) => {
                matches!(s.as_str(), "NaN" | "Infinity" | "-Infinity") || decimal_parts(s).is_some()
            }
            _ => false,
        };
        if valid { Ok(()) } else { Err(self.invalid()) }
    }
}

pub fn decimal_parts(s: &str) -> Option<(bool, &str, &str)> {
    let negative = s.starts_with('-');
    let digits = s.strip_prefix('-').unwrap_or(s);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || digits.ends_with('.')
    {
        return None;
    }
    Some((negative, whole, fraction))
}

fn special_float(s: &str) -> bool {
    matches!(s, "inf" | "-inf" | "Infinity" | "-Infinity" | "NaN")
}
