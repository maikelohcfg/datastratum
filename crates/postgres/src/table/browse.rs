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
const MAX_OFFSET: usize = 500_000;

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
    /// More rows were observed, including when the browsing limit was reached.
    pub has_more: bool,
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
        self.page_window(session, query, after, None, query.limit)
            .await
    }

    pub async fn page_window(
        &self,
        session: &mut Session,
        query: &TableQuery,
        after: Option<&PageCursor>,
        seek: Option<usize>,
        remaining: u16,
    ) -> Result<TablePage, TableError> {
        if !self.belongs_to(session) {
            return Err(TableError::WrongSession);
        }
        if after.is_some_and(|cursor| cursor.source.as_ref() != self || cursor.query != *query) {
            return Err(TableError::StaleHandle);
        }
        let plan = ReadPlan::build(self, query, after, ReadMode::Browse, seek, remaining)?;
        let mut read = ReadTransaction::begin(session).await?;
        let result = async {
            self.verify_locked(read.session).await?;
            plan.fetch(self, read.session, query).await
        }
        .await;
        read.finish(result).await
    }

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
        let plan = ReadPlan::build(self, query, None, ReadMode::Count, None, query.limit)?;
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
                    &plan.sql, &parameters, PageLimits::new(1, 1024)?, Duration::from_secs(25),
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
                        if stop.wait_for(|stopped| *stopped).await.is_err() {
                            std::future::pending::<()>().await;
                        }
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
            ReadPlan::build(self, &query, None, ReadMode::Lookup, None, query.limit)?,
            ReadTransaction::begin(session).await?,
        );
        let result = async {
            self.verify_locked(read.session).await?;
            let mut page = plan.fetch(self, read.session, &query).await?;
            if page.has_more {
                return Err(TableError::Changed);
            }
            Ok(page.rows.pop())
        }
        .await;
        read.finish(result).await
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum ReadMode {
    Browse,
    Lookup,
    Export,
    Count,
}

pub(super) struct ReadPlan {
    pub(super) sql: String,
    pub(super) parameters: Vec<String>,
    order: Vec<TableSort>,
    pub(super) marker: usize,
    offset: usize,
    limit: u16,
}

impl ReadPlan {
    pub(super) fn export(table: &Table, query: &TableQuery) -> Result<Self, TableError> {
        Self::build(table, query, None, ReadMode::Export, None, query.limit)
    }

