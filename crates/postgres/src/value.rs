use std::fmt::Write;

use datastratum_core::{Row, Value};
use time::{Date, Month, SignedDuration};
use tokio_postgres::types::{FromSql, Kind, Type};

use crate::Error;

struct Raw<'a>(&'a [u8]);

impl<'a> FromSql<'a> for Raw<'a> {
    fn accepts(_: &Type) -> bool {
        true
    }
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(raw))
    }
}

pub(crate) fn type_name(ty: &Type) -> String {
    if ty.schema() == "pg_catalog" {
        return ty.name().to_owned();
    }
    let quote = |value: &str| format!("\"{}\"", value.replace('"', "\"\""));
    format!("{}.{}", quote(ty.schema()), quote(ty.name()))
}

/// Types that `decode` turns into a typed or text value rather than the
/// native binary payload. Keep in step with `decode`.
const TEXT_VALUE_TYPES: [Type; 21] = [
    Type::BOOL,
    Type::INT2,
    Type::INT4,
    Type::INT8,
    Type::OID,
    Type::NUMERIC,
    Type::FLOAT4,
    Type::FLOAT8,
    Type::TEXT,
    Type::VARCHAR,
    Type::BPCHAR,
    Type::NAME,
    Type::UNKNOWN,
    Type::BYTEA,
    Type::UUID,
    Type::JSON,
    Type::JSONB,
    Type::DATE,
    Type::TIME,
    Type::TIMESTAMP,
    Type::TIMESTAMPTZ,
];

pub(crate) fn has_text_value(ty: &Type) -> bool {
    TEXT_VALUE_TYPES.contains(ty) || matches!(ty.kind(), Kind::Enum(_))
}

/// Whether a result column named by [`type_name`] is always kept as a native
/// binary payload. Built-in types are named without a schema. A type in
/// another schema may be an enum, which has a text value, so it is not
/// decided here; its values still carry their native form.
pub fn binary_result_type(native_type: &str) -> bool {
    !native_type.starts_with('"') && !TEXT_VALUE_TYPES.iter().any(|ty| ty.name() == native_type)
}

/// Result columns that would hold native binary payloads, as
/// `position "name" (type)`, for messages that refuse a text export.
pub(crate) fn binary_columns<'a>(
    columns: impl IntoIterator<Item = (&'a str, &'a Type)>,
) -> Option<String> {
    let found: Vec<_> = columns
        .into_iter()
        .enumerate()
        .filter(|(_, (_, ty))| !has_text_value(ty))
        .map(|(index, (name, ty))| format!("{} \"{name}\" ({})", index + 1, type_name(ty)))
        .collect();
    (!found.is_empty()).then(|| found.join(", "))
}

pub(crate) fn decode_row(row: &tokio_postgres::Row, max: usize) -> Result<(Row, usize), Error> {
    let mut values = Vec::with_capacity(row.len());
    let mut encoded = 2;
    for (index, col) in row.columns().iter().enumerate() {
        let ty = col.type_();
        let cell = row
            .try_get::<_, Option<Raw>>(index)
            .map_err(|_| invalid(ty))?;
        encoded += usize::from(index != 0);
        let remaining = max.checked_sub(encoded + 2).ok_or(Error::RowTooLarge)?;
        let value = if let Some(Raw(raw)) = cell {
            if raw.len() > remaining {
                return Err(Error::RowTooLarge);
            }
            decode(ty, raw, remaining)?
        } else {
            Value::Null
        };
        let size = crate::page::value_size(&value)?;
        if size > remaining {
            return Err(Error::RowTooLarge);
        }
        encoded += size;
        values.push(value);
    }
    Ok((values, encoded))
}

fn invalid(ty: &Type) -> Error {
    Error::InvalidValue(type_name(ty))
}

fn native<'a, T: FromSql<'a>>(ty: &Type, raw: &'a [u8]) -> Result<T, Error> {
    T::from_sql(ty, raw).map_err(|_| invalid(ty))
}

fn text(ty: &Type, raw: &[u8]) -> Result<String, Error> {
    std::str::from_utf8(raw)
        .map(str::to_owned)
        .map_err(|_| invalid(ty))
}

fn decode(ty: &Type, raw: &[u8], max: usize) -> Result<Value, Error> {
    let value = match *ty {
        Type::BOOL => Value::Bool(native(ty, raw)?),
        Type::INT2 => Value::Int64(native::<i16>(ty, raw)?.to_string()),
        Type::INT4 => Value::Int64(native::<i32>(ty, raw)?.to_string()),
        Type::INT8 => Value::Int64(native::<i64>(ty, raw)?.to_string()),
        Type::OID => Value::UInt64(native::<u32>(ty, raw)?.to_string()),
        Type::NUMERIC => Value::Decimal(decimal(raw, max)?),
        Type::FLOAT4 => Value::Float(native::<f32>(ty, raw)?.to_string()),
        Type::FLOAT8 => Value::Float(native::<f64>(ty, raw)?.to_string()),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => {
            Value::Text(text(ty, raw)?)
        }
        Type::BYTEA => Value::Bytes(raw.to_vec()),
        Type::UUID => Value::Uuid(
            uuid::Uuid::from_slice(raw)
                .map_err(|_| invalid(ty))?
                .to_string(),
        ),
        Type::JSON => Value::Json(text(ty, raw)?),
        Type::JSONB if raw.first() == Some(&1) => Value::Json(text(ty, &raw[1..])?),
        Type::DATE | Type::TIME | Type::TIMESTAMP | Type::TIMESTAMPTZ => temporal(ty, raw)?,
        _ if matches!(ty.kind(), Kind::Enum(_)) => Value::NativeText(text(ty, raw)?),
        // Retain the type identity and complete native payload for arrays,
        // domains, extensions and codecs that have no lossless viewer yet.
        _ => Value::NativeBinary(raw.to_vec()),
    };
    Ok(value)
}

