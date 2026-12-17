use super::{
    Res, Source, TableFailure, input, quoted,
    rows::{CELL_BYTES, PAGE_BYTES, decode, expression_with_limit, parameter},
    schema::{Field, Kind, Shape},
};
use datastratum_core::{FilterOperator, TableQuery, TableSort, Value};
use mysql_async::{Conn, Row, Value as Wire, prelude::Queryable};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};

pub const TABLE_GRID_SEEK_LIMIT: usize = 500_000;
const MAX_ROWS: u16 = 1000;
// Bound the displayed rows independently of the legacy and before-image
// limit. The desktop retains and serializes copies of the decoded grid page.
const GRID_JSON_BYTES: usize = 8 * 1024 * 1024;
const GRID_MEMORY_BYTES: usize = 16 * 1024 * 1024;
const WIRE_PAGE_BYTES: usize = 2 * crate::Packets::Editor.limit();
const WIRE_ROW_OVERHEAD: usize = 64;
// Each projected field can carry one marker and a length prefix, even when
// every cell reaches its independent limit. Keep one wire row within the
// existing Table Data connection packet budget.
const _: () = assert!(
    super::schema::MAX_GRID_COLUMNS * (CELL_BYTES + 10) + WIRE_ROW_OVERHEAD
        < crate::Packets::Editor.limit()
);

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

fn key_position(row: &[Option<Value>], columns: &[usize]) -> Res<Position> {
    columns
        .iter()
        .map(|&column| row[column].clone().ok_or(TableFailure::Limit.into()))
        .collect::<Res<Vec<_>>>()
        .map(Position::Key)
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

fn cursor_comparison(field: &Field, value: &Value) -> (String, String) {
    let name = quoted(&field.name);
    // Older rows can contain dates rejected by the current session SQL mode.
    // Their fixed-width native date representation preserves temporal order.
    if matches!(
        field.kind,
        Kind::Date | Kind::DateTime(_) | Kind::Timestamp(_)
    ) && input::canonical(field, value).is_none()
    {
        (
            format!("CAST({name} AS BINARY)"),
            "CAST(? AS BINARY)".into(),
        )
    } else {
        (name, comparison(field))
    }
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
            if *value == Value::Null {
                clauses.push(format!("{} IS NULL", quoted(&field.name)));
            } else {
                let (name, bound) = cursor_comparison(field, value);
                clauses.push(format!("{name} <=> {bound}"));
                parameters.push(parameter(value)?);
            }
        }
        if *value == Value::Null {
            clauses.push(format!("{} IS NOT NULL", quoted(&field.name)));
        } else {
            let op = if sort.descending { "<" } else { ">" };
            let (name, bound) = cursor_comparison(field, value);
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
    if query.filters.len() > 32 || query.order.len() > 8 || !(1..=MAX_ROWS).contains(&query.limit) {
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

fn query_digest(query: &TableQuery) -> Res<[u8; 32]> {
    let encoded = serde_json::to_vec(query).map_err(|_| TableFailure::Limit)?;
    if encoded.len() > 64 * 1024 {
        return Err(TableFailure::Limit.into());
    }
    Ok(Sha256::digest(encoded).into())
}

fn where_clause(
    shape: &Shape,
    order: &[TableSort],
    filter_parameters: &[Wire],
    filters: &[String],
    position: Option<&Position>,
) -> Res<(String, Vec<Wire>)> {
    let mut parameters = filter_parameters.to_vec();
    let mut conditions = filters.to_vec();
    if let Some(Position::Key(values)) = position {
        conditions.push(cursor_clause(shape, order, values, &mut parameters)?);
    }
    let sql = if conditions.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conditions.join(" AND "))
    };
    Ok((sql, parameters))
}

fn integer_key(value: Option<&Wire>) -> Res<i128> {
    match value {
        Some(Wire::Int(value)) => Ok(i128::from(*value)),
        Some(Wire::UInt(value)) => Ok(i128::from(*value)),
        // A projected primary key uses the same length marker as every cell.
        Some(Wire::Bytes(bytes)) => bytes
            .strip_prefix(&[1])
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| digits.parse().ok())
            .ok_or_else(|| TableFailure::Changed.into()),
        _ => Err(TableFailure::Changed.into()),
    }
}

