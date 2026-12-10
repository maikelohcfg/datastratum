//! Bounded row browsing and reviewed typed edits on a dedicated verified connection.
mod batch;
mod grid;
mod input;
mod movement;
mod rows;
mod schema;

use super::{CatalogObject, Error, Failure, Family, IO_TIMEOUT, MysqlConnection, Report};
pub use batch::{TableGridApply, TableGridBatch, TableGridEvidence};
use datastratum_core::{MysqlTableEditKind, TableQuery, Value};
pub use grid::TableGridCursor;
pub use movement::{
    INSERT_BLOCKER, MovementColumn, MovementDefinition, MovementForeignKey, MovementIndex,
    MovementTable, MovementWrite,
};
pub const TABLE_GRID_COLUMN_LIMIT: usize = schema::MAX_COLUMNS;
use mysql_async::{Conn, prelude::Queryable};
use rows::rows;
use schema::{Shape, quoted};
use std::{fmt, future::Future};
use tokio::time::timeout;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TableFailure {
    Invalid,
    Denied,
    Changed,
    Limit,
    Connection,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableError {
    pub kind: TableFailure,
    pub code: Option<u16>,
    pub sqlstate: Option<String>,
    movement_read_limit: Option<MovementReadLimit>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MovementReadLimit {
    Cell { column: String, bytes: usize },
    Row { bytes: usize },
    KeylessCell { column: String },
}

impl TableError {
    pub fn movement_read_limit(&self) -> Option<&MovementReadLimit> {
        self.movement_read_limit.as_ref()
    }

    fn from_movement_read_limit(limit: MovementReadLimit) -> Self {
        Self {
            movement_read_limit: Some(limit),
            ..TableFailure::Limit.into()
        }
    }
}

impl From<TableFailure> for TableError {
    fn from(kind: TableFailure) -> Self {
        Self {
            kind,
            code: None,
            sqlstate: None,
            movement_read_limit: None,
        }
    }
}
impl From<mysql_async::Error> for TableError {
    fn from(e: mysql_async::Error) -> Self {
        let safe = Error::from_driver(e, Failure::Unavailable);
        let kind = match safe.code {
            Some(1044 | 1045 | 1142 | 1143 | 1227) => TableFailure::Denied,
            Some(1051 | 1054 | 1146 | 1412 | 1615) => TableFailure::Changed,
            Some(1927 | 2006 | 2013 | 4031) | None => TableFailure::Connection,
            _ => TableFailure::Unavailable,
        };
        Self {
            kind,
            code: safe.code,
            sqlstate: safe.sqlstate,
            movement_read_limit: None,
        }
    }
}
impl fmt::Display for TableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(limit) = &self.movement_read_limit {
            return match limit {
                MovementReadLimit::Cell { column, bytes } => {
                    write!(
                        f,
                        "A transfer source value in column {column:?} exceeds {bytes} bytes."
                    )
                }
                MovementReadLimit::Row { bytes } => {
                    write!(f, "An encoded transfer source row exceeds {bytes} bytes.")
                }
                MovementReadLimit::KeylessCell { column } => {
                    write!(
                        f,
                        "Reading the large value in column {column:?} requires a stable non-null source key."
                    )
                }
            };
        }
        f.write_str(match self.kind {
            TableFailure::Invalid => {
                "The selected row, field, cursor or proposed value is invalid."
            }
            TableFailure::Denied => "The account lacks the required table privilege.",
            TableFailure::Changed => "The table definition, connection or saved target changed.",
            TableFailure::Limit => "The table data exceeds the supported metadata or value budget.",
            TableFailure::Connection => {
                "The table session could not confirm the database response."
            }
            TableFailure::Unavailable => "The database could not complete the table operation.",
        })
    }
}
impl std::error::Error for TableError {}
type Res<T> = Result<T, TableError>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableColumn {
    pub name: String,
    pub native_type: String,
    pub editable: bool,
    pub nullable: bool,
    pub edit_kind: Option<MysqlTableEditKind>,
    pub comparable: bool,
    pub insertable: bool,
    pub has_default: bool,
    pub options: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Source {
    report: Report,
    host: String,
    port: u16,
    user: String,
    thread: u32,
    socket: uuid::Uuid,
}
impl Source {
    fn same_target(&self, other: &Self) -> bool {
        self.report == other.report
            && self.host == other.host
            && self.port == other.port
            && self.user == other.user
    }
}
#[derive(Clone, Debug)]
pub struct TablePage {
    pub columns: Vec<TableColumn>,
    pub column_options: Vec<String>,
    /// An absent cell means the type or size cannot be captured. SQL NULL is Value::Null.
    pub rows: Vec<Vec<Option<Value>>>,
    pub key: Option<usize>,
    pub next: Option<Value>,
    pub read_only: Option<String>,
    pub grid_next: Option<TableGridCursor>,
    shape: Shape,
    source: Source,
}

#[derive(Clone, Debug)]
pub struct TableReview {
    source: Source,
    shape: Shape,
    key: usize,
    column: usize,
    original: Vec<Option<Value>>,
    proposed: Vec<Option<Value>>,
    sql: String,
}
impl TablePage {
    pub fn matches_review(&self, review: &TableReview) -> bool {
        self.source == review.source && self.shape.same_definition(&review.shape)
    }
    pub fn review(&self, row: usize, column: usize, proposed: &str) -> Res<TableReview> {
        self.review_value(row, column, &Value::Decimal(proposed.to_owned()))
    }
    pub fn review_value(&self, row: usize, column: usize, proposed: &Value) -> Res<TableReview> {
        if self.read_only.is_some() || !self.columns.get(column).is_some_and(|c| c.editable) {
            return Err(TableFailure::Invalid.into());
        }
        let key = self.key.ok_or(TableFailure::Invalid)?;
        let original = self
            .rows
            .get(row)
            .filter(|row| {
                row.get(key).is_some_and(Option::is_some)
                    && row.get(column).is_some_and(Option::is_some)
            })
            .cloned()
            .ok_or(TableFailure::Invalid)?;
        let sql = self.shape.update_sql(column, key);
        let draft = TableReview {
            source: self.source.clone(),
            shape: self.shape.clone(),
            column,
            key,
            proposed: original.clone(),
            original,
            sql,
        };
        draft.with_value(proposed)
    }
}
impl TableReview {
    pub fn sql(&self) -> &str {
        &self.sql
    }
    pub fn key(&self) -> usize {
        self.key
    }
    pub fn column(&self) -> usize {
        self.column
    }
    pub fn original(&self) -> &[Option<Value>] {
        &self.original
    }
    pub fn proposed(&self) -> &[Option<Value>] {
        &self.proposed
    }
    pub fn bindings(&self) -> Vec<Value> {
        vec![
            self.proposed_value().clone(),
            self.original_key().clone(),
            self.original_value().clone(),
        ]
    }
    fn original_key(&self) -> &Value {
        self.original[self.key]
            .as_ref()
            .expect("captured table key")
    }
    pub fn original_value(&self) -> &Value {
        self.original[self.column]
            .as_ref()
            .expect("captured edited field")
    }
    pub fn proposed_value(&self) -> &Value {
        self.proposed[self.column]
            .as_ref()
            .expect("typed proposed value")
    }
    pub fn observed_value<'a>(&self, row: &'a [Option<Value>]) -> Option<&'a Value> {
        if row.get(self.key)?.as_ref()? != self.original_key() {
            return None;
        }
        row.get(self.column)?.as_ref()
    }
    pub fn with_value(&self, value: &Value) -> Res<Self> {
        let canonical = input::canonical(&self.shape.fields[self.column], value)
            .ok_or(TableFailure::Invalid)?;
        if self.original_value() == &canonical {
            return Err(TableFailure::Invalid.into());
        }
        let mut updated = self.clone();
        updated.proposed[self.column] = Some(canonical);
        Ok(updated)
    }
    pub fn rebase(&self, current: Vec<Option<Value>>) -> Res<Self> {
        if current.len() != self.original.len() || self.observed_value(&current).is_none() {
            return Err(TableFailure::Invalid.into());
        }
        let mut updated = self.clone();
        updated.proposed = current.clone();
        updated.original = current;
        updated.with_value(self.proposed_value())
    }
}

