use crate::{Error, Kind};
use chrono::{Duration, NaiveDate};
use datastratum_core::Value;
use tiberius::{
    ColumnData as C, ColumnType as T,
    time::{Date, DateTime2, Time},
};

pub(super) fn name(ty: T) -> Result<&'static str, Error> {
    Ok(match ty {
        T::Null => "null",
        T::Bit | T::Bitn => "bit",
        T::Int1 => "tinyint",
        T::Int2 => "smallint",
        T::Int4 => "int",
        T::Int8 => "bigint",
        T::Float4 => "real",
        T::Float8 => "float",
        T::Guid => "uniqueidentifier",
        T::Decimaln => "decimal",
        T::Numericn => "numeric",
        T::Datetime4 => "smalldatetime",
        T::Datetime => "datetime",
        T::Datetimen => "datetime/smalldatetime",
        T::Daten => "date",
        T::Timen => "time",
        T::Datetime2 => "datetime2",
        T::DatetimeOffsetn => "datetimeoffset",
        T::BigVarBin => "varbinary",
        T::BigBinary => "binary",
        T::BigVarChar => "varchar",
        T::BigChar => "char",
        T::NVarchar => "nvarchar",
        T::NChar => "nchar",
        T::Xml => "xml",
        T::Text => "text",
        T::NText => "ntext",
        T::Image => "image",
        T::Intn => "intn",
        T::Floatn => "floatn",
        T::Money | T::Money4 => return Err(Error::new(Kind::MoneyProjectionRequired)),
        T::Udt | T::SSVariant => return Err(Error::new(Kind::UnsupportedType)),
    })
}
fn bad() -> Error {
    Error::new(Kind::UnsupportedType)
}
fn date(year: i32, days: i64) -> Result<NaiveDate, Error> {
    NaiveDate::from_ymd_opt(year, 1, 1)
        .and_then(|d| d.checked_add_signed(Duration::days(days)))
        .filter(|d| {
            d <= &NaiveDate::from_ymd_opt(9999, 12, 31).unwrap()
                && d >= &NaiveDate::from_ymd_opt(1, 1, 1).unwrap()
        })
        .ok_or_else(bad)
}
fn calendar(d: Date) -> Result<NaiveDate, Error> {
    date(1, d.days().into())
}
fn clock(ticks: u64, scale: u8) -> Result<String, Error> {
    if scale > 7 {
        return Err(bad());
    }
    let unit = 10u64.pow(scale.into());
    let seconds = ticks / unit;
    if seconds >= 86400 {
        return Err(bad());
    }
    let base = format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    if scale == 0 {
        Ok(base)
    } else {
        Ok(format!(
            "{base}.{:0width$}",
            ticks % unit,
            width = scale as usize
        ))
    }
}
fn time(t: Time) -> Result<String, Error> {
    clock(t.increments(), t.scale())
}
fn date_time(d: DateTime2) -> Result<String, Error> {
    Ok(format!("{}T{}", calendar(d.date())?, time(d.time())?))
}
pub(super) fn value(c: C<'_>) -> Result<Value, Error> {
    Ok(match c {
        C::U8(Some(n)) => Value::UInt64(n.to_string()),
        C::I16(Some(n)) => Value::Int64(n.to_string()),
        C::I32(Some(n)) => Value::Int64(n.to_string()),
        C::I64(Some(n)) => Value::Int64(n.to_string()),
        C::Bit(Some(n)) => Value::Bool(n),
        C::F32(Some(n)) => Value::Float(n.to_string()),
        C::F64(Some(n)) => Value::Float(n.to_string()),
        C::Guid(Some(n)) => Value::Uuid(n.to_string()),
        C::String(Some(n)) => Value::Text(n.into_owned()),
        C::Binary(Some(n)) => Value::Bytes(n.into_owned()),
        C::Xml(Some(n)) => Value::NativeText(n.as_ref().as_ref().to_owned()),
        C::Numeric(Some(n)) => Value::Decimal(if n.scale() == 0 {
            n.value().to_string()
        } else {
            n.to_string()
        }),
        C::Date(Some(d)) => Value::Temporal(calendar(d)?.to_string()),
        C::Time(Some(t)) => Value::Temporal(time(t)?),
        C::DateTime2(Some(d)) => Value::Temporal(date_time(d)?),
        C::DateTimeOffset(Some(d)) => {
            let off = d.offset();
            if !(-840..=840).contains(&off) {
                return Err(bad());
            }
            let n = off.unsigned_abs();
            // TDS DATETIMEOFFSET transmits UTC date/time plus the signed minute offset.
            let utc = d.datetime2();
            let ticks = utc.time().increments();
            let scale = utc.time().scale();
            time(utc.time())?;
            let unit = 10_i64.pow(scale.into());
            let local = (ticks as i64) + (off as i64) * 60 * unit;
            let day = 86400 * unit;
            let local_date = calendar(utc.date())?
                .checked_add_signed(Duration::days(local.div_euclid(day)))
                .ok_or_else(bad)?;
            Value::Temporal(format!(
                "{local_date}T{}{}{:02}:{:02}",
                clock(local.rem_euclid(day) as u64, scale)?,
                if off < 0 { '-' } else { '+' },
                n / 60,
                n % 60
            ))
        }
        C::DateTime(Some(d)) => {
            let ticks = u64::from(d.seconds_fragments());
            if ticks >= 86400 * 300 {
                return Err(bad());
            }
            Value::Temporal(format!(
                "{}T{}",
                date(1900, d.days().into())?,
                clock((ticks * 1000 + 150) / 300, 3)?
            ))
        }
        C::SmallDateTime(Some(d)) => Value::Temporal(format!(
            "{}T{}",
            date(1900, d.days().into())?,
            clock(u64::from(d.seconds_fragments()) * 60, 0)?
        )),
        C::U8(None)
        | C::I16(None)
        | C::I32(None)
        | C::I64(None)
        | C::Bit(None)
        | C::F32(None)
        | C::F64(None)
        | C::Guid(None)
        | C::String(None)
        | C::Binary(None)
        | C::Xml(None)
        | C::Numeric(None)
        | C::Date(None)
        | C::Time(None)
        | C::DateTime2(None)
        | C::DateTimeOffset(None)
        | C::DateTime(None)
        | C::SmallDateTime(None) => Value::Null,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiberius::{
        numeric::Numeric,
        time::{DateTime, DateTimeOffset, SmallDateTime},
    };
    #[test]
    fn decimal_and_integer_precision_survive_json() {
        let n = Numeric::new_with_scale(-90071992547409930100, 4);
        assert_eq!(
            value(C::Numeric(Some(n))).unwrap(),
            Value::Decimal("-9007199254740993.0100".into())
        );
        assert_eq!(
            value(C::Numeric(Some(Numeric::new_with_scale(1, 38)))).unwrap(),
            Value::Decimal(format!("0.{}1", "0".repeat(37)))
        );
        assert_eq!(
            value(C::Numeric(Some(Numeric::new_with_scale(0, 0)))).unwrap(),
            Value::Decimal("0".into())
        );
        assert_eq!(
            value(C::I64(Some(i64::MAX))).unwrap(),
            Value::Int64(i64::MAX.to_string())
        );
    }
    #[test]
    fn retains_scale_and_timezone_across_midnight() {
        let wire = DateTime2::new(Date::new(1), Time::new(9, 7));
        let offset = DateTimeOffset::new(wire, -90);
        assert_eq!(
            value(C::DateTimeOffset(Some(offset))).unwrap(),
            Value::Temporal("0001-01-01T22:30:00.0000009-01:30".into())
        );
        assert_eq!(
            value(C::DateTime(Some(DateTime::new(0, 1)))).unwrap(),
            Value::Temporal("1900-01-01T00:00:00.003".into())
        );
        assert_eq!(
            value(C::SmallDateTime(Some(SmallDateTime::new(0, 75)))).unwrap(),
            Value::Temporal("1900-01-01T01:15:00".into())
        );
    }
    #[test]
    fn distinguishes_empty_null_and_lossy_projection() {
        assert_eq!(
            value(C::String(Some("".into()))).unwrap(),
            Value::Text(String::new())
        );
        assert_eq!(
            value(C::Binary(Some((&[][..]).into()))).unwrap(),
            Value::Bytes(vec![])
        );
        assert_eq!(value(C::String(None)).unwrap(), Value::Null);
        assert_eq!(
            name(T::Money).unwrap_err().kind,
            Kind::MoneyProjectionRequired
        );
        assert_eq!(name(T::SSVariant).unwrap_err().kind, Kind::UnsupportedType);
    }
}
