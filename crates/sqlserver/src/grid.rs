//! Typed TDS table reads and reviewed, explicit transactions.
mod edit;
mod meta;
mod movement;
pub use movement::{MovementCommit, MovementReadError, MovementSchema};
mod value;

pub use edit::{GridApply, GridPlan, GridVerification, VerificationPlan};
pub use meta::GridTable;

use crate::{Error, Kind, RESPONSE_LIMIT, Session, Tds, Transaction, net::Budget, observe, types};
use datastratum_core::{
    FilterOperator, Row, TableApplyState, TableDataInfo, TableDataRow, TableQuery, Value,
};
use futures_util::TryStreamExt;
use meta::quote;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tiberius::{Query, QueryItem};
use tokio::time::timeout;
use value::{Binding, Statement};

const READ_TIMEOUT: Duration = Duration::from_secs(30);
const BYTE_LIMIT: usize = 2 * 1024 * 1024;
const MAX_OFFSET: usize = 500_000;
pub const GRID_EDIT_LIMIT: usize = 50;
pub const GRID_COLUMN_LIMIT: usize = 256;

#[derive(Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "SqlServerGridDirection")]
pub enum GridDirection {
    First,
    Refresh,
    Next,
    Previous,
}

#[derive(Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerGridPage")]
pub struct GridPage {
    pub version: u32,
    pub rows: Vec<TableDataRow>,
    pub has_next: bool,
    pub has_previous: bool,
    pub limited: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub table: Option<TableDataInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub value_types: Option<Vec<String>>,
}

#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerGridOpened")]
pub struct GridOpened {
    pub table: TableDataInfo,
    pub identity: crate::Identity,
    pub page: GridPage,
    pub value_types: Vec<String>,
    pub column_options: Vec<String>,
    pub column_limit: usize,
}

#[derive(Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename = "SqlServerGridReceipt")]
pub struct GridReceipt {
    pub review_id: String,
    pub state: TableApplyState,
    pub affected_rows: u32,
    pub error: Option<Error>,
    pub connection_retired: bool,
    pub can_verify: bool,
    pub journal_error: bool,
}

pub struct GridRows {
    pub rows: Vec<Row>,
    pub next: Option<GridCursor>,
    pub limited: bool,
}

/// Browse-only continuation. A position never authorizes a row mutation.
#[derive(Clone)]
pub struct GridCursor {
    session: Budget,
    object_id: i32,
    version: (String, String),
    columns: Option<Vec<String>>,
    query: TableQuery,
    position: GridPosition,
}

#[derive(Clone, Serialize)]
enum GridPosition {
    Key(Row),
    Offset(usize),
}

impl GridCursor {
    pub fn byte_len(&self) -> usize {
        serde_json::to_vec(&(&self.version, &self.columns, &self.query, &self.position))
            .map_or(usize::MAX, |bytes| bytes.len())
    }
}

struct Rows {
    rows: Vec<Row>,
    limited: bool,
}

#[derive(Clone, Copy)]
enum RowBudget {
    Encoded,
    Decoded,
}

impl RowBudget {
    fn size(self, row: &Row) -> Result<usize, Error> {
        match self {
            Self::Encoded => serde_json::to_vec(row)
                .map(|value| value.len())
                .map_err(|_| Error::new(Kind::Limit)),
            Self::Decoded => Ok(movement_row_bytes(row)),
        }
    }
}

fn movement_row_bytes(row: &Row) -> usize {
    row.iter().fold(0usize, |bytes, value| {
        let payload = match value {
            Value::Null | Value::Bool(_) => 8,
            Value::Bytes(value) | Value::NativeBinary(value) => value.len(),
            Value::Int64(value)
            | Value::UInt64(value)
            | Value::Decimal(value)
            | Value::Float(value)
            | Value::Text(value)
            | Value::Temporal(value)
            | Value::Uuid(value)
            | Value::Json(value)
            | Value::NativeText(value) => value.len(),
        };
        bytes.saturating_add(payload.saturating_add(16))
    })
}

async fn select_rows(
    client: &mut Tds,
    budget: &Budget,
    statement: &Statement,
    limit: usize,
) -> Result<Rows, Error> {
    select_projected_rows(
        client,
        budget,
        statement,
        limit,
        GRID_COLUMN_LIMIT,
        RowBudget::Encoded,
    )
    .await
}

