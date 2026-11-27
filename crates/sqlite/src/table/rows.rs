use super::{
    Access, Cursor, Error, Failure, Owner, Page, Result, Review, Shape, Value, quote,
    schema::Encoding,
};
use rusqlite::{
    Connection, params_from_iter,
    types::{ToSqlOutput, ValueRef},
};
use std::sync::Arc;

const PAGE_ROWS: usize = 25;
const CELL_BYTES: usize = 64 * 1024;
// A BLOB octet can occupy four JSON bytes. Account for this before retaining it.
const PAGE_BYTES: usize = 512 * 1024;

pub(super) fn params(values: &[Value]) -> Result<Vec<ToSqlOutput<'_>>> {
    values
        .iter()
        .map(|v| {
            Ok(ToSqlOutput::Borrowed(match v {
                Value::Int64(n) => ValueRef::Integer(n.parse().map_err(|_| Failure::Invalid)?),
                Value::Text(t) => ValueRef::Text(t.as_bytes()),
                Value::NativeBinary(b) => ValueRef::Text(b),
                Value::Bytes(b) => ValueRef::Blob(b),
                Value::Float(n) => ValueRef::Real(n.parse().map_err(|_| Failure::Invalid)?),
                _ => return Err(Failure::Invalid.into()),
            }))
        })
        .collect()
}
fn cost(v: &Value) -> usize {
    32 + match v {
        Value::Text(t) => t.len() * 6,
        Value::NativeBinary(b) | Value::Bytes(b) => b.len() * 4,
        Value::Int64(n) | Value::Float(n) => n.len(),
        _ => 0,
    }
}
impl Cursor {
    pub fn byte_len(&self) -> usize {
        self.values.iter().map(cost).sum()
    }
}
fn projection(shape: &Shape) -> String {
    let names: Vec<_> = shape.columns.iter().map(|c| quote(&c.name)).collect();
    if shape.encoding == Encoding::Utf8 || shape.object.kind == crate::catalog::ObjectKind::View {
        return names.join(", ");
    }
    // SQLite converts UTF-16 text on column_text. Preserve its source bytes for
    // validation, so malformed surrogate sequences never authorize a row edit.
    let raw = names
        .iter()
        .map(|name| format!("CASE WHEN typeof({name})='text' THEN CAST({name} AS BLOB) END"));
    names
        .iter()
        .cloned()
        .chain(raw)
        .collect::<Vec<_>>()
        .join(", ")
}
fn cell(row: &rusqlite::Row<'_>, i: usize, shape: &Shape) -> rusqlite::Result<Option<Value>> {
    Ok(Some(match row.get_ref(i)? {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(n) => Value::Int64(n.to_string()),
        ValueRef::Real(n) => Value::Float(n.to_string()),
        ValueRef::Blob(b) if b.len() <= CELL_BYTES => Value::Bytes(b.to_vec()),
        ValueRef::Text(b) if b.len() <= CELL_BYTES => {
            if shape.encoding != Encoding::Utf8
                && shape.object.kind != crate::catalog::ObjectKind::View
            {
                let raw = row.get_ref(i + shape.columns.len())?.as_blob()?;
                if raw.len() > CELL_BYTES || !raw.len().is_multiple_of(2) {
                    return Ok(None);
                }
                let units = raw
                    .chunks_exact(2)
                    .map(|p| {
                        if shape.encoding == Encoding::Utf16Be {
                            u16::from_be_bytes([p[0], p[1]])
                        } else {
                            u16::from_le_bytes([p[0], p[1]])
                        }
                    })
                    .collect::<Vec<_>>();
                let Ok(text) = String::from_utf16(&units) else {
                    return Ok(None);
                };
                Value::Text(text)
            } else {
                match std::str::from_utf8(b) {
                    Ok(t) => Value::Text(t.to_owned()),
                    Err(_) => Value::NativeBinary(b.to_vec()),
                }
            }
        }
        _ => return Ok(None),
    }))
}
fn capture(
    row: &rusqlite::Row<'_>,
    shape: &Shape,
    budget: &mut usize,
) -> Result<Vec<Option<Value>>> {
    let mut result = Vec::with_capacity(shape.columns.len());
    for i in 0..shape.columns.len() {
        let v = cell(row, i, shape)?;
        if let Some(v) = v
            && let Some(left) = budget.checked_sub(cost(&v))
        {
            *budget = left;
            result.push(Some(v))
        } else {
            result.push(None)
        }
    }
    Ok(result)
}
pub(super) fn page(db: &Connection, owner: &Arc<Owner>, after: Option<&Cursor>) -> Result<Page> {
    let shape = &owner.shape;
    let mut sql = format!("SELECT {} FROM {}", projection(shape), shape.table_sql());
    if after.is_some() {
        sql.push_str(" WHERE ");
        sql.push_str(&shape.predicate(">"));
    }
    if !shape.key.is_empty() {
        sql.push_str(" ORDER BY ");
        sql.push_str(&shape.key_sql());
    }
    sql.push_str(" LIMIT 26");
    let bound = after
        .map(|c| params(&c.values))
        .transpose()?
        .unwrap_or_default();
    let mut stmt = db.prepare(&sql)?;
    let mut cursor = stmt.query(params_from_iter(bound))?;
    let mut rows = Vec::with_capacity(PAGE_ROWS);
    let mut budget = PAGE_BYTES;
    let mut more = false;
    while let Some(row) = cursor.next()? {
        if rows.len() == PAGE_ROWS {
            more = true;
            break;
        }
        let mut row_budget = PAGE_BYTES;
        let values = capture(row, shape, &mut row_budget)?;
        let used = PAGE_BYTES - row_budget;
        if used > budget {
            more = true;
            break;
        }
        budget -= used;
        rows.push(values);
    }
    let mut limited = rows.iter().flatten().any(Option::is_none);
    let next = if more && !shape.key.is_empty() {
        let last = rows.last().ok_or(Failure::Limit)?;
        let key = shape
            .key
            .iter()
            .map(|&i| last[i].clone())
            .collect::<Option<Vec<_>>>();
        if key
            .as_ref()
            .is_none_or(|k| k.iter().any(|v| matches!(v, Value::Null)))
        {
            limited = true;
            None
        } else {
            key.map(|values| Cursor {
                owner: owner.clone(),
                values,
            })
        }
    } else {
        if more {
            limited = true;
        }
        None
    };
    Ok(Page {
        columns: shape.columns.clone(),
        rows,
        key: shape.key.clone(),
        next,
        read_only: if owner.access == Access::ReadOnly {
            Some("The file was opened read-only.".into())
        } else {
            shape.read_only.clone()
        },
        limited,
        owner: owner.clone(),
    })
}
pub(super) fn lookup(db: &Connection, review: &Review) -> Result<Option<Vec<Value>>> {
    let shape = &review.owner.shape;
    let sql = format!(
        "SELECT {} FROM {} WHERE {} LIMIT 2",
        projection(shape),
        shape.table_sql(),
        shape.predicate("=")
    );
    let key = review.key_values();
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(params(&key)?))?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let mut budget = PAGE_BYTES;
    let values = capture(row, shape, &mut budget)?
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(Failure::Limit)?;
    if rows.next()?.is_some() {
        return Err(Error::from(Failure::Invalid));
    }
    Ok(Some(values))
}
