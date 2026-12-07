use super::meta::GridColumn;
use crate::{Error, Kind};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use datastratum_core::{TableReviewParameter, Value};

pub(super) const FIELD_BYTES: usize = 16 * 1024;

pub(super) enum Binding {
    Int(i32),
    Real(f32),
    Float(f64),
    Text(Option<String>),
    Bytes(Vec<u8>),
}

pub(super) struct Parameter {
    pub value: Binding,
    pub detail: TableReviewParameter,
}

pub(super) struct Statement {
    pub sql: String,
    pub checks: Vec<String>,
    pub bindings: Vec<Parameter>,
}

impl Statement {
    pub fn new(sql: impl Into<String>) -> Self {
        Self {
            sql: sql.into(),
            checks: Vec::new(),
            bindings: Vec::new(),
        }
    }

    pub fn int(&mut self, value: i32) {
        self.bindings.push(Parameter {
            value: Binding::Int(value),
            detail: TableReviewParameter {
                label: String::new(),
                native_type: "int".into(),
                value: Some(value.to_string()),
            },
        });
    }

    pub fn typed(
        &mut self,
        column: &GridColumn,
        value: &Value,
        captured: bool,
    ) -> Result<String, Error> {
        let declaration = column.declaration().ok_or_else(invalid)?;
        let param = format!("@P{}", self.bindings.len() + 1);
        let mut source = param.clone();
        let (bound, display) = match value {
            Value::Null if column.nullable => (Binding::Text(None), None),
            Value::Text(value)
                if matches!(
                    column.ty.as_str(),
                    "char" | "varchar" | "nchar" | "nvarchar"
                ) =>
            {
                if !captured
                    && (value.len() > FIELD_BYTES
                        || column.length >= 0
                            && column.ty.starts_with('n')
                            && value.encode_utf16().count() * 2 > column.length as usize)
                {
                    return Err(invalid());
                }
                if let Some(collation) = &column.collation {
                    source = format!("{param} COLLATE {collation}");
                }
                if !captured && matches!(column.ty.as_str(), "char" | "varchar") {
                    // Check conversion before truncating to the native width or replacing code points.
                    let converted = format!("CONVERT(varchar(max),{source})");
                    let roundtrip =
                        format!("CONVERT(varbinary(max),CONVERT(nvarchar(max),{converted}))");
                    let mut check = format!("IF {roundtrip}<>CONVERT(varbinary(max),{param})");
                    if column.length >= 0 {
                        check.push_str(&format!(" OR DATALENGTH({converted})>{}", column.length));
                    }
                    check.push_str(
                        " THROW 50002, 'A text value does not fit its SQL Server column', 1;\n",
                    );
                    self.checks.push(check);
                }
                (Binding::Text(Some(value.clone())), Some(value.clone()))
            }
            Value::Bool(value) if column.ty == "bit" => {
                (Binding::Int(i32::from(*value)), Some(value.to_string()))
            }
            Value::Bytes(value)
                if matches!(column.ty.as_str(), "binary" | "varbinary" | "timestamp") =>
            {
                if !captured
                    && (value.len() > FIELD_BYTES
                        || column.length >= 0 && value.len() > column.length as usize)
                {
                    return Err(invalid());
                }
                (Binding::Bytes(value.clone()), Some(hex(value)))
            }
            Value::Int64(text) if matches!(column.ty.as_str(), "bigint" | "int" | "smallint") => {
                let i: i64 = text.parse().map_err(|_| invalid())?;
                if column.ty == "int" && i32::try_from(i).is_err()
                    || column.ty == "smallint" && i16::try_from(i).is_err()
                {
                    return Err(invalid());
                }
                (Binding::Text(Some(i.to_string())), Some(i.to_string()))
            }
            Value::UInt64(text) if column.ty == "tinyint" => {
                let i: u8 = text.parse().map_err(|_| invalid())?;
                (Binding::Int(i32::from(i)), Some(i.to_string()))
            }
            Value::Decimal(text)
                if matches!(
                    column.ty.as_str(),
                    "decimal" | "numeric" | "money" | "smallmoney"
                ) =>
            {
                let text = exact_decimal(text, column.precision, column.scale)?;
                (Binding::Text(Some(text.clone())), Some(text))
            }
            Value::Float(text) if matches!(column.ty.as_str(), "float" | "real") => {
                if column.ty == "real" || column.precision <= 24 {
                    let value = text
                        .parse::<f32>()
                        .ok()
                        .filter(|n| n.is_finite())
                        .ok_or_else(invalid)?;
                    (Binding::Real(value), Some(value.to_string()))
                } else {
                    let value = text
                        .parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite())
                        .ok_or_else(invalid)?;
                    (Binding::Float(value), Some(value.to_string()))
                }
            }
            Value::Uuid(text) if column.ty == "uniqueidentifier" && uuid(text) => {
                (Binding::Text(Some(text.clone())), Some(text.clone()))
            }
            Value::Temporal(text) if temporal(column, text) => {
                (Binding::Text(Some(text.clone())), Some(text.clone()))
            }
            _ => return Err(invalid()),
        };
        self.bindings.push(Parameter {
            value: bound,
            detail: TableReviewParameter {
                label: column.name.clone(),
                native_type: declaration.clone(),
                value: display,
            },
        });
        let style = if matches!(value, Value::Temporal(_)) {
            ",126"
        } else {
            ""
        };
        Ok(format!("CONVERT({declaration},{source}{style})"))
    }

    pub fn finalize(&mut self, sql: String) {
        self.sql = self.checks.concat();
        self.sql.push_str(&sql);
    }
}

