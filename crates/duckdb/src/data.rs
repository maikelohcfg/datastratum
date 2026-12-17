//! Bounded, typed access to one relation selected through the source catalog.
use super::*;
use datastratum_core::{FilterOperator, TableColumnInfo, TableQuery};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
pub mod write;

pub const COLUMN_LIMIT: usize = 512;
const GRID_CELL_SLOTS_BYTES: usize = 2 * 1024 * 1024;
const WIDE_PAGE_CELLS: usize = 8 * 1024;

pub struct Data {
    session: Session,
    table: Option<Table>,
    writable_grid: bool,
}

pub struct Page {
    pub columns: Vec<TableColumnInfo>,
    pub column_options: Vec<String>,
    pub key_columns: Vec<i16>,
    pub rows: Vec<Vec<Value>>,
    pub has_next: bool,
    pub limited: bool,
    pub can_write: bool,
    pub definition: Option<String>,
}

impl Session {
    pub fn open_data(&self, table: Option<&Table>) -> Result<Data> {
        self.open_data_for(table, false)
    }

    pub fn open_data_for(&self, table: Option<&Table>, writable_grid: bool) -> Result<Data> {
        self.status()?;
        if self.kind() == SourceKind::Database && table.is_none()
            || self.kind() == SourceKind::Parquet && table.is_some()
            || table.is_some_and(|t| !Arc::ptr_eq(&self.owner, &t.owner))
        {
            return Err(Kind::Stale.into());
        }
        let session = Session {
            engine: self.engine.sibling()?,
            native_path: self.native_path.clone(),
            selection: self.selection.clone(),
            database: self.database.clone(),
            tables: self.tables.clone(),
            data_tables: self.data_tables.clone(),
            data_tables_limited: self.data_tables_limited,
            owner: self.owner.clone(),
            limited: self.limited,
            writable: self.writable,
            sidecar_scoped: self.sidecar_scoped,
        };
        Ok(Data {
            session,
            table: table.cloned(),
            writable_grid,
        })
    }
}

impl Data {
    pub fn read(&self, query: &TableQuery, offset: usize) -> Result<Page> {
        self.read_projected(query, offset, None)
    }
    pub fn read_projected(
        &self,
        query: &TableQuery,
        offset: usize,
        selection: Option<&[String]>,
    ) -> Result<Page> {
        self.read_window(query, offset, selection, usize::from(query.limit), false)
    }