fn temporal(ty: &Type, raw: &[u8]) -> Result<Value, Error> {
    let epoch = Date::from_calendar_date(2000, Month::January, 1).expect("PostgreSQL epoch");
    if *ty == Type::DATE {
        let days = i32::from_be_bytes(raw.try_into().map_err(|_| invalid(ty))?);
        let date = match days {
            i32::MAX => "infinity".to_owned(),
            i32::MIN => "-infinity".to_owned(),
            _ => match epoch.checked_add(SignedDuration::days(i64::from(days))) {
                Some(date) => date.to_string(),
                None => return Ok(Value::NativeBinary(raw.to_vec())),
            },
        };
        return Ok(Value::Temporal(date));
    }
    let micros = i64::from_be_bytes(raw.try_into().map_err(|_| invalid(ty))?);
    if *ty == Type::TIME {
        if !(0..=86_400_000_000).contains(&micros) {
            return Err(invalid(ty));
        }
        let seconds = micros / 1_000_000;
        return Ok(Value::Temporal(format!(
            "{:02}:{:02}:{:02}.{:06}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60,
            micros % 1_000_000
        )));
    }
    let timestamp = match micros {
        i64::MAX => "infinity".to_owned(),
        i64::MIN => "-infinity".to_owned(),
        _ => {
            let Some(timestamp) = epoch
                .midnight()
                .checked_add(SignedDuration::microseconds(micros))
            else {
                return Ok(Value::NativeBinary(raw.to_vec()));
            };
            let (hours, minutes, seconds, fraction) = timestamp.time().as_hms_micro();
            let timezone = if *ty == Type::TIMESTAMPTZ { "Z" } else { "" };
            format!(
                "{}T{hours:02}:{minutes:02}:{seconds:02}.{fraction:06}{timezone}",
                timestamp.date()
            )
        }
    };
    Ok(Value::Temporal(timestamp))
}

/// PostgreSQL NUMERIC transmits base-10000 digits, a weight and a display
/// scale. Rendering those groups directly preserves all precision and trailing
/// zeros, including values outside fixed-size native decimal ranges.
fn decimal(raw: &[u8], max: usize) -> Result<String, Error> {
    let bad = || invalid(&Type::NUMERIC);
    if raw.len() < 8 {
        return Err(bad());
    }
    let count = usize::from(u16::from_be_bytes([raw[0], raw[1]]));
    let weight = i32::from(i16::from_be_bytes([raw[2], raw[3]]));
    let sign = u16::from_be_bytes([raw[4], raw[5]]);
    let scale = usize::from(u16::from_be_bytes([raw[6], raw[7]]));
    if raw.len() != 8 + count * 2 || scale > 16_383 {
        return Err(bad());
    }
    match sign {
        0x0000 | 0x4000 => {}
        0xc000 if count == 0 => return Ok("NaN".into()),
        0xd000 if count == 0 => return Ok("Infinity".into()),
        0xf000 if count == 0 => return Ok("-Infinity".into()),
        _ => return Err(bad()),
    }
    let digit = |exponent: i32| -> Result<u16, Error> {
        let index = weight - exponent;
        if index < 0 || index as usize >= count {
            return Ok(0);
        }
        let offset = 8 + (index as usize * 2);
        let value = u16::from_be_bytes([raw[offset], raw[offset + 1]]);
        if value >= 10_000 {
            return Err(bad());
        }
        Ok(value)
    };
    // The leading group has 1–4 digits, so this is a lower bound.
    let minimum = 1
        + 4 * weight.max(0) as usize
        + scale
        + usize::from(scale > 0)
        + usize::from(sign == 0x4000);
    if minimum > max {
        return Err(Error::RowTooLarge);
    }
    let mut out = String::with_capacity(minimum + 3);
    if sign == 0x4000 {
        out.push('-');
    }
    let high = weight.max(0);
    write!(out, "{}", digit(high)?).expect("string write");
    for exponent in (0..high).rev() {
        write!(out, "{:04}", digit(exponent)?).expect("string write");
    }
    if scale > 0 {
        out.push('.');
        let end = out.len() + scale;
        for fractional in 1..=scale.div_ceil(4) {
            write!(out, "{:04}", digit(-(fractional as i32))?).expect("string write");
        }
        out.truncate(end);
    }
    Ok(out)
}
