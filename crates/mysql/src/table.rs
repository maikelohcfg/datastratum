//! Bounded row browsing and reviewed fixed-point edits on a dedicated verified connection.
mod rows;
mod schema;

use super::{CatalogObject, Error, Failure, IO_TIMEOUT, MysqlConnection, Report};
use datastratum_core::Value;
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
}

impl From<TableFailure> for TableError {
    fn from(kind: TableFailure) -> Self {
        Self {
            kind,
            code: None,
            sqlstate: None,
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
        }
    }
}
impl fmt::Display for TableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind {
            TableFailure::Invalid => "The selected row, field, cursor or decimal value is invalid.",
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
    /// An absent cell means the type or size cannot be captured. SQL NULL is Value::Null.
    pub rows: Vec<Vec<Option<Value>>>,
    pub key: Option<usize>,
    pub next: Option<Value>,
    pub read_only: Option<String>,
    shape: Shape,
    source: Source,
}

#[derive(Clone, Debug)]
pub struct TableReview {
    source: Source,
    shape: Shape,
    key: usize,
    column: usize,
    original: Vec<Value>,
    proposed: Vec<Value>,
    sql: String,
}
impl TablePage {
    pub fn matches_review(&self, review: &TableReview) -> bool {
        self.source == review.source && self.shape.same_definition(&review.shape)
    }
    pub fn review(&self, row: usize, column: usize, proposed: &str) -> Res<TableReview> {
        if self.read_only.is_some() || !self.columns.get(column).is_some_and(|c| c.editable) {
            return Err(TableFailure::Invalid.into());
        }
        let original: Vec<_> = self
            .rows
            .get(row)
            .and_then(|row| row.iter().cloned().collect())
            .ok_or(TableFailure::Invalid)?;
        let key = self.key.ok_or(TableFailure::Invalid)?;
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
        draft.with_decimal(proposed)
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
    pub fn original(&self) -> &[Value] {
        &self.original
    }
    pub fn proposed(&self) -> &[Value] {
        &self.proposed
    }
    pub fn bindings(&self) -> Vec<Value> {
        std::iter::once(&self.proposed[self.column])
            .chain(std::iter::once(&self.original[self.key]))
            .chain(
                self.original
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != self.key)
                    .map(|(_, v)| v),
            )
            .cloned()
            .collect()
    }
    pub fn with_decimal(&self, value: &str) -> Res<Self> {
        let canonical = canonical_decimal(value).ok_or(TableFailure::Invalid)?;
        if self.original[self.column] == Value::Decimal(canonical.clone()) {
            return Err(TableFailure::Invalid.into());
        }
        let mut updated = self.clone();
        updated.proposed[self.column] = Value::Decimal(canonical);
        Ok(updated)
    }
    pub fn rebase(&self, current: Vec<Value>) -> Res<Self> {
        if current.len() != self.original.len()
            || current[self.key] != self.original[self.key]
            || !self.shape.accepts(&current)
        {
            return Err(TableFailure::Invalid.into());
        }
        let Value::Decimal(proposed) = &self.proposed[self.column] else {
            return Err(TableFailure::Invalid.into());
        };
        let mut updated = self.clone();
        updated.proposed = current.clone();
        updated.original = current;
        updated.with_decimal(proposed)
    }
}

fn canonical_decimal(input: &str) -> Option<String> {
    if input.len() > 60 {
        return None;
    }
    let digits = input.strip_prefix('-').unwrap_or(input);
    let (whole, frac) = match digits.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (digits, ""),
    };
    if whole.is_empty()
        || frac.len() > 18
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    if whole.len() > 20 {
        return None;
    }
    let negative = input.starts_with('-') && (!whole.is_empty() || frac.bytes().any(|b| b != b'0'));
    Some(format!(
        "{}{}.{frac:0<18}",
        if negative { "-" } else { "" },
        if whole.is_empty() { "0" } else { whole }
    ))
}

#[derive(Clone, Debug)]
pub enum TableApply {
    Committed,
    Conflict(Option<Vec<Value>>),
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
            let shape = Shape::load(&mut self.conn, &db, object).await?;
            let data = rows(&mut self.conn, &shape, rows::Read::Page(after)).await?;
            let key = shape.key;
            Ok(TablePage {
                columns: shape.columns(),
                key,
                rows: data.values,
                next: data.next,
                read_only: shape.read_only(),
                shape,
                source,
            })
        })
        .await;
        self.table_rollback().await?;
        result
    }

    pub async fn table_verify(&mut self, review: &TableReview) -> Res<Option<Vec<Value>>> {
        let source = self.table_source();
        if !source.same_target(&review.source)
            || source.socket == review.source.socket
            || source.thread == review.source.thread
        {
            return Err(TableFailure::Changed.into());
        }
        self.table_observe(review, rows::Lookup::Verify).await
    }
    pub async fn table_read_committed(&mut self, review: &TableReview) -> Res<Option<Vec<Value>>> {
        if self.table_source() != review.source {
            return Err(TableFailure::Changed.into());
        }
        self.table_observe(review, rows::Lookup::Committed).await
    }
    async fn table_observe(
        &mut self,
        review: &TableReview,
        purpose: rows::Lookup,
    ) -> Res<Option<Vec<Value>>> {
        self.table_begin(false).await?;
        let result = bounded(async {
            let shape = Shape::load(&mut self.conn, &review.shape.db, &review.shape.object).await?;
            if !shape.same_definition(&review.shape) {
                return Err(TableFailure::Changed.into());
            }
            let data = rows(
                &mut self.conn,
                &shape,
                rows::Read::One(&review.original[review.key], purpose),
            )
            .await?;
            let Some(first) = data.values.into_iter().next() else {
                return Ok(None);
            };
            first
                .into_iter()
                .collect::<Option<Vec<Value>>>()
                .map(Some)
                .ok_or_else(|| TableFailure::Limit.into())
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
            let shape = Shape::load(&mut self.conn, &review.shape.db, &review.shape.object).await?;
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
            Ok(self.conn.affected_rows())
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
