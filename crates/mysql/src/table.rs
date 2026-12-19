//! Bounded row browsing and reviewed typed edits on a dedicated verified connection.
mod batch;
mod grid;
mod input;
mod movement;
mod rows;
mod schema;

use super::{
    CatalogObject, EditorCancel, EditorError, EditorFailure, Error, Failure, Family, IO_TIMEOUT,
    MysqlConnection, Report,
};
pub use batch::{TableGridApply, TableGridBatch, TableGridEvidence};
use datastratum_core::{MysqlTableEditKind, TableQuery, Value};
pub use grid::{TableGridCursor, TableGridRead};
pub use movement::{
    HIDDEN_TRIGGERS, INSERT_BLOCKER, MovementColumn, MovementDefinition, MovementForeignKey,
    MovementIndex, MovementTable, MovementUpdateReference, MovementWrite,
};
pub const TABLE_GRID_COLUMN_LIMIT: usize = schema::MAX_GRID_COLUMNS;
use mysql_async::{Conn, prelude::Queryable};
use rows::rows;
use schema::{Shape, quoted};
use std::{fmt, future::Future};
use tokio::time::timeout;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TableFailure {
    Invalid,
    Denied,
    Cancelled,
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
    read_deadline: bool,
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
            read_deadline: false,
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
            read_deadline: false,
        }
    }
}
impl fmt::Display for TableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.read_deadline {
            return f.write_str(
                "The row read exceeded the response deadline. The Table Data session ended.",
            );
        }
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
            TableFailure::Cancelled => "The database interrupted the table read.",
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
    /// Present when rows follow this page.
    pub grid_next: Option<TableGridCursor>,
    /// Present when rows precede this page.
    pub grid_previous: Option<TableGridCursor>,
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
        self.table_begin_with_snapshot(write, false).await
    }
    async fn table_begin_with_snapshot(&mut self, write: bool, consistent_page: bool) -> Res<()> {
        if !self.usable {
            return Err(TableFailure::Connection.into());
        }
        // An interrupted future leaves the socket quarantined, even before its pending await resumes.
        self.usable = false;
        command(&mut self.conn, "SET SESSION time_zone='+00:00'").await?;
        if consistent_page {
            // Applies only to the next transaction, so guarded writes and
            // legacy reads retain their original session isolation.
            command(
                &mut self.conn,
                "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            )
            .await?;
        }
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
                grid_previous: None,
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
        self.table_grid_window(object, query, after, None, columns, query.limit.into())
            .await
    }

    pub async fn table_grid_count(
        &mut self,
        object: &CatalogObject,
        query: &TableQuery,
        columns: Option<&[String]>,
        cancellation: Option<(&TableCancel, uuid::Uuid)>,
    ) -> Res<u64> {
        if columns.is_some_and(|columns| columns.len() > TABLE_GRID_COLUMN_LIMIT) {
            return Err(TableFailure::Invalid.into());
        }
        let db = self.table_database()?.to_owned();
        let marker = cancellation
            .map(|(cancel, operation)| cancel.server.marker(operation).ok_or(TableFailure::Invalid))
            .transpose()?;
        self.table_begin(false).await?;
        let mut prepared = None;
        let work = async {
            // Dispatch before the metadata lock, whose wait behind pending DDL
            // only a marked statement lets Cancel reach.
            if let (Some((cancel, operation)), Some(marker)) = (cancellation, &marker) {
                cancel.dispatch(operation)?;
                Shape::lock(&mut self.conn, &db, object, marker).await?;
            }
            let (shape, _) =
                Shape::load_grid(&mut self.conn, &db, object, self.report.family, columns).await?;
            let (sql, parameters) = grid::count_statement(&shape, query)?;
            if let Some(marker) = &marker {
                prepared = Some(self.conn.prep(format!("{marker}{sql}")).await?);
            }
            let value = if let Some(statement) = prepared.as_ref() {
                self.conn.exec_first(statement, parameters).await?
            } else {
                self.conn.exec_first(sql, parameters).await?
            };
            value.ok_or_else(|| TableFailure::Unavailable.into())
        };
        let result = run_read(work, cancellation).await;
        let (unconfirmed, cancelled) = settle(cancellation).await;
        if unconfirmed
            || result
                .as_ref()
                .is_err_and(|err| err.kind == TableFailure::Connection)
        {
            return Err(result
                .err()
                .filter(|err| err.read_deadline)
                .unwrap_or(TableFailure::Connection.into()));
        }
        if let Some(statement) = prepared {
            bounded(async { self.conn.close(statement).await.map_err(Into::into) }).await?;
        }
        self.table_rollback().await.map_err(|mut err| {
            err.kind = TableFailure::Connection;
            err
        })?;
        result.map_err(|err| interrupted(err, cancelled))
    }

    /// A handle that cancels this connection's Table Data read or count from another task.
    pub fn table_cancel_handle(&self) -> TableCancel {
        TableCancel {
            server: EditorCancel::for_connection(self),
            abandon: Default::default(),
            requested: Default::default(),
        }
    }

    /// The approximate row count the server keeps for a base table. InnoDB
    /// samples it, so it can be far from the exact count.
    pub async fn table_grid_estimate(&mut self, object: &CatalogObject) -> Res<Option<u64>> {
        if object.object_type != "BASE TABLE" {
            return Ok(None);
        }
        let db = self.table_database()?.to_owned();
        if !self.usable {
            return Err(TableFailure::Connection.into());
        }
        self.usable = false;
        let mysql = self.report.family == Some(Family::Mysql);
        let conn = &mut self.conn;
        let estimate = bounded(async {
            if mysql {
                // MySQL 8 otherwise serves statistics cached for up to a day,
                // which can predate a large load. Older servers lack the variable.
                let _ = conn
                    .query_drop("SET SESSION information_schema_stats_expiry = 0")
                    .await;
            }
            // The server stops a slow statistics read itself, well within the
            // client bound, so the session stays usable without an estimate.
            let limit = if mysql {
                "SELECT /*+ MAX_EXECUTION_TIME(3000) */"
            } else {
                "SET STATEMENT max_statement_time=3 FOR SELECT"
            };
            let rows: Result<Option<Option<u64>>, _> = conn
                .exec_first(
                    format!(
                        "{limit} TABLE_ROWS FROM information_schema.TABLES
                     WHERE TABLE_SCHEMA=? AND BINARY TABLE_SCHEMA=BINARY ?
                       AND TABLE_NAME=? AND BINARY TABLE_NAME=BINARY ?
                       AND TABLE_TYPE='BASE TABLE' LIMIT 1"
                    ),
                    (&db, &db, &object.name, &object.name),
                )
                .await;
            if mysql {
                // Give later statements on this session the server's default
                // statistics cache again.
                let _ = conn
                    .query_drop("SET SESSION information_schema_stats_expiry = DEFAULT")
                    .await;
            }
            Ok(rows?.flatten())
        })
        .await;
        match estimate {
            Ok(rows) => {
                self.usable = true;
                Ok(rows)
            }
            // The server answered with an error, so the protocol is in step
            // and the session stays usable. Its own time limit (MySQL 3024,
            // MariaDB 1969) means no estimate; any other error is returned, so
            // a caller that relies on the estimate can refuse.
            Err(error) if error.kind != TableFailure::Connection => {
                self.usable = true;
                if matches!(error.code, Some(3024 | 1969)) {
                    Ok(None)
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }

    pub async fn table_grid_window(
        &mut self,
        object: &CatalogObject,
        query: &TableQuery,
        after: Option<&TableGridCursor>,
        seek: Option<usize>,
        columns: Option<&[String]>,
        remaining_rows: usize,
    ) -> Res<TablePage> {
        if seek.is_some() && after.is_some() {
            return Err(TableFailure::Invalid.into());
        }
        let read = match (after, seek) {
            (Some(after), _) => TableGridRead::After(after),
            (None, Some(skip)) => TableGridRead::Seek(skip),
            (None, None) => TableGridRead::First,
        };
        self.table_grid_read(object, query, read, columns, remaining_rows, None)
            .await
    }

    /// Read one bounded page in either direction. With a cancellation handle
    /// the read has no deadline: it ends when it completes or is cancelled.
    pub async fn table_grid_read(
        &mut self,
        object: &CatalogObject,
        query: &TableQuery,
        read: TableGridRead<'_>,
        columns: Option<&[String]>,
        remaining_rows: usize,
        cancellation: Option<(&TableCancel, uuid::Uuid)>,
    ) -> Res<TablePage> {
        if columns.is_some_and(|columns| columns.len() > TABLE_GRID_COLUMN_LIMIT)
            || remaining_rows == 0
            || remaining_rows > usize::from(query.limit)
        {
            return Err(TableFailure::Invalid.into());
        }
        let db = self.table_database()?.to_owned();
        let source = self.table_source();
        let marker = match cancellation {
            Some((cancel, operation)) => cancel
                .server
                .marker(operation)
                .ok_or(TableFailure::Invalid)?,
            None => String::new(),
        };
        self.table_begin_with_snapshot(false, object.engine.as_deref() == Some("InnoDB"))
            .await?;
        let work = async {
            // Dispatch before the metadata lock, whose wait behind pending DDL
            // only a marked statement lets Cancel reach.
            if let Some((cancel, operation)) = cancellation {
                cancel.dispatch(operation)?;
                Shape::lock(&mut self.conn, &db, object, &marker).await?;
            }
            let (shape, column_options) =
                Shape::load_grid(&mut self.conn, &db, object, self.report.family, columns).await?;
            let page = grid::page(
                &mut self.conn,
                &source,
                &shape,
                query,
                read,
                remaining_rows,
                &marker,
            )
            .await?;
            Ok(TablePage {
                columns: shape.grid_columns(),
                column_options,
                key: shape.key,
                rows: page.rows,
                next: None,
                read_only: shape.grid_read_only(),
                grid_next: page.next,
                grid_previous: page.previous,
                shape,
                source,
            })
        };
        let result = run_read(work, cancellation).await;
        let (unconfirmed, cancelled) = settle(cancellation).await;
        // A dropped request can leave a response pending on the wire. Do not
        // send another command on a socket whose protocol state is uncertain.
        if unconfirmed {
            return Err(TableFailure::Connection.into());
        }
        if result
            .as_ref()
            .is_err_and(|error| error.kind == TableFailure::Connection)
        {
            return result;
        }
        if let Err(rollback) = self.table_rollback().await {
            let mut error = result
                .err()
                .filter(|error| error.code.is_some())
                .unwrap_or(rollback);
            error.kind = TableFailure::Connection;
            return Err(error);
        }
        result.map_err(|err| interrupted(err, cancelled))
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
            let shape =
                Shape::reload_grid_edit(&mut self.conn, &review.shape, self.report.family).await?;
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
            let shape =
                Shape::reload_grid_edit(&mut self.conn, &review.shape, self.report.family).await?;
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

/// Cancels one Table Data read or count. The server stops the statement
/// through `KILL QUERY` on a separate verified connection. When the server
/// cannot be reached to cancel, the read is abandoned and its session is
/// closed; the statement can keep running on the server until it finishes.
#[derive(Clone)]
pub struct TableCancel {
    server: EditorCancel,
    abandon: std::sync::Arc<tokio::sync::watch::Sender<Option<uuid::Uuid>>>,
    /// The last operation Cancel was asked to stop. A read armed again with
    /// the same token, such as the second read of a Previous that reached the
    /// start, is refused before it is sent, even when the request arrived
    /// while no read was armed.
    requested: std::sync::Arc<std::sync::Mutex<Option<uuid::Uuid>>>,
}

impl TableCancel {
    pub fn arm(&self, operation: uuid::Uuid) -> Result<(), EditorError> {
        self.server.arm(operation)
    }

    /// Ask the server to stop the operation. Returns whether a stop was sent.
    pub async fn request(&self, operation: uuid::Uuid) -> Result<bool, EditorError> {
        self.stop(operation).await
    }

    /// Record the stop before this returns, so the operation is refused if
    /// it has not been sent yet; the future asks the server to stop it. For
    /// a caller that cannot wait, such as a window whose page was replaced.
    pub fn stop(
        &self,
        operation: uuid::Uuid,
    ) -> impl Future<Output = Result<bool, EditorError>> + Send + use<> {
        // Recorded before the server is asked, so a read dispatched after
        // this point sees it, and one dispatched before it is killed.
        *self.requested() = Some(operation);
        let cancel = self.clone();
        async move {
            let result = cancel.server.request(operation).await;
            if result.is_err() {
                cancel.abandon.send_replace(Some(operation));
            }
            result
        }
    }

    /// Whether Cancel was asked to stop this operation.
    pub fn was_requested(&self, operation: uuid::Uuid) -> bool {
        *self.requested() == Some(operation)
    }

    fn requested(&self) -> std::sync::MutexGuard<'_, Option<uuid::Uuid>> {
        self.requested.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn dispatch(&self, operation: uuid::Uuid) -> Res<()> {
        if self.was_requested(operation) {
            return Err(TableFailure::Cancelled.into());
        }
        self.server.dispatch(operation).map_err(|err| {
            if err.kind == EditorFailure::Interrupted {
                TableFailure::Cancelled.into()
            } else {
                TableFailure::Invalid.into()
            }
        })
    }

    async fn abandoned(&self, operation: uuid::Uuid) {
        let mut abandoned = self.abandon.subscribe();
        // The sender lives as long as this handle, so this waits for a matching value.
        let _ = abandoned.wait_for(|value| *value == Some(operation)).await;
    }
}

/// Run a read with a fixed deadline, or with no deadline when it can be cancelled.
async fn run_read<T>(
    work: impl Future<Output = Res<T>>,
    cancellation: Option<(&TableCancel, uuid::Uuid)>,
) -> Res<T> {
    match cancellation {
        Some((cancel, operation)) => tokio::select! {
            result = work => result,
            () = cancel.abandoned(operation) => Err(TableFailure::Connection.into()),
        },
        None => timeout(IO_TIMEOUT, work).await.unwrap_or_else(|_| {
            Err(TableError {
                read_deadline: true,
                ..TableFailure::Connection.into()
            })
        }),
    }
}

async fn settle(cancellation: Option<(&TableCancel, uuid::Uuid)>) -> (bool, bool) {
    match cancellation {
        Some((cancel, operation)) => cancel.server.settle(operation).await,
        None => (false, false),
    }
}

fn interrupted(mut err: TableError, cancelled: bool) -> TableError {
    if cancelled && (err.code == Some(1317) || err.kind == TableFailure::Cancelled) {
        err.kind = TableFailure::Cancelled;
    }
    err
}

async fn command(conn: &mut Conn, sql: &str) -> Res<()> {
    bounded(async { conn.query_drop(sql).await.map_err(Into::into) }).await
}
async fn bounded<T>(call: impl Future<Output = Res<T>>) -> Res<T> {
    timeout(IO_TIMEOUT, call)
        .await
        .map_err(|_| TableError::from(TableFailure::Connection))?
}