#[derive(Clone, Debug)]
pub enum TableApply {
    Committed,
    Conflict(Option<Vec<Option<Value>>>),
    ConflictUnreadable(TableError),
    Unknown(TableError),
}

impl MysqlConnection {
    fn table_source(&self) -> Source {
        let opts = self.conn.opts();
        Source {
            report: self.report.clone(),
            host: opts.ip_or_hostname().to_owned(),
            // The logical port, also when the driver dials an SSH forward.
            port: self.port,
            user: opts.user().unwrap_or("").to_owned(),
            thread: self.conn.id(),
            socket: self.socket_id,
        }
    }
    fn table_database(&self) -> Res<&str> {
        self.report
            .database
            .as_deref()
            .ok_or_else(|| TableFailure::Changed.into())
    }
    async fn table_begin(&mut self, write: bool) -> Res<()> {
        if !self.usable {
            return Err(TableFailure::Connection.into());
        }
        // An interrupted future leaves the socket quarantined, even before its pending await resumes.
        self.usable = false;
        command(&mut self.conn, "SET SESSION time_zone='+00:00'").await?;
        let sql = if write {
            "START TRANSACTION READ WRITE"
        } else {
            "START TRANSACTION READ ONLY"
        };
        command(&mut self.conn, sql).await
    }
    async fn table_rollback(&mut self) -> Res<()> {
        command(&mut self.conn, "ROLLBACK").await?;
        self.usable = true;
        Ok(())
    }
    pub async fn table_page(
        &mut self,
        object: &CatalogObject,
        after: Option<&Value>,
    ) -> Res<TablePage> {
        let db = self.table_database()?.to_owned();
        let source = self.table_source();
        self.table_begin(false).await?;
        let result = bounded(async {
            let shape = Shape::load(&mut self.conn, &db, object, self.report.family).await?;
            let data = rows(&mut self.conn, &shape, rows::Read::Page(after)).await?;
            let key = shape.key;
            Ok(TablePage {
                columns: shape.columns(),
                column_options: Vec::new(),
                key,
                rows: data.values,
                next: data.next,
                read_only: shape.read_only(),
                grid_next: None,
                shape,
                source,
            })
        })
        .await;
        self.table_rollback().await?;
        result
    }
    pub async fn table_grid_page(
        &mut self,
        object: &CatalogObject,
        query: &TableQuery,
        after: Option<&TableGridCursor>,
    ) -> Res<TablePage> {
        self.table_grid_page_with_columns(object, query, after, None)
            .await
    }

