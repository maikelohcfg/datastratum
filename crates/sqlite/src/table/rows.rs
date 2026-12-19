use super::{
    Access, Cursor, Error, Failure, Owner, Page, Read, Result, Review, Shape, Value, quote,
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
/// The legacy read without a query: 25 rows by declared key.
pub(super) fn page(db: &Connection, owner: &Arc<Owner>, after: Option<&Cursor>) -> Result<Page> {
    let shape = &owner.shape;
    if shape.key.is_empty() {
        let fallback = TableQuery {
            limit: PAGE_ROWS as u16,
            ..Default::default()
        };
        let read = match after {
            Some(cursor) => Read::After(cursor),
            None => Read::First,
        };
        return window(db, owner, &fallback, read, PAGE_ROWS);
    }
    if after.is_some_and(|cursor| cursor.query.is_some() || !Arc::ptr_eq(&cursor.owner, owner)) {
        return Err(Failure::Invalid.into());
    }
    let mut sql = format!("SELECT {} FROM {}", projection(shape), shape.table_sql());
    if after.is_some() {
        sql.push_str(" WHERE ");
        sql.push_str(&shape.predicate(">"));
    }
    sql.push_str(" ORDER BY ");
    sql.push_str(&shape.key_sql());
    sql.push_str(&format!(" LIMIT {}", PAGE_ROWS + 1));
    let values = after.map_or_else(Vec::new, |cursor| cursor.values.clone());
    let bound = params(&values)?;
    let mut stmt = db.prepare(&sql)?;
    let mut cursor = stmt.query(params_from_iter(bound))?;
    let mut rows = Vec::with_capacity(PAGE_ROWS);
    let mut budget = PAGE_BYTES - 2;
    let mut more = false;
    while let Some(row) = cursor.next()? {
        if rows.len() == PAGE_ROWS {
            more = true;
            break;
        }
        let mut row_budget = PAGE_BYTES - 2;
        let values = capture_ordered(row, shape, &mut row_budget, &shape.key)?;
        let used = PAGE_BYTES - 2 - row_budget;
        if used > budget {
            more = true;
            break;
        }
        budget -= used;
        rows.push(values);
    }
    let mut limited = rows.iter().flatten().any(Option::is_none);
    let next = if more {
        let key = rows.last().and_then(|last| {
            shape
                .key
                .iter()
                .map(|&i| last[i].clone())
                .collect::<Option<Vec<_>>>()
        });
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
                query: None,
                offset: None,
                end: false,
            })
        }
    } else {
        None
    };
    Ok(finish(owner, rows, next, None, limited))
}

fn finish(
    owner: &Arc<Owner>,
    rows: Vec<Vec<Option<Value>>>,
    next: Option<Cursor>,
    previous: Option<Cursor>,
    limited: bool,
) -> Page {
    let shape = &owner.shape;
    Page {
        columns: shape.columns.clone(),
        column_options: shape.column_options.clone(),
        rows,
        key: shape.key.clone(),
        next,
        previous,
        read_only: if owner.access == Access::ReadOnly && !shape.key.is_empty() {
            Some("The file was opened read-only.".into())
        } else {
            shape.read_only.clone()
        },
        limited,
        owner: owner.clone(),
    }
}

/// Read the cursor values of the row with these declared key values, or this
/// rowid, within the query's filters.
fn locate(
    db: &Connection,
    owner: &Arc<Owner>,
    query: &TableQuery,
    key: &[Value],
) -> Result<Option<Vec<Value>>> {
    let shape = &owner.shape;
    let clauses = super::query::clauses(shape, query, None, false, false)?;
    let mut values = clauses.values;
    let mut conditions = vec![];
    if !shape.key.is_empty() {
        if key.len() != shape.key.len() {
            return Err(Failure::Invalid.into());
        }
        for (&column, value) in shape.key.iter().zip(key) {
            if !shape.key_type(column, value) || cost(value) > 8192 {
                return Err(Failure::Invalid.into());
            }
            conditions.push(format!(
                "{} COLLATE BINARY = ?",
                quote(&shape.columns[column].name)
            ));
            values.push(value.clone());
        }
    } else if let (Some(alias), [value @ Value::Int64(_)]) = (clauses.rowid, key) {
        conditions.push(format!("{alias} = ?"));
        values.push(value.clone());
    } else {
        return Err(Failure::Invalid.into());
    }
    let predicate = &clauses.sql[..clauses.predicate_len];
    let joiner = if predicate.is_empty() {
        " WHERE "
    } else {
        " AND "
    };
    let rowid = clauses
        .rowid
        .map_or_else(String::new, |alias| format!(", {alias}"));
    let sql = format!(
        "SELECT {}{rowid} FROM {}{predicate}{joiner}{} LIMIT 1",
        projection(shape),
        shape.table_sql(),
        conditions.join(" AND ")
    );
    let bound = params(&values)?;
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(bound))?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let mut budget = PAGE_BYTES - 2;
    let captured = capture_ordered(row, shape, &mut budget, &clauses.ordered_columns)?;
    let rowid = match clauses.rowid {
        Some(_) => Some(row.get::<_, i64>(row.as_ref().column_count() - 1)?),
        None => None,
    };
    cursor_values(&captured, &clauses.ordered_columns, rowid)
        .map(Some)
        .ok_or_else(|| Failure::Limit.into())
}

