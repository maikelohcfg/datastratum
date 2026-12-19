//! Bounded, typed access to one relation selected through the source catalog.
use super::*;
use datastratum_core::{FilterOperator, TableColumnInfo, TableQuery};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long a Table Data read runs when nobody can cancel it, as before reads could be
/// cancelled.
pub const UNCANCELLABLE_READ: Duration = Duration::from_secs(5);

/// Test builds only: decides, from the table's name and whether the read has filters,
/// which Table Data reads first run a statement that takes minutes, inside the same
/// read, so a test can hold a read past its bound and stop it through the real cancel
/// and deadline. Nothing is slowed until a test installs it.
#[cfg(any(test, feature = "test-hooks"))]
static SLOW_READ: std::sync::OnceLock<fn(&str, bool) -> bool> = std::sync::OnceLock::new();

/// Test builds only: installs the slow-read hook for this process. Only the first
/// installation counts.
#[cfg(any(test, feature = "test-hooks"))]
pub fn install_slow_read(slow: fn(&str, bool) -> bool) {
    let _ = SLOW_READ.set(slow);
}

/// How a read ends if it runs long. A read a person can cancel has no deadline; a read
/// nobody can cancel stops at a fixed deadline.
#[derive(Clone, Copy, Debug)]
pub enum Stop<'a> {
    /// Setting the flag interrupts DuckDB.
    Cancel(&'a AtomicBool),
    /// DuckDB is interrupted after this long, and the read fails with `Kind::Limit`.
    After(Duration),
}

impl Stop<'_> {
    pub fn requested(&self) -> bool {
        matches!(self, Stop::Cancel(flag) if flag.load(Ordering::Acquire))
    }
}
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
    /// Rows exist before this page in the page order.
    pub has_previous: bool,
    pub limited: bool,
    pub can_write: bool,
    pub definition: Option<String>,
    /// The order ends in a unique key or row identifier: `first` and `last` continue it.
    pub keyset: bool,
    pub first: Option<Vec<Value>>,
    pub last: Option<Vec<Value>>,
}

/// The inner page query's name for DuckDB's row identifier.
const ROWID_ALIAS: &str = "datastratum rowid";

/// The native type of an error for a key value no row of the current filter has.
pub const KEY_NOT_FOUND: &str = "DATASTRATUM_KEY_NOT_FOUND";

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

/// Where a page starts. Boundaries are the order values of a row from an earlier
/// page of the same query and order, as DuckDB text. They are bound back with each
/// column's own type, so DuckDB performs every comparison.
#[derive(Clone, Debug, PartialEq)]
pub enum Window {
    /// Skip this many rows in the page order. Deep offsets are slow but allowed.
    Offset(u64),
    /// Rows strictly after the boundary.
    After(Vec<Value>),
    /// Rows at or after the boundary: the same page again.
    From(Vec<Value>),
    /// Rows strictly before the boundary, read backwards from it.
    Before(Vec<Value>),
    /// The final rows, read backwards from the end without a count.
    Last,
    /// The row with this primary key value, or with no custom sort the first row at or after it.
    Key(Vec<Value>),
}

/// One column of the page order, ready for a keyset predicate.
struct OrderPart {
    expr: String,
    /// The same value in the outer query, which sees only the inner query's columns.
    outer: String,
    cast: String,
    descending: bool,
    nulls_first: bool,
    nullable: bool,
}

impl OrderPart {
    fn clause(&self, reverse: bool) -> String {
        self.clause_on(&self.expr, reverse)
    }
    fn clause_on(&self, expr: &str, reverse: bool) -> String {
        let descending = self.descending != reverse;
        let nulls_first = self.nulls_first != reverse;
        format!(
            "{} {} NULLS {}",
            expr,
            if descending { "DESC" } else { "ASC" },
            if nulls_first { "FIRST" } else { "LAST" }
        )
    }
}

