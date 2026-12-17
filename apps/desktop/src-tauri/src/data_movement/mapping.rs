use super::adapter::{Column, DataType, Table};
use datastratum_core::{
    MovementBlob, MovementBlobKind, MovementColumnMapping, MovementMappingReview, MovementRow,
    MovementWriteMode, Value,
};
use std::collections::HashSet;

pub(super) struct Binding {
    source_index: usize,
    source: DataType,
    destination: DataType,
    nullable: bool,
}

pub(super) struct Mapping {
    pub columns: Vec<String>,
    pub bindings: Vec<Binding>,
}

fn capacity(source: Option<u32>, destination: Option<u32>) -> bool {
    destination.is_none_or(|limit| source.is_some_and(|size| size <= limit))
}

pub(super) fn lossless(source: &DataType, destination: &DataType) -> bool {
    use DataType::*;
    match (source, destination) {
        (Unsupported, _) | (_, Unsupported) => false,
        (
            Integer { bits, signed },
            Integer {
                bits: target_bits,
                signed: target_signed,
            },
        ) => {
            if signed == target_signed {
                bits <= target_bits
            } else {
                !signed && *target_signed && bits < target_bits
            }
        }
        (
            Decimal { precision, scale },
            Decimal {
                precision: target_precision,
                scale: target_scale,
            },
        ) => match (precision, scale, target_precision, target_scale) {
            (_, _, None, None) => true,
            (Some(p), Some(s), Some(tp), Some(ts)) => {
                s <= ts && i32::from(*p) - i32::from(*s) <= i32::from(*tp) - i32::from(*ts)
            }
            _ => false,
        },
        (Float { bits }, Float { bits: target }) => bits <= target,
        (Text { limit }, Text { limit: target }) | (Bytes { limit }, Bytes { limit: target }) => {
            capacity(*limit, *target)
        }
        (Text { limit }, Utf16Text { limit: target }) => {
            limit.is_some_and(|limit| limit <= target / 2)
        }
        (Utf16Text { limit }, Text { limit: target }) => capacity(Some(*limit), *target),
        (Utf16Text { limit }, Utf16Text { limit: target }) => limit <= target,
        (
            Time { fraction, zoned },
            Time {
                fraction: target,
                zoned: target_zoned,
            },
        )
        | (
            Timestamp { fraction, zoned },
            Timestamp {
                fraction: target,
                zoned: target_zoned,
            },
        ) => zoned == target_zoned && fraction <= target,
        (TimestampOffset { fraction }, TimestampOffset { fraction: target }) => fraction <= target,
        (Boolean, Boolean) | (Date, Date) | (Uuid, Uuid) | (Json, Json) => true,
        _ => false,
    }
}

fn mapping_issue(source: &Column, destination: &Column) -> Option<String> {
    if !lossless(&source.data_type, &destination.data_type) {
        return Some("There is no verified lossless conversion between these native types.".into());
    }
    if source.data_type == DataType::Json
        && !source
            .native_type
            .eq_ignore_ascii_case(&destination.native_type)
    {
        return Some("The destination uses a different native JSON representation.".into());
    }
    None
}

pub(super) fn review(
    source: &Table,
    destination: &Table,
    selected: Option<&[MovementColumnMapping]>,
    reviews: &mut Vec<MovementMappingReview>,
    issues: &mut Vec<String>,
) -> Mapping {
    review_for_mode(
        source,
        destination,
        selected,
        MovementWriteMode::Append,
        &destination.primary_key,
        reviews,
        issues,
    )
}

