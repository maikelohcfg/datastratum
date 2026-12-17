use super::{Cursor, Failure, Result, Shape, Value, quote, rows};
use datastratum_core::{FilterOperator, TableQuery};
use std::collections::HashSet;

struct Order {
    column: usize,
    descending: bool,
    nulls_first: bool,
}

pub(super) struct Clauses {
    pub sql: String,
    pub predicate_len: usize,
    pub values: Vec<Value>,
    pub ordered_columns: Vec<usize>,
    pub offset: Option<usize>,
}

pub(super) fn clauses(
    shape: &Shape,
    query: &TableQuery,
    after: Option<&Cursor>,
) -> Result<Clauses> {
    if !(1..=1000).contains(&query.limit) || query.filters.len() > 8 || query.order.len() > 8 {
        return Err(Failure::Limit.into());
    }
    let mut filters = Vec::new();
    let mut values = Vec::new();
    for filter in &query.filters {
        let column = usize::try_from(filter.column).map_err(|_| Failure::Invalid)?;
        let field = shape.columns.get(column).ok_or(Failure::Invalid)?;
        let name = quote(&field.name);
        let op = match filter.operator {
            FilterOperator::Contains => {
                let Some(Value::Text(needle)) = filter.value.as_ref() else {
                    return Err(Failure::Invalid.into());
                };
                if needle.len() > 1024 {
                    return Err(Failure::Limit.into());
                }
                filters.push(format!(
                    "(typeof({name}) = 'text' AND instr({name}, ?) > 0)"
                ));
                values.push(Value::Text(needle.clone()));
                continue;
            }
            FilterOperator::IsNull | FilterOperator::IsNotNull => {
                if filter.value.is_some() {
                    return Err(Failure::Invalid.into());
                }
                let suffix = if filter.operator == FilterOperator::IsNull {
                    "IS NULL"
                } else {
                    "IS NOT NULL"
                };
                filters.push(format!("{name} {suffix}"));
                continue;
            }
            FilterOperator::Eq => "=",
            FilterOperator::Ne => "<>",
            FilterOperator::Lt => "<",
            FilterOperator::Le => "<=",
            FilterOperator::Gt => ">",
            FilterOperator::Ge => ">=",
        };
        let value = filter
            .value
            .as_ref()
            .filter(|v| !matches!(v, Value::Null | Value::NativeBinary(_)))
            .ok_or(Failure::Invalid)?;
        if rows::cost(value) > 8192 {
            return Err(Failure::Limit.into());
        }
        filters.push(format!("{name} {op} ?"));
        values.push(value.clone());
    }
    let mut ordered = HashSet::new();
    let mut order = Vec::new();
    for sort in &query.order {
        let column = usize::try_from(sort.column).map_err(|_| Failure::Invalid)?;
        if column >= shape.columns.len() || !ordered.insert(column) {
            return Err(Failure::Invalid.into());
        }
        order.push(Order {
            column,
            descending: sort.descending,
            nulls_first: sort.nulls_first,
        });
    }
    for &column in &shape.key {
        if ordered.insert(column) {
            order.push(Order {
                column,
                descending: false,
                nulls_first: false,
            });
        }
    }
    let name = |column: usize| format!("{} COLLATE BINARY", quote(&shape.columns[column].name));
    let offset = after
        .and_then(|c| c.offset)
        .or_else(|| shape.key.is_empty().then_some(0));
    if let Some(after) = after.filter(|_| offset.is_none()) {
        if after.values.len() != order.len() {
            return Err(Failure::Invalid.into());
        }
        let mut terms = Vec::new();
        for (i, field) in order.iter().enumerate() {
            let current = &after.values[i];
            if matches!(current, Value::Null) && !field.nulls_first {
                continue;
            }
            let mut parts = Vec::new();
            for (prefix, value) in order[..i].iter().zip(&after.values[..i]) {
                parts.push(format!("{} IS ?", name(prefix.column)));
                values.push(value.clone());
            }
            let target = name(field.column);
            parts.push(if matches!(current, Value::Null) {
                format!("{target} IS NOT NULL")
            } else {
                let op = if field.descending { "<" } else { ">" };
                values.push(current.clone());
                if field.nulls_first {
                    format!("{target} {op} ?")
                } else {
                    format!("({target} {op} ? OR {target} IS NULL)")
                }
            });
            terms.push(format!("({})", parts.join(" AND ")));
        }
        if terms.is_empty() {
            filters.push("0".into());
        } else {
            filters.push(format!("({})", terms.join(" OR ")));
        }
    }
    let mut sql = String::new();
    if !filters.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&filters.join(" AND "));
    }
    let predicate_len = sql.len();
    let mut parts = order
        .iter()
        .map(|field| {
            format!(
                "{} {} NULLS {}",
                name(field.column),
                if field.descending { "DESC" } else { "ASC" },
                if field.nulls_first { "FIRST" } else { "LAST" }
            )
        })
        .collect::<Vec<_>>();
    if shape.key.is_empty() {
        parts.extend(
            (0..shape.columns.len())
                .filter(|i| !ordered.contains(i))
                .map(name),
        );
    }
    if !parts.is_empty() {
        sql.push_str(" ORDER BY ");
        sql.push_str(&parts.join(", "));
    }
    Ok(Clauses {
        sql,
        predicate_len,
        values,
        ordered_columns: order.into_iter().map(|sort| sort.column).collect(),
        offset,
    })
}
