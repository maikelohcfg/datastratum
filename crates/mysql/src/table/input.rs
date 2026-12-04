use super::{
    rows::CELL_BYTES,
    schema::{Field, Kind},
};
use datastratum_core::Value;

pub(super) fn canonical(field: &Field, value: &Value) -> Option<Value> {
    let unsigned = field
        .native_type
        .split_ascii_whitespace()
        .any(|part| part == "unsigned");
    match (&field.kind, value) {
        (_, Value::Null) if field.nullable => Some(Value::Null),
        (Kind::Signed, Value::Int64(input)) => {
            let value = integer(input)?.parse::<i64>().ok()?;
            let bits = integer_bits(&field.native_type)?;
            let max = i64::MAX >> (64 - bits);
            (-max - 1 <= value && value <= max).then(|| Value::Int64(value.to_string()))
        }
        (Kind::Unsigned, Value::UInt64(input)) => {
            let value = integer(input)?.parse::<u64>().ok()?;
            let max = u64::MAX >> (64 - integer_bits(&field.native_type)?);
            (value <= max).then(|| Value::UInt64(value.to_string()))
        }
        (Kind::Decimal(precision, scale), Value::Decimal(input)) => {
            decimal(input, *precision as usize, *scale as usize, unsigned).map(Value::Decimal)
        }
        (Kind::Text, Value::Text(input)) => {
            let bytes = input.len();
            if bytes > CELL_BYTES
                || bytes as u64 > field.text_bytes?
                || input.chars().count() as u64 > field.text_chars?
            {
                return None;
            }
            let supported = match field.charset.as_deref()? {
                "ascii" => input.is_ascii(),
                "utf8" | "utf8mb3" => input.chars().all(|c| c as u32 <= 0xffff),
                "utf8mb4" => true,
                _ => false,
            };
            supported.then(|| Value::Text(input.to_owned()))
        }
        (Kind::Date, Value::Temporal(input)) => {
            date(input).then(|| Value::Temporal(input.to_owned()))
        }
        (Kind::DateTime(scale), Value::Temporal(input)) => {
            datetime(input, *scale as usize).map(Value::Temporal)
        }
        _ => None,
    }
}

fn integer_bits(declaration: &str) -> Option<u32> {
    let ty = declaration.split(['(', ' ']).next()?;
    Some(match ty {
        "tinyint" => 8,
        "smallint" => 16,
        "mediumint" => 24,
        "int" => 32,
        "bigint" => 64,
        _ => return None,
    })
}

fn integer(input: &str) -> Option<&str> {
    let digits = input.strip_prefix('-').unwrap_or(input);
    (!digits.is_empty() && input.len() <= 21 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(input)
}

fn decimal(input: &str, precision: usize, scale: usize, unsigned: bool) -> Option<String> {
    if input.len() > 128 || input.starts_with('-') && unsigned {
        return None;
    }
    let digits = input.strip_prefix('-').unwrap_or(input);
    let (whole, fraction) = match digits.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (digits, ""),
    };
    if whole.is_empty()
        || fraction.len() > scale
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    if whole.len() > precision - scale {
        return None;
    }
    let sign =
        if input.starts_with('-') && (!whole.is_empty() || fraction.bytes().any(|b| b != b'0')) {
            "-"
        } else {
            ""
        };
    let whole = if whole.is_empty() { "0" } else { whole };
    Some(if scale == 0 {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction:0<scale$}")
    })
}

fn digits(input: &str, width: usize) -> Option<u32> {
    if input.len() != width || !input.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    input.parse().ok()
}

fn date(input: &str) -> bool {
    let mut parts = input.split('-');
    let Some(year) = parts.next().and_then(|s| digits(s, 4)) else {
        return false;
    };
    let Some(month) = parts.next().and_then(|s| digits(s, 2)) else {
        return false;
    };
    let Some(day) = parts.next().and_then(|s| digits(s, 2)) else {
        return false;
    };
    let days = match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    year >= 1000 && (1..=days).contains(&day) && parts.next().is_none()
}

fn datetime(input: &str, scale: usize) -> Option<String> {
    let (day, clock) = input.split_once([' ', 'T'])?;
    if !date(day) {
        return None;
    }
    let (clock, fraction) = match clock.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (clock, ""),
    };
    let mut parts = clock.split(':');
    if digits(parts.next()?, 2)? > 23
        || digits(parts.next()?, 2)? > 59
        || digits(parts.next()?, 2)? > 59
        || parts.next().is_some()
        || fraction.len() > scale
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(if scale == 0 {
        format!("{day} {clock}")
    } else {
        format!("{day} {clock}.{fraction:0<scale$}")
    })
}