pub(super) fn review_for_mode(
    source: &Table,
    destination: &Table,
    selected: Option<&[MovementColumnMapping]>,
    mode: MovementWriteMode,
    match_columns: &[String],
    reviews: &mut Vec<MovementMappingReview>,
    issues: &mut Vec<String>,
) -> Mapping {
    use MovementWriteMode::{Append, InsertMissing, UpdateOnly, Upsert};
    let accepts = |column: &Column| {
        let key = match_columns.contains(&column.name);
        let primary = destination.primary_key.contains(&column.name);
        match mode {
            Append | InsertMissing => column.writable,
            Upsert => column.writable && (key || (!primary && column.updatable)),
            UpdateOnly => key || (!primary && column.updatable),
        }
    };
    let proposed: Vec<_> = destination
        .columns
        .iter()
        .filter(|column| accepts(column) && source.columns.iter().any(|c| c.name == column.name))
        .map(|column| MovementColumnMapping {
            source: column.name.clone(),
            destination: column.name.clone(),
        })
        .collect();
    let mut mapped = HashSet::new();
    let mut plan = Mapping {
        columns: Vec::new(),
        bindings: Vec::new(),
    };
    for mapping in selected.unwrap_or(&proposed) {
        let input = source
            .columns
            .iter()
            .enumerate()
            .find(|(_, c)| c.name == mapping.source);
        let output = destination
            .columns
            .iter()
            .find(|c| c.name == mapping.destination);
        let issue = match (input, output) {
            (Some((_, input)), Some(output))
                if mapped.insert(mapping.destination.as_str()) && accepts(output) =>
            {
                mapping_issue(input, output)
            }
            (Some(_), Some(output)) if !accepts(output) => {
                Some("This destination column does not accept explicit values for the selected write mode.".into())
            }
            (Some(_), Some(_)) => Some("Assign only one source to each destination column.".into()),
            _ => Some("The mapped source or destination column is missing.".into()),
        };
        if let Some(message) = &issue {
            issues.push(format!(
                "{} → {}. {message}",
                mapping.source, mapping.destination
            ));
        } else if let (Some((source_index, input)), Some(output)) = (input, output) {
            plan.columns.push(output.name.clone());
            plan.bindings.push(Binding {
                source_index,
                source: input.data_type.clone(),
                destination: output.data_type.clone(),
                nullable: output.nullable && !match_columns.contains(&output.name),
            });
        }
        reviews.push(MovementMappingReview {
            mapping: mapping.clone(),
            source_type: input.map_or_else(String::new, |(_, c)| c.native_type.clone()),
            destination_type: output.map_or_else(String::new, |c| c.native_type.clone()),
            issue,
        });
    }
    if plan.columns.is_empty() {
        issues.push("Map at least one source column.".into());
    }
    if mode == Append
        && let Some(reason) = &destination.write_blocker
    {
        issues.push(reason.clone());
    }
    if match_columns.is_empty() {
        issues.push(
            if mode == Append {
                "The destination needs a stable primary key to match and verify rows."
            } else {
                "The destination needs a stable, non-null key to match and verify rows."
            }
            .into(),
        );
    }
    for column in &destination.columns {
        if ((mode != UpdateOnly && column.info().required) || match_columns.contains(&column.name))
            && !mapped.contains(column.name.as_str())
        {
            issues.push(format!("Map required destination column {}.", column.name));
        }
    }
    if mode == UpdateOnly
        && !plan
            .columns
            .iter()
            .any(|name| !match_columns.contains(name))
    {
        issues.push("Map at least one non-key destination column to update.".into());
    }
    plan
}

impl Mapping {
    pub fn rows(&self, input: Vec<MovementRow>, width: usize) -> Result<Vec<MovementRow>, String> {
        input
            .into_iter()
            .map(|row| {
                if row.values.len() != width {
                    return Err("The source returned a row with a changed column layout.".into());
                }
                let mut mapped = MovementRow::from(Vec::with_capacity(self.bindings.len()));
                for (position, binding) in self.bindings.iter().enumerate() {
                    if let Some(blob) = row.blobs.get(&binding.source_index) {
                        if !blob_fits(blob, &binding.destination) {
                            return Err("A source value cannot be represented exactly by its reviewed destination type.".into());
                        }
                        mapped.values.push(Value::Null);
                        mapped.blobs.insert(position, blob.clone());
                        continue;
                    }
                    let value = &row.values[binding.source_index];
                    if !binding.nullable && *value == Value::Null {
                        return Err(
                            "A source row has NULL in a reviewed non-null destination field."
                                .into(),
                        );
                    }
                    mapped.values.push(convert(value, &binding.source, &binding.destination)?);
                }
                Ok(mapped)
            })
            .collect()
    }
}