    pub fn read_window(
        &self,
        query: &TableQuery,
        offset: usize,
        selection: Option<&[String]>,
        remaining: usize,
        keyed_seek: bool,
    ) -> Result<Page> {
        if !(1..=1000).contains(&query.limit)
            || query.filters.len() > 8
            || query.order.len() > 8
            || offset > 500_000
            || remaining == 0
            || remaining > usize::from(query.limit)
        {
            return Err(Kind::Limit.into());
        }
        self.session.status()?;
        let engine = &self.session.engine;
        let result = engine.read(|| {
            let relation = self.session.resolve_relation_bounded(engine, self.table.as_ref(), preview::DATA_CATALOG_COLUMNS)?;
            let keys = relation
                .table
                .map(|t| primary_key(engine, t, &relation.columns))
                .transpose()?
                .unwrap_or_default();
            let column_options = relation.columns.iter().map(|column| column.name.clone()).collect::<Vec<_>>();
            let shadows_rowid = relation.columns.iter().any(|column| column.name.eq_ignore_ascii_case("rowid"));
            let (columns, keys) = project_columns(relation.columns, keys, selection)?;
            if keyed_seek && keys.is_empty() { return Err(Kind::Invalid.into()); }
            let projected = columns.len() < column_options.len();
            let can_write = self.writable_grid && !relation.limited && !projected && !keys.is_empty()
                && columns.iter().all(|column| cast_type(&column.native_type).is_some());
            let native_columns = relation.table.filter(|_| can_write).map(|table| {
                let sql = format!("SELECT column_name::VARCHAR, is_nullable::VARCHAR, (column_default IS NOT NULL)::VARCHAR
                    FROM system.main.duckdb_columns() WHERE database_oid={} AND schema_oid={} AND table_oid={} AND NOT internal
                    ORDER BY column_index LIMIT {}",table.database_id,table.schema_id,table.id, COLUMN_LIMIT + 1);
                let (rows, limited) = engine.strings(&sql, 3, COLUMN_LIMIT, 128 * 1024)?;
                if limited || rows.len() != columns.len() || rows.iter().zip(&columns).any(|(row, column)| row[0].as_deref() != Some(column.name.as_str())) {
                    return Err(Kind::Stale.into());
                }
                Ok::<_, crate::Error>(rows)
            }).transpose()?.unwrap_or_default();
            let fields = columns
                .iter()
                .enumerate()
                .map(|(i, col)| TableColumnInfo {
                    number: i as i16,
                    name: col.name.clone(),
                    native_type: col.native_type.clone(),
                    comparable: cast_type(&col.native_type).is_some(),
                    nullable: !keys.contains(&(i as i16)) && native_columns.get(i).is_none_or(|col| col[1].as_deref()!=Some("false")),
                    has_default: !keys.contains(&(i as i16)) && native_columns.get(i).is_some_and(|col| col[2].as_deref()==Some("true")),
                    generated: false,
                    identity: keys.contains(&(i as i16)),
                    insertable: can_write,
                    updatable: can_write && !keys.contains(&(i as i16)),
                    enum_options: None,
                })
                .collect::<Vec<_>>();
            let (where_clause, bindings) = filter_clause(&columns, query)?;
            let mut seen = HashSet::new();
            let mut order = Vec::new();
            for sort in &query.order {
                let field = get(&columns, sort.column)?;
                if !seen.insert(sort.column) || cast_type(&field.native_type).is_none() {
                    return Err(Kind::Invalid.into());
                }
                order.push(format!(
                    "{} {} NULLS {}",
                    identifier(&field.name),
                    if sort.descending { "DESC" } else { "ASC" },
                    if sort.nulls_first { "FIRST" } else { "LAST" }
                ));
            }
            // A selected key gives a deterministic suffix. Tables without one use
            // the native row identifier when visible, or sort the stored values.
            for &i in &keys {
                if seen.insert(i) {
                    order.push(identifier(&get(&columns, i)?.name));
                }
            }
            if keys.is_empty() {
                if relation.table.is_some()
                    && !shadows_rowid
                    && !relation.limited
                {
                    order.push("rowid".into());
                } else if !order.is_empty() || relation.table.is_some() {
                    order.extend(
                        fields
                            .iter()
                            .filter(|c| c.comparable && !seen.contains(&c.number))
                            .map(|c| identifier(&c.name)),
                    );
                }
            }
            let projection = columns
                .iter()
                .map(|c| identifier(&c.name))
                .collect::<Vec<_>>()
                .join(", ");
            let order_clause = if order.is_empty() {
                String::new()
            } else {
                format!(" ORDER BY {}", order.join(", "))
            };
            let limit = remaining;
            // Count storage for nullable string slots as well as text bytes.
            // The existing capture budget bounds string payload independently.
            let cell_slots = columns.len() + 1;
            let mut native_limit = (limit + 1).min(GRID_CELL_SLOTS_BYTES / (cell_slots * size_of::<Option<String>>()));
            // DuckDB also allocates native sort and projection vectors before streaming.
            // Keep wide statements small enough for the fixed native memory allowance.
            if columns.len() > preview::COLUMNS {
                native_limit = native_limit.min(WIDE_PAGE_CELLS / cell_slots);
            }
            let sql = format!(
                "SELECT {projection} FROM {}{where_clause}{order_clause} LIMIT {} OFFSET {offset}",
                relation.from,
                native_limit + 1
            );
            let mut result = preview::bounded_grid_projection(
                engine,
                &sql,
                columns,
                native_limit,
                512 * 1024,
                &bindings,
            )?;
            let has_next = result.rows.len() > limit || (result.limited && !result.rows.is_empty());
            result.rows.truncate(limit);
            let definition = if can_write {
                self.session.grid_definition(relation.table.ok_or(Kind::Stale)?).map(Some)?
            } else { None };
            Ok(Page {
                columns: fields,
                column_options,
                key_columns: keys,
                rows: result.rows,
                has_next,
                limited: relation.limited || result.limited,
                can_write,
                definition,
            })
        });
        self.session.status()?;
        result
    }

    pub fn count(
        &self,
        query: &TableQuery,
        selection: Option<&[String]>,
        cancel: &AtomicBool,
    ) -> Result<u64> {
        if !(1..=1000).contains(&query.limit) || query.filters.len() > 8 || query.order.len() > 8 {
            return Err(Kind::Limit.into());
        }
        self.session.status()?;
        let engine = &self.session.engine;
        let result = engine.read(|| {
            engine.interruptible(cancel, || {
                if cancel.load(Ordering::Acquire) {
                    return Err(Kind::Unavailable.into());
                }
                let relation = self.session.resolve_relation_bounded(
                    engine,
                    self.table.as_ref(),
                    preview::DATA_CATALOG_COLUMNS,
                )?;
                let keys = relation
                    .table
                    .map(|table| primary_key(engine, table, &relation.columns))
                    .transpose()?
                    .unwrap_or_default();
                let (columns, _) = project_columns(relation.columns, keys, selection)?;
                let (predicate, bindings) = filter_clause(&columns, query)?;
                let sql = format!("SELECT COUNT(*)::VARCHAR FROM {}{predicate}", relation.from);
                let (rows, limited) = engine.bound_strings(&sql, &bindings, 1, 1, 32)?;
                if limited {
                    return Err(Kind::Limit.into());
                }
                rows.first()
                    .and_then(|row| row[0].as_deref())
                    .and_then(|count| count.parse().ok())
                    .ok_or_else(|| Kind::Unavailable.into())
            })
        });
        self.session.status()?;
        result
    }
}

fn filter_clause(columns: &[Column], query: &TableQuery) -> Result<(String, Vec<Value>)> {
    let mut filters = Vec::new();
    let mut bindings = Vec::new();
    for filter in &query.filters {
        let field = get(columns, filter.column)?;
        let name = identifier(&field.name);
        let op = match filter.operator {
            FilterOperator::Contains => {
                let Some(Value::Text(needle)) = filter.value.as_ref() else {
                    return Err(Kind::Invalid.into());
                };
                if field.native_type != "VARCHAR" || needle.len() > 1024 {
                    return Err(Kind::Invalid.into());
                }
                filters.push(format!("system.main.contains({name}, ?::VARCHAR)"));
                bindings.push(Value::Text(needle.clone()));
                continue;
            }
            FilterOperator::IsNull | FilterOperator::IsNotNull => {
                if filter.value.is_some() {
                    return Err(Kind::Invalid.into());
                }
                let op = if filter.operator == FilterOperator::IsNull {
                    "IS NULL"
                } else {
                    "IS NOT NULL"
                };
                filters.push(format!("{name} {op}"));
                continue;
            }
            FilterOperator::Eq => "=",
            FilterOperator::Ne => "<>",
            FilterOperator::Lt => "<",
            FilterOperator::Le => "<=",
            FilterOperator::Gt => ">",
            FilterOperator::Ge => ">=",
        };
        let cast = cast_type(&field.native_type).ok_or(Kind::Invalid)?;
        let value = filter
            .value
            .as_ref()
            .filter(|v| !matches!(v, Value::Null | Value::NativeBinary(_)))
            .ok_or(Kind::Invalid)?;
        if serde_json::to_vec(value).map_err(|_| Kind::Invalid)?.len() > 8192 {
            return Err(Kind::Limit.into());
        }
        if matches!(value, Value::Bytes(_)) != (cast == "BLOB") {
            return Err(Kind::Invalid.into());
        }
        bindings.push(value.clone());
        filters.push(format!("{name} {op} CAST(? AS {cast})"));
    }
    let where_clause = if filters.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", filters.join(" AND "))
    };
    Ok((where_clause, bindings))
}

