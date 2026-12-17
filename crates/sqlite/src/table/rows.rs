use super::{
    Access, Cursor, Error, Failure, Owner, Page, Result, Review, Shape, Value, quote,
    schema::Encoding,
};
use datastratum_core::TableQuery;
use rusqlite::{
    Connection, params_from_iter,
    types::{ToSqlOutput, ValueRef},
};
use std::sync::Arc;

const PAGE_ROWS: usize = 25;
const CELL_BYTES: usize = 64 * 1024;
pub(super) const MAX_OFFSET: usize = 500_000;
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
                Value::Bool(b) => ValueRef::Integer(i64::from(*b)),
                Value::Null => ValueRef::Null,
                Value::Temporal(t) | Value::Json(t) | Value::Decimal(t) => {
                    ValueRef::Text(t.as_bytes())
                }
                _ => return Err(Failure::Invalid.into()),
            }))
        })
        .collect()
}
pub(super) fn cost(v: &Value) -> usize {
    32 + match v {
        Value::Text(t) | Value::Temporal(t) | Value::Json(t) | Value::Decimal(t) => t.len() * 6,
        Value::NativeBinary(b) | Value::Bytes(b) => b.len() * 4,
        Value::Int64(n) | Value::Float(n) => n.len(),
        _ => 0,
    }
}
impl Cursor {
    pub fn byte_len(&self) -> usize {
        self.values.iter().map(cost).sum::<usize>()
            + self.query.as_ref().map_or(0, |query| {
                128 + query.order.len() * 32
                    + query
                        .filters
                        .iter()
                        .map(|f| f.value.as_ref().map_or(32, cost))
                        .sum::<usize>()
            })
    }
}
pub(super) fn projection(shape: &Shape) -> String {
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
pub(super) fn capture(
    row: &rusqlite::Row<'_>,
    shape: &Shape,
    budget: &mut usize,
) -> Result<Vec<Option<Value>>> {
    capture_ordered(row, shape, budget, &[])
}

fn capture_ordered(
    row: &rusqlite::Row<'_>,
    shape: &Shape,
    budget: &mut usize,
    order: &[usize],
) -> Result<Vec<Option<Value>>> {
    // Reserve omission markers and array delimiters. Capture order keys first
    // so wide rows can continue paging even when other cells exceed the budget.
    let width = shape.columns.len();
    *budget = budget.checked_sub(width * 5 + 3).ok_or(Failure::Limit)?;
    let mut result = vec![None; width];
    for i in order
        .iter()
        .copied()
        .chain((0..width).filter(|i| !order.contains(i)))
    {
        let v = cell(row, i, shape)?;
        if let Some(v) = v
            && let Some(left) = budget.checked_sub(if matches!(v, Value::Null) {
                11
            } else {
                cost(&v) - 5
            })
        {
            *budget = left;
            result[i] = Some(v);
        }
    }
    Ok(result)
}
pub(super) fn page(
    db: &Connection,
    owner: &Arc<Owner>,
    query: Option<&TableQuery>,
    after: Option<&Cursor>,
    seek: Option<usize>,
    remaining: Option<usize>,
) -> Result<Page> {
    let shape = &owner.shape;
    if seek.is_some_and(|seek| seek > MAX_OFFSET || shape.key.is_empty() || after.is_some()) {
        return Err(Failure::Invalid.into());
    }
    let mut sql = format!("SELECT {} FROM {}", projection(shape), shape.table_sql());
    let fallback = TableQuery {
        limit: PAGE_ROWS as u16,
        ..Default::default()
    };
    let effective_query = query.or_else(|| shape.key.is_empty().then_some(&fallback));
    let (values, order, offset, limit) = if let Some(query) = effective_query {
        let clauses = super::query::clauses(shape, query, after)?;
        sql.push_str(&clauses.sql);
        (
            clauses.values,
            clauses.ordered_columns,
            clauses.offset,
            usize::from(query.limit),
        )
    } else {
        if after.is_some() {
            sql.push_str(" WHERE ");
            sql.push_str(&shape.predicate(">"));
        }
        if !shape.key.is_empty() {
            sql.push_str(" ORDER BY ");
            sql.push_str(&shape.key_sql());
        }
        (
            after.map_or_else(Vec::new, |cursor| cursor.values.clone()),
            shape.key.clone(),
            None,
            PAGE_ROWS,
        )
    };
    if offset.is_some_and(|offset| offset > MAX_OFFSET) {
        return Err(Failure::Limit.into());
    }
    let limit = remaining.unwrap_or(limit);
    if limit == 0 || limit > 1000 {
        return Err(Failure::Invalid.into());
    }
    sql.push_str(&format!(" LIMIT {}", limit + 1));
    if let Some(offset) = seek.or(offset) {
        sql.push_str(&format!(" OFFSET {offset}"));
    }
    let bound = params(&values)?;
    let mut stmt = db.prepare(&sql)?;
    let mut cursor = stmt.query(params_from_iter(bound))?;
    let mut rows = Vec::with_capacity(limit);
    let mut budget = PAGE_BYTES - 2;
    let mut more = false;
    while let Some(row) = cursor.next()? {
        if rows.len() == limit {
            more = true;
            break;
        }
        let mut row_budget = PAGE_BYTES - 2;
        let values = capture_ordered(row, shape, &mut row_budget, &order)?;
        let used = PAGE_BYTES - 2 - row_budget;
        if used > budget {
            more = true;
            break;
        }
        budget -= used;
        rows.push(values);
    }
    let mut limited = rows.iter().flatten().any(Option::is_none);
    let next = if more && let Some(offset) = offset {
        let next = offset + rows.len();
        if rows.is_empty() || next > MAX_OFFSET {
            limited = true;
            None
        } else {
            Some(Cursor {
                owner: owner.clone(),
                values: vec![],
                query: query.cloned(),
                offset: Some(next),
            })
        }
    } else if more && !shape.key.is_empty() {
        let last = rows.last().ok_or(Failure::Limit)?;
        let key = order
            .iter()
            .map(|&i| last[i].clone())
            .collect::<Option<Vec<_>>>();
        if key
            .as_ref()
            .is_none_or(|k| query.is_none() && k.iter().any(|v| matches!(v, Value::Null)))
        {
            limited = true;
            None
        } else {
            key.map(|values| Cursor {
                owner: owner.clone(),
                values,
                query: query.cloned(),
                offset: None,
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
        column_options: shape.column_options.clone(),
        rows,
        key: shape.key.clone(),
        next,
        read_only: if owner.access == Access::ReadOnly && !shape.key.is_empty() {
            Some("The file was opened read-only.".into())
        } else {
            shape.read_only.clone()
        },
        limited,
        owner: owner.clone(),
    })
}

pub(super) fn count(db: &Connection, shape: &Shape, query: &TableQuery) -> Result<u64> {
    let clauses = super::query::clauses(shape, query, None)?;
    let sql = format!(
        "SELECT COUNT(*) FROM {}{}",
        shape.table_sql(),
        &clauses.sql[..clauses.predicate_len]
    );
    let bound = params(&clauses.values)?;
    let count: i64 = db.query_row(&sql, params_from_iter(bound), |row| row.get(0))?;
    u64::try_from(count).map_err(|_| Failure::Limit.into())
}
pub(super) fn lookup(db: &Connection, review: &Review) -> Result<Option<Vec<Value>>> {
    lookup_key(db, &review.owner.shape, &review.key_values())
}
pub(super) fn lookup_key(
    db: &Connection,
    shape: &Shape,
    key: &[Value],
) -> Result<Option<Vec<Value>>> {
    let sql = format!(
        "SELECT {} FROM {} WHERE {} LIMIT 2",
        projection(shape),
        shape.table_sql(),
        shape.predicate("=")
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(params(key)?))?;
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