    pub async fn table_grid_page_with_columns(
        &mut self,
        object: &CatalogObject,
        query: &TableQuery,
        after: Option<&TableGridCursor>,
        columns: Option<&[String]>,
    ) -> Res<TablePage> {
        if columns.is_some_and(|columns| columns.len() > TABLE_GRID_COLUMN_LIMIT) {
            return Err(TableFailure::Invalid.into());
        }
        let db = self.table_database()?.to_owned();
        let source = self.table_source();
        self.table_begin(false).await?;
        let result = bounded(async {
            let (shape, column_options) =
                Shape::load_grid(&mut self.conn, &db, object, self.report.family, columns).await?;
            let (rows, grid_next) =
                grid::page(&mut self.conn, &source, &shape, query, after).await?;
            Ok(TablePage {
                columns: shape.grid_columns(),
                column_options,
                key: shape.key,
                rows,
                next: None,
                read_only: shape.grid_read_only(),
                grid_next,
                shape,
                source,
            })
        })
        .await;
        self.table_rollback().await?;
        result
    }

    pub async fn table_verify(&mut self, review: &TableReview) -> Res<Option<Vec<Option<Value>>>> {
        let source = self.table_source();
        if !source.same_target(&review.source)
            || source.socket == review.source.socket
            || source.thread == review.source.thread
        {
            return Err(TableFailure::Changed.into());
        }
        self.table_observe(review, rows::Lookup::Verify).await
    }
    pub async fn table_read_committed(
        &mut self,
        review: &TableReview,
    ) -> Res<Option<Vec<Option<Value>>>> {
        if self.table_source() != review.source {
            return Err(TableFailure::Changed.into());
        }
        self.table_observe(review, rows::Lookup::Committed).await
    }
    async fn table_observe(
        &mut self,
        review: &TableReview,
        purpose: rows::Lookup,
    ) -> Res<Option<Vec<Option<Value>>>> {
        self.table_begin(false).await?;
        let result = bounded(async {
            let shape = Shape::load(
                &mut self.conn,
                &review.shape.db,
                &review.shape.object,
                self.report.family,
            )
            .await?;
            if !shape.same_definition(&review.shape) {
                return Err(TableFailure::Changed.into());
            }
            let data = rows(
                &mut self.conn,
                &shape,
                rows::Read::One(review.original_key(), purpose),
            )
            .await?;
            Ok(data.values.into_iter().next())
        })
        .await;
        self.table_rollback().await?;
        result
    }
    pub async fn table_apply<F, V>(
        &mut self,
        review: &TableReview,
        mut still_current: F,
    ) -> Res<TableApply>
    where
        F: FnMut() -> V,
        V: Future<Output = bool>,
    {
        if self.table_source() != review.source {
            return Err(TableFailure::Changed.into());
        }
        self.table_begin(true).await?;
        let changed = bounded(async {
            let shape = Shape::load(
                &mut self.conn,
                &review.shape.db,
                &review.shape.object,
                self.report.family,
            )
            .await?;
            if !shape.same_definition(&review.shape) {
                return Err(TableFailure::Changed.into());
            }
            // A previously valid review is presented to the engine even if a column grant was
            // revoked. Native UPDATE authorization supplies its exact code and SQLSTATE.
            if !still_current().await {
                return Err(TableFailure::Changed.into());
            }
            let params = review
                .bindings()
                .iter()
                .map(rows::parameter)
                .collect::<Res<Vec<_>>>()?;
            self.conn.exec_drop(review.sql(), params).await?;
            let affected = self.conn.affected_rows();
            if affected == 1 {
                let observed = rows(
                    &mut self.conn,
                    &shape,
                    rows::Read::One(review.original_key(), rows::Lookup::Validate),
                )
                .await?;
                if observed
                    .values
                    .first()
                    .and_then(|row| review.observed_value(row))
                    != Some(review.proposed_value())
                {
                    return Err(TableFailure::Changed.into());
                }
            }
            Ok(affected)
        })
        .await;
        match changed {
            Ok(1) => {}
            Ok(0) => {
                if let Err(error) = self.table_rollback().await {
                    return Ok(TableApply::Unknown(error));
                }
                return Ok(
                    match self.table_observe(review, rows::Lookup::Conflict).await {
                        Ok(current) => TableApply::Conflict(current),
                        Err(error) => TableApply::ConflictUnreadable(error),
                    },
                );
            }
            other => {
                let error = other.err().unwrap_or_else(|| TableFailure::Changed.into());
                if let Err(rollback) = self.table_rollback().await {
                    return Ok(TableApply::Unknown(rollback));
                }
                return Err(error);
            }
        }
        if !timeout(IO_TIMEOUT, still_current()).await.unwrap_or(false) {
            if let Err(error) = self.table_rollback().await {
                return Ok(TableApply::Unknown(error));
            }
            return Err(TableFailure::Changed.into());
        }
        match command(&mut self.conn, "COMMIT").await {
            Ok(()) => {
                self.usable = true;
                Ok(TableApply::Committed)
            }
            Err(error) => Ok(TableApply::Unknown(error)),
        }
    }
}

async fn command(conn: &mut Conn, sql: &str) -> Res<()> {
    bounded(async { conn.query_drop(sql).await.map_err(Into::into) }).await
}
async fn bounded<T>(call: impl Future<Output = Res<T>>) -> Res<T> {
    timeout(IO_TIMEOUT, call)
        .await
        .map_err(|_| TableError::from(TableFailure::Connection))?
}