fn get(columns: &[Column], number: i16) -> Result<&Column> {
    usize::try_from(number)
        .ok()
        .and_then(|i| columns.get(i))
        .ok_or_else(|| Kind::Invalid.into())
}

fn project_columns(
    columns: Vec<Column>,
    keys: Vec<i16>,
    selection: Option<&[String]>,
) -> Result<(Vec<Column>, Vec<i16>)> {
    if selection.is_none() && columns.len() <= COLUMN_LIMIT {
        return Ok((columns, keys));
    }
    let required: HashSet<_> = keys.iter().map(|&index| index as usize).collect();
    let selected: HashSet<_> = if let Some(names) = selection {
        if !(1..=COLUMN_LIMIT).contains(&names.len())
            || names
                .iter()
                .any(|name| name.len() > preview::COLUMN_NAME_BYTES || name.contains('\0'))
        {
            return Err(Kind::Invalid.into());
        }
        let names_set: HashSet<_> = names.iter().map(String::as_str).collect();
        let indices: HashSet<_> = columns
            .iter()
            .enumerate()
            .filter_map(|(index, column)| names_set.contains(column.name.as_str()).then_some(index))
            .collect();
        if names.len() != names_set.len() || names.len() != indices.len() {
            return Err(Kind::Invalid.into());
        }
        required.union(&indices).copied().collect()
    } else {
        required
            .iter()
            .copied()
            .chain((0..columns.len()).filter(|index| !required.contains(index)))
            .take(COLUMN_LIMIT)
            .collect()
    };
    if selected.len() > COLUMN_LIMIT {
        return Err(Kind::Invalid.into());
    }
    let mut positions = vec![0; columns.len()];
    let picked = columns
        .into_iter()
        .enumerate()
        .filter(|(index, _)| selected.contains(index))
        .enumerate()
        .map(|(new, (old, column))| {
            positions[old] = new as i16;
            column
        })
        .collect();
    Ok((
        picked,
        keys.into_iter()
            .map(|index| positions[index as usize])
            .collect(),
    ))
}

