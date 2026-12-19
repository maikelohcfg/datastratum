use super::{Failure, Result, Shape, Value, quote, rows};
use datastratum_core::{FilterOperator, TableQuery};
use std::collections::HashSet;

#[derive(Clone, Copy)]
enum Term {
    Column(usize),
    /// The accessible name of the rowid of a table without a usable declared key.
    Rowid(&'static str),
}

struct Order {
    term: Term,
    descending: bool,
    nulls_first: bool,
}

pub(super) struct Clauses {
    pub sql: String,
    pub predicate_len: usize,
    pub values: Vec<Value>,
    /// The columns of a keyset cursor, in order. A rowid term follows them.
    pub ordered_columns: Vec<usize>,
    pub rowid: Option<&'static str>,
}

/// Filters and a total order for `query`. With `backward` the order is
/// inverted. A boundary holds the cursor values of a row; rows strictly
/// beyond it in the (possibly inverted) order match, and the row itself too
/// when `inclusive`.
pub(super) fn clauses(
    shape: &Shape,
    query: &TableQuery,
    boundary: Option<&[Value]>,
    inclusive: bool,
    backward: bool,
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
            term: Term::Column(column),
            descending: sort.descending,
            nulls_first: sort.nulls_first,
        });
    }
    let rowid = shape.key.is_empty().then_some(shape.rowid).flatten();
    let keyed = !shape.key.is_empty() || rowid.is_some();
    // The default order of a keyed table follows its key index: each key column
    // in its own collation, NULL first, so SQLite seeks instead of scanning.
    let native = keyed && query.order.is_empty();
    for &column in &shape.key {
        if ordered.insert(column) {
            order.push(Order {
                term: Term::Column(column),
                descending: false,
                nulls_first: native,
            });
        }
    }
    if let Some(alias) = rowid {
        // A rowid is unique and never NULL, so it completes a stable order.
        order.push(Order {
            term: Term::Rowid(alias),
            descending: false,
            nulls_first: native,
        });
    }
    if !keyed {
        // Without a unique order, ties fall back to every remaining column.
        order.extend(
            (0..shape.columns.len())
                .filter(|i| !ordered.contains(i))
                .map(|column| Order {
                    term: Term::Column(column),
                    descending: false,
                    nulls_first: true,
                }),
        );
    }
    if backward {
        for field in &mut order {
            field.descending = !field.descending;
            field.nulls_first = !field.nulls_first;
        }
    }
    let name = |term: Term| match term {
        Term::Column(column) if native => quote(&shape.columns[column].name),
        Term::Column(column) => format!("{} COLLATE BINARY", quote(&shape.columns[column].name)),
        Term::Rowid(alias) => alias.to_owned(),
    };
    let cursor_len = if keyed { order.len() } else { 0 };
    let mut boundary_done = false;
    if let Some(boundary) = boundary {
        if !keyed || boundary.len() != cursor_len {
            return Err(Failure::Invalid.into());
        }
        if native && !boundary.iter().any(|v| matches!(v, Value::Null)) {
            // Every term runs in the index's direction, so one row-value
            // comparison is the same condition and lets SQLite seek.
            let op = match (backward, inclusive) {
                (false, false) => ">",
                (false, true) => ">=",
                (true, false) => "<",
                (true, true) => "<=",
            };
            let terms: Vec<_> = order.iter().map(|field| name(field.term)).collect();
            filters.push(format!(
                "({}) {op} ({})",
                terms.join(", "),
                vec!["?"; terms.len()].join(", ")
            ));
            values.extend(boundary.iter().cloned());
            boundary_done = true;
        }
    }
    if let Some(boundary) = boundary.filter(|_| !boundary_done) {
        let mut terms = Vec::new();
        for (i, field) in order.iter().enumerate() {
            let current = &boundary[i];
            if matches!(current, Value::Null) && !field.nulls_first {
                continue;
            }
            let mut parts = Vec::new();
            for (prefix, value) in order[..i].iter().zip(&boundary[..i]) {
                parts.push(format!("{} IS ?", name(prefix.term)));
                values.push(value.clone());
            }
            let target = name(field.term);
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
        if inclusive {
            let mut parts = Vec::new();
            for (field, value) in order.iter().zip(boundary) {
                parts.push(format!("{} IS ?", name(field.term)));
                values.push(value.clone());
            }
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
    let parts = order
        .iter()
        .map(|field| {
            format!(
                "{} {} NULLS {}",
                name(field.term),
                if field.descending { "DESC" } else { "ASC" },
                if field.nulls_first { "FIRST" } else { "LAST" }
            )
        })
        .collect::<Vec<_>>();
    if !parts.is_empty() {
        sql.push_str(" ORDER BY ");
        sql.push_str(&parts.join(", "));
    }
    order.truncate(cursor_len);
    Ok(Clauses {
        sql,
        predicate_len,
        values,
        ordered_columns: order
            .iter()
            .filter_map(|field| match field.term {
                Term::Column(column) => Some(column),
                Term::Rowid(_) => None,
            })
            .collect(),
        rowid,
    })
}
