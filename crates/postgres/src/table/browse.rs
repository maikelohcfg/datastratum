use std::fmt::{self, Write};
use std::future::ready;
use std::sync::Arc;
use std::time::Duration;

use datastratum_core::{FilterOperator, Row, TableFilter, TableQuery, TableSort, Value};

use super::{BoundText, ReadTransaction, Table, TableColumn, TableError};
use crate::{Event, PageLimits, Session, ToSql};

const MAX_ROWS: u16 = 1000;
const MAX_BYTES: usize = 1024 * 1024;
const MAX_FILTER_BYTES: usize = 64 * 1024;
/// A page statement that nobody can stop keeps the deadline it had before reads became
/// cancellable: `Operation::run`'s 120 seconds, then a cancel on the server.
const UNSTOPPABLE_PAGE: Duration = Duration::from_secs(120);
/// A count that nobody can stop keeps its earlier 25 seconds, then a cancel on the server.
const UNSTOPPABLE_COUNT: Duration = Duration::from_secs(25);

/// Whether someone can still set `stop`: once its sender is gone, nobody can.
fn stoppable(stop: &tokio::sync::watch::Receiver<bool>) -> bool {
    stop.has_changed().is_ok()
}

/// Resolve when the running statement must be cancelled: when `stop` is set, or, if its
/// sender goes away first, once `fallback` has passed since then. From that moment nobody
/// can stop the read, so it gets the deadline of a read that nobody can stop.
async fn stopped_or_orphaned(stop: &mut tokio::sync::watch::Receiver<bool>, fallback: Duration) {
    if stop.wait_for(|stopped| *stopped).await.is_err() {
        tokio::time::sleep(fallback).await;
    }
}

/// Native handles contain actual database values and must never enter IPC or logs.
#[derive(Clone, PartialEq, Eq)]
pub struct RowIdentity {
    version: Arc<RowVersion>,
    source: Arc<Table>,
}

impl std::ops::Deref for RowIdentity {
    type Target = RowVersion;
    fn deref(&self) -> &RowVersion {
        &self.version
    }
}

/// Public for inspection through RowIdentity's read-only Deref. Its originating
/// row cannot be rebound to arbitrarily substituted key values or versions.
#[derive(PartialEq, Eq)]
pub struct RowVersion {
    pub relation_oid: u32,
    pub table_oid: u32,
    pub xmin: String,
    /// First full transaction ID at/after capture that can recycle this xmin.
    /// Writes use a half-cycle safety margin while checking the live snapshot.
    pub next_xmin_cycle: String,
    /// Exact PostgreSQL text in the selected index's key order.
    pub key: Vec<String>,
}

impl fmt::Debug for RowIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RowIdentity")
            .field("relation_oid", &self.relation_oid)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct TableRow {
    /// Same order as Table::visible_columns().
    pub values: Row,
    pub identity: Option<RowIdentity>,
    source: Arc<Table>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PageCursor {
    source: Arc<Table>,
    query: TableQuery,
    position: PagePosition,
}

#[derive(Clone, PartialEq, Eq)]
enum PagePosition {
    /// Nullable, server-formatted text, in full effective sort order.
    Key(Vec<Option<String>>),
    Offset(usize),
}

pub struct TablePage {
    pub rows: Vec<TableRow>,
    pub next: Option<PageCursor>,
    /// More rows were observed after the page.
    pub has_more: bool,
    /// Reads the rows before this page, backwards. None when the page is known to start
    /// at the first row.
    pub previous: Option<PageCursor>,
    /// The page starts at the first row of the query.
    pub at_start: bool,
    pub paging: Paging,
    /// About how many rows the query returns, from PostgreSQL's statistics. First pages
    /// only, and only where statistics exist.
    pub estimate: Option<u64>,
}

impl fmt::Debug for TablePage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TablePage")
            .field("row_count", &self.rows.len())
            .field("has_more", &self.has_more)
            .finish_non_exhaustive()
    }
}

pub struct ForeignTarget {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    source: Arc<Table>,
    pairs: Vec<(i16, String, u32, Value)>,
}

/// Native-only, read-only reconciliation key. It cannot authorize a change.
#[derive(Clone)]
pub struct VerificationKey {
    source: Arc<Table>,
    key: Vec<String>,
}

impl VerificationKey {
    /// The caller separately pins the saved connection and revision when
    /// opening a fresh physical session. Require the same effective descriptor,
    /// including database, role, file node, index, ordered columns and privileges.
    pub async fn current(
        &self,
        destination: &Table,
        session: &mut Session,
    ) -> Result<Option<TableRow>, TableError> {
        self.source.check_fresh_descriptor(destination, session)?;
        destination.lookup(session, &self.key).await
    }
}

impl ForeignTarget {
    /// The registry must retain the same saved connection/revision if opening
    /// a fresh dedicated session; also verify database, role, OID and columns here.
    pub fn query(&self, destination: &Table, limit: u16) -> Result<TableQuery, TableError> {
        if !(1..=MAX_ROWS).contains(&limit) {
            return Err(TableError::QueryLimit);
        }
        if self.oid != destination.oid
            || self.schema != destination.schema
            || self.name != destination.name
            || self.source.database_oid != destination.database_oid
            || self.source.database_name != destination.database_name
            || self.source.role_oid != destination.role_oid
            || self.source.role != destination.role
        {
            return Err(TableError::Changed);
        }
        let mut filters = Vec::new();
        for (attnum, name, type_oid, value) in &self.pairs {
            let column = destination.column(*attnum).ok_or(TableError::Changed)?;
            if !column.selectable
                || !column.comparable()
                || column.name != *name
                || column.type_oid != *type_oid
            {
                return Err(TableError::Changed);
            }
            filters.push(TableFilter {
                column: *attnum,
                operator: FilterOperator::Eq,
                value: Some(value.clone()),
            });
        }
        Ok(TableQuery {
            filters,
            order: Vec::new(),
            limit,
        })
    }
}

impl Table {
    pub(super) fn check_fresh_descriptor(
        &self,
        destination: &Table,
        session: &Session,
    ) -> Result<(), TableError> {
        if !destination.belongs_to(session) || self.belongs_to(session) {
            return Err(TableError::WrongSession);
        }
        if self.definition != destination.definition {
            return Err(TableError::Changed);
        }
        Ok(())
    }

    /// Confirm the target on a newly opened native connection even when a
    /// reconciled insert has no client-known key available for a row lookup.
    pub async fn verify_fresh_relation(
        &self,
        destination: &Table,
        session: &mut Session,
    ) -> Result<(), TableError> {
        self.check_fresh_descriptor(destination, session)?;
        destination.verify_current(session).await
    }

    pub fn owns_identity(&self, original: &RowIdentity) -> bool {
        original.source.as_ref() == self
            && original.relation_oid == self.oid
            && original.table_oid == self.oid
    }

    pub fn verification_key(&self, original: &RowIdentity) -> Result<VerificationKey, TableError> {
        if !self.owns_identity(original) {
            return Err(TableError::StaleHandle);
        }
        Ok(VerificationKey {
            source: original.source.clone(),
            key: original.key.clone(),
        })
    }