fn blob_fits(blob: &MovementBlob, target: &DataType) -> bool {
    match (blob.kind, target) {
        (MovementBlobKind::Text, DataType::Text { limit }) => {
            limit.is_none_or(|max| blob.chars <= u64::from(max))
        }
        (MovementBlobKind::Text, DataType::Utf16Text { limit }) => {
            blob.utf16_units <= u64::from(*limit)
        }
        (MovementBlobKind::Bytes, DataType::Bytes { limit }) => {
            limit.is_none_or(|max| blob.length <= u64::from(max))
        }
        _ => false,
    }
}

fn convert(value: &Value, source: &DataType, target: &DataType) -> Result<Value, String> {
    use DataType::*;
    match (value, target) {
        (Value::Float(value), Float { bits: 64 }) if matches!(source, Float { bits: 32 }) => value
            .parse::<f32>()
            .map(|value| Value::Float(f64::from(value).to_string()))
            .map_err(|_| {
                "A source floating-point value was outside the reviewed native representation."
                    .into()
            }),
        (Value::Null, _)
        | (Value::Bool(_), Boolean)
        | (Value::Float(_), Float { .. })
        | (Value::Decimal(_), Decimal { .. })
        | (Value::Temporal(_), Date)
        | (Value::Json(_), Json) => Ok(value.clone()),
        (Value::Temporal(text), Time { fraction, .. }) => temporal(text, *fraction, None),
        (Value::Temporal(text), Timestamp { fraction, zoned }) => {
            temporal(text, *fraction, zoned.then_some("Z"))
        }
        // SQL Server datetimeoffset is written through CONVERT style 126.
        // Keep the numeric zero offset its own readback uses.
        (Value::Temporal(text), TimestampOffset { fraction }) => {
            temporal(text, *fraction, Some("+00:00"))
        }
        (Value::Uuid(value), Uuid) => uuid::Uuid::parse_str(value)
            .map(|value| Value::Uuid(value.to_string()))
            .map_err(|_| "A source UUID is outside the reviewed native representation.".into()),
        (Value::Text(text), Text { limit })
            if limit.is_none_or(|max| text.chars().count() <= max as usize) =>
        {
            Ok(value.clone())
        }
        (Value::Text(text), Utf16Text { limit })
            if text.encode_utf16().count() <= *limit as usize =>
        {
            Ok(value.clone())
        }
        (Value::Bytes(bytes), Bytes { limit })
            if limit.is_none_or(|max| bytes.len() <= max as usize) =>
        {
            Ok(value.clone())
        }
        (Value::Int64(n), Integer { bits, signed: true })
            if n.parse::<i64>().is_ok_and(|n| signed_fits(n, *bits)) =>
        {
            Ok(value.clone())
        }
        (
            Value::UInt64(n),
            Integer {
                bits,
                signed: false,
            },
        ) if n.parse::<u64>().is_ok_and(|n| {
            u64::BITS == u32::from(*bits) || n.checked_shr(u32::from(*bits)) == Some(0)
        }) =>
        {
            Ok(value.clone())
        }
        (Value::UInt64(n), Integer { bits, signed: true })
            if n.parse::<i64>().is_ok_and(|n| signed_fits(n, *bits)) =>
        {
            Ok(Value::Int64(n.clone()))
        }
        _ => Err(
            "A source value cannot be represented exactly by its reviewed destination type.".into(),
        ),
    }
}

