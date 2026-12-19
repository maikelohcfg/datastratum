//! Typed TDS table reads and reviewed, explicit transactions.
mod edit;
mod meta;
mod movement;
#[cfg(test)]
mod tests;
pub use movement::{
    MovementCommit, MovementGuards, MovementReadError, MovementSchema, MovementUpdateReference,
};
mod value;

pub use edit::{GridApply, GridPlan, GridVerification, VerificationPlan};
pub use meta::GridTable;

use crate::{Error, Kind, RESPONSE_LIMIT, Session, Tds, Transaction, net::Budget, observe, types};
use datastratum_core::{
    FilterOperator, Row, TableApplyState, TableDataInfo, TableDataRow, TableQuery, Value,
    movement_inline_bytes,
};
use futures_util::TryStreamExt;
use meta::quote;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tiberius::{Query, QueryItem};
use tokio::{sync::watch, time::timeout};
use value::{Binding, Statement};

pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The row-count estimate is a hint. A slower read is stopped with an attention, which
/// keeps the session when SQL Server acknowledges it.
const ESTIMATE_TIMEOUT: Duration = Duration::from_secs(5);
const BYTE_LIMIT: usize = 2 * 1024 * 1024;
/// Direct page offsets. Keyed tables reach any row by key; an offset past this is refused.
const MAX_OFFSET: usize = u32::MAX as usize;
const MAX_GRID_ROWS: u16 = 1000;
pub const GRID_EDIT_LIMIT: usize = 50;
pub const GRID_COLUMN_LIMIT: usize = 512;

#[derive(Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "SqlServerGridDirection")]
pub enum GridDirection {
    First,
    Refresh,
    Next,
    Previous,
    Seek,
    /// The final rows, read backwards by key without a count.
    Last,
    /// The page that starts at a key value.
    Key,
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
    /// The page's first row number, when known. A page reached from the end or by
    /// going to a key value has none.
    pub row_start: Option<usize>,
    /// The page was reached from the end of the table.
    pub from_end: bool,
    /// The table's row count from partition statistics, shown as "about".
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub estimate: Option<String>,
    pub seek_limit: Option<usize>,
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
    /// Reads the rows before this page by key. Absent at the start and without a key.
    pub previous: Option<GridCursor>,
    pub has_previous: bool,
    /// Position of the first row, when known.
    pub row_start: Option<usize>,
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
    row_start: Option<usize>,
}

#[derive(Clone, Serialize)]
enum GridPosition {
    /// Rows after these order values.
    Key(Row),
    Offset(usize),
    Seek(usize),
    /// Rows before these order values, read backwards.
    Before(Row),
    /// Rows from these order values onwards.
    From(Row),
    /// The final rows, read backwards.
    Last,
}

impl GridPosition {
    fn reverse(&self) -> bool {
        matches!(self, Self::Before(_) | Self::Last)
    }
}

impl GridCursor {
    /// Position of the first row this cursor reads, or of the row it reads back from.
    pub fn row_start(&self) -> Option<usize> {
        self.row_start
    }

    pub fn byte_len(&self) -> usize {
        serde_json::to_vec(&(
            &self.version,
            &self.columns,
            &self.query,
            &self.position,
            self.row_start,
        ))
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
            Self::Decoded => Ok(movement_inline_bytes(row).unwrap_or(usize::MAX)),
        }
    }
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

