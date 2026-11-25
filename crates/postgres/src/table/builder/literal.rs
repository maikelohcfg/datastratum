//! Editable PostgreSQL string literals. The expression always casts to the
//! catalog-selected builtin type, regardless of standard_conforming_strings.
use super::super::{TableColumn, TableError, browse::parameter_text, quote};
use datastratum_core::Value;
use std::fmt::Write;

pub(super) fn typed(
    column: &TableColumn,
    value: &Value,
    budget: &mut usize,
) -> Result<String, TableError> {
    let text = parameter_text(column, value, *budget)?;
    *budget -= text.len();
    let input = if matches!(column.type_oid, 19 | 25 | 1042 | 1043) {
        text.as_str()
    } else {
        text.trim()
    };
    let valid = match column.type_oid {
        16 => [
            "true", "false", "t", "f", "yes", "no", "on", "off", "1", "0",
        ]
        .iter()
        .any(|option| input.eq_ignore_ascii_case(option)),
        17 => input.strip_prefix("\\x").is_some_and(|hex| {
            hex.len().is_multiple_of(2) && hex.bytes().all(|c| c.is_ascii_hexdigit())
        }),
        20 => input.parse::<i64>().is_ok(),
        21 => input.parse::<i16>().is_ok(),
        23 => input.parse::<i32>().is_ok(),
        26 => input.parse::<u32>().is_ok(),
        700 => representable_float(input, input.parse::<f32>().ok().map(f64::from)),
        701 => representable_float(input, input.parse::<f64>().ok()),
        1700 => special_number(input) || decimal(input),
        2950 => uuid::Uuid::parse_str(input).is_ok() && !input.starts_with("urn:"),
        1082 | 1083 | 1114 | 1184 => temporal(column.type_oid, input),
        19 | 25 | 1042 | 1043 => true,
        _ => return Err(TableError::Unsupported),
    };
    if !valid {
        return Err(TableError::InvalidInput);
    }
    let mut sql = String::from("E'");
    for ch in input.chars() {
        match ch {
            '\'' => sql.push_str("''"),
            '\\' => sql.push_str("\\\\"),
            '\n' => sql.push_str("\\n"),
            '\r' => sql.push_str("\\r"),
            '\t' => sql.push_str("\\t"),
            c if c.is_ascii_control() => write!(sql, "\\x{:02x}", c as u8).expect("String write"),
            c => sql.push(c),
        }
    }
    write!(sql, "'::pg_catalog.{}", quote(&column.type_name)).expect("String write");
    Ok(sql)
}

fn special_number(text: &str) -> bool {
    ["NaN", "Infinity", "+Infinity", "-Infinity"]
        .iter()
        .any(|special| text.eq_ignore_ascii_case(special))
}

fn representable_float(text: &str, value: Option<f64>) -> bool {
    if special_number(text) {
        return true;
    }
    let Some(value) = value.filter(|number| number.is_finite()) else {
        return false;
    };
    // PostgreSQL rejects a nonzero mantissa that underflows to zero. Do not
    // confuse digits in the exponent with digits in the mantissa.
    let mantissa = text.split(['e', 'E']).next().unwrap_or(text);
    value != 0.0 || !mantissa.bytes().any(|digit| matches!(digit, b'1'..=b'9'))
}

fn decimal(text: &str) -> bool {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => match exponent.parse::<i32>() {
            Ok(exponent) => (mantissa, i64::from(exponent)),
            Err(_) => return false,
        },
        None => (unsigned, 0),
    };
    let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if integer.is_empty() && fraction.is_empty()
        || !integer
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return false;
    }
    // PostgreSQL's unconstrained NUMERIC bounds. Keep its exact lexeme and
    // scale; converting through a machine float would round large values.
    let first = integer
        .bytes()
        .chain(fraction.bytes())
        .position(|digit| digit != b'0');
    fraction.len() as i64 - exponent <= 16_383
        && first.is_none_or(|first| integer.len() as i64 + exponent - first as i64 <= 131_072)
}

fn temporal(oid: u32, text: &str) -> bool {
    if oid != 1083
        && ["infinity", "-infinity"]
            .iter()
            .any(|s| text.eq_ignore_ascii_case(s))
    {
        return true;
    }
    if oid == 1083 {
        return clock(text);
    }
    let (text, bc) = text
        .strip_suffix(" BC")
        .map_or((text, false), |date| (date, true));
    if oid == 1082 {
        return date(text, bc, 5_874_897);
    }
    let Some((day, time)) = text.split_once(['T', ' ']) else {
        return false;
    };
    if !date(day, bc, 294_276) {
        return false;
    }
    if oid == 1114 {
        return clock(time);
    }
    if let Some(utc) = time.strip_suffix(['Z', 'z']) {
        return clock(utc);
    }
    // Portable timestamptz operands specify their own UTC offset.
    let Some(index) = time.find(['+', '-']) else {
        return false;
    };
    let (local, offset) = time.split_at(index);
    let offset = &offset[1..];
    let (hours, minutes) = match offset.split_once(':') {
        Some(parts) => parts,
        None if offset.len() == 4 && offset.is_ascii() => offset.split_at(2),
        None => (offset, "00"),
    };
    clock(local)
        && two_digits(hours).is_some_and(|h| h <= 15)
        && two_digits(minutes).is_some_and(|m| m < 60)
}

fn two_digits(text: &str) -> Option<u8> {
    if text.len() == 2 && text.bytes().all(|c| c.is_ascii_digit()) {
        text.parse().ok()
    } else {
        None
    }
}

fn date(text: &str, bc: bool, max_year: i32) -> bool {
    let Some((year, rest)) = text.split_once('-') else {
        return false;
    };
    let Some((month, day)) = rest.split_once('-') else {
        return false;
    };
    let Ok(year_num) = year.parse::<i32>() else {
        return false;
    };
    if year.len() < 4
        || !year.bytes().all(|c| c.is_ascii_digit())
        || year_num < 1
        || year_num > if bc { 4713 } else { max_year }
    {
        return false;
    }
    let year = if bc { 1 - year_num } else { year_num };
    let max_day = match two_digits(month) {
        Some(1 | 3 | 5 | 7 | 8 | 10 | 12) => 31,
        Some(4 | 6 | 9 | 11) => 30,
        Some(2) if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        Some(2) => 28,
        _ => return false,
    };
    two_digits(day).is_some_and(|day| (1..=max_day).contains(&day))
}

fn clock(text: &str) -> bool {
    let Some((hour, rest)) = text.split_once(':') else {
        return false;
    };
    let (minute, second) = rest.split_once(':').unwrap_or((rest, "00"));
    let (second, fraction) = match second.split_once('.') {
        Some((second, fraction))
            if (1..=6).contains(&fraction.len())
                && fraction.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (second, fraction)
        }
        Some(_) => return false,
        None => (second, ""),
    };
    match (two_digits(hour), two_digits(minute), two_digits(second)) {
        (Some(0..=23), Some(0..=59), Some(0..=59)) => true,
        (Some(24), Some(0), Some(0)) => fraction.bytes().all(|digit| digit == b'0'),
        _ => false,
    }
}