/// Spell temporal text the way every destination reads it: `T` between date
/// and time, no trailing fraction zeros, and one spelling, `utc`, for an
/// instant's zero UTC offset. A non-zero fraction digit beyond the
/// destination's precision is refused, never truncated.
fn temporal(text: &str, fraction: u8, utc: Option<&str>) -> Result<Value, String> {
    let mut text = match text.split_once(' ') {
        Some((day, time)) if time.starts_with(|c: char| c.is_ascii_digit()) => {
            format!("{day}T{time}")
        }
        _ => text.to_owned(),
    };
    if let Some(dot) = text.find('.') {
        let end = text[dot + 1..]
            .find(|c: char| !c.is_ascii_digit())
            .map_or(text.len(), |i| dot + 1 + i);
        let kept = text[dot + 1..end].trim_end_matches('0').len();
        if kept > usize::from(fraction) {
            return Err(
                "A source time value has more fractional-second digits than its reviewed destination type keeps."
                    .into(),
            );
        }
        let cut = if kept == 0 { dot } else { dot + 1 + kept };
        text.replace_range(cut..end, "");
    }
    if let Some(utc) = utc
        && let Some(start) = text.find(':')
        && let Some(at) = text[start..].find(['+', '-', 'Z']).map(|i| start + i)
        && (text[at..] == *"Z"
            || (text.len() > at + 1 && text[at + 1..].bytes().all(|b| b == b'0' || b == b':')))
    {
        text.replace_range(at.., utc);
    }
    Ok(Value::Temporal(text))
}

fn signed_fits(number: i64, bits: u8) -> bool {
    if bits == 0 || bits > 64 {
        return false;
    }
    let shift = 64 - bits;
    (number << shift) >> shift == number
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converted(text: &str, target: DataType) -> Result<Value, String> {
        convert(&Value::Temporal(text.into()), &target, &target)
    }

    #[test]
    fn temporal_text_is_spelled_for_every_destination_and_never_truncated() {
        use DataType::*;
        let temporal = |text: &str| Ok(Value::Temporal(text.into()));
        let local = |fraction| Timestamp {
            fraction,
            zoned: false,
        };
        // PostgreSQL timestamp(0) into MySQL datetime.
        assert_eq!(
            converted("2024-01-01T12:00:00.000000", local(0)),
            temporal("2024-01-01T12:00:00")
        );
        // MySQL DATETIME into SQL Server datetime2.
        assert_eq!(
            converted("2024-01-01 12:00:00.500000", local(7)),
            temporal("2024-01-01T12:00:00.5")
        );
        assert_eq!(
            converted(
                "12:00:00.000000",
                Time {
                    fraction: 0,
                    zoned: false
                }
            ),
            temporal("12:00:00")
        );
        let instant = Timestamp {
            fraction: 6,
            zoned: true,
        };
        for utc in [
            "2024-01-01 12:00:00+00",
            "2024-01-01T12:00:00+00:00",
            "2024-01-01T12:00:00.000000Z",
        ] {
            assert_eq!(
                converted(utc, instant.clone()),
                temporal("2024-01-01T12:00:00Z")
            );
        }
        assert_eq!(
            converted(
                "0001-01-01T22:30:00.0000009-01:30",
                TimestampOffset { fraction: 7 }
            ),
            temporal("0001-01-01T22:30:00.0000009-01:30")
        );
        // SQL Server datetimeoffset keeps the numeric zero offset it reads back.
        for utc in [
            "2024-01-01T12:00:00.0000000+00:00",
            "2024-01-01T12:00:00Z",
            "2024-01-01 12:00:00-00:00",
        ] {
            assert_eq!(
                converted(utc, TimestampOffset { fraction: 7 }),
                temporal("2024-01-01T12:00:00+00:00")
            );
        }
        assert_eq!(converted("2024-01-01", Date), temporal("2024-01-01"));
        assert_eq!(converted("infinity", local(6)), temporal("infinity"));
        for (text, target) in [
            ("2024-01-01T12:00:00.000001", local(0)),
            ("2024-01-01 12:00:00.1234567", local(6)),
            (
                "12:00:00.5",
                Time {
                    fraction: 0,
                    zoned: false,
                },
            ),
        ] {
            assert!(converted(text, target).is_err(), "{text}");
        }
    }
}
