use super::{TableColumn, Target, numeric_type};
use datastratum_core::{Column, ExportFormat, Row, Value};
use datastratum_import::{Cell, Input, Problem, Result};
use std::{collections::HashSet, sync::Arc};

#[derive(Clone)]
pub struct Prepared {
    pub columns: Vec<Column>,
    pub preview: Vec<Row>,
    pub row_count: usize,
    pub preview_keys: Vec<String>,
    pub(super) fingerprint: String,
    pub(super) attnums: Vec<i16>,
    pub(super) rows: Arc<Vec<Vec<Option<String>>>>,
    pub(super) keys: Vec<usize>,
}
pub(super) fn key_label(row: &[Option<String>], keys: &[usize]) -> String {
    // Values in labels are intentionally bounded independently of import rows.
    let mut label = String::new();
    for (i, &k) in keys.iter().enumerate() {
        if i > 0 {
            label.push_str(", ");
        }
        if let Some(text) = &row[k] {
            for ch in text.chars() {
                if label.len() + ch.len_utf8() > 250 {
                    label.push('…');
                    return label;
                }
                label.push(ch);
            }
        }
    }
    label
}
fn decimal(text: &str, precision: usize, scale: usize) -> Option<String> {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (whole, frac) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if whole.is_empty() && frac.is_empty()
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
        || frac.len() > scale
    {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    if whole.len() > precision.checked_sub(scale)? {
        return None;
    }
    let mut out = String::with_capacity(whole.len().max(1) + scale + 2);
    if text.starts_with('-') && (!whole.is_empty() || frac.bytes().any(|n| n != b'0')) {
        out.push('-');
    }
    out.push_str(if whole.is_empty() { "0" } else { whole });
    if scale > 0 {
        out.push('.');
        out.push_str(frac);
        out.extend(std::iter::repeat_n('0', scale - frac.len()));
    }
    Some(out)
}
fn native(c: &TableColumn, cell: &Cell) -> Result<(Option<String>, Value)> {
    match cell {
        Cell::Null if c.nullable => return Ok((None, Value::Null)),
        Cell::Null => return Err(Problem::new("The target column requires a non-null value.")),
        Cell::Unsupported => {
            return Err(Problem::new(
                "Use a JSON string for exact numbers or text, or skip this unsupported field.",
            ));
        }
        Cell::Text(s) if s.contains('\0') => {
            return Err(Problem::new(
                "PostgreSQL text input cannot contain a zero byte.",
            ));
        }
        _ => (),
    }
    let Cell::Text(s) = cell else { unreachable!() };
    let (text, value) = match c.type_oid {
        20 => {
            let n = s
                .parse::<i64>()
                .map_err(|_| Problem::new("The value is not an exact signed 64-bit integer."))?
                .to_string();
            (n.clone(), Value::Int64(n))
        }
        25 => (s.clone(), Value::Text(s.clone())),
        1700 => {
            let (p, scale) =
                numeric_type(c).ok_or_else(|| Problem::new("Use a bounded numeric target."))?;
            let n = decimal(s, p, scale).ok_or_else(|| {
                Problem::new(&format!("The decimal exceeds precision {p} or scale {scale}, or contains unsupported characters."))
            })?;
            (n.clone(), Value::Decimal(n))
        }
        _ => {
            return Err(Problem::new(
                "The target type does not support verified import.",
            ));
        }
    };
    Ok((Some(text), value))
}

pub(super) fn prepare(target: &Target, input: &Input, mapping: &[Option<i16>]) -> Result<Prepared> {
    if input.row_count() == 0 {
        return Err(Problem::new(
            "The selected file contains no rows to append.",
        ));
    }
    if mapping.len() != input.fields.len() {
        return Err(Problem::new(
            "The mapping must include each source field exactly once.",
        ));
    }
    let mut order = Vec::new();
    for (position, attnum) in mapping.iter().enumerate() {
        if let Some(attnum) = attnum {
            let c = target
                .table
                .column(*attnum)
                .filter(|c| super::can_map(c))
                .ok_or_else(|| {
                    Problem::new("The selected target column cannot be appended and verified.")
                })?;
            if order
                .iter()
                .any(|(_, c): &(usize, &TableColumn)| c.attnum == *attnum)
            {
                return Err(Problem::new("A target column is mapped more than once."));
            }
            let ty = &input.fields[position].native_type;
            if input.format == ExportFormat::Parquet
                && !matches!((ty.as_str(), c.type_oid), ("BIGINT", 20) | ("VARCHAR", 25))
                && !(ty.starts_with("DECIMAL(") && c.type_oid == 1700)
            {
                return Err(Problem::new(
                    "The Parquet field and target require compatible native types.",
                )
                .at(1, Some(&c.name)));
            }
            order.push((position, c));
        }
    }
    let key = target.table.key.as_ref().expect("admitted primary key");
    for col in &target.table.columns {
        if (key.columns.contains(&col.attnum)
            || (!col.nullable && !col.has_default && !col.generated && !col.identity))
            && !order.iter().any(|(_, c)| c.attnum == col.attnum)
        {
            return Err(Problem::new(&format!(
                "Supply the required target column {}.",
                col.name
            )));
        }
    }
    order.sort_by_key(|(_, c)| c.attnum);
    let keys: Vec<_> = key
        .columns
        .iter()
        .map(|k| {
            order
                .iter()
                .position(|(_, c)| c.attnum == *k)
                .expect("mapped key")
        })
        .collect();
    let mut values = Vec::with_capacity(input.row_count());
    let mut preview = vec![];
    let mut preview_keys = vec![];
    let mut preview_bytes = 2usize;
    let mut bytes = 0usize;
    let mut showing = true;
    for (i, row) in input.rows().enumerate() {
        if row.len() != mapping.len() {
            return Err(Problem::new(
                "The source no longer matches the reviewed field mapping.",
            ));
        }
        bytes += std::mem::size_of::<Vec<Option<String>>>();
        let mut canonical = Vec::with_capacity(order.len());
        let mut display = Vec::with_capacity(order.len());
        for &(src, c) in &order {
            let (s, v) = native(c, &row[src]).map_err(|e| e.at(i + 1, Some(&c.name)))?;
            bytes += s.as_ref().map_or(0, String::capacity) + std::mem::size_of::<Option<String>>();
            if bytes > 64 * 1024 * 1024 {
                return Err(Problem::new("Mapped rows exceed the 64 MiB decoded limit."));
            }
            canonical.push(s);
            display.push(v);
        }
        if preview_keys.len() < 20 {
            preview_keys.push(key_label(&canonical, &keys));
        }
        if showing && preview.len() < 20 {
            let size = serde_json::to_vec(&display)
                .map_err(|_| Problem::new("The preview could not be encoded."))?
                .len();
            preview_bytes += size + usize::from(i > 0);
            showing = preview_bytes <= 128 * 1024;
            if showing {
                preview.push(display);
            }
        }
        values.push(canonical);
    }
    let mut seen = HashSet::with_capacity(values.len());
    for (i, row) in values.iter().enumerate() {
        let key: Vec<_> = keys
            .iter()
            .map(|k| row[*k].as_deref().expect("non-null primary key"))
            .collect();
        if !seen.insert(key) {
            return Err(Problem::new("The source repeats a primary key.").at(i + 1, None));
        }
    }
    drop(seen);
    Ok(Prepared {
        columns: order
            .iter()
            .map(|(_, c)| Column {
                name: c.name.clone(),
                native_type: c.native_type.clone(),
            })
            .collect(),
        preview,
        preview_keys,
        row_count: values.len(),
        fingerprint: target.fingerprint.clone(),
        attnums: order.iter().map(|(_, c)| c.attnum).collect(),
        rows: Arc::new(values),
        keys,
    })
}