    /// Only caller-supplied, non-NULL values for every eligible key column
    /// identify a proposed insert. Server-generated/default keys are unknowable.
    pub fn insert_verification_key(
        &self,
        fields: &[(i16, Option<String>)],
    ) -> Result<Option<VerificationKey>, TableError> {
        if !self.mutable_relation() {
            return Ok(None);
        }
        let Some(key) = &self.key else {
            return Ok(None);
        };
        let mut values = Vec::new();
        let mut bytes = 0usize;
        for attnum in &key.columns {
            let mut supplied = fields.iter().filter(|(column, _)| column == attnum);
            let Some((_, Some(text))) = supplied.next() else {
                return Ok(None);
            };
            if supplied.next().is_some() {
                return Err(TableError::InvalidInput);
            }
            let Some(column) = self.column(*attnum) else {
                return Err(TableError::Changed);
            };
            if column.generated || column.identity_always {
                return Ok(None);
            }
            bytes = bytes.saturating_add(text.len());
            if bytes > MAX_BYTES {
                return Err(TableError::QueryLimit);
            }
            values.push(text.clone());
        }
        Ok(Some(VerificationKey {
            source: Arc::new(self.clone()),
            key: values,
        }))
    }

    /// NULL in a composite FK has no referenced row. The driver obtains the
    /// relationship, target identifiers and match values from catalog/row handles.
    pub fn foreign_target(
        &self,
        row: &TableRow,
        fk_oid: u32,
    ) -> Result<Option<ForeignTarget>, TableError> {
        if row.source.as_ref() != self {
            return Err(TableError::StaleHandle);
        }
        let fk = self
            .foreign_keys
            .iter()
            .find(|key| key.oid == fk_oid)
            .ok_or(TableError::Unsupported)?;
        let mut pairs = Vec::new();
        for pair in &fk.columns {
            let (index, column) = self
                .visible_columns()
                .enumerate()
                .find(|(_, c)| c.attnum == pair.source)
                .ok_or(TableError::Unsupported)?;
            if !column.comparable() || !pair.native_equality {
                return Err(TableError::Unsupported);
            }
            let value = row.values.get(index).ok_or(TableError::StaleHandle)?;
            if *value == Value::Null {
                return Ok(None);
            }
            // Cross-type FK equality can have different conversion semantics.
            // Permit exact types and PostgreSQL's lossless integer-width family.
            if column.type_oid != pair.target_type_oid
                && !([20, 21, 23].contains(&column.type_oid)
                    && [20, 21, 23].contains(&pair.target_type_oid))
            {
                return Err(TableError::Unsupported);
            }
            if matches!(value, Value::NativeBinary(_)) {
                return Err(TableError::Unsupported);
            }
            pairs.push((
                pair.target,
                pair.target_name.clone(),
                pair.target_type_oid,
                value.clone(),
            ));
        }
        Ok(Some(ForeignTarget {
            oid: fk.target_oid,
            schema: fk.target_schema.clone(),
            name: fk.target_name.clone(),
            source: row.source.clone(),
            pairs,
        }))
    }

    pub async fn page(
        &self,
        session: &mut Session,
        query: &TableQuery,
        after: Option<&PageCursor>,
    ) -> Result<TablePage, TableError> {
        self.page_window(session, query, after, None, query.limit, None)
            .await
    }