/// A predicate selecting rows after (or, with `inclusive`, at or after) a boundary in
/// the given direction. Missing values follow the order's NULLS placement.
fn keyset(
    parts: &[OrderPart],
    boundary: &[Value],
    reverse: bool,
    inclusive: bool,
    bindings: &mut Vec<Value>,
) -> Result<String> {
    if parts.len() != boundary.len() || boundary.iter().any(|v| matches!(v, Value::NativeBinary(_)))
    {
        return Err(Kind::Stale.into());
    }
    let mut terms: Vec<String> = Vec::new();
    let mut prefix: Vec<String> = Vec::new();
    let mut prefix_bindings: Vec<Value> = Vec::new();
    let mut term_bindings: Vec<Vec<Value>> = Vec::new();
    for (part, value) in parts.iter().zip(boundary) {
        let descending = part.descending != reverse;
        let nulls_first = part.nulls_first != reverse;
        let bound = format!("CAST(? AS {})", part.cast);
        let after = if matches!(value, Value::Null) {
            // Nothing follows a missing value placed last; every value follows one placed first.
            nulls_first.then(|| (format!("{} IS NOT NULL", part.expr), Vec::new()))
        } else {
            let op = if descending { "<" } else { ">" };
            let mut sql = format!("{} {op} {bound}", part.expr);
            if !nulls_first && part.nullable {
                sql = format!("({sql} OR {} IS NULL)", part.expr);
            }
            Some((sql, vec![value.clone()]))
        };
        if let Some((sql, values)) = after {
            let mut all = prefix.clone();
            all.push(sql);
            terms.push(all.join(" AND "));
            let mut b = prefix_bindings.clone();
            b.extend(values);
            term_bindings.push(b);
        }
        if matches!(value, Value::Null) {
            prefix.push(format!("{} IS NULL", part.expr));
        } else {
            prefix.push(format!("{} = {bound}", part.expr));
            prefix_bindings.push(value.clone());
        }
    }
    if inclusive {
        terms.push(prefix.join(" AND "));
        term_bindings.push(prefix_bindings);
    }
    if terms.is_empty() {
        return Ok("false".into());
    }
    // A plain bound on a leading NOT NULL column lets DuckDB skip row groups by their statistics.
    let mut hint = String::new();
    if let (Some(first), Some(value)) = (parts.first(), boundary.first())
        && !first.nullable
        && !matches!(value, Value::Null)
    {
        let op = if first.descending != reverse {
            "<="
        } else {
            ">="
        };
        hint = format!("{} {op} CAST(? AS {}) AND ", first.expr, first.cast);
        bindings.push(value.clone());
    }
    for b in term_bindings {
        bindings.extend(b);
    }
    Ok(format!(
        "{hint}({})",
        terms
            .iter()
            .map(|t| format!("({t})"))
            .collect::<Vec<_>>()
            .join(" OR ")
    ))
}

/// The resolved shape of one page read.
struct Plan<'a> {
    relation_from: String,
    table: Option<&'a Table>,
    columns: Vec<Column>,
    column_options: Vec<String>,
    fields: Vec<TableColumnInfo>,
    keys: Vec<i16>,
    can_write: bool,
    limited: bool,
    filter: String,
    filter_bindings: Vec<Value>,
    order: Vec<OrderPart>,
    /// The order ends in a unique key (primary key or rowid), so boundaries are exact.
    keyset: bool,
}

impl Data {
    /// Reads the page at this row offset. Nobody can cancel it, so it stops after
    /// [`UNCANCELLABLE_READ`].
    pub fn read(&self, query: &TableQuery, offset: usize) -> Result<Page> {
        self.read_projected(query, offset, None)
    }
    /// [`Data::read`] with a column selection, under the same deadline.
    pub fn read_projected(
        &self,
        query: &TableQuery,
        offset: usize,
        selection: Option<&[String]>,
    ) -> Result<Page> {
        self.read_page_until(
            query,
            &Window::Offset(offset as u64),
            selection,
            Stop::After(UNCANCELLABLE_READ),
        )
    }