pub(super) fn count_statement(shape: &Shape, query: &TableQuery) -> Res<(String, Vec<Wire>)> {
    order_for(shape, query)?;
    query_digest(query)?;
    let mut parameters = Vec::new();
    let filters = filter_clauses(shape, query, &mut parameters)?;
    let mut sql = format!(
        "SELECT /* datastratum_table_count */ COUNT(*) FROM {}",
        shape.qualified()
    );
    if !filters.is_empty() {
        sql.push_str(&format!(" WHERE {}", filters.join(" AND ")));
    }
    Ok((sql, parameters))
}

pub(super) async fn page(
    conn: &mut Conn,
    source: &Source,
    shape: &Shape,
    query: &TableQuery,
    after: Option<&TableGridCursor>,
    seek: Option<usize>,
    remaining_rows: usize,
) -> Res<(Vec<Vec<Option<Value>>>, Option<TableGridCursor>)> {
    let order = order_for(shape, query)?;
    let query_digest = query_digest(query)?;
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
        ((PAGE_BYTES - order_budget) / shape.fields.len() / 6)
            .saturating_sub(16)
            .min(CELL_BYTES)
    } else {
        CELL_BYTES
    };
    let cursor_columns: Vec<_> = if keyed {
        order.iter().map(|sort| sort.column as usize).collect()
    } else {
        vec![]
    };
    let mut wire_row_bytes = WIRE_ROW_OVERHEAD;
    let fields = shape
        .fields
        .iter()
        .enumerate()
        .map(|(index, field)| {
            let max_bytes = if keyed && cursor_columns.contains(&index) {
                CELL_BYTES
            } else {
                cell_budget
            };
            // A result row may contain the declared width of every projected
            // field, even after the decoded page stops accepting rows.
            wire_row_bytes += 10
                + match field.kind {
                    Kind::Unsupported => 0,
                    Kind::Text | Kind::Bytes | Kind::Enum(_) => field
                        .text_bytes
                        .map_or(max_bytes, |bytes| bytes.min(max_bytes as u64) as usize),
                    Kind::Json => max_bytes,
                    _ => 96.min(max_bytes),
                };
            expression_with_limit(field, max_bytes)
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut filter_parameters = Vec::new();
    let filters = filter_clauses(shape, query, &mut filter_parameters)?;
    let mut position = match after {
        Some(after)
            if after.source == *source && after.query == query_digest && after.table == table =>
        {
            Some(after.position.clone())
        }
        Some(_) => return Err(TableFailure::Changed.into()),
        None => None,
    };
    let mut offset = match &position {
        Some(Position::Offset(offset)) if !keyed && *offset <= TABLE_GRID_SEEK_LIMIT => *offset,
        Some(Position::Key(_)) if keyed => 0,
        None if seek.is_none_or(|offset| keyed && offset <= TABLE_GRID_SEEK_LIMIT) => {
            seek.unwrap_or(0)
        }
        _ => return Err(TableFailure::Changed.into()),
    };
    let ordered = order
        .iter()
        .map(|sort| {
            let field = sortable_field(shape, sort.column)?;
            let name = quoted(&field.name);
            let direction = if sort.descending { "DESC" } else { "ASC" };
            // Both engines put NULL first in ascending order and last in descending order.
            Ok(if field.nullable && sort.nulls_first == sort.descending {
                format!(
                    "({name} IS NULL) {}, {name} {direction}",
                    if sort.nulls_first { "DESC" } else { "ASC" }
                )
            } else {
                format!("{name} {direction}")
            })
        })
        .collect::<Res<Vec<_>>>()?;
    let order_by = if ordered.is_empty() {
        String::new()
    } else {
        format!(" ORDER BY {}", ordered.join(", "))
    };
    // A unique order and a read-only InnoDB snapshot allow consecutive SQL
    // batches to fill one logical page. Use a single result for keyless and
    // nontransactional tables, where a second statement could change the row
    // order or contents within the page.
    let can_batch = keyed && shape.object.engine.as_deref() == Some("InnoDB");
    let limit = if can_batch {
        remaining_rows
    } else {
        remaining_rows.min(WIRE_PAGE_BYTES / wire_row_bytes - 1)
    };
    let mut page = RowBuffer::new(limit, GRID_JSON_BYTES, GRID_MEMORY_BYTES);
    // Keep room for a one-row existence probe if a full projected row can
    // no longer be reserved. Every projected batch can be drained within the
    // remaining wire row budget, even when the display budget fills early.
    let mut wire_left = if can_batch {
        WIRE_PAGE_BYTES - 128
    } else {
        WIRE_PAGE_BYTES
    };
    let table_name = shape.qualified();
    // Repeating a filesort for each bounded wire batch can exhaust the read
    // deadline. Fetch the ordered window once for an integral primary key,
    // then project only those rows within the same InnoDB snapshot.
    let mut sorted_keys = match shape.key {
        Some(key) if can_batch && order[0].column as usize != key => {
            let key = quoted(&shape.fields[key].name);
            let (conditions, parameters) = where_clause(
                shape,
                &order,
                &filter_parameters,
                &filters,
                position.as_ref(),
            )?;
            let sql_limit = limit + 1;
            let sql = format!(
                "SELECT /* datastratum_table_sort_keys */ {key} FROM {table_name}{conditions}{order_by} LIMIT {sql_limit} OFFSET {offset}"
            );
            let mut result = conn.exec_iter(sql, parameters).await?;
            let mut keys = VecDeque::with_capacity(sql_limit);
            while let Some(row) = result.next().await? {
                let value = row.as_ref(0).ok_or(TableFailure::Changed)?;
                if !matches!(value, Wire::Int(_) | Wire::UInt(_)) || keys.len() == sql_limit {
                    return Err(TableFailure::Changed.into());
                }
                wire_left -= WIRE_ROW_OVERHEAD + 8;
                keys.push_back(value.clone());
            }
            result.drop_result().await?;
            Some((key, keys))
        }
        _ => None,
    };
    let limited = 'read: loop {
        let batch_limit = (limit + 1 - page.rows.len()).min(wire_left / wire_row_bytes);
        let (sql, parameters, sql_limit) = if let Some((key, keys)) = &mut sorted_keys {
            if keys.is_empty() {
                break false;
            }
            if batch_limit == 0 || page.rows.len() == limit {
                break true;
            }
            let sql_limit = batch_limit.min(keys.len());
            let placeholders = vec!["?"; sql_limit].join(", ");
            let sql = format!(
                "SELECT /* datastratum_table_rows */ {fields} FROM {table_name} FORCE INDEX (PRIMARY) WHERE {key} IN ({placeholders}) LIMIT {sql_limit}"
            );
            (sql, keys.drain(..sql_limit).collect(), sql_limit)
        } else {
            let (select, sql_limit) = if batch_limit == 0 {
                ("1", 1)
            } else {
                (fields.as_str(), batch_limit)
            };
            let (conditions, parameters) = where_clause(
                shape,
                &order,
                &filter_parameters,
                &filters,
                position.as_ref(),
            )?;
            let sql = format!(
                "SELECT /* datastratum_table_rows */ {select} FROM {table_name}{conditions}{order_by} LIMIT {sql_limit} OFFSET {offset}"
            );
            if batch_limit == 0 {
                break conn
                    .exec_first::<u8, _, _>(sql, parameters)
                    .await?
                    .is_some();
            }
            (sql, parameters, sql_limit)
        };
        if let Some(key) = shape.key.filter(|_| sorted_keys.is_some()) {
            let mut offsets = HashMap::with_capacity(sql_limit);
            for (index, value) in parameters.iter().enumerate() {
                if offsets.insert(integer_key(Some(value))?, index).is_some() {
                    return Err(TableFailure::Changed.into());
                }
            }
            let mut result = conn.exec_iter(sql, parameters).await?;
            let mut ordered = vec![None; sql_limit];
            while let Some(row) = result.next().await? {
                wire_left = wire_left
                    .checked_sub(wire_size(&row)?)
                    .ok_or(TableFailure::Limit)?;
                let index = offsets
                    .remove(&integer_key(row.as_ref(key))?)
                    .ok_or(TableFailure::Changed)?;
                ordered[index] = Some(row);
            }
            result.drop_result().await?;
            if !offsets.is_empty() {
                return Err(TableFailure::Changed.into());
            }
            for row in ordered.into_iter().flatten() {
                if page.rows.len() == limit || !page.push(row, shape, Some(&cursor_columns))? {
                    break 'read true;
                }
            }
            continue;
        }
        let mut result = conn.exec_iter(sql, parameters).await?;
        let mut received = 0;
        let mut more = false;
        while let Some(row) = result.next().await? {
            received += 1;
            wire_left = wire_left
                .checked_sub(wire_size(&row)?)
                .ok_or(TableFailure::Limit)?;
            if !more
                && (page.rows.len() == limit || !page.push(row, shape, Some(&cursor_columns))?)
            {
                more = true;
            }
        }
        result.drop_result().await?;
        if more || !can_batch || received < sql_limit {
            break more;
        }
        let last = page.rows.last().ok_or(TableFailure::Limit)?;
        position = Some(key_position(last, &cursor_columns)?);
        offset = 0;
    };
    let rows = page.rows;
    let position = if !limited {
        None
    } else if keyed {
        let last = rows.last().ok_or(TableFailure::Limit)?;
        Some(key_position(last, &cursor_columns)?)
    } else {
        // Advance by retained rows so a short byte-limited page skips no rows.
        let next = offset + rows.len();
        (next <= TABLE_GRID_SEEK_LIMIT).then_some(Position::Offset(next))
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
    let mut page = RowBuffer::new(limit, PAGE_BYTES, usize::MAX);
    let mut more = false;
    while let Some(row) = result.next().await? {
        if !more && (page.rows.len() == limit || !page.push(row, shape, None)?) {
            more = true;
        }
    }
    result.drop_result().await?;
    Ok((page.rows, more))
}

fn wire_size(row: &Row) -> Res<usize> {
    let mut bytes = WIRE_ROW_OVERHEAD;
    for index in 0..row.len() {
        match row.as_ref(index) {
            Some(Wire::NULL) => {}
            Some(Wire::Bytes(value)) => bytes += value.len() + 9,
            _ => return Err(TableFailure::Changed.into()),
        }
    }
    Ok(bytes)
}

struct RowBuffer {
    rows: Vec<Vec<Option<Value>>>,
    json_bytes: usize,
    memory_bytes: usize,
    json_limit: usize,
    memory_limit: usize,
    encoded_cell: Vec<u8>,
}

impl RowBuffer {
    fn new(limit: usize, json_limit: usize, memory_limit: usize) -> Self {
        Self {
            rows: Vec::with_capacity(limit),
            json_bytes: 2,
            memory_bytes: limit * size_of::<Vec<Option<Value>>>(),
            json_limit,
            memory_limit,
            encoded_cell: Vec::new(),
        }
    }

    fn push(&mut self, row: Row, shape: &Shape, allow_partial: Option<&[usize]>) -> Res<bool> {
        if row.len() != shape.fields.len() {
            return Err(TableFailure::Changed.into());
        }
        // Decode and measure one cell at a time so a wide row cannot force
        // serialization or retention of an entire oversized row.
        let width = shape.fields.len();
        let first = self.rows.is_empty();
        let fallback = if first { allow_partial } else { None };
        let preferred = fallback.unwrap_or_default();
        let mut values = vec![None; width];
        let mut raw = row.unwrap();
        let mut size = width * 5 + 2;
        let mut memory = width * size_of::<Option<Value>>();
        for index in preferred
            .iter()
            .copied()
            .chain((0..width).filter(|index| !preferred.contains(index)))
        {
            let cell = std::mem::replace(&mut raw[index], Wire::NULL);
            let value = decode(cell, &shape.fields[index])?;
            self.encoded_cell.clear();
            serde_json::to_writer(&mut self.encoded_cell, &value)
                .map_err(|_| TableFailure::Limit)?;
            let extra = self.encoded_cell.len().saturating_sub(4);
            let heap = value_heap(value.as_ref());
            // A captured row must still fit a legacy before-image read.
            if size + extra + 2 > PAGE_BYTES
                || self.json_bytes + size + extra > self.json_limit
                || self.memory_bytes + memory + heap > self.memory_limit
            {
                if fallback.is_some() && !preferred.contains(&index) {
                    continue;
                }
                return if first {
                    Err(TableFailure::Limit.into())
                } else {
                    Ok(false)
                };
            }
            size += extra;
            memory += heap;
            values[index] = value;
        }
        self.json_bytes += size;
        self.memory_bytes += memory;
        self.rows.push(values);
        Ok(true)
    }
}

fn value_heap(value: Option<&Value>) -> usize {
    match value {
        Some(
            Value::Int64(text)
            | Value::UInt64(text)
            | Value::Decimal(text)
            | Value::Float(text)
            | Value::Text(text)
            | Value::Temporal(text)
            | Value::Uuid(text)
            | Value::Json(text)
            | Value::NativeText(text),
        ) => text.capacity(),
        Some(Value::Bytes(bytes) | Value::NativeBinary(bytes)) => bytes.capacity(),
        Some(Value::Null | Value::Bool(_)) | None => 0,
    }
}