async fn select_projected_rows(
    client: &mut Tds,
    budget: &Budget,
    statement: &Statement,
    limit: usize,
    column_limit: usize,
    row_budget: RowBudget,
) -> Result<Rows, Error> {
    budget.reset(RESPONSE_LIMIT);
    let mut query = Query::new(statement.sql.as_str());
    for binding in &statement.bindings {
        match &binding.value {
            Binding::Int(value) => query.bind(*value),
            Binding::Real(value) => query.bind(*value),
            Binding::Float(value) => query.bind(*value),
            Binding::Text(value) => query.bind(value.as_deref()),
            Binding::Bytes(value) => query.bind(value.as_slice()),
        }
    }
    let mut stream = query.query(client).await?;
    let mut rows = Vec::new();
    let mut bytes = 2usize;
    let mut limited = false;
    let mut columns = None;
    while let Some(item) = stream.try_next().await? {
        budget.reset_item(RESPONSE_LIMIT);
        match item {
            QueryItem::Metadata(set) => {
                if columns.replace(set.columns().len()).is_some()
                    || set.columns().len() > column_limit
                {
                    return Err(Error::new(Kind::Limit));
                }
            }
            QueryItem::Row(row) => {
                if columns != Some(row.len()) {
                    return Err(Error::new(Kind::Connection));
                }
                if !limited && rows.len() < limit {
                    let row = row
                        .into_iter()
                        .map(types::value)
                        .collect::<Result<Row, _>>()?;
                    bytes = bytes.saturating_add(row_budget.size(&row)?.saturating_add(1));
                    if bytes <= BYTE_LIMIT {
                        rows.push(row);
                        continue;
                    }
                }
                limited = true;
            }
        }
    }
    if columns.is_none() {
        return Err(Error::new(Kind::Connection));
    }
    Ok(Rows { rows, limited })
}

impl Session {
    fn grid_client(&mut self) -> Result<Tds, Error> {
        if self.transaction != (Transaction { depth: 0, state: 0 }) {
            return Err(Error::new(Kind::Invalid));
        }
        self.client.take().ok_or_else(|| Error {
            connection_retired: true,
            ..Error::new(Kind::Closed)
        })
    }

    async fn settled_read<T>(
        &mut self,
        mut client: Tds,
        mut result: Result<T, Error>,
    ) -> Result<T, Error> {
        let recoverable = !self.budget.exceeded()
            && !matches!(&result, Err(error) if matches!(error.kind, Kind::Connection | Kind::TimedOut | Kind::TargetChanged));
        if recoverable {
            self.budget.reset(crate::PROBE_LIMIT);
            match timeout(Duration::from_secs(3), observe(&mut client)).await {
                Ok(Ok((identity, state))) if identity == self.identity && state.depth == 0 => {
                    self.client = Some(client)
                }
                Ok(Ok(_)) => result = Err(Error::new(Kind::TargetChanged)),
                _ if result.is_ok() => result = Err(Error::new(Kind::Connection)),
                _ => {}
            }
        } else if self.budget.exceeded() {
            result = Err(Error::new(Kind::Limit));
        }
        result.map_err(|mut error| {
            error.connection_retired = self.client.is_none();
            error
        })
    }

    pub async fn grid_table(&mut self, object_id: i32) -> Result<GridTable, Error> {
        self.grid_table_projected(object_id, None).await
    }

    pub async fn grid_table_projected(
        &mut self,
        object_id: i32,
        columns: Option<&[String]>,
    ) -> Result<GridTable, Error> {
        let mut client = self.grid_client()?;
        let result = timeout(
            READ_TIMEOUT,
            meta::inspect_projected(&mut client, &self.budget, object_id, columns),
        )
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        self.settled_read(client, result).await
    }