    /// A seek has no row stop, so it can read for a long time: it needs a `stop` that
    /// someone can set, and is refused without one.
    pub async fn page_window(
        &self,
        session: &mut Session,
        query: &TableQuery,
        after: Option<&PageCursor>,
        seek: Option<usize>,
        remaining: u16,
        stop: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<TablePage, TableError> {
        let request = match (after, seek) {
            (Some(_), Some(_)) => return Err(TableError::Unsupported),
            (Some(cursor), None) => PageRequest::After(cursor),
            // `has_changed` fails once the sender is gone: nobody can stop the read.
            (None, Some(_)) if stop.as_ref().is_none_or(|stop| stop.has_changed().is_err()) => {
                return Err(TableError::Unsupported);
            }
            (None, Some(offset)) => PageRequest::Seek(offset),
            (None, None) => PageRequest::First,
        };
        self.browse(session, query, request, remaining, stop).await
    }

    /// Read one page. A live `stop` cancels the running statement on the server, and the
    /// session is kept when PostgreSQL confirms the cancel; such a read has no deadline,
    /// because the person reading can end it. A read that nobody can stop (`None`, or a
    /// receiver whose sender is gone) keeps the earlier bound instead: each statement gets
    /// [`UNSTOPPABLE_PAGE`], then a cancel on the server, which retires the session. If the
    /// sender goes away during a statement, that statement gets [`UNSTOPPABLE_PAGE`] from
    /// then on, then the same cancel.
    ///
    /// Pass a `stop` only when a person can set it (a Cancel they can reach, or closing
    /// what started the read). A sender that is kept alive but never set looks live, and
    /// such a read has no deadline.
    pub async fn browse(
        &self,
        session: &mut Session,
        query: &TableQuery,
        request: PageRequest<'_>,
        remaining: u16,
        stop: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<TablePage, TableError> {
        if !self.belongs_to(session) {
            return Err(TableError::WrongSession);
        }
        if let PageRequest::After(cursor) | PageRequest::Before(cursor) = request
            && (cursor.source.as_ref() != self || cursor.query != *query)
        {
            return Err(TableError::StaleHandle);
        }
        // Refuse an invalid query before opening a transaction.
        ReadPlan::build(
            self,
            query,
            &Position::Start,
            ReadMode::Browse,
            Paging::Offset,
            None,
            remaining,
        )?;
        let stoppable = stop.as_ref().is_some_and(stoppable);
        let mut stop = stop.unwrap_or_else(|| tokio::sync::watch::channel(false).1);
        if *stop.borrow() {
            return Err(crate::Error::CancelledBeforeDispatch.into());
        }
        let mut read = ReadTransaction::begin(session).await?;
        let result = async {
            self.verify_locked(read.session).await?;
            let facts = RelationFacts::read(self, read.session).await?;
            let reader = Reader {
                table: self,
                query,
                paging: facts.paging(self),
                facts: &facts,
                stoppable,
            };
            let mut page = reader
                .read(read.session, request, remaining, &mut stop)
                .await?;
            if matches!(request, PageRequest::First) {
                page.estimate = reader.estimate(read.session).await?;
            }
            Ok(page)
        }
        .await;
        if matches!(&result, Err(TableError::Native(error))
            if error.operation_state() == datastratum_core::OperationState::OutcomeUnknown)
        {
            read.session.retire();
            return result;
        }
        read.finish(result).await
    }

    /// Count the rows `query` selects. A live `stop` cancels the count on the server and
    /// the count has no deadline. A count that nobody can stop (its sender is gone) keeps
    /// the earlier bound, [`UNSTOPPABLE_COUNT`], then a cancel on the server; a sender that
    /// goes away during the count gives it that bound from then on. Pass a `stop` only when
    /// a person can set it: a sender that is kept alive but never set looks live.
    pub async fn count(
        &self,
        session: &mut Session,
        query: &TableQuery,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) -> Result<u64, TableError> {
        if !self.belongs_to(session) {
            return Err(TableError::WrongSession);
        }
        if *stop.borrow() {
            return Err(crate::Error::CancelledBeforeDispatch.into());
        }
        // A count that someone can stop has no deadline; one that nobody can stop keeps
        // its earlier bound and is cancelled on the server when it runs out.
        let live = stoppable(&stop);
        let deadline = if live {
            Duration::MAX
        } else {
            UNSTOPPABLE_COUNT
        };
        let plan = ReadPlan::build(
            self,
            query,
            &Position::Start,
            ReadMode::Count,
            Paging::Offset,
            None,
            query.limit,
        )?;
        let mut read = ReadTransaction::begin(session).await?;
        let result = async {
            self.verify_locked(read.session).await?;
            let values: Vec<_> = plan.parameters.iter().map(|p| BoundText(p)).collect();
            let parameters: Vec<&(dyn ToSql + Sync)> = values.iter().map(|p| p as _).collect();
            let mut count = None;
            {
                let operation = read.session.operation()?.recover_confirmed_read_cancel();
                let cancel = operation.cancellation();
                let mut run = std::pin::pin!(operation.run_with_deadline(
                    &plan.sql, &parameters, PageLimits::new(1, 1024)?, deadline,
                    |event| {
                        if let Event::Page(page) = event {
                            count = match page.rows.as_slice() {
                                [row] => match row.as_slice() {
                                    [Value::Int64(value)] => value.parse().ok(),
                                    _ => None,
                                },
                                _ => None,
                            };
                        }
                        ready(Ok(()))
                    },
                ));
                tokio::select! {
                    biased;
                    result = &mut run => result?,
                    _ = async {
                        // A count nobody could stop already runs with its deadline.
                        if !live {
                            std::future::pending::<()>().await;
                        }
                        stopped_or_orphaned(&mut stop, UNSTOPPABLE_COUNT).await;
                    } => {
                        let (signal, outcome) = tokio::join!(cancel.request(), tokio::time::timeout(Duration::from_secs(5), &mut run));
                        signal?;
                        outcome.map_err(|_| crate::Error::Deadline)??
                    }
                };
            }
            count.ok_or(TableError::Catalog)
        }.await;
        if matches!(&result, Err(TableError::Native(error))
            if error.operation_state() == datastratum_core::OperationState::OutcomeUnknown)
        {
            read.session.retire();
            return result;
        }
        read.finish(result).await
    }

    /// Read the *current*, visible row by its original reliable key. The old
    /// xmin deliberately does not constrain this explicit conflict lookup.
    pub async fn current_row(
        &self,
        session: &mut Session,
        original: &RowIdentity,
    ) -> Result<Option<TableRow>, TableError> {
        if !self.owns_identity(original) {
            return Err(TableError::StaleHandle);
        }
        self.lookup(session, &original.key).await
    }

    async fn lookup(
        &self,
        session: &mut Session,
        values: &[String],
    ) -> Result<Option<TableRow>, TableError> {
        if !self.belongs_to(session) {
            return Err(TableError::WrongSession);
        }
        let key = self.key.as_ref().ok_or(TableError::Unsupported)?;
        if key.columns.len() != values.len() {
            return Err(TableError::StaleHandle);
        }
        let filters = key
            .columns
            .iter()
            .zip(values)
            .map(|(&column, text)| TableFilter {
                column,
                operator: FilterOperator::Eq,
                value: Some(Value::Text(text.clone())),
            })
            .collect();
        let query = TableQuery {
            filters,
            order: Vec::new(),
            limit: 1,
        };
        let (plan, mut read) = (
            ReadPlan::build(
                self,
                &query,
                &Position::Start,
                ReadMode::Lookup,
                Paging::Key,
                None,
                query.limit,
            )?,
            ReadTransaction::begin(session).await?,
        );
        let result = async {
            self.verify_locked(read.session).await?;
            let mut page = plan.fetch(self, read.session, None).await?;
            if page.has_more {
                return Err(TableError::Changed);
            }
            Ok(page.rows.pop())
        }
        .await;
        read.finish(result).await
    }
}

/// Where a page starts.
#[derive(Clone, Copy)]
pub enum PageRequest<'a> {
    /// The first rows in the query's order.
    First,
    /// The rows after a page, from its `next` cursor.
    After(&'a PageCursor),
    /// The rows before a page, from its `previous` cursor, read backwards.
    Before(&'a PageCursor),
    /// The final rows, read backwards from the end without a count.
    Last,
    /// Skip rows of a keyed table, up to the direct navigation limit.
    Seek(usize),
    /// Go to a value of the first key column. When the order leads with that column, the
    /// page starts at the first row at or after the value; otherwise at the first row,
    /// in the query's order, whose first key column equals it. PostgreSQL parses the text.
    Key(&'a str),
}

/// How a relation is paged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paging {
    /// A primary or unique key completes the order. Pages seek by key in both directions.
    Key,
    /// No key: `ctid` completes the order. PostgreSQL 14 and later, plain tables and
    /// materialized views without inheritance, with table-level SELECT. A row that is
    /// updated or moved between two reads can repeat or be missed.
    RowId,
    /// No key and no usable row identifier: pages skip rows with OFFSET, which gets
    /// slower with depth but has no ceiling.
    Offset,
}

/// `ctid`'s attribute number. It completes the order of a table without a key.
const CTID: i16 = -1;

/// Facts read in the page's transaction: they decide the paging and the estimate.
struct RelationFacts {
    version: u32,
    /// `pg_class.reltuples`: -1 until the relation is first analyzed.
    reltuples: f64,
    relpages: u64,
    /// The current size in blocks.
    blocks: u64,
}

impl RelationFacts {
    async fn read(table: &Table, session: &mut Session) -> Result<Self, TableError> {
        let oid = table.oid.to_string();
        let rows = super::catalog_rows(
            session,
            "SELECT pg_catalog.current_setting('server_version_num'), c.reltuples::pg_catalog.text, \
             c.relpages::pg_catalog.text, COALESCE(pg_catalog.pg_relation_size(c.oid) \
             / pg_catalog.current_setting('block_size')::pg_catalog.int8, 0)::pg_catalog.text \
             FROM pg_catalog.pg_class c WHERE c.oid = $1::pg_catalog.text::pg_catalog.oid",
            &[&BoundText(&oid)],
            1,
        )
        .await?;
        let [row] = rows.as_slice() else {
            return Err(TableError::Changed);
        };
        let text = |index: usize| match row.get(index) {
            Some(Value::Text(text)) => Ok(text.as_str()),
            _ => Err(TableError::Catalog),
        };
        Ok(Self {
            version: text(0)?.parse().map_err(|_| TableError::Catalog)?,
            reltuples: text(1)?.parse().map_err(|_| TableError::Catalog)?,
            relpages: text(2)?.parse().map_err(|_| TableError::Catalog)?,
            blocks: text(3)?.parse().map_err(|_| TableError::Catalog)?,
        })
    }

    fn paging(&self, table: &Table) -> Paging {
        if table.key.is_some() {
            Paging::Key
        } else if self.version >= 140_000
            && matches!(table.kind.as_str(), "table" | "materialized_view")
            && !table.inherited
            && table.privileges.select
        {
            Paging::RowId
        } else {
            Paging::Offset
        }
    }
}

/// The rows of one statement, in the order it read them.
struct Fetched {
    rows: Vec<TableRow>,
    /// Each row's order values as server text, when the paging seeks by them.
    tuples: Vec<Vec<Option<String>>>,
    /// The statement found a row past the page.
    has_more: bool,
}

struct Reader<'a> {
    table: &'a Table,
    query: &'a TableQuery,
    paging: Paging,
    facts: &'a RelationFacts,
    /// Without a live stop, each statement runs with [`UNSTOPPABLE_PAGE`].
    stoppable: bool,
}

impl Reader<'_> {
    async fn read(
        &self,
        session: &mut Session,
        request: PageRequest<'_>,
        remaining: u16,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<TablePage, TableError> {
        let limit = self.query.limit;
        match request {
            PageRequest::First => {
                self.forward(session, &Position::Start, remaining, true, stop)
                    .await
            }
            PageRequest::Seek(offset) => {
                // A typed page number has no row stop: the statement reads one bounded page
                // after skipping `offset` rows in key order, and Stop cancels it on the
                // server. Deep offsets are slow; Go to key and Last are the fast routes.
                // PostgreSQL's OFFSET is a bigint.
                if self.paging != Paging::Key || i64::try_from(offset).is_err() {
                    return Err(TableError::Unsupported);
                }
                let at_start = offset == 0;
                self.forward(
                    session,
                    &Position::Offset(offset),
                    remaining,
                    at_start,
                    stop,
                )
                .await
            }
            PageRequest::After(cursor) => match (&cursor.position, self.paging) {
                // `remaining` finishes a page that its byte limit split.
                (PagePosition::Key(values), Paging::Key | Paging::RowId) => {
                    self.forward(session, &Position::After(values), remaining, false, stop)
                        .await
                }
                (PagePosition::Offset(offset), Paging::Offset) => {
                    self.forward(session, &Position::Offset(*offset), remaining, false, stop)
                        .await
                }
                _ => Err(TableError::StaleHandle),
            },
            PageRequest::Before(cursor) => match (&cursor.position, self.paging) {
                (PagePosition::Key(values), Paging::Key | Paging::RowId) => {
                    self.backward(session, &Position::Before(values), stop)
                        .await
                }
                (PagePosition::Offset(offset), Paging::Offset) => {
                    match offset
                        .checked_sub(usize::from(limit))
                        .filter(|start| *start > 0)
                    {
                        Some(start) => {
                            self.forward(session, &Position::Offset(start), limit, false, stop)
                                .await
                        }
                        None => {
                            self.forward(session, &Position::Start, limit, true, stop)
                                .await
                        }
                    }
                }
                _ => Err(TableError::StaleHandle),
            },
            PageRequest::Last => {
                if self.paging == Paging::Offset {
                    return Err(TableError::Unsupported);
                }
                self.backward(session, &Position::End, stop).await
            }
            PageRequest::Key(value) => {
                let key = self
                    .table
                    .key
                    .as_ref()
                    .filter(|_| self.paging == Paging::Key)
                    .ok_or(TableError::Unsupported)?;
                let leading = key.columns.first().ok_or(TableError::Catalog)?;
                if self
                    .query
                    .order
                    .first()
                    .is_none_or(|sort| sort.column == *leading)
                {
                    return self
                        .forward(session, &Position::KeyPrefix(value), limit, false, stop)
                        .await;
                }
                let anchor = self
                    .fetch(session, &Position::KeyEqual(value), 1, stop)
                    .await?;
                match anchor.tuples.first() {
                    Some(tuple) => {
                        self.forward(session, &Position::From(tuple), limit, false, stop)
                            .await
                    }
                    None => Ok(self.page(
                        Fetched {
                            rows: Vec::new(),
                            tuples: Vec::new(),
                            has_more: false,
                        },
                        None,
                        false,
                    )),
                }
            }
        }
    }

    async fn forward(
        &self,
        session: &mut Session,
        position: &Position<'_>,
        limit: u16,
        at_start: bool,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<TablePage, TableError> {
        let fetched = self.fetch(session, position, limit, stop).await?;
        let start = match position {
            Position::Offset(offset) => Some(*offset),
            _ if at_start => Some(0),
            _ => None,
        };
        Ok(self.page(fetched, start, at_start))
    }

    /// Read in reverse order and return the rows in the query's order. Reaching the first
    /// row reads the first page instead, so a page never starts part way into the rows.
    async fn backward(
        &self,
        session: &mut Session,
        position: &Position<'_>,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<TablePage, TableError> {
        let mut fetched = self
            .fetch(session, position, self.query.limit, stop)
            .await?;
        if !fetched.has_more {
            return self
                .forward(session, &Position::Start, self.query.limit, true, stop)
                .await;
        }
        fetched.rows.reverse();
        fetched.tuples.reverse();
        let source = Arc::new(self.table.clone());
        let cursor = |tuple: Option<&Vec<Option<String>>>| {
            tuple.map(|values| PageCursor {
                source: source.clone(),
                query: self.query.clone(),
                position: PagePosition::Key(values.clone()),
            })
        };
        let next = if matches!(position, Position::End) {
            None
        } else {
            cursor(fetched.tuples.last())
        };
        Ok(TablePage {
            previous: cursor(fetched.tuples.first()),
            has_more: next.is_some(),
            next,
            rows: fetched.rows,
            at_start: false,
            paging: self.paging,
            estimate: None,
        })
    }

    /// `start` is the offset of the first row when it is known.
    fn page(&self, fetched: Fetched, start: Option<usize>, at_start: bool) -> TablePage {
        let source = Arc::new(self.table.clone());
        let cursor = |position| PageCursor {
            source: source.clone(),
            query: self.query.clone(),
            position,
        };
        let (previous, next) = if self.paging == Paging::Offset {
            let start = start.unwrap_or(0);
            (
                (start > 0).then(|| cursor(PagePosition::Offset(start))),
                (fetched.has_more && !fetched.rows.is_empty())
                    .then(|| cursor(PagePosition::Offset(start + fetched.rows.len()))),
            )
        } else {
            (
                fetched
                    .tuples
                    .first()
                    .filter(|_| !at_start)
                    .map(|values| cursor(PagePosition::Key(values.clone()))),
                fetched
                    .tuples
                    .last()
                    .filter(|_| fetched.has_more)
                    .map(|values| cursor(PagePosition::Key(values.clone()))),
            )
        };
        TablePage {
            rows: fetched.rows,
            next,
            has_more: fetched.has_more,
            previous,
            at_start,
            paging: self.paging,
            estimate: None,
        }
    }

    /// One statement, or for `ctid` order without a sort, statements over growing block
    /// ranges until a page is full or the range reaches the end of the relation.
    async fn fetch(
        &self,
        session: &mut Session,
        position: &Position<'_>,
        limit: u16,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<Fetched, TableError> {
        let windowed = self.paging == Paging::RowId && self.query.order.is_empty();
        if !windowed {
            return ReadPlan::build(
                self.table,
                self.query,
                position,
                ReadMode::Browse,
                self.paging,
                None,
                limit,
            )?
            .fetch(self.table, session, self.stoppable.then_some(stop))
            .await;
        }
        let reverse = position.reverse();
        let from = match position {
            Position::Start => 0,
            Position::End => self.facts.blocks,
            Position::After(values) | Position::Before(values) | Position::From(values) => {
                block_of(values.last().and_then(Option::as_deref))?
            }
            _ => return Err(TableError::Unsupported),
        };
        let per_block = if self.facts.relpages > 0 && self.facts.reltuples > 0.0 {
            (self.facts.reltuples / self.facts.relpages as f64).max(1.0)
        } else {
            1.0
        };
        // Twice the blocks one page needs at the table's average density, then four
        // times wider each round: sparse filters cost at most about a third extra.
        let mut span = ((f64::from(limit) + 1.0) / per_block).ceil().min(1e9) as u64;
        span = span.saturating_mul(2).max(8);
        loop {
            let window = if reverse {
                let lower = from.saturating_sub(span);
                Window {
                    lower: (lower > 0).then_some(lower),
                    upper: None,
                }
            } else {
                let upper = from.saturating_add(span);
                Window {
                    lower: None,
                    upper: (upper < self.facts.blocks).then_some(upper),
                }
            };
            let last = if reverse {
                window.lower.is_none()
            } else {
                window.upper.is_none()
            };
            if *stop.borrow() {
                return Err(crate::Error::CancelledBeforeDispatch.into());
            }
            let fetched = ReadPlan::build(
                self.table,
                self.query,
                position,
                ReadMode::Browse,
                self.paging,
                Some(window),
                limit,
            )?
            .fetch(self.table, session, self.stoppable.then_some(stop))
            .await?;
            if fetched.has_more || last {
                return Ok(fetched);
            }
            span = span.saturating_mul(4);
        }
    }

    /// The planner's row estimate, only where statistics exist (`reltuples` is not -1).
    async fn estimate(&self, session: &mut Session) -> Result<Option<u64>, TableError> {
        let facts = self.facts;
        if facts.reltuples < 0.0
            || !matches!(
                self.table.kind.as_str(),
                "table" | "materialized_view" | "partitioned_table"
            )
        {
            return Ok(None);
        }
        if self.query.filters.is_empty() {
            return Ok(scaled_estimate(
                facts.reltuples,
                facts.relpages,
                facts.blocks,
            ));
        }
        let plan = ReadPlan::build(
            self.table,
            self.query,
            &Position::Start,
            ReadMode::Estimate,
            self.paging,
            None,
            self.query.limit,
        )?;
        let values: Vec<_> = plan.parameters.iter().map(|p| BoundText(p)).collect();
        let parameters: Vec<&(dyn ToSql + Sync)> = values.iter().map(|p| p as _).collect();
        let lines =
            match super::catalog_rows(session, &format!("EXPLAIN {}", plan.sql), &parameters, 256)
                .await
            {
                Err(TableError::CatalogLimit) => return Ok(None),
                result => result?,
            };
        Ok(match lines.first().and_then(|row| row.first()) {
            Some(Value::Text(line)) => explained_rows(line),
            _ => None,
        })
    }
}

/// `rows=N` in the top line of a text EXPLAIN.
fn explained_rows(line: &str) -> Option<u64> {
    let (_, rest) = line.split_once(" rows=")?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// The block number of a `ctid` text such as `(12,5)`.
fn block_of(ctid: Option<&str>) -> Result<u64, TableError> {
    ctid.and_then(|text| text.strip_prefix('('))
        .and_then(|text| text.split_once(','))
        .and_then(|(block, _)| block.parse().ok())
        .ok_or(TableError::StaleHandle)
}

/// A `ctid` block range: `lower` inclusive, `upper` exclusive.
#[derive(Clone, Copy)]
struct Window {
    lower: Option<u64>,
    upper: Option<u64>,
}

enum Position<'a> {
    Start,
    Offset(usize),
    /// Strictly after these order values.
    After(&'a [Option<String>]),
    /// Strictly before these order values, read in reverse order.
    Before(&'a [Option<String>]),
    /// At or after these order values.
    From(&'a [Option<String>]),
    /// The last rows, read in reverse order.
    End,
    /// The first key column at or after a value, in an order that leads with it.
    KeyPrefix(&'a str),
    /// The first key column equal to a value.
    KeyEqual(&'a str),
}

impl Position<'_> {
    fn reverse(&self) -> bool {
        matches!(self, Self::Before(_) | Self::End)
    }
}

/// One ORDER BY term with what a keyset predicate needs.
#[derive(Clone)]
struct Term {
    sort: TableSort,
    expr: String,
    nullable: bool,
    /// Casts the text parameter to the column's type.
    cast: String,
}

impl Term {
    fn new(table: &Table, sort: &TableSort) -> Result<Self, TableError> {
        if sort.column == CTID {
            return Ok(Self {
                sort: sort.clone(),
                expr: "ds.ctid".into(),
                nullable: false,
                cast: "::pg_catalog.text::pg_catalog.tid".into(),
            });
        }
        let column = table.column(sort.column).ok_or(TableError::Catalog)?;
        let bind = column.bind_text(0);
        Ok(Self {
            sort: sort.clone(),
            expr: format!("ds.{}", column.quoted_name()),
            nullable: column.nullable,
            cast: bind
                .strip_prefix("$0")
                .ok_or(TableError::Catalog)?
                .to_owned(),
        })
    }

    fn bind(&self, index: usize) -> String {
        format!("${index}{}", self.cast)
    }

    /// The same term in reverse order: direction and NULL placement both flip.
    fn flipped(&self) -> Self {
        Self {
            sort: TableSort {
                column: self.sort.column,
                descending: !self.sort.descending,
                nulls_first: !self.sort.nulls_first,
            },
            ..self.clone()
        }
    }

    fn clause(&self) -> String {
        format!(
            "{} {} NULLS {}",
            self.expr,
            if self.sort.descending { "DESC" } else { "ASC" },
            if self.sort.nulls_first {
                "FIRST"
            } else {
                "LAST"
            }
        )
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum ReadMode {
    Browse,
    Lookup,
    Export,
    Count,
    /// `SELECT 1` with the query's filters, for EXPLAIN's row estimate.
    Estimate,
}

pub(super) struct ReadPlan {
    pub(super) sql: String,
    pub(super) parameters: Vec<String>,
    order: Vec<TableSort>,
    /// Order values projected after the visible columns, as text.
    tuple_width: usize,
    pub(super) marker: usize,
    limit: u16,
}

impl ReadPlan {
    pub(super) fn export(table: &Table, query: &TableQuery) -> Result<Self, TableError> {
        Self::build(
            table,
            query,
            &Position::Start,
            ReadMode::Export,
            Paging::Offset,
            None,
            query.limit,
        )
    }

    fn build(
        table: &Table,
        query: &TableQuery,
        position: &Position<'_>,
        mode: ReadMode,
        paging: Paging,
        window: Option<Window>,
        limit: u16,
    ) -> Result<Self, TableError> {
        if (mode != ReadMode::Export
            && (!(1..=MAX_ROWS).contains(&query.limit) || !(1..=query.limit).contains(&limit)))
            || query.filters.len() > 32
            || query.order.len() > 8
        {
            return Err(TableError::QueryLimit);
        }
        let mut projection: Vec<String> = table
            .visible_columns()
            .map(|c| format!("ds.{}", c.quoted_name()))
            .collect();
        if projection.is_empty() {
            return Err(TableError::NoSelectableColumns);
        }
        let mut order = Vec::new();
        for sort in &query.order {
            let column = table.column(sort.column).ok_or(TableError::Unsupported)?;
            if !column.selectable
                || !column.comparable()
                || order.iter().any(|s: &TableSort| s.column == sort.column)
            {
                return Err(TableError::Unsupported);
            }
            order.push(sort.clone());
        }
        let mut tuple_width = 0;
        if let Some(key) = &table.key {
            for &column in &key.columns {
                if !order.iter().any(|s| s.column == column) {
                    order.push(TableSort {
                        column,
                        descending: false,
                        nulls_first: false,
                    });
                }
            }
            if mode != ReadMode::Export {
                tuple_width = order.len();
            }
        } else if mode == ReadMode::Browse && paging == Paging::RowId {
            // ctid is unique within a table without inheritance children.
            order.push(TableSort {
                column: CTID,
                descending: false,
                nulls_first: false,
            });
            tuple_width = order.len();
        } else if mode == ReadMode::Browse {
            let columns = table
                .visible_columns()
                .filter(|column| {
                    column.comparable() && !order.iter().any(|sort| sort.column == column.attnum)
                })
                .take(8 - order.len())
                .map(|column| TableSort {
                    column: column.attnum,
                    descending: false,
                    nulls_first: false,
                })
                .collect::<Vec<_>>();
            order.extend(columns);
        }
        let terms = order
            .iter()
            .map(|sort| Term::new(table, sort))
            .collect::<Result<Vec<_>, _>>()?;
        for term in terms.iter().take(tuple_width) {
            projection.push(format!("{}::pg_catalog.text", term.expr));
        }
        if !matches!(mode, ReadMode::Export | ReadMode::Estimate) && table.mutable_relation() {
            projection.push("ds.tableoid".into());
            projection.push("ds.xmin::pg_catalog.text".into());
            projection.push(
                "pg_catalog.pg_snapshot_xmax(pg_catalog.pg_current_snapshot())::pg_catalog.text"
                    .into(),
            );
            // A transaction already running at capture can have allocated child
            // XIDs. Snapshots explicitly omit sub-XIDs. An uncorrelated subquery
            // computes the oldest assigned top-level XID once for this statement.
            projection.push("(SELECT x.id::pg_catalog.text FROM pg_catalog.pg_snapshot_xip(pg_catalog.pg_current_snapshot()) AS x(id) ORDER BY x.id LIMIT 1)".into());
        }
        let marker = projection.len();
        // A whole-row Var has the actual range-table entry's composite type.
        // With individual column grants, explicitly name its composite type;
        // the first direct attribute independently authenticates the range table.
        projection.push(if table.privileges.select {
            "CASE WHEN FALSE THEN ds.* ELSE NULL END".into()
        } else {
            format!("NULL::{}", table.qualified_name())
        });
        let mut parameters = Vec::new();
        let mut predicates = Vec::new();
        let mut bytes = 0usize;
        for filter in &query.filters {
            let c = table
                .column(filter.column)
                .filter(|c| c.selectable)
                .ok_or(TableError::Unsupported)?;
            let expr = format!("ds.{}", c.quoted_name());
            let op = match filter.operator {
                FilterOperator::IsNull | FilterOperator::IsNotNull => {
                    if filter.value.is_some() {
                        return Err(TableError::InvalidInput);
                    }
                    predicates.push(format!(
                        "{expr} IS {}NULL",
                        if filter.operator == FilterOperator::IsNull {
                            ""
                        } else {
                            "NOT "
                        }
                    ));
                    continue;
                }
                FilterOperator::Eq => "=",
                FilterOperator::Ne => "<>",
                FilterOperator::Gt => ">",
                FilterOperator::Ge => ">=",
                FilterOperator::Lt => "<",
                FilterOperator::Le => "<=",
                FilterOperator::Contains
                    if c.type_schema == "pg_catalog" && matches!(c.type_oid, 25 | 1042 | 1043) =>
                {
                    ""
                }
                FilterOperator::Contains => return Err(TableError::Unsupported),
            };
            if !c.comparable() {
                return Err(TableError::Unsupported);
            }
            let value = filter.value.as_ref().ok_or(TableError::InvalidInput)?;
            let max = if mode == ReadMode::Lookup {
                MAX_BYTES
            } else {
                MAX_FILTER_BYTES
            };
            let text = parameter_text(c, value, max.saturating_sub(bytes))?;
            bytes += text.len();
            parameters.push(text);
            predicates.push(if filter.operator == FilterOperator::Contains {
                format!(
                    "pg_catalog.strpos({expr}::pg_catalog.text, ${}::pg_catalog.text) > 0",
                    parameters.len()
                )
            } else {
                format!(
                    "{expr} OPERATOR(pg_catalog.{op}) {}",
                    c.bind_text(parameters.len())
                )
            });
        }
        let seeks = matches!(paging, Paging::Key | Paging::RowId) && tuple_width == terms.len();
        let tuple = |values: &[Option<String>]| {
            if seeks && values.len() == terms.len() {
                Ok(())
            } else {
                Err(TableError::StaleHandle)
            }
        };
        let flipped: Vec<_> = terms.iter().map(Term::flipped).collect();
        let mut offset = 0;
        match position {
            Position::Start | Position::End => {}
            Position::Offset(skip) => offset = *skip,
            Position::After(values) => {
                tuple(values)?;
                predicates.push(seek(&terms, values, false, &mut parameters));
            }
            Position::Before(values) => {
                tuple(values)?;
                predicates.push(seek(&flipped, values, false, &mut parameters));
            }
            Position::From(values) => {
                tuple(values)?;
                predicates.push(seek(&terms, values, true, &mut parameters));
            }
            Position::KeyPrefix(text) | Position::KeyEqual(text) => {
                let attnum = *table
                    .key
                    .as_ref()
                    .and_then(|key| key.columns.first())
                    .ok_or(TableError::Unsupported)?;
                let column = table.column(attnum).ok_or(TableError::Catalog)?;
                let text = parameter_text(
                    column,
                    &Value::Text((*text).to_owned()),
                    MAX_FILTER_BYTES.saturating_sub(bytes),
                )?;
                parameters.push(text);
                let expr = format!("ds.{}", column.quoted_name());
                let bound = column.bind_text(parameters.len());
                predicates.push(if let Position::KeyEqual(_) = position {
                    format!("{expr} OPERATOR(pg_catalog.=) {bound}")
                } else {
                    let sort = order
                        .iter()
                        .find(|sort| sort.column == attnum)
                        .ok_or(TableError::Catalog)?;
                    let op = if sort.descending { "<=" } else { ">=" };
                    let at = format!("{expr} OPERATOR(pg_catalog.{op}) {bound}");
                    if column.nullable && !sort.nulls_first {
                        format!("({at} OR {expr} IS NULL)")
                    } else {
                        at
                    }
                });
            }
        }
        // Block numbers are integers from the server, never input SQL.
        if let Some(window) = window {
            if let Some(lower) = window.lower {
                predicates.push(format!("ds.ctid >= '({lower},0)'::pg_catalog.tid"));
            }
            if let Some(upper) = window.upper {
                predicates.push(format!("ds.ctid < '({upper},0)'::pg_catalog.tid"));
            }
        }
        let mut sql = format!(
            "SELECT {} FROM {} AS ds",
            match mode {
                ReadMode::Count => "pg_catalog.count(*)".into(),
                ReadMode::Estimate => "1".into(),
                _ => projection.join(", "),
            },
            table.qualified_name()
        );
        if !predicates.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&predicates.join(" AND "));
        }
        if !matches!(mode, ReadMode::Count | ReadMode::Estimate) && !terms.is_empty() {
            let terms = if position.reverse() { &flipped } else { &terms };
            let clauses: Vec<_> = terms.iter().map(Term::clause).collect();
            sql.push_str(" ORDER BY ");
            sql.push_str(&clauses.join(", "));
        }
        // The interpolated count is a validated small integer, never input SQL.
        if matches!(mode, ReadMode::Browse | ReadMode::Lookup) {
            write!(&mut sql, " LIMIT {}", u32::from(limit) + 1).expect("String write");
            if offset > 0 {
                write!(&mut sql, " OFFSET {offset}").expect("String write");
            }
        }
        Ok(Self {
            sql,
            parameters,
            order,
            tuple_width,
            marker,
            limit,
        })
    }

    async fn fetch(
        &self,
        table: &Table,
        session: &mut Session,
        stop: Option<&mut tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Fetched, TableError> {
        let redacted: Vec<_> = self.parameters.iter().map(|p| BoundText(p)).collect();
        let params: Vec<&(dyn ToSql + Sync)> = redacted.iter().map(|p| p as _).collect();
        let mut raw = Vec::new();
        let mut has_more = false;
        let mut seen_page = false;
        // Retain only one byte-bounded native page. An extra result row (including
        // one on a second native page) proves a continuation actually exists.
        let sink = |event| {
            if let Event::Page(page) = event {
                if seen_page {
                    has_more = true;
                } else {
                    raw = page.rows;
                    seen_page = true;
                }
            }
            ready(Ok(()))
        };
        let limits = PageLimits::new(usize::from(self.limit), MAX_BYTES)?;
        let operation =
            session
                .operation()?
                .expect_relation(table.oid, self.marker, table.row_type_oid);
        let completed = match stop {
            // Nobody can stop this read: it keeps the earlier deadline and its cancel.
            None => {
                operation
                    .run_with_deadline(&self.sql, &params, limits, UNSTOPPABLE_PAGE, sink)
                    .await
            }
            Some(stop) => {
                // No deadline: a read runs until it finishes or the person stops it. A stop
                // asks the server to cancel; a confirmed cancel keeps the session.
                if *stop.borrow() {
                    return Err(crate::Error::CancelledBeforeDispatch.into());
                }
                let operation = operation.recover_confirmed_read_cancel();
                let cancel = operation.cancellation();
                let mut run = std::pin::pin!(operation.run_with_deadline(
                    &self.sql,
                    &params,
                    limits,
                    Duration::MAX,
                    sink
                ));
                tokio::select! {
                    biased;
                    result = &mut run => result,
                    _ = stopped_or_orphaned(stop, UNSTOPPABLE_PAGE) => {
                        let (signal, outcome) = tokio::join!(
                            cancel.request(),
                            tokio::time::timeout(Duration::from_secs(5), &mut run)
                        );
                        signal?;
                        outcome.map_err(|_| crate::Error::Deadline)?
                    }
                }
            }
        };
        completed.map_err(|error| match error {
            crate::Error::ResultShapeChanged => TableError::Changed,
            other => other.into(),
        })?;
        let source = Arc::new(table.clone());
        let width = table.visible_columns().count();
        let mut rows = Vec::with_capacity(raw.len());
        let mut tuples = Vec::with_capacity(raw.len());
        for mut data in raw {
            if data.pop() != Some(Value::Null) {
                return Err(TableError::Catalog);
            }
            let version_width = if table.mutable_relation() { 4 } else { 0 };
            if data.len() != width + self.tuple_width + version_width {
                return Err(TableError::Catalog);
            }
            let suffix = data.split_off(width);
            let mut tail = suffix.into_iter();
            let mut tuple = Vec::with_capacity(self.tuple_width);
            for _ in 0..self.tuple_width {
                tuple.push(match tail.next() {
                    Some(Value::Null) => None,
                    Some(Value::Text(s)) => Some(s),
                    _ => return Err(TableError::Catalog),
                });
            }
            let identity = if table.mutable_relation() {
                let table_oid = match tail.next() {
                    Some(Value::UInt64(s)) => s.parse().map_err(|_| TableError::Catalog)?,
                    _ => return Err(TableError::Catalog),
                };
                let xmin = match tail.next() {
                    Some(Value::Text(s)) => s,
                    _ => return Err(TableError::Catalog),
                };
                let xmax: u64 = match tail.next() {
                    Some(Value::Text(s)) => s.parse().map_err(|_| TableError::Catalog)?,
                    _ => return Err(TableError::Catalog),
                };
                let oldest = match tail.next() {
                    Some(Value::Text(s)) => Some(s.parse().map_err(|_| TableError::Catalog)?),
                    Some(Value::Null) => None,
                    _ => return Err(TableError::Catalog),
                };
                if table_oid != table.oid {
                    return Err(TableError::Changed);
                }
                let mut key = Vec::new();
                for attr in &table.key.as_ref().ok_or(TableError::Catalog)?.columns {
                    let index = self
                        .order
                        .iter()
                        .position(|s| s.column == *attr)
                        .ok_or(TableError::Catalog)?;
                    key.push(
                        tuple
                            .get(index)
                            .cloned()
                            .flatten()
                            .ok_or(TableError::Catalog)?,
                    );
                }
                let raw: u32 = xmin.parse().map_err(|_| TableError::Catalog)?;
                next_safe_xmin_cycle(raw, xmax, oldest).map(|next| RowIdentity {
                    version: Arc::new(RowVersion {
                        relation_oid: table.oid,
                        table_oid,
                        xmin,
                        next_xmin_cycle: next.to_string(),
                        key,
                    }),
                    source: Arc::clone(&source),
                })
            } else {
                None
            };
            rows.push(TableRow {
                values: data,
                identity,
                source: Arc::clone(&source),
            });
            tuples.push(tuple);
        }
        Ok(Fetched {
            rows,
            tuples,
            has_more,
        })
    }
}

pub(crate) fn next_safe_xmin_cycle(
    xmin: u32,
    snapshot_xmax: u64,
    oldest_running: Option<u64>,
) -> Option<u64> {
    let cycle = 1_u64 << 32;
    let epoch = snapshot_xmax & !(cycle - 1);
    let mut next = epoch | u64::from(xmin);
    if next < snapshot_xmax {
        next = next.checked_add(cycle)?;
    }
    if let Some(last) = next.checked_sub(cycle)
        && last >= cycle
        && oldest_running.is_some_and(|oldest| oldest <= last)
    {
        return None;
    }
    (snapshot_xmax.checked_add(cycle / 2)? < next).then_some(next)
}

/// Rows after `values` in the order of `terms` (at or after them when `inclusive`). NULL
/// equality in the prefix is deliberate. A NULL at a NULLS LAST position has no greater
/// value. Reversed terms give the rows before `values` in the original order.
fn seek(
    terms: &[Term],
    values: &[Option<String>],
    inclusive: bool,
    parameters: &mut Vec<String>,
) -> String {
    // The common PK path is one B-tree range condition. A disjunction of key
    // prefixes can make PostgreSQL rescan earlier pages of a million-row table.
    if let Some(first) = terms.first()
        && terms.iter().zip(values).all(|(term, value)| {
            term.sort.descending == first.sort.descending && value.is_some() && !term.nullable
        })
    {
        let mut columns = Vec::new();
        let mut bounds = Vec::new();
        for (term, value) in terms.iter().zip(values) {
            columns.push(term.expr.clone());
            parameters.push(value.clone().unwrap_or_default());
            bounds.push(term.bind(parameters.len()));
        }
        let op = match (first.sort.descending, inclusive) {
            (false, false) => ">",
            (false, true) => ">=",
            (true, false) => "<",
            (true, true) => "<=",
        };
        return format!(
            "ROW({}) OPERATOR(pg_catalog.{op}) ROW({})",
            columns.join(", "),
            bounds.join(", ")
        );
    }
    let mut arms = Vec::new();
    let mut prefix: Vec<String> = Vec::new();
    for (term, value) in terms.iter().zip(values) {
        let expr = &term.expr;
        let (later, equal) = if let Some(text) = value {
            parameters.push(text.clone());
            let param = term.bind(parameters.len());
            let op = if term.sort.descending { "<" } else { ">" };
            let strictly = format!("{expr} OPERATOR(pg_catalog.{op}) {param}");
            let later = if term.sort.nulls_first {
                strictly
            } else {
                format!("({strictly} OR {expr} IS NULL)")
            };
            (
                Some(later),
                format!("{expr} OPERATOR(pg_catalog.=) {param}"),
            )
        } else {
            (
                term.sort.nulls_first.then(|| format!("{expr} IS NOT NULL")),
                format!("{expr} IS NULL"),
            )
        };
        if let Some(condition) = later {
            let mut arm = prefix.clone();
            arm.push(condition);
            arms.push(format!("({})", arm.join(" AND ")));
        }
        prefix.push(equal);
    }
    if inclusive && !prefix.is_empty() {
        arms.push(format!("({})", prefix.join(" AND ")));
    }
    if arms.is_empty() {
        "FALSE".into()
    } else {
        format!("({})", arms.join(" OR "))
    }
}

pub(super) fn parameter_text(
    column: &TableColumn,
    value: &Value,
    remaining: usize,
) -> Result<String, TableError> {
    let text: &str = match (column.type_oid, value) {
        (_, Value::Text(s)) => s,
        (16, Value::Bool(b)) => {
            if *b {
                "true"
            } else {
                "false"
            }
        }
        (20 | 21 | 23, Value::Int64(s))
        | (26, Value::UInt64(s))
        | (1700, Value::Decimal(s))
        | (700 | 701, Value::Float(s))
        | (2950, Value::Uuid(s))
        | (1082 | 1083 | 1114 | 1184, Value::Temporal(s)) => s,
        (17, Value::Bytes(bytes)) => {
            if bytes.len().saturating_mul(2).saturating_add(2) > remaining {
                return Err(TableError::QueryLimit);
            }
            let mut encoded = String::from("\\x");
            for byte in bytes {
                write!(encoded, "{byte:02x}").expect("String write");
            }
            return Ok(encoded);
        }
        _ => return Err(TableError::InvalidInput),
    };
    if text.len() > remaining {
        return Err(TableError::QueryLimit);
    }
    if text.contains('\0') || (column.type_oid == 19 && text.len() > 63) {
        return Err(TableError::InvalidInput);
    }
    Ok(text.to_owned())
}

/// Statistics scaled to the relation's current size, as the planner does. None when
/// the table was analyzed while empty and has grown since: `reltuples` is then 0 for
/// a table that holds rows, and PostgreSQL's planner does not trust it either.
fn scaled_estimate(reltuples: f64, relpages: u64, blocks: u64) -> Option<u64> {
    if reltuples < 0.0 || (relpages == 0 && blocks > 0) {
        return None;
    }
    let rows = if relpages > 0 && blocks > 0 {
        reltuples / relpages as f64 * blocks as f64
    } else {
        reltuples
    };
    Some(rows.round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_estimate_needs_statistics_that_describe_the_current_table() {
        // Never analyzed.
        assert_eq!(scaled_estimate(-1.0, 0, 10), None);
        // Analyzed while empty, then filled: no estimate rather than "about 0 rows".
        assert_eq!(scaled_estimate(0.0, 0, 6_000), None);
        // Analyzed while empty and still empty.
        assert_eq!(scaled_estimate(0.0, 0, 0), Some(0));
        // Scaled to the current size.
        assert_eq!(scaled_estimate(1_000.0, 10, 20), Some(2_000));
        // A partitioned table has no blocks of its own.
        assert_eq!(scaled_estimate(5_000.0, 0, 0), Some(5_000));
    }

    #[cfg(feature = "fixtures")]
    #[tokio::test]
    #[ignore = "requires the DataStratum loopback PostgreSQL fixture"]
    async fn prepared_marker_rejects_empty_lookalike_relations_before_dispatch() {
        use std::env;
        let mut config = crate::Config::new();
        config
            .host(env::var("PGHOST").unwrap())
            .port(env::var("PGPORT").unwrap().parse().unwrap())
            .dbname(env::var("PGDATABASE").unwrap())
            .user(env::var("PGUSER").unwrap())
            .password(env::var("PGPASSWORD").unwrap());
        let mut session = Session::connect_loopback_fixture(config).await.unwrap();
        for name in ["marker_expected", "marker_substitute"] {
            super::super::command(
                &mut session,
                &format!("CREATE TEMP TABLE {name}(visible int, private text)"),
            )
            .await
            .unwrap();
            super::super::command(
                &mut session,
                &format!("GRANT SELECT(visible) ON {name} TO ds_reader"),
            )
            .await
            .unwrap();
        }
        let rows = super::super::catalog_rows(
            &mut session,
            "SELECT pg_catalog.pg_my_temp_schema()::pg_catalog.regnamespace::pg_catalog.text",
            &[],
            1,
        )
        .await
        .unwrap();
        let Value::Text(schema) = &rows[0][0] else {
            panic!("fixture temp schema");
        };
        for partial in [false, true] {
            if partial {
                super::super::command(&mut session, "SET ROLE ds_reader")
                    .await
                    .unwrap();
            }
            let t = Table::describe(&mut session, schema, "marker_expected")
                .await
                .unwrap();
            let q = TableQuery::default();
            let mut plan = ReadPlan::build(
                &t,
                &q,
                &Position::Start,
                ReadMode::Browse,
                Paging::Offset,
                None,
                q.limit,
            )
            .unwrap();
            // Force the query-planning point *after* the catalog check to
            // resolve the same-shaped empty substitute. No row can carry an OID.
            plan.sql = plan.sql.replace("marker_expected", "marker_substitute");
            let mut read = ReadTransaction::begin(&mut session).await.unwrap();
            assert!(matches!(
                plan.fetch(&t, read.session, None).await,
                Err(TableError::Changed)
            ));
            read.finish(Ok(())).await.unwrap();
        }
        session.close().await.unwrap();
    }

    #[test]
    fn xmin_cycle_rejects_nearby_reuse_and_numeric_overflow() {
        let cycle = 1_u64 << 32;
        assert_eq!(next_safe_xmin_cycle(8, 9, Some(7)), Some(cycle + 8));
        assert_eq!(
            next_safe_xmin_cycle(8, cycle + 9, None),
            Some(2 * cycle + 8)
        );
        assert_eq!(next_safe_xmin_cycle(8, cycle + 9, Some(cycle + 5)), None);
        assert_eq!(
            next_safe_xmin_cycle(8, cycle + 9, Some(cycle + 9)),
            Some(2 * cycle + 8)
        );
        assert_eq!(next_safe_xmin_cycle(8, cycle + 7, None), None);
        assert_eq!(next_safe_xmin_cycle(8, cycle + 8, None), None);
        assert_eq!(next_safe_xmin_cycle(1, u64::MAX, None), None);
    }
}