fn cursor_values(
    row: &[Option<Value>],
    columns: &[usize],
    rowid: Option<i64>,
) -> Option<Vec<Value>> {
    columns
        .iter()
        .map(|&i| row[i].clone())
        .chain(rowid.map(|id| Some(Value::Int64(id.to_string()))))
        .collect()
}

/// Read one bounded page of `query` in either direction.
pub(super) fn window(
    db: &Connection,
    owner: &Arc<Owner>,
    query: &TableQuery,
    read: Read<'_>,
    remaining: usize,
) -> Result<Page> {
    let shape = &owner.shape;
    if remaining == 0 || remaining > 1000 {
        return Err(Failure::Invalid.into());
    }
    let keyed = !shape.key.is_empty() || shape.rowid.is_some();
    let bound = |cursor: &Cursor| {
        if Arc::ptr_eq(&cursor.owner, owner)
            && cursor.query.as_ref() == Some(query)
            && (cursor.offset.is_none() == keyed)
        {
            Ok(())
        } else {
            Err(Error::from(Failure::Invalid))
        }
    };
    // Plan the read: its direction, its boundary, offset and row budget.
    let (backward, boundary, mut offset, inclusive, take) = match read {
        Read::First => (false, None, 0, false, remaining),
        Read::Seek(skip) => (false, None, skip, false, remaining),
        Read::Last => (true, None, 0, false, remaining),
        Read::After(cursor) => {
            bound(cursor)?;
            match cursor.offset {
                None => (false, Some(cursor.values.clone()), 0, false, remaining),
                Some(skip) if !cursor.end => (false, None, skip, false, remaining),
                Some(end) if end > 0 => {
                    let take = remaining.min(end);
                    (true, None, end - take, false, take)
                }
                Some(_) => return Err(Failure::Invalid.into()),
            }
        }
        Read::Before(cursor) => {
            bound(cursor)?;
            match cursor.offset {
                None => (true, Some(cursor.values.clone()), 0, false, remaining),
                Some(end) if cursor.end => (true, None, end, false, remaining),
                Some(skip) if skip > 0 => {
                    let take = remaining.min(skip);
                    (false, None, skip - take, false, take)
                }
                Some(_) => return Err(Failure::Invalid.into()),
            }
        }
        Read::Key(key) => match locate(db, owner, query, key)? {
            Some(target) => (false, Some(target), 0, true, remaining),
            None => return Ok(finish(owner, vec![], None, None, false)),
        },
    };
    let clauses = super::query::clauses(shape, query, boundary.as_deref(), inclusive, backward)?;
    let rowid_select = clauses
        .rowid
        .map_or_else(String::new, |alias| format!(", {alias}"));
    let mut sql = format!(
        "SELECT {}{rowid_select} FROM {}{} LIMIT {}",
        projection(shape),
        shape.table_sql(),
        clauses.sql,
        take + 1
    );
    if offset > 0 {
        sql.push_str(&format!(" OFFSET {offset}"));
    }
    let order = &clauses.ordered_columns;
    let bound = params(&clauses.values)?;
    let mut stmt = db.prepare(&sql)?;
    let rowid_index = stmt.column_count() - 1;
    let mut cursor = stmt.query(params_from_iter(bound))?;
    // A keyless read toward the current page's offset boundary receives the
    // rows next to that boundary last. When the page budget fills, it drops
    // the earliest rows instead, so no row between this page and that one is
    // skipped.
    let boundary_last = !keyed
        && match read {
            Read::Before(cursor) => !cursor.end,
            Read::After(cursor) => cursor.end,
            _ => false,
        };
    let mut rows = std::collections::VecDeque::with_capacity(take);
    let mut sizes = std::collections::VecDeque::with_capacity(take);
    let mut rowids = Vec::new();
    let mut budget = PAGE_BYTES - 2;
    let mut more = false;
    let mut received = 0;
    while let Some(row) = cursor.next()? {
        if received == take {
            more = true;
            break;
        }
        received += 1;
        let mut row_budget = PAGE_BYTES - 2;
        let values = capture_ordered(row, shape, &mut row_budget, order)?;
        let used = PAGE_BYTES - 2 - row_budget;
        while boundary_last && used > budget {
            let Some(size) = sizes.pop_front() else {
                break;
            };
            rows.pop_front();
            budget += size;
            offset += 1;
        }
        if used > budget {
            more = true;
            break;
        }
        budget -= used;
        if clauses.rowid.is_some() {
            rowids.push(row.get::<_, i64>(rowid_index)?);
        }
        rows.push_back(values);
        sizes.push_back(used);
    }
    let mut rows = Vec::from(rows);
    if backward {
        rows.reverse();
        rowids.reverse();
    }
    let mut limited = rows.iter().flatten().any(Option::is_none);
    let make = |values: Vec<Value>, offset: Option<usize>, end: bool| Cursor {
        owner: owner.clone(),
        values,
        query: Some(query.clone()),
        offset,
        end,
    };
    let (next, previous) = if keyed {
        let mut at = |index: usize| {
            let key = rows
                .get(index)
                .and_then(|row| cursor_values(row, order, rowids.get(index).copied()));
            if key.is_none() {
                // A key cell beyond the value budget cannot continue the order.
                limited = true;
            }
            key.map(|values| make(values, None, false))
        };
        let last = rows.len().wrapping_sub(1);
        if backward {
            let later = matches!(read, Read::Before(_));
            (
                if later && !rows.is_empty() {
                    at(last)
                } else {
                    None
                },
                if more { at(0) } else { None },
            )
        } else {
            let earlier = match read {
                Read::First => false,
                Read::Seek(skip) => skip > 0,
                Read::After(_) => true,
                Read::Key(_) => match boundary.as_deref() {
                    Some(target) => earlier_row(db, shape, query, target)?,
                    None => false,
                },
                Read::Before(_) | Read::Last => unreachable!(),
            };
            (
                if more { at(last) } else { None },
                if earlier && !rows.is_empty() {
                    at(0)
                } else {
                    None
                },
            )
        }
    } else if backward {
        (
            (offset > 0).then(|| make(vec![], Some(offset), true)),
            more.then(|| make(vec![], Some(offset + rows.len()), true)),
        )
    } else {
        // Advance by retained rows so a short byte-limited page skips no rows.
        (
            more.then(|| make(vec![], Some(offset + rows.len()), false)),
            (offset > 0).then(|| make(vec![], Some(offset), false)),
        )
    };
    if more && rows.is_empty() {
        limited = true;
    }
    Ok(finish(owner, rows, next, previous, limited))
}

