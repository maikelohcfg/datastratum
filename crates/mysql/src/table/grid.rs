use super::{
    Res, Source, TableFailure, input, quoted,
    rows::{CELL_BYTES, PAGE_BYTES, ROWS, decode, expression_with_limit, parameter},
    schema::{Field, Kind, Shape},
};
use datastratum_core::{FilterOperator, TableQuery, TableSort, Value};
use mysql_async::{Conn, Value as Wire, prelude::Queryable};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

const MAX_OFFSET: usize = 500_000;

#[derive(Clone, Debug)]
pub struct TableGridCursor {
    pub(super) source: Source,
    pub(super) query: [u8; 32],
    pub(super) table: [u8; 32],
    position: Position,
}

#[derive(Clone, Debug)]
enum Position {
    Key(Vec<Value>),
    Offset(usize),
}

fn field(shape: &Shape, column: i16) -> Res<&Field> {
    usize::try_from(column)
        .ok()
        .and_then(|index| shape.fields.get(index))
        .ok_or_else(|| TableFailure::Invalid.into())
}

pub(super) fn comparison(field: &Field) -> String {
    // The protocol binds textual values as bytes. An explicit conversion keeps
    // filter and cursor comparison under the column's native collation.
    if field.kind == Kind::Text {
        let charset = field.charset.as_ref().expect("supported text charset");
        let collation = quoted(field.collation.as_ref().expect("text collation"));
        format!("CONVERT(? USING {charset}) COLLATE {collation}")
    } else {
        field.kind.bound()
    }
}

fn sortable_field(shape: &Shape, column: i16) -> Res<&Field> {
    let field = field(shape, column)?;
    if !field.comparable() {
        return Err(TableFailure::Invalid.into());
    }
    Ok(field)
}

fn filter_clauses(
    shape: &Shape,
    query: &TableQuery,
    parameters: &mut Vec<Wire>,
) -> Res<Vec<String>> {
    query.filters.iter().map(|filter| {
        let field = field(shape, filter.column)?;
        let name = quoted(&field.name);
        let op = match filter.operator {
            FilterOperator::IsNull | FilterOperator::IsNotNull if filter.value.is_none() => {
                return Ok(format!("{name} IS {}NULL", if filter.operator == FilterOperator::IsNull { "" } else { "NOT " }));
            }
            FilterOperator::Eq => "=",
            FilterOperator::Ne => "<>",
            FilterOperator::Lt => "<",
            FilterOperator::Le => "<=",
            FilterOperator::Gt => ">",
            FilterOperator::Ge => ">=",
            FilterOperator::Contains if field.kind == Kind::Text => "",
            _ => return Err(TableFailure::Invalid.into()),
        };
        let value = filter.value.as_ref().and_then(|value| {
            if field.kind == Kind::Bytes && matches!(value, Value::Bytes(bytes) if bytes.len() <= super::rows::CELL_BYTES) {
                Some(value.clone())
            } else {
                input::canonical(field, value)
            }
        }).filter(|value| *value != Value::Null).ok_or(TableFailure::Invalid)?;
        parameters.push(parameter(&value)?);
        Ok(if filter.operator == FilterOperator::Contains {
            format!("LOCATE({}, {name}) > 0", comparison(field))
        } else {
            format!("{name} {op} {}", comparison(field))
        })
    }).collect()
}

fn cursor_clause(
    shape: &Shape,
    order: &[TableSort],
    cursor: &[Value],
    parameters: &mut Vec<Wire>,
) -> Res<String> {
    if order.len() != cursor.len() {
        return Err(TableFailure::Invalid.into());
    }
    let mut beyond = Vec::new();
    for (index, sort) in order.iter().enumerate() {
        let field = sortable_field(shape, sort.column)?;
        let value = &cursor[index];
        if *value == Value::Null && !sort.nulls_first {
            continue;
        }
        let mut clauses = Vec::new();
        for (tie, value) in order[..index].iter().zip(&cursor[..index]) {
            let field = sortable_field(shape, tie.column)?;
            let name = quoted(&field.name);
            if *value == Value::Null {
                clauses.push(format!("{name} IS NULL"));
            } else {
                clauses.push(format!("{name} <=> {}", comparison(field)));
                parameters.push(parameter(value)?);
            }
        }
        let name = quoted(&field.name);
        if *value == Value::Null {
            clauses.push(format!("{name} IS NOT NULL"));
        } else {
            let op = if sort.descending { "<" } else { ">" };
            let bound = comparison(field);
            parameters.push(parameter(value)?);
            clauses.push(if sort.nulls_first || !field.nullable {
                format!("{name} {op} {bound}")
            } else {
                format!("({name} {op} {bound} OR {name} IS NULL)")
            });
        }
        beyond.push(format!("({})", clauses.join(" AND ")));
    }
    Ok(if beyond.is_empty() {
        "0 = 1".into()
    } else {
        format!("({})", beyond.join(" OR "))
    })
}

fn order_for(shape: &Shape, query: &TableQuery) -> Res<Vec<TableSort>> {
    if query.filters.len() > 32 || query.order.len() > 8 || !(1..=100).contains(&query.limit) {
        return Err(TableFailure::Limit.into());
    }
    let mut seen = HashSet::new();
    let mut order = query.order.clone();
    for sort in &order {
        sortable_field(shape, sort.column)?;
        if !seen.insert(sort.column) {
            return Err(TableFailure::Invalid.into());
        }
    }
    for &column in &shape.keys {
        let column = column as i16;
        if seen.insert(column) {
            order.push(TableSort {
                column,
                descending: false,
                nulls_first: false,
            });
        }
    }
    if shape.keys.is_empty() {
        order.extend(
            shape
                .fields
                .iter()
                .enumerate()
                .filter(|(_, field)| field.comparable())
                .filter_map(|(index, _)| {
                    let column = index as i16;
                    seen.insert(column).then_some(TableSort {
                        column,
                        descending: false,
                        nulls_first: false,
                    })
                })
                .take(8 - order.len()),
        );
    }
    Ok(order)
}