    pub async fn grid_page(
        &mut self,
        table: &GridTable,
        query: &TableQuery,
        cursor: Option<&GridCursor>,
    ) -> Result<GridRows, Error> {
        let version = table.movement_version();
        if cursor.is_some_and(|cursor| {
            !self.budget.same_session(&cursor.session)
                || cursor.object_id != table.object_id
                || (cursor.version.0.as_str(), cursor.version.1.as_str()) != version
                || cursor.columns != table.selection
                || cursor.query != *query
        }) {
            return Err(Error::new(Kind::TargetChanged));
        }
        let (statement, order, offset) =
            page_statement(table, query, cursor.map(|cursor| &cursor.position))?;
        let mut client = self.grid_client()?;
        let result = timeout(READ_TIMEOUT, async {
            let before = meta::inspect_projected(
                &mut client,
                &self.budget,
                table.object_id,
                table.selection.as_deref(),
            )
            .await?;
            if &before != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            let result = select_rows(
                &mut client,
                &self.budget,
                &statement,
                usize::from(query.limit),
            )
            .await?;
            let after = meta::inspect_projected(
                &mut client,
                &self.budget,
                table.object_id,
                table.selection.as_deref(),
            )
            .await?;
            if &after != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            if result.limited && result.rows.is_empty() {
                return Err(Error::new(Kind::Limit));
            }
            let position = if !result.limited {
                None
            } else if let Some(offset) = offset {
                let next = offset + result.rows.len();
                (next <= MAX_OFFSET).then_some(GridPosition::Offset(next))
            } else {
                let last = result.rows.last().expect("a limited page retains a row");
                Some(GridPosition::Key(
                    order.iter().map(|sort| last[sort.index].clone()).collect(),
                ))
            };
            let next = position.map(|position| GridCursor {
                session: self.budget.clone(),
                object_id: table.object_id,
                version: (version.0.into(), version.1.into()),
                columns: table.selection.clone(),
                query: query.clone(),
                position,
            });
            Ok(GridRows {
                rows: result.rows,
                limited: result.limited && next.is_none(),
                next,
            })
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        self.settled_read(client, result).await
    }
}

struct Sort {
    index: usize,
    descending: bool,
    nulls_first: bool,
}

fn page_statement(
    table: &GridTable,
    query: &TableQuery,
    cursor: Option<&GridPosition>,
) -> Result<(Statement, Vec<Sort>, Option<usize>), Error> {
    page_statement_with_projection(table, query, cursor, &table.projection())
}

fn page_statement_with_projection(
    table: &GridTable,
    query: &TableQuery,
    cursor: Option<&GridPosition>,
    projection: &str,
) -> Result<(Statement, Vec<Sort>, Option<usize>), Error> {
    if !(1..=250).contains(&query.limit) || query.filters.len() > 32 || query.order.len() > 8 {
        return Err(Error::new(Kind::Invalid));
    }
    let mut statement = Statement::new("");
    let mut predicates = Vec::new();
    for filter in &query.filters {
        let column = &table.columns[table.column(filter.column)?];
        let name = quote(&column.name);
        let comparison = match filter.operator {
            FilterOperator::Contains => {
                let Some(Value::Text(needle)) = filter.value.as_ref() else {
                    return Err(Error::new(Kind::Invalid));
                };
                let mut needle_column = column.clone();
                needle_column.ty = match column.ty.as_str() {
                    "char" | "varchar" => "varchar".into(),
                    "nchar" | "nvarchar" => "nvarchar".into(),
                    _ => return Err(Error::new(Kind::Invalid)),
                };
                if needle.contains('\0') || needle.encode_utf16().count() > 8000 {
                    return Err(Error::new(Kind::Invalid));
                }
                needle_column.length = -1;
                let parameter =
                    statement.typed(&needle_column, &Value::Text(needle.clone()), false)?;
                predicates.push(format!("CHARINDEX({parameter},{name}) > 0"));
                continue;
            }
            FilterOperator::IsNull | FilterOperator::IsNotNull if filter.value.is_none() => {
                let operator = if filter.operator == FilterOperator::IsNull {
                    "IS NULL"
                } else {
                    "IS NOT NULL"
                };
                predicates.push(format!("{name} {operator}"));
                continue;
            }
            FilterOperator::Eq => "=",
            FilterOperator::Ne => "<>",
            FilterOperator::Lt => "<",
            FilterOperator::Le => "<=",
            FilterOperator::Gt => ">",
            FilterOperator::Ge => ">=",
            _ => return Err(Error::new(Kind::Invalid)),
        };
        if !column.comparable() {
            return Err(Error::new(Kind::Invalid));
        }
        let value = filter
            .value
            .as_ref()
            .filter(|value| **value != Value::Null)
            .ok_or_else(|| Error::new(Kind::Invalid))?;
        let param = statement.typed(column, value, false)?;
        predicates.push(format!("{name} {comparison} {param}"));
    }
    let mut order: Vec<Sort> = Vec::new();
    for sort in &query.order {
        let index = table.column(sort.column)?;
        if !table.columns[index].comparable() || order.iter().any(|sort| sort.index == index) {
            return Err(Error::new(Kind::Invalid));
        }
        order.push(Sort {
            index,
            descending: sort.descending,
            nulls_first: sort.nulls_first,
        });
    }
    for &index in &table.key {
        if !order.iter().any(|sort| sort.index == index) {
            order.push(Sort {
                index,
                descending: false,
                nulls_first: true,
            });
        }
    }
    let offset = match cursor {
        Some(GridPosition::Offset(offset)) if table.key.is_empty() && *offset <= MAX_OFFSET => {
            Some(*offset)
        }
        Some(GridPosition::Offset(_)) => return Err(Error::new(Kind::Invalid)),
        None if table.key.is_empty() => Some(0),
        _ => None,
    };
    if let Some(GridPosition::Key(cursor)) = cursor {
        if table.key.is_empty() || cursor.len() != order.len() {
            return Err(Error::new(Kind::Invalid));
        }
        let mut equal = Vec::new();
        let mut greater = Vec::new();
        for (sort, value) in order.iter().zip(cursor) {
            let column = &table.columns[sort.index];
            let name = quote(&column.name);
            let (same, after) = if *value == Value::Null {
                (
                    format!("{name} IS NULL"),
                    sort.nulls_first.then(|| format!("{name} IS NOT NULL")),
                )
            } else {
                let param = statement.typed(column, value, true)?;
                let comparison = if sort.descending { "<" } else { ">" };
                let after = format!("{name} {comparison} {param}");
                let after = if column.nullable && !sort.nulls_first {
                    format!("({after} OR {name} IS NULL)")
                } else {
                    after
                };
                (format!("{name} = {param}"), Some(after))
            };
            if let Some(after) = after {
                greater.push(format!(
                    "({})",
                    equal
                        .iter()
                        .chain(std::iter::once(&after))
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" AND ")
                ));
            }
            equal.push(same);
        }
        if greater.is_empty() {
            return Err(Error::new(Kind::Invalid));
        }
        predicates.push(format!("({})", greater.join(" OR ")));
    }
    if offset.is_some() {
        // Keep automatic tie breakers small enough for SQL Server's sort-key limit.
        let extra = table
            .columns
            .iter()
            .enumerate()
            .filter(|(index, column)| {
                column.comparable()
                    && (1..=128).contains(&column.length)
                    && !order.iter().any(|sort| sort.index == *index)
            })
            .take(8 - order.len())
            .map(|(index, _)| Sort {
                index,
                descending: false,
                nulls_first: true,
            })
            .collect::<Vec<_>>();
        order.extend(extra);
    }
    let top = if offset.is_none() {
        format!("TOP ({}) ", query.limit + 1)
    } else {
        String::new()
    };
    let mut sql = format!("SELECT {top}{projection} FROM {}", table.address());
    if !predicates.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&predicates.join(" AND "));
    }
    if !order.is_empty() {
        sql.push_str(" ORDER BY ");
        let mut terms = Vec::new();
        for sort in &order {
            let column = &table.columns[sort.index];
            let name = quote(&column.name);
            if column.nullable && sort.nulls_first == sort.descending {
                terms.push(format!(
                    "CASE WHEN {name} IS NULL THEN {} ELSE {} END",
                    u8::from(!sort.nulls_first),
                    u8::from(sort.nulls_first)
                ));
            }
            terms.push(format!(
                "{name} {}",
                if sort.descending { "DESC" } else { "ASC" }
            ));
        }
        sql.push_str(&terms.join(", "));
    } else if offset.is_some() {
        // SQL Server requires ORDER BY for OFFSET, even when no column is sortable.
        sql.push_str(" ORDER BY (SELECT NULL)");
    }
    if let Some(offset) = offset {
        sql.push_str(&format!(
            " OFFSET {offset} ROWS FETCH NEXT {} ROWS ONLY",
            query.limit + 1
        ));
    }
    statement.finalize(sql);
    Ok((statement, order, offset))
}