    fn plan<'a>(
        &'a self,
        engine: &Engine,
        query: &TableQuery,
        selection: Option<&[String]>,
    ) -> Result<Plan<'a>> {
        let relation = self.session.resolve_relation_bounded(
            engine,
            self.table.as_ref(),
            preview::DATA_CATALOG_COLUMNS,
        )?;
        let keys = relation
            .table
            .map(|t| primary_key(engine, t, &relation.columns))
            .transpose()?
            .unwrap_or_default();
        let column_options = relation
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect::<Vec<_>>();
        let shadows_rowid = relation
            .columns
            .iter()
            .any(|column| column.name.eq_ignore_ascii_case("rowid"));
        let (columns, keys) = project_columns(relation.columns, keys, selection)?;
        let projected = columns.len() < column_options.len();
        let can_write = self.writable_grid
            && !relation.limited
            && !projected
            && !keys.is_empty()
            && columns
                .iter()
                .all(|column| cast_type(&column.native_type).is_some());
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
                nullable: !keys.contains(&(i as i16))
                    && native_columns
                        .get(i)
                        .is_none_or(|col| col[1].as_deref() != Some("false")),
                has_default: !keys.contains(&(i as i16))
                    && native_columns
                        .get(i)
                        .is_some_and(|col| col[2].as_deref() == Some("true")),
                generated: false,
                identity: keys.contains(&(i as i16)),
                insertable: can_write,
                updatable: can_write && !keys.contains(&(i as i16)),
                enum_options: None,
            })
            .collect::<Vec<_>>();
        let (filter, filter_bindings) = filter_clause(&columns, query)?;
        let filter = filter
            .strip_prefix(" WHERE ")
            .unwrap_or_default()
            .to_owned();
        let mut seen = HashSet::new();
        let mut order = Vec::new();
        let part = |i: i16, descending: bool, nulls_first: bool| -> Result<OrderPart> {
            let field = get(&columns, i)?;
            let cast = cast_type(&field.native_type).ok_or(Kind::Invalid)?;
            Ok(OrderPart {
                expr: identifier(&field.name),
                outer: identifier(&field.name),
                cast: cast.to_owned(),
                descending,
                nulls_first,
                nullable: fields[i as usize].nullable,
            })
        };
        for sort in &query.order {
            if !seen.insert(sort.column) {
                return Err(Kind::Invalid.into());
            }
            order.push(part(sort.column, sort.descending, sort.nulls_first)?);
        }
        // A primary key gives a unique suffix. Tables without one use the native row
        // identifier when visible; other relations sort every stored value and page by offset.
        let keys_comparable = keys
            .iter()
            .all(|&i| get(&columns, i).is_ok_and(|c| cast_type(&c.native_type).is_some()));
        let keyset = if !keys.is_empty() && keys_comparable {
            for &i in &keys {
                if seen.insert(i) {
                    order.push(part(i, false, false)?);
                }
            }
            true
        } else if relation.table.is_some()
            && !shadows_rowid
            && !relation.limited
            && !columns.iter().any(|c| c.name == ROWID_ALIAS)
        {
            order.push(OrderPart {
                expr: "rowid".into(),
                outer: identifier(ROWID_ALIAS),
                cast: "BIGINT".into(),
                descending: false,
                nulls_first: false,
                nullable: false,
            });
            true
        } else {
            for &i in &keys {
                if seen.insert(i) {
                    order.push(part(i, false, false)?);
                }
            }
            if !order.is_empty() || relation.table.is_some() {
                for field in fields.iter().filter(|c| c.comparable) {
                    if seen.insert(field.number) {
                        order.push(part(field.number, false, false)?);
                    }
                }
            }
            false
        };
        Ok(Plan {
            relation_from: relation.from,
            table: relation.table,
            columns,
            column_options,
            fields,
            keys,
            can_write,
            limited: relation.limited,
            filter,
            filter_bindings,
            order,
            keyset,
        })
    }

    /// Reads one page. No deadline applies: setting `cancel` interrupts DuckDB.
    pub fn read_page(
        &self,
        query: &TableQuery,
        window: &Window,
        selection: Option<&[String]>,
        cancel: &AtomicBool,
    ) -> Result<Page> {
        self.read_page_until(query, window, selection, Stop::Cancel(cancel))
    }

    #[cfg(any(test, feature = "test-hooks"))]
    fn slow_read_for_tests(
        &self,
        engine: &crate::engine::Engine,
        query: &TableQuery,
    ) -> Result<()> {
        let Some(slow) = SLOW_READ.get() else {
            return Ok(());
        };
        if self
            .table
            .as_ref()
            .is_some_and(|table| slow(&table.name, !query.filters.is_empty()))
        {
            engine.execute("SELECT count(*) FROM range(100000000000) a WHERE a.range % 7 = 3")?;
        }
        Ok(())
    }

    /// Reads one page until `stop` ends it.
    pub fn read_page_until(
        &self,
        query: &TableQuery,
        window: &Window,
        selection: Option<&[String]>,
        stop: Stop<'_>,
    ) -> Result<Page> {
        if !(1..=1000).contains(&query.limit) || query.filters.len() > 8 || query.order.len() > 8 {
            return Err(Kind::Limit.into());
        }
        self.session.status()?;
        let engine = &self.session.engine;
        let result = engine.read_until(stop, || {
            #[cfg(any(test, feature = "test-hooks"))]
            self.slow_read_for_tests(engine, query)?;
            let plan = self.plan(engine, query, selection)?;
            if matches!(window, Window::Key(_)) && plan.keys.is_empty() {
                return Err(Kind::Invalid.into());
            }
            if !plan.keyset
                && matches!(
                    window,
                    Window::After(_) | Window::From(_) | Window::Before(_) | Window::Last
                )
            {
                return Err(Kind::Stale.into());
            }
            let limit = usize::from(query.limit);
            let mut bindings = plan.filter_bindings.clone();
            let mut predicates = Vec::new();
            if !plan.filter.is_empty() {
                predicates.push(plan.filter.clone());
            }
            // A deep position in a keyed order: find its boundary with a narrow read of the
            // order columns alone, then read the page by key.
            let located;
            let window = match window {
                Window::Offset(skip) if *skip > 0 && plan.keyset => {
                    located = self
                        .locate(engine, &plan, *skip)?
                        .map_or(Window::Offset(*skip), Window::From);
                    &located
                }
                window => window,
            };
            let reverse = matches!(window, Window::Before(_) | Window::Last);
            match window {
                Window::After(boundary) | Window::Before(boundary) => {
                    predicates.push(keyset(
                        &plan.order,
                        boundary,
                        reverse,
                        false,
                        &mut bindings,
                    )?);
                }
                Window::Key(values) => {
                    if values.len() != plan.keys.len() {
                        return Err(Kind::Invalid.into());
                    }
                    let boundary = if query.order.is_empty() && plan.keyset {
                        values.clone()
                    } else {
                        self.key_boundary(engine, &plan, values)?
                            .ok_or_else(|| Error {
                                kind: Kind::Invalid,
                                native_type: Some(KEY_NOT_FOUND.into()),
                            })?
                    };
                    if plan.keyset {
                        predicates.push(keyset(
                            &plan.order,
                            &boundary,
                            false,
                            true,
                            &mut bindings,
                        )?);
                    } else {
                        return Err(Kind::Stale.into());
                    }
                }
                Window::From(boundary) => {
                    predicates.push(keyset(&plan.order, boundary, false, true, &mut bindings)?);
                }
                Window::Offset(_) | Window::Last => {}
            }
            let where_clause = if predicates.is_empty() {
                String::new()
            } else {
                format!(" WHERE {}", predicates.join(" AND "))
            };
            let order_clause = if plan.order.is_empty() {
                String::new()
            } else {
                format!(
                    " ORDER BY {}",
                    plan.order
                        .iter()
                        .map(|p| p.clause(reverse))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            let mut captured = plan.columns.clone();
            let columns = plan
                .columns
                .iter()
                .map(|c| identifier(&c.name))
                .collect::<Vec<_>>();
            let mut inner = columns.clone();
            let mut outer = columns;
            if plan.keyset {
                for (i, part) in plan.order.iter().enumerate() {
                    if part.expr != part.outer {
                        inner.push(format!("{} AS {}", part.expr, part.outer));
                    }
                    outer.push(format!("CAST({} AS VARCHAR)", part.outer));
                    captured.push(Column {
                        name: format!("boundary {i}"),
                        native_type: "VARCHAR".into(),
                    });
                }
            }
            // Count storage for nullable string slots as well as text bytes.
            // The existing capture budget bounds string payload independently.
            let cell_slots = captured.len() + 1;
            let mut native_limit =
                limit.min(GRID_CELL_SLOTS_BYTES / (cell_slots * size_of::<Option<String>>()));
            // DuckDB also allocates native sort and projection vectors before streaming.
            // Keep wide statements small enough for the fixed native memory allowance.
            if captured.len() > preview::COLUMNS {
                native_limit = native_limit.min(WIDE_PAGE_CELLS / cell_slots);
            }
            let offset = match window {
                Window::Offset(offset) if *offset > 0 => format!(" OFFSET {offset}"),
                _ => String::new(),
            };
            // Sort and limit the stored values first; text for display and boundaries is
            // computed for the page's rows only.
            let inner = format!(
                "SELECT {} FROM {}{where_clause}{order_clause} LIMIT {}{offset}",
                inner.join(", "),
                plan.relation_from,
                native_limit + 1
            );
            let outer_order = if plan.order.is_empty() {
                String::new()
            } else {
                format!(
                    " ORDER BY {}",
                    plan.order
                        .iter()
                        .map(|p| p.clause_on(&p.outer, reverse))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            let sql = format!(
                "SELECT {} FROM ({inner}) AS page{outer_order}",
                outer.join(", ")
            );
            let mut result = preview::bounded_grid_projection(
                engine,
                &sql,
                captured,
                native_limit,
                512 * 1024,
                &bindings,
            )?;
            let more = result.rows.len() > limit || (result.limited && !result.rows.is_empty());
            result.rows.truncate(limit);
            if reverse {
                result.rows.reverse();
            }
            let width = plan.columns.len();
            let boundary = |row: Option<&Vec<Value>>| {
                row.filter(|_| plan.keyset).map(|row| row[width..].to_vec())
            };
            let first = boundary(result.rows.first());
            let last = boundary(result.rows.last());
            for row in &mut result.rows {
                row.truncate(width);
            }
            let (has_next, has_previous) = match window {
                Window::Offset(offset) => (more, *offset > 0),
                Window::After(_) => (more, true),
                Window::From(_) => (more, true),
                Window::Before(_) => (true, more),
                Window::Last => (false, more),
                Window::Key(_) => (more, true),
            };
            let definition = if plan.can_write {
                self.session
                    .grid_definition(plan.table.ok_or(Kind::Stale)?)
                    .map(Some)?
            } else {
                None
            };
            Ok(Page {
                columns: plan.fields,
                column_options: plan.column_options,
                key_columns: plan.keys,
                rows: result.rows,
                has_next,
                has_previous,
                limited: plan.limited || result.limited,
                can_write: plan.can_write,
                definition,
                keyset: plan.keyset,
                first,
                last,
            })
        });
        self.session.status()?;
        result
    }

    /// The order values of the row at this zero-based position, or None past the end.
    fn locate(&self, engine: &Engine, plan: &Plan, skip: u64) -> Result<Option<Vec<Value>>> {
        let inner = plan
            .order
            .iter()
            .map(|p| {
                if p.expr == p.outer {
                    p.expr.clone()
                } else {
                    format!("{} AS {}", p.expr, p.outer)
                }
            })
            .collect::<Vec<_>>();
        let where_clause = if plan.filter.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", plan.filter)
        };
        let sql = format!(
            "SELECT {} FROM (SELECT {} FROM {}{where_clause} ORDER BY {} LIMIT 1 OFFSET {skip}) AS position",
            plan.order
                .iter()
                .map(|p| format!("CAST({} AS VARCHAR)", p.outer))
                .collect::<Vec<_>>()
                .join(", "),
            inner.join(", "),
            plan.relation_from,
            plan.order
                .iter()
                .map(|p| p.clause(false))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let (rows, limited) =
            engine.bound_strings(&sql, &plan.filter_bindings, plan.order.len(), 1, 256 * 1024)?;
        if limited && rows.is_empty() {
            return Err(Kind::Limit.into());
        }
        Ok(rows.into_iter().next().map(|row| {
            row.into_iter()
                .map(|v| v.map_or(Value::Null, Value::Text))
                .collect()
        }))
    }

    /// The order values of the row with this primary key, within the current filter.
    fn key_boundary(
        &self,
        engine: &Engine,
        plan: &Plan,
        values: &[Value],
    ) -> Result<Option<Vec<Value>>> {
        let mut bindings = plan.filter_bindings.clone();
        let mut predicates = Vec::new();
        if !plan.filter.is_empty() {
            predicates.push(plan.filter.clone());
        }
        for (&i, value) in plan.keys.iter().zip(values) {
            let field = get(&plan.columns, i)?;
            let cast = cast_type(&field.native_type).ok_or(Kind::Invalid)?;
            if matches!(value, Value::Null | Value::NativeBinary(_)) {
                return Err(Kind::Invalid.into());
            }
            predicates.push(format!("{} = CAST(? AS {cast})", identifier(&field.name)));
            bindings.push(value.clone());
        }
        let sql = format!(
            "SELECT {} FROM {} WHERE {} LIMIT 2",
            plan.order
                .iter()
                .map(|p| format!("CAST({} AS VARCHAR)", p.expr))
                .collect::<Vec<_>>()
                .join(", "),
            plan.relation_from,
            predicates.join(" AND ")
        );
        let (rows, limited) =
            engine.bound_strings(&sql, &bindings, plan.order.len(), 1, 256 * 1024)?;
        if limited && rows.is_empty() {
            return Err(Kind::Limit.into());
        }
        Ok(rows.into_iter().next().map(|row| {
            row.into_iter()
                .map(|v| v.map_or(Value::Null, Value::Text))
                .collect()
        }))
    }

    /// Counts the matching rows. No deadline applies: setting `cancel` interrupts DuckDB.
    pub fn count(
        &self,
        query: &TableQuery,
        selection: Option<&[String]>,
        cancel: &AtomicBool,
    ) -> Result<u64> {
        self.count_until(query, selection, Stop::Cancel(cancel))
    }

    /// Counts the matching rows until `stop` ends it.
    pub fn count_until(
        &self,
        query: &TableQuery,
        selection: Option<&[String]>,
        stop: Stop<'_>,
    ) -> Result<u64> {
        if !(1..=1000).contains(&query.limit) || query.filters.len() > 8 || query.order.len() > 8 {
            return Err(Kind::Limit.into());
        }
        self.session.status()?;
        let engine = &self.session.engine;
        let result = engine.read_until(stop, || {
            if stop.requested() {
                return Err(Kind::Unavailable.into());
            }
            #[cfg(any(test, feature = "test-hooks"))]
            self.slow_read_for_tests(engine, query)?;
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
            let sql = if predicate.is_empty() && relation.table.is_none() {
                // A Parquet footer records the exact rows of every row group.
                let path = self.session.native_path.path.to_str().ok_or(Kind::Invalid)?;
                format!(
                    "SELECT COALESCE(SUM(num_rows), 0)::VARCHAR FROM system.main.parquet_file_metadata({})",
                    crate::literal(path)
                )
            } else {
                format!("SELECT COUNT(*)::VARCHAR FROM {}{predicate}", relation.from)
            };
            let (rows, limited) = engine.bound_strings(&sql, &bindings, 1, 1, 32)?;
            if limited {
                return Err(Kind::Limit.into());
            }
            rows.first()
                .and_then(|row| row[0].as_deref())
                .and_then(|count| count.parse().ok())
                .ok_or_else(|| Kind::Unavailable.into())
        });
        self.session.status()?;
        result
    }
}

impl Data {
    /// An approximate row count from DuckDB's table statistics, without a filter.
    /// Parquet files report their exact rows from the footer instead.
    pub fn estimate(&self) -> Result<Option<u64>> {
        self.session.status()?;
        let engine = &self.session.engine;
        let result = engine.read(|| {
            let sql = match self.table.as_ref() {
                Some(token) => {
                    let table = self
                        .session
                        .tables
                        .iter()
                        .chain(&self.session.data_tables)
                        .find(|t| t.id == token.id && t.schema == token.schema && t.name == token.name)
                        .ok_or(Kind::Stale)?;
                    format!(
                        "SELECT estimated_size::VARCHAR FROM system.main.duckdb_tables() WHERE database_oid={} AND schema_oid={} AND table_oid={}",
                        table.database_id, table.schema_id, table.id
                    )
                }
                None => {
                    self.session.selection.file.check_parquet()?;
                    let path = self.session.native_path.path.to_str().ok_or(Kind::Invalid)?;
                    format!(
                        "SELECT COALESCE(SUM(num_rows), 0)::VARCHAR FROM system.main.parquet_file_metadata({})",
                        crate::literal(path)
                    )
                }
            };
            let (rows, _) = engine.strings(&sql, 1, 1, 64)?;
            Ok(rows
                .first()
                .and_then(|row| row[0].as_deref())
                .and_then(|count| count.parse().ok()))
        });
        self.session.status()?;
        result
    }

    /// Whether `estimate` is an exact count of the unfiltered rows.
    pub fn estimate_is_exact(&self) -> bool {
        self.table.is_none()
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