pub(super) async fn page(
    conn: &mut Conn,
    source: &Source,
    shape: &Shape,
    query: &TableQuery,
    after: Option<&TableGridCursor>,
) -> Res<(Vec<Vec<Option<Value>>>, Option<TableGridCursor>)> {
    let order = order_for(shape, query)?;
    let encoded_query = serde_json::to_vec(query).map_err(|_| TableFailure::Limit)?;
    if encoded_query.len() > 64 * 1024 {
        return Err(TableFailure::Limit.into());
    }
    let query_digest: [u8; 32] = Sha256::digest(encoded_query).into();
    let table = shape.cursor_identity();
    let keyed = !shape.keys.is_empty();
    // Reserve up to half the page for the cursor's order values. A byte can
    // take six bytes in JSON, so a broad projection uses smaller cell bounds.
    let cell_budget = if shape.projected() {
        let order_budget = if keyed {
            (order.len() * (CELL_BYTES * 6 + 64)).min(PAGE_BYTES / 2)
        } else {
            0
        };
        ((PAGE_BYTES - order_budget) / shape.fields.len() / 6 - 16).min(CELL_BYTES)
    } else {
        CELL_BYTES
    };
    let fields = shape
        .fields
        .iter()
        .enumerate()
        .map(|(index, field)| {
            let max_bytes = if keyed
                && order
                    .iter()
                    .any(|sort| usize::try_from(sort.column) == Ok(index))
            {
                CELL_BYTES
            } else {
                cell_budget
            };
            expression_with_limit(field, max_bytes)
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut sql = format!(
        "SELECT /* datastratum_table_rows */ {fields} FROM {}",
        shape.qualified()
    );
    let mut parameters = Vec::new();
    let mut conditions = filter_clauses(shape, query, &mut parameters)?;
    let mut offset = 0;
    if let Some(after) = after {
        if after.source != *source || after.query != query_digest || after.table != table {
            return Err(TableFailure::Changed.into());
        }
        match &after.position {
            Position::Key(values) if keyed => {
                conditions.push(cursor_clause(shape, &order, values, &mut parameters)?);
            }
            Position::Offset(value) if !keyed && *value <= MAX_OFFSET => offset = *value,
            _ => return Err(TableFailure::Changed.into()),
        }
    }
    if !conditions.is_empty() {
        sql.push_str(&format!(" WHERE {}", conditions.join(" AND ")));
    }
    let ordered = order
        .iter()
        .map(|sort| {
            let field = sortable_field(shape, sort.column)?;
            let name = quoted(&field.name);
            let direction = if sort.descending { "DESC" } else { "ASC" };
            Ok(if field.nullable {
                format!(
                    "({name} IS NULL) {}, {name} {direction}",
                    if sort.nulls_first { "DESC" } else { "ASC" }
                )
            } else {
                format!("{name} {direction}")
            })
        })
        .collect::<Res<Vec<_>>>()?;
    if !ordered.is_empty() {
        sql.push_str(&format!(" ORDER BY {}", ordered.join(", ")));
    }
    let limit = usize::from(query.limit).min(ROWS);
    sql.push_str(&format!(" LIMIT {}", limit + 1));
    if offset > 0 {
        sql.push_str(&format!(" OFFSET {offset}"));
    }
    let (rows, limited) = bounded_rows(conn, shape, sql, parameters, limit).await?;
    let position = if !limited {
        None
    } else if keyed {
        let last = rows.last().ok_or(TableFailure::Limit)?;
        let values = order
            .iter()
            .map(|sort| {
                last[sort.column as usize]
                    .clone()
                    .ok_or(TableFailure::Limit.into())
            })
            .collect::<Res<Vec<_>>>()?;
        Some(Position::Key(values))
    } else {
        // Advance by retained rows so a short byte-limited page skips no rows.
        let next = offset + rows.len();
        (next <= MAX_OFFSET).then_some(Position::Offset(next))
    };
    let cursor = position.map(|position| TableGridCursor {
        source: source.clone(),
        query: query_digest,
        table,
        position,
    });
    Ok((rows, cursor))
}

pub(super) async fn bounded_rows(
    conn: &mut Conn,
    shape: &Shape,
    sql: String,
    parameters: Vec<Wire>,
    limit: usize,
) -> Res<(Vec<Vec<Option<Value>>>, bool)> {
    let mut result = conn.exec_iter(sql, parameters).await?;
    let mut rows = Vec::new();
    let mut bytes = 2;
    let mut more = false;
    while let Some(row) = result.next().await? {
        if more || rows.len() == limit {
            more = true;
            continue;
        }
        if row.len() != shape.fields.len() {
            return Err(TableFailure::Changed.into());
        }
        let values = row
            .unwrap()
            .into_iter()
            .zip(&shape.fields)
            .map(|(cell, field)| decode(cell, field))
            .collect::<Res<Vec<_>>>()?;
        let size = serde_json::to_vec(&values)
            .map_err(|_| TableFailure::Limit)?
            .len()
            + 1;
        if bytes + size > PAGE_BYTES {
            if rows.is_empty() {
                return Err(TableFailure::Limit.into());
            }
            more = true;
            continue;
        }
        bytes += size;
        rows.push(values);
    }
    result.drop_result().await?;
    Ok((rows, more))
}