pub(super) fn cast_type(native: &str) -> Option<&str> {
    match native {
        "BOOLEAN"
        | "TINYINT"
        | "SMALLINT"
        | "INTEGER"
        | "BIGINT"
        | "UTINYINT"
        | "USMALLINT"
        | "UINTEGER"
        | "UBIGINT"
        | "HUGEINT"
        | "UHUGEINT"
        | "BIGNUM"
        | "FLOAT"
        | "DOUBLE"
        | "VARCHAR"
        | "BLOB"
        | "BIT"
        | "UUID"
        | "DATE"
        | "TIME"
        | "TIME_NS"
        | "TIME WITH TIME ZONE"
        | "TIMESTAMP"
        | "TIMESTAMP_S"
        | "TIMESTAMP_MS"
        | "TIMESTAMP_NS"
        | "TIMESTAMP WITH TIME ZONE"
        | "INTERVAL"
        | "JSON" => Some(native),
        _ => {
            let body = native.strip_prefix("DECIMAL(")?.strip_suffix(')')?;
            let (precision, scale) = body.split_once(',')?;
            let digits =
                |v: &str| !v.is_empty() && v.len() <= 2 && v.bytes().all(|c| c.is_ascii_digit());
            (digits(precision) && digits(scale)).then_some(native)
        }
    }
}

fn primary_key(engine: &Engine, table: &Table, columns: &[Column]) -> Result<Vec<i16>> {
    let sql = format!(
        "SELECT unnest(constraint_column_names)::VARCHAR FROM system.main.duckdb_constraints()
        WHERE database_oid={} AND schema_oid={} AND table_oid={} AND constraint_type='PRIMARY KEY'",
        table.database_id, table.schema_id, table.id
    );
    let (rows, limited) = engine.strings(&sql, 1, 16, 64 * 1024)?;
    if limited {
        return Ok(Vec::new());
    }
    let keys = rows
        .into_iter()
        .map(|row| {
            let name = row.into_iter().next().flatten()?;
            columns
                .iter()
                .position(|c| c.name == name)
                .map(|i| i as i16)
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    Ok(keys)
}