/// Whether a filtered row precedes the boundary in the query's order.
fn earlier_row(
    db: &Connection,
    shape: &Shape,
    query: &TableQuery,
    boundary: &[Value],
) -> Result<bool> {
    let clauses = super::query::clauses(shape, query, Some(boundary), false, true)?;
    let sql = format!(
        "SELECT 1 FROM {}{} LIMIT 1",
        shape.table_sql(),
        &clauses.sql[..clauses.predicate_len]
    );
    let bound = params(&clauses.values)?;
    Ok(db.prepare(&sql)?.exists(params_from_iter(bound))?)
}

/// The row count SQLite's planner recorded during ANALYZE, when present.
pub(super) fn estimate(db: &Connection, shape: &Shape) -> Result<Option<u64>> {
    if shape.object.kind != crate::catalog::ObjectKind::Table
        || !db
            .prepare("SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='sqlite_stat1'")?
            .exists([])?
    {
        return Ok(None);
    }
    let mut stmt = db.prepare(
        "SELECT substr(s.stat,1,32) FROM main.sqlite_stat1 s
         LEFT JOIN temp.pragma_index_list(?1,'main') i ON i.name=s.idx COLLATE BINARY
         WHERE s.tbl=?1 COLLATE BINARY
           AND (s.idx IS NULL OR i.partial=0 OR s.idx=?1 COLLATE BINARY)
         ORDER BY (s.idx IS NOT NULL),s.idx COLLATE BINARY LIMIT 1",
    )?;
    let mut rows = stmt.query([&shape.object.name])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    Ok(row
        .get::<_, Option<String>>(0)?
        .as_deref()
        .and_then(|stat| stat.split_ascii_whitespace().next())
        .and_then(|rows| rows.parse::<u64>().ok()))
}

pub(super) fn count(db: &Connection, shape: &Shape, query: &TableQuery) -> Result<u64> {
    let clauses = super::query::clauses(shape, query, None, false, false)?;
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