    fn build(
        table: &Table,
        query: &TableQuery,
        after: Option<&PageCursor>,
        mode: ReadMode,
        seek_offset: Option<usize>,
        limit: u16,
    ) -> Result<Self, TableError> {
        if (mode != ReadMode::Export
            && (!(1..=MAX_ROWS).contains(&query.limit) || !(1..=query.limit).contains(&limit)))
            || query.filters.len() > 32
            || query.order.len() > 8
        {
            return Err(TableError::QueryLimit);
        }
        if seek_offset
            .is_some_and(|offset| offset > MAX_OFFSET || table.key.is_none() || after.is_some())
        {
            return Err(TableError::Unsupported);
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
                for sort in &order {
                    let c = table.column(sort.column).ok_or(TableError::Catalog)?;
                    projection.push(format!("ds.{}::pg_catalog.text", c.quoted_name()));
                }
            }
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
        if mode != ReadMode::Export && table.mutable_relation() {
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
        let offset = match after.map(|cursor| &cursor.position) {
            Some(PagePosition::Key(values))
                if table.key.is_some() && values.len() == order.len() =>
            {
                predicates.push(seek(table, &order, values, &mut parameters)?);
                0
            }
            Some(PagePosition::Offset(offset)) if table.key.is_none() && *offset <= MAX_OFFSET => {
                *offset
            }
            Some(_) => return Err(TableError::StaleHandle),
            None => seek_offset.unwrap_or(0),
        };
        let mut sql = format!(
            "SELECT {} FROM {} AS ds",
            if mode == ReadMode::Count {
                "pg_catalog.count(*)".into()
            } else {
                projection.join(", ")
            },
            table.qualified_name()
        );
        if !predicates.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&predicates.join(" AND "));
        }
        if mode != ReadMode::Count && !order.is_empty() {
            let mut clauses = Vec::new();
            for sort in &order {
                let column = table.column(sort.column).ok_or(TableError::Unsupported)?;
                clauses.push(format!(
                    "ds.{} {} NULLS {}",
                    column.quoted_name(),
                    if sort.descending { "DESC" } else { "ASC" },
                    if sort.nulls_first { "FIRST" } else { "LAST" }
                ));
            }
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
            marker,
            offset,
            limit,
        })
    }

    async fn fetch(
        &self,
        table: &Table,
        session: &mut Session,
        query: &TableQuery,
    ) -> Result<TablePage, TableError> {
        let redacted: Vec<_> = self.parameters.iter().map(|p| BoundText(p)).collect();
        let params: Vec<&(dyn ToSql + Sync)> = redacted.iter().map(|p| p as _).collect();
        let mut raw = Vec::new();
        let mut has_more = false;
        let mut seen_page = false;
        // Retain only one byte-bounded native page. An extra result row (including
        // one on a second native page) proves a continuation actually exists.
        session
            .operation()?
            .expect_relation(table.oid, self.marker, table.row_type_oid)
            .run(
                &self.sql,
                &params,
                PageLimits::new(usize::from(self.limit), MAX_BYTES)?,
                |event| {
                    if let Event::Page(page) = event {
                        if seen_page {
                            has_more = true;
                        } else {
                            raw = page.rows;
                            seen_page = true;
                        }
                    }
                    ready(Ok(()))
                },
            )
            .await
            .map_err(|error| match error {
                crate::Error::ResultShapeChanged => TableError::Changed,
                other => other.into(),
            })?;
        let source = Arc::new(table.clone());
        let width = table.visible_columns().count();
        let mut rows = Vec::with_capacity(raw.len());
        let mut after = Vec::new();
        for mut data in raw {
            if data.pop() != Some(Value::Null) {
                return Err(TableError::Catalog);
            }
            let key_width = if table.key.is_some() {
                self.order.len()
            } else {
                0
            };
            let version_width = if table.mutable_relation() { 4 } else { 0 };
            if data.len() != width + key_width + version_width {
                return Err(TableError::Catalog);
            }
            let suffix = data.split_off(width);
            let mut tail = suffix.into_iter();
            after.clear();
            for _ in 0..key_width {
                after.push(match tail.next() {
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
                    key.push(after[index].clone().ok_or(TableError::Catalog)?);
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
        }
        let position = if !has_more || rows.is_empty() {
            None
        } else if table.key.is_some() {
            Some(PagePosition::Key(after))
        } else {
            let next = self.offset + rows.len();
            (next <= MAX_OFFSET).then_some(PagePosition::Offset(next))
        };
        let next = position.map(|position| PageCursor {
            source,
            query: query.clone(),
            position,
        });
        Ok(TablePage {
            rows,
            next,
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

/// Strictly after the last row in lexicographic order. NULL equality in the
/// prefix is deliberate. A NULL at a NULLS LAST position has no greater value.
fn seek(
    table: &Table,
    order: &[TableSort],
    values: &[Option<String>],
    parameters: &mut Vec<String>,
) -> Result<String, TableError> {
    // The common PK path is one B-tree range condition. A disjunction of key
    // prefixes can make PostgreSQL rescan earlier pages of a million-row table.
    if let Some(first) = order.first()
        && order.iter().zip(values).all(|(sort, v)| {
            sort.descending == first.descending
                && v.is_some()
                && table.column(sort.column).is_some_and(|c| !c.nullable)
        })
    {
        let mut columns = Vec::new();
        let mut bounds = Vec::new();
        for (sort, value) in order.iter().zip(values) {
            let c = table.column(sort.column).ok_or(TableError::Catalog)?;
            columns.push(format!("ds.{}", c.quoted_name()));
            parameters.push(value.clone().ok_or(TableError::Catalog)?);
            bounds.push(c.bind_text(parameters.len()));
        }
        let op = if first.descending { "<" } else { ">" };
        return Ok(format!(
            "ROW({}) OPERATOR(pg_catalog.{op}) ROW({})",
            columns.join(", "),
            bounds.join(", ")
        ));
    }
    let mut arms = Vec::new();
    let mut prefix: Vec<String> = Vec::new();
    for (sort, value) in order.iter().zip(values) {
        let c = table.column(sort.column).ok_or(TableError::Catalog)?;
        let expr = format!("ds.{}", c.quoted_name());
        let (later, equal) = if let Some(text) = value {
            parameters.push(text.clone());
            let param = c.bind_text(parameters.len());
            let op = if sort.descending { "<" } else { ">" };
            let strictly = format!("{expr} OPERATOR(pg_catalog.{op}) {param}");
            let later = if sort.nulls_first {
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
                sort.nulls_first.then(|| format!("{expr} IS NOT NULL")),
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
    if arms.is_empty() {
        Ok("FALSE".into())
    } else {
        Ok(format!("({})", arms.join(" OR ")))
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

#[cfg(test)]
mod tests {
    use super::*;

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
            let mut plan = ReadPlan::build(&t, &q, None, ReadMode::Browse, None, q.limit).unwrap();
            // Force the query-planning point *after* the catalog check to
            // resolve the same-shaped empty substitute. No row can carry an OID.
            plan.sql = plan.sql.replace("marker_expected", "marker_substitute");
            let mut read = ReadTransaction::begin(&mut session).await.unwrap();
            assert!(matches!(
                plan.fetch(&t, read.session, &q).await,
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