async fn verify_grid_table(
    client: &mut Tds,
    budget: &Budget,
    table: &GridTable,
) -> Result<(), Error> {
    let current =
        meta::inspect_projected(client, budget, table.object_id, table.selection.as_deref())
            .await?;
    if &current != table {
        return Err(Error::new(Kind::TargetChanged));
    }
    Ok(())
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
        cancel: watch::Receiver<bool>,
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
        self.grid_page_from(
            table,
            query,
            cursor.map(|cursor| &cursor.position),
            cursor.map_or(Some(0), GridCursor::row_start),
            cancel,
        )
        .await
    }

    pub async fn grid_seek(
        &mut self,
        table: &GridTable,
        query: &TableQuery,
        offset: usize,
        cancel: watch::Receiver<bool>,
    ) -> Result<GridRows, Error> {
        if table.seek_limit().is_none_or(|limit| offset > limit)
            || query.limit == 0
            || !offset.is_multiple_of(usize::from(query.limit))
        {
            return Err(Error::new(Kind::Invalid));
        }
        self.grid_page_from(
            table,
            query,
            Some(&GridPosition::Seek(offset)),
            Some(offset),
            cancel,
        )
        .await
    }

    /// Reads the final rows backwards by key, without a count.
    pub async fn grid_last(
        &mut self,
        table: &GridTable,
        query: &TableQuery,
        cancel: watch::Receiver<bool>,
    ) -> Result<GridRows, Error> {
        if table.key.is_empty() {
            return Err(Error::new(Kind::Invalid));
        }
        self.grid_page_from(table, query, Some(&GridPosition::Last), None, cancel)
            .await
    }

    /// Reads the page that starts at the row with these key values, in the current order.
    /// `Ok(None)` when no row with that key matches the filters.
    pub async fn grid_key(
        &mut self,
        table: &GridTable,
        query: &TableQuery,
        key: &Row,
        cancel: watch::Receiver<bool>,
    ) -> Result<Option<GridRows>, Error> {
        if table.key.is_empty() || key.len() != table.key.len() || key.contains(&Value::Null) {
            return Err(Error::new(Kind::Invalid));
        }
        let boundary = if query.order.is_empty() {
            key.clone()
        } else {
            let statement = key_statement(table, query, key)?;
            let mut client = self.grid_client()?;
            let mut stop = cancel.clone();
            let result = tokio::select! { biased;
                () = crate::cancel_signal(&mut stop) => Err(Error::new(Kind::Cancelled)),
                result = async {
                    verify_grid_table(&mut client, &self.budget, table).await?;
                    select_rows(&mut client, &self.budget, &statement, 1).await
                } => result,
            };
            let rows = self.settle_interruptible(client, result).await?;
            match rows.rows.into_iter().next() {
                Some(row) => row,
                None => return Ok(None),
            }
        };
        let position = GridPosition::From(boundary);
        self.grid_page_from(table, query, Some(&position), None, cancel)
            .await
            .map(Some)
    }

    /// The table's rows from partition statistics, without a scan. Reading
    /// `sys.dm_db_partition_stats` needs VIEW DATABASE STATE; `sys.partitions` is the fallback.
    pub async fn grid_estimate(&mut self, table: &GridTable) -> Option<u64> {
        let mut client = self.grid_client().ok()?;
        let mut estimate = None;
        let result = timeout(ESTIMATE_TIMEOUT, async {
            for source in ["sys.dm_db_partition_stats", "sys.partitions"] {
                let column = if source == "sys.partitions" {
                    "rows"
                } else {
                    "row_count"
                };
                let sql = format!(
                    "SELECT CAST(SUM({column}) AS bigint) FROM {source} \
                     WHERE object_id = {} AND index_id IN (0, 1)",
                    table.object_id
                );
                let mut statement = Statement::new("");
                statement.finalize(sql);
                if let Ok(rows) = select_rows(&mut client, &self.budget, &statement, 1).await
                    && let Some([Value::Int64(count)]) = rows.rows.first().map(Vec::as_slice)
                {
                    estimate = count.parse().ok();
                    break;
                }
            }
            Ok::<_, Error>(())
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        // A timed-out estimate sends an attention; the session stays when it is
        // acknowledged and unchanged, so a missing hint does not cost the session.
        self.settle_interruptible(client, result).await.ok()?;
        estimate
    }

    async fn grid_page_from(
        &mut self,
        table: &GridTable,
        query: &TableQuery,
        position: Option<&GridPosition>,
        row_start: Option<usize>,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<GridRows, Error> {
        if !(1..=MAX_GRID_ROWS).contains(&query.limit) {
            return Err(Error::new(Kind::Invalid));
        }
        if *cancel.borrow() {
            return Err(Error::new(Kind::Cancelled));
        }
        let version = table.movement_version();
        // Keep packets for discarded lookahead rows inside the existing hard
        // TDS budget on ordinary wide tables. MAX values still use that hard
        // guard because their actual length is not known until the server reads them.
        let wire_row = 32
            + table
                .columns
                .iter()
                .map(|column| {
                    16 + usize::try_from(column.length).map_or(256 * 1024, |bytes| bytes.max(24))
                })
                .sum::<usize>();
        let wire_rows = ((RESPONSE_LIMIT / 2) / wire_row).saturating_sub(1).max(1);
        let reverse = position.is_some_and(GridPosition::reverse);
        let mut bounded_query = query.clone();
        let page_size = usize::from(query.limit);
        // Forward reads from a known row finish the current page; others read a whole page.
        let remaining = match (reverse, position, row_start) {
            (false, Some(GridPosition::From(_)), _) | (true, ..) | (_, _, None) => page_size,
            (false, _, Some(start)) => page_size - start % page_size,
        };
        bounded_query.limit = remaining.min(wire_rows) as u16;
        let (statement, order, _) = page_statement(table, &bounded_query, position)?;
        let mut client = self.grid_client()?;
        let result = tokio::select! { biased;
            () = crate::cancel_signal(&mut cancel) => Err(Error::new(Kind::Cancelled)),
            result = async {
                verify_grid_table(&mut client, &self.budget, table).await?;
                let result = select_rows(
                    &mut client,
                    &self.budget,
                    &statement,
                    usize::from(bounded_query.limit),
                )
                .await?;
                verify_grid_table(&mut client, &self.budget, table).await?;
                Ok(result)
            } => result,
        };
        let mut result = self.settle_interruptible(client, result).await?;
        if result.limited && result.rows.is_empty() {
            return Err(Error::new(Kind::Limit));
        }
        if reverse {
            result.rows.reverse();
        }
        let boundary = |row: &Row| order.iter().map(|sort| row[sort.index].clone()).collect();
        let (more_after, has_previous) = match position {
            None => (result.limited, false),
            Some(GridPosition::Offset(start) | GridPosition::Seek(start)) => {
                (result.limited, *start > 0)
            }
            Some(GridPosition::Key(_) | GridPosition::From(_)) => (result.limited, true),
            Some(GridPosition::Before(_)) => (true, result.limited),
            Some(GridPosition::Last) => (false, result.limited),
        };
        let page_start = match position {
            _ if reverse && !has_previous => Some(0),
            Some(GridPosition::Before(_)) => {
                row_start.map(|start| start.saturating_sub(result.rows.len()))
            }
            _ => row_start,
        };
        let cursor = |position, row_start| GridCursor {
            session: self.budget.clone(),
            object_id: table.object_id,
            version: (version.0.into(), version.1.into()),
            columns: table.selection.clone(),
            query: query.clone(),
            position,
            row_start,
        };
        let next_start = page_start.map(|start| start + result.rows.len());
        let next = match result.rows.last() {
            Some(_) if !more_after => None,
            Some(last) if !table.key.is_empty() => Some(GridPosition::Key(boundary(last))),
            _ if !more_after => None,
            _ => next_start
                .filter(|start| *start <= MAX_OFFSET)
                .map(GridPosition::Offset),
        }
        .map(|position| cursor(position, next_start));
        let previous = match result.rows.first() {
            _ if !has_previous => None,
            Some(first) if !table.key.is_empty() => {
                Some(cursor(GridPosition::Before(boundary(first)), page_start))
            }
            // Without a key, the previous page starts at the page boundary before this row.
            _ if table.key.is_empty() => page_start.filter(|start| *start > 0).map(|start| {
                let back = previous_offset(start, page_size);
                cursor(GridPosition::Offset(back), Some(back))
            }),
            _ => None,
        };
        Ok(GridRows {
            limited: result.limited && more_after && next.is_none(),
            rows: result.rows,
            next,
            previous,
            has_previous,
            row_start: page_start,
        })
    }

    /// Stops an interrupted read on the server. The session stays only when SQL Server
    /// acknowledges the attention and the session is unchanged.
    async fn settle_interruptible<T>(
        &mut self,
        mut client: Tds,
        result: Result<T, Error>,
    ) -> Result<T, Error> {
        let interrupted = result
            .as_ref()
            .is_err_and(|error| matches!(error.kind, Kind::Cancelled | Kind::TimedOut));
        if interrupted {
            let acknowledged = !self.budget.exceeded()
                && matches!(
                    timeout(Duration::from_secs(2), client.cancel_query()).await,
                    Ok(Ok(()))
                );
            let kind = if acknowledged {
                self.budget.reset(crate::PROBE_LIMIT);
                match timeout(Duration::from_secs(3), observe(&mut client)).await {
                    Ok(Ok((identity, state)))
                        if identity == self.identity
                            && state == (Transaction { depth: 0, state: 0 }) =>
                    {
                        self.client = Some(client);
                        return result;
                    }
                    Ok(Ok(_)) => Kind::TargetChanged,
                    _ => Kind::OutcomeUnknown,
                }
            } else {
                Kind::OutcomeUnknown
            };
            return Err(Error {
                connection_retired: true,
                ..Error::new(kind)
            });
        }
        self.settled_read(client, result).await
    }

    pub async fn grid_count(
        &mut self,
        table: &GridTable,
        query: &TableQuery,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<String, Error> {
        if *cancel.borrow() {
            return Err(Error::new(Kind::Cancelled));
        }
        let statement = count_statement(table, query)?;
        let mut client = self.grid_client()?;
        let result = tokio::select! { biased;
            () = crate::cancel_signal(&mut cancel) => Err(Error::new(Kind::Cancelled)),
            result = async {
                verify_grid_table(&mut client, &self.budget, table).await?;
                let result = select_rows(&mut client, &self.budget, &statement, 1).await?;
                verify_grid_table(&mut client, &self.budget, table).await?;
                match result.rows.as_slice() {
                    [row] if !result.limited => match row.as_slice() {
                        [Value::Int64(count)] => Ok(count.clone()),
                        _ => Err(Error::new(Kind::Connection)),
                    },
                    _ => Err(Error::new(Kind::Connection)),
                }
            } => result,
        };
        self.settle_interruptible(client, result).await
    }
}

struct Sort {
    index: usize,
    descending: bool,
    nulls_first: bool,
}

/// The start of the page before the row at `start` (> 0), on the page grid of `size`.
fn previous_offset(start: usize, size: usize) -> usize {
    (start - 1) / size * size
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
    if !(1..=MAX_GRID_ROWS).contains(&query.limit) || query.order.len() > 8 {
        return Err(Error::new(Kind::Invalid));
    }
    let (mut statement, mut predicates) = table_filters(table, query)?;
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
        Some(GridPosition::Seek(offset))
            if table.seek_limit().is_some_and(|limit| *offset <= limit) =>
        {
            Some(*offset)
        }
        Some(GridPosition::Offset(_) | GridPosition::Seek(_)) => {
            return Err(Error::new(Kind::Invalid));
        }
        None if table.key.is_empty() => Some(0),
        _ => None,
    };
    if !table.key.is_empty() && cursor.is_some_and(GridPosition::reverse) {
        // Reading backwards walks the same order reversed, empty values included.
        for sort in &mut order {
            sort.descending = !sort.descending;
            sort.nulls_first = !sort.nulls_first;
        }
    }
    if let Some(
        GridPosition::Key(values) | GridPosition::Before(values) | GridPosition::From(values),
    ) = cursor
        && (table.key.is_empty() || values.len() != order.len())
    {
        return Err(Error::new(Kind::Invalid));
    }
    match cursor {
        Some(GridPosition::Key(values) | GridPosition::Before(values)) => {
            predicates.push(keyset_predicate(
                &mut statement,
                table,
                &order,
                values,
                false,
            )?);
        }
        Some(GridPosition::From(values)) => {
            predicates.push(keyset_predicate(
                &mut statement,
                table,
                &order,
                values,
                true,
            )?);
        }
        Some(GridPosition::Last) if table.key.is_empty() => return Err(Error::new(Kind::Invalid)),
        _ => {}
    }
    if table.key.is_empty() {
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
    append_predicates(&mut sql, &predicates);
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

/// Rows after `values` in `order`, or from them onwards when `inclusive`. Every comparison is
/// made by SQL Server on typed parameters, empty values placed as the order says.
fn keyset_predicate(
    statement: &mut Statement,
    table: &GridTable,
    order: &[Sort],
    values: &Row,
    inclusive: bool,
) -> Result<String, Error> {
    let mut equal = Vec::new();
    let mut greater = Vec::new();
    for (sort, value) in order.iter().zip(values) {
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
    if inclusive {
        greater.push(format!("({})", equal.join(" AND ")));
    }
    if greater.is_empty() {
        // Nothing follows a row that is last in every column.
        return Ok("1 = 0".into());
    }
    Ok(format!("({})", greater.join(" OR ")))
}

/// Reads the order values of the row with these key values, within the filters.
fn key_statement(table: &GridTable, query: &TableQuery, key: &Row) -> Result<Statement, Error> {
    let (mut statement, mut predicates) = table_filters(table, query)?;
    let mut columns = Vec::new();
    for sort in &query.order {
        let index = table.column(sort.column)?;
        if !table.columns[index].comparable() {
            return Err(Error::new(Kind::Invalid));
        }
        columns.push(index);
    }
    for &index in &table.key {
        if !columns.contains(&index) {
            columns.push(index);
        }
    }
    for (&index, value) in table.key.iter().zip(key) {
        let column = &table.columns[index];
        let param = statement.typed(column, value, false)?;
        predicates.push(format!("{} = {param}", quote(&column.name)));
    }
    let projection = columns
        .iter()
        .map(|&index| table.columns[index].selected())
        .collect::<Vec<_>>()
        .join(", ");
    let mut sql = format!("SELECT TOP (1) {projection} FROM {}", table.address());
    append_predicates(&mut sql, &predicates);
    statement.finalize(sql);
    Ok(statement)
}

fn table_filters(table: &GridTable, query: &TableQuery) -> Result<(Statement, Vec<String>), Error> {
    if query.filters.len() > 32 {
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
    Ok((statement, predicates))
}

fn append_predicates(sql: &mut String, predicates: &[String]) {
    if !predicates.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&predicates.join(" AND "));
    }
}

fn count_statement(table: &GridTable, query: &TableQuery) -> Result<Statement, Error> {
    let (mut statement, predicates) = table_filters(table, query)?;
    let mut sql = format!("SELECT COUNT_BIG(*) FROM {}", table.address());
    append_predicates(&mut sql, &predicates);
    statement.finalize(sql);
    Ok(statement)
}