pub(super) fn input(column: &GridColumn, text: Option<&str>) -> Result<Value, Error> {
    let Some(text) = text else {
        return Ok(Value::Null);
    };
    if text.len() > FIELD_BYTES {
        return Err(invalid());
    }
    Ok(match column.ty.as_str() {
        "tinyint" => Value::UInt64(text.to_owned()),
        "int" | "smallint" | "bigint" => Value::Int64(text.to_owned()),
        "decimal" | "numeric" | "money" | "smallmoney" => Value::Decimal(text.to_owned()),
        "float" | "real" => Value::Float(text.to_owned()),
        "bit" => match text {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => return Err(invalid()),
        },
        "date" | "time" | "datetime" | "datetime2" | "datetimeoffset" | "smalldatetime" => {
            Value::Temporal(text.to_owned())
        }
        "uniqueidentifier" => Value::Uuid(text.to_owned()),
        "binary" | "varbinary" => Value::Bytes(parse_hex(text)?),
        "char" | "varchar" | "nchar" | "nvarchar" => Value::Text(text.to_owned()),
        _ => return Err(invalid()),
    })
}

fn exact_decimal(text: &str, precision: i32, scale: i32) -> Result<String, Error> {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if (whole.is_empty() && frac.is_empty())
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid());
    }
    let whole = whole.trim_start_matches('0');
    let frac = frac.trim_end_matches('0');
    if whole.len() > (precision - scale) as usize || frac.len() > scale as usize {
        return Err(invalid());
    }
    // SQL Server converts a decimal string without rounding when its scale fits.
    let sign = if negative && !(whole.is_empty() && frac.is_empty()) {
        "-"
    } else {
        ""
    };
    let whole = if whole.is_empty() { "0" } else { whole };
    Ok(if frac.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{frac}")
    })
}

fn uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(n, value)| {
            if matches!(n, 8 | 13 | 18 | 23) {
                value == b'-'
            } else {
                value.is_ascii_hexdigit()
            }
        })
}

fn temporal(column: &GridColumn, text: &str) -> bool {
    if !(8..=40).contains(&text.len()) || !text.is_ascii() {
        return false;
    }
    let time = match column.ty.as_str() {
        "date" => return text.len() == 10 && NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok(),
        "time" => NaiveTime::parse_from_str(text, "%H:%M:%S%.f").ok(),
        "datetimeoffset" => DateTime::parse_from_rfc3339(text)
            .ok()
            .filter(|value| value.offset().local_minus_utc().unsigned_abs() <= 14 * 3600)
            .map(|value| value.time()),
        "datetime" | "datetime2" | "smalldatetime" => {
            NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|value| value.time())
        }
        _ => None,
    };
    time.is_some_and(|time| {
        let nanos = time.nanosecond();
        nanos < 1_000_000_000
            && match column.ty.as_str() {
                "smalldatetime" => time.second() == 0 && nanos == 0,
                "datetime" => {
                    nanos.is_multiple_of(1_000_000) && matches!((nanos / 1_000_000) % 10, 0 | 3 | 7)
                }
                _ => nanos.is_multiple_of(10u32.pow(9 - column.scale as u32)),
            }
    })
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::from("0x");
    for byte in bytes {
        write!(text, "{byte:02X}").expect("write to string");
    }
    text
}

fn parse_hex(text: &str) -> Result<Vec<u8>, Error> {
    let text = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return Err(invalid());
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|_| invalid()))
        .collect()
}

fn invalid() -> Error {
    Error::new(Kind::Invalid)
}
