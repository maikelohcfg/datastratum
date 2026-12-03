use datastratum_core::{Column, Value};
use mysql_async::{
    Column as Field, Value as Native,
    consts::{ColumnFlags as Flags, ColumnType::*},
};

fn fraction(micros: u32, scale: u8) -> String {
    let digits = usize::from(scale.min(6));
    if digits == 0 {
        String::new()
    } else {
        format!(".{:06}", micros)[..digits + 1].to_owned()
    }
}

fn utf8(collation: u16) -> bool {
    // utf8mb3 and utf8mb4 collation IDs reported by supported upstream engines.
    matches!(collation, 33|45|46|76|83|192..=215|223..=247|255..=323)
}

pub(crate) fn descriptor(c: &Field) -> Column {
    let ty = c.column_type();
    let unsigned = c.flags().contains(Flags::UNSIGNED_FLAG);
    let binary = c.character_set() == 63;
    let length = c.column_length();
    let scale = c.decimals();
    let ty = match ty {
        MYSQL_TYPE_TINY => "tinyint".into(),
        MYSQL_TYPE_SHORT => "smallint".into(),
        MYSQL_TYPE_INT24 => "mediumint".into(),
        MYSQL_TYPE_LONG => "int".into(),
        MYSQL_TYPE_LONGLONG => "bigint".into(),
        MYSQL_TYPE_FLOAT => "float".into(),
        MYSQL_TYPE_DOUBLE => "double".into(),
        MYSQL_TYPE_NEWDECIMAL | MYSQL_TYPE_DECIMAL => {
            let precision = length.saturating_sub(u32::from(!unsigned) + u32::from(scale > 0));
            format!("decimal({precision},{scale})")
        }
        MYSQL_TYPE_DATE | MYSQL_TYPE_NEWDATE => "date".into(),
        MYSQL_TYPE_DATETIME
        | MYSQL_TYPE_DATETIME2
        | MYSQL_TYPE_TIMESTAMP
        | MYSQL_TYPE_TIMESTAMP2
        | MYSQL_TYPE_TIME
        | MYSQL_TYPE_TIME2 => {
            let name = match ty {
                MYSQL_TYPE_DATETIME | MYSQL_TYPE_DATETIME2 => "datetime",
                MYSQL_TYPE_TIMESTAMP | MYSQL_TYPE_TIMESTAMP2 => "timestamp",
                _ => "time",
            };
            if scale > 0 {
                format!("{name}({scale})")
            } else {
                name.into()
            }
        }
        MYSQL_TYPE_YEAR => "year".into(),
        MYSQL_TYPE_NULL => "null".into(),
        MYSQL_TYPE_BIT => format!("bit({length})"),
        MYSQL_TYPE_JSON => "json".into(),
        MYSQL_TYPE_GEOMETRY => "geometry".into(),
        MYSQL_TYPE_VECTOR => "vector".into(),
        MYSQL_TYPE_ENUM => "enum".into(),
        MYSQL_TYPE_SET => "set".into(),
        MYSQL_TYPE_STRING | MYSQL_TYPE_VAR_STRING | MYSQL_TYPE_VARCHAR
            if c.flags().contains(Flags::ENUM_FLAG) =>
        {
            "enum".into()
        }
        MYSQL_TYPE_STRING | MYSQL_TYPE_VAR_STRING | MYSQL_TYPE_VARCHAR
            if c.flags().contains(Flags::SET_FLAG) =>
        {
            "set".into()
        }
        MYSQL_TYPE_STRING | MYSQL_TYPE_VAR_STRING | MYSQL_TYPE_VARCHAR => {
            let name = match (ty == MYSQL_TYPE_STRING, binary) {
                (true, true) => "binary",
                (false, true) => "varbinary",
                (true, false) => "char",
                (false, false) => "varchar",
            };
            if binary {
                format!("{name}({length})")
            } else if matches!(c.character_set(),45|46|224..=247|255..=323)
                && length.is_multiple_of(4)
            {
                format!("{name}({})", length / 4)
            } else {
                name.into()
            }
        }
        MYSQL_TYPE_BLOB | MYSQL_TYPE_TINY_BLOB | MYSQL_TYPE_MEDIUM_BLOB | MYSQL_TYPE_LONG_BLOB => {
            if binary {
                "blob".into()
            } else {
                "text".into()
            }
        }
        other => format!("{other:?}")
            .trim_start_matches("MYSQL_TYPE_")
            .to_ascii_lowercase(),
    };
    let numeric = matches!(
        c.column_type(),
        MYSQL_TYPE_TINY
            | MYSQL_TYPE_SHORT
            | MYSQL_TYPE_INT24
            | MYSQL_TYPE_LONG
            | MYSQL_TYPE_LONGLONG
            | MYSQL_TYPE_FLOAT
            | MYSQL_TYPE_DOUBLE
            | MYSQL_TYPE_DECIMAL
            | MYSQL_TYPE_NEWDECIMAL
    );
    Column {
        name: c.name_str().into_owned(),
        native_type: if numeric && unsigned {
            format!("{ty} unsigned")
        } else {
            ty
        },
    }
}

pub(crate) fn cell(v: Native, c: &Field) -> Value {
    let ty = c.column_type();
    match v {
        Native::NULL => Value::Null,
        Native::Int(n) if c.flags().contains(Flags::UNSIGNED_FLAG) && n >= 0 => {
            Value::UInt64(n.to_string())
        }
        Native::Int(n) => Value::Int64(n.to_string()),
        Native::UInt(n) => Value::UInt64(n.to_string()),
        Native::Float(n) => Value::Float(n.to_string()),
        Native::Double(n) => Value::Float(n.to_string()),
        Native::Date(y, m, d, h, min, s, us) => {
            let date = format!("{y:04}-{m:02}-{d:02}");
            if matches!(ty, MYSQL_TYPE_DATE | MYSQL_TYPE_NEWDATE) {
                Value::Temporal(date)
            } else {
                Value::Temporal(format!(
                    "{date} {h:02}:{min:02}:{s:02}{}",
                    fraction(us, c.decimals())
                ))
            }
        }
        Native::Time(neg, days, h, min, s, us) => Value::Temporal(format!(
            "{}{:02}:{min:02}:{s:02}{}",
            if neg { "-" } else { "" },
            u64::from(days) * 24 + u64::from(h),
            fraction(us, c.decimals())
        )),
        Native::Bytes(bytes) => {
            if matches!(
                ty,
                MYSQL_TYPE_NEWDECIMAL | MYSQL_TYPE_DECIMAL | MYSQL_TYPE_JSON
            ) {
                return match String::from_utf8(bytes) {
                    Ok(s) if ty == MYSQL_TYPE_JSON => Value::Json(s),
                    Ok(s) => Value::Decimal(s),
                    Err(e) => Value::NativeBinary(e.into_bytes()),
                };
            }
            if c.character_set() == 63
                || matches!(ty, MYSQL_TYPE_BIT | MYSQL_TYPE_GEOMETRY | MYSQL_TYPE_VECTOR)
            {
                return Value::Bytes(bytes);
            }
            if !utf8(c.character_set()) {
                return Value::NativeBinary(bytes);
            }
            match String::from_utf8(bytes) {
                Ok(s) => Value::Text(s),
                Err(e) => Value::NativeBinary(e.into_bytes()),
            }
        }
    }
}
