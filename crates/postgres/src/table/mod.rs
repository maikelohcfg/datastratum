//! Native table descriptors and bounded reads on one dedicated PostgreSQL session.

mod browse;
mod builder;
mod catalog;
pub mod changes;
mod export;
pub mod import;
mod movement;

pub(crate) use browse::next_safe_xmin_cycle;
pub use browse::{
    ForeignTarget, PageCursor, PageRequest, Paging, RowIdentity, RowVersion, TablePage, TableRow,
    VerificationKey,
};
pub use builder::{BuilderCatalog, BuilderError};
pub use movement::{MovementIdentity, START_IDENTITY, SYSTEM_IDENTITY, UpdateReference};

use std::fmt;
use std::future::ready;
use std::sync::{Arc, Weak};

use datastratum_core::Row;
use thiserror::Error;

use crate::{Event, PageLimits, Session, ToSql, TransactionStatus, transport::WireState};

#[derive(Debug, Error)]
pub enum TableError {
    #[error(transparent)]
    Native(#[from] crate::Error),
    #[error("the relation is unavailable to this database role")]
    Unavailable,
    #[error("the relation or its effective privileges changed; reopen the table")]
    Changed,
    #[error("this table handle belongs to a different database session")]
    WrongSession,
    #[error("the table browser requires an idle, dedicated database session")]
    Busy,
    #[error("this database role has no selectable columns on the relation")]
    NoSelectableColumns,
    #[error("the relation's catalog metadata exceeds the supported bound")]
    CatalogLimit,
    #[error("PostgreSQL returned an unexpected table descriptor")]
    Catalog,
    #[error("the table query exceeds the supported row, sort, filter or value limits")]
    QueryLimit,
    #[error("the column or operation is unavailable for this table query")]
    Unsupported,
    #[error("the value does not match the column's PostgreSQL type")]
    InvalidInput,
    #[error("the page or row handle does not match this table and query")]
    StaleHandle,
    #[error("the export writer did not accept the PostgreSQL result page")]
    ExportSink,
    #[error("the dedicated PostgreSQL export read stopped")]
    ExportStopped,
    #[error("PostgreSQL did not confirm that the dedicated export read stopped")]
    ExportStopUnconfirmed(#[source] Option<Box<TableError>>),
    #[error(transparent)]
    Builder(#[from] BuilderError),
}

impl TableError {
    pub fn sqlstate(&self) -> Option<&str> {
        match self {
            Self::Native(crate::Error::Database { sqlstate, .. }) => Some(sqlstate),
            Self::ExportStopUnconfirmed(Some(cause)) => cause.sqlstate(),
            _ => None,
        }
    }
}

#[derive(Clone)]
struct SessionKey(Weak<WireState>);

impl PartialEq for SessionKey {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}
impl Eq for SessionKey {}
impl fmt::Debug for SessionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("pinned PostgreSQL session")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    session: SessionKey,
    definition: Arc<TableDefinition>,
}

impl std::ops::Deref for Table {
    type Target = TableDefinition;
    fn deref(&self) -> &TableDefinition {
        &self.definition
    }
}

/// Pages, captured rows, and cursor history share a single immutable catalog
/// snapshot. A large descriptor is not copied for every retained page.
#[derive(Debug, PartialEq, Eq)]
pub struct TableDefinition {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    /// table, partitioned_table, view, materialized_view, or foreign_table.
    pub kind: String,
    pub role: String,
    /// Session defaults or PostgreSQL recovery prevent this driver from writing.
    pub read_only_connection: bool,
    pub columns: Vec<TableColumn>,
    pub key: Option<TableKey>,
    pub privileges: TablePrivileges,
    pub foreign_keys: Vec<ForeignKey>,
    pub(crate) server_address: String,
    pub(crate) server_port: i32,
    pub(crate) database_oid: u32,
    database_name: String,
    pub(crate) role_oid: u32,
    pub(crate) row_type_oid: u32,
    view_definition_digest: String,
    pub(crate) file_node: u32,
    inherited: bool,
    rules: bool,
    row_security: bool,
    force_row_security: bool,
}

/// tokio-postgres formats bound parameters at Debug. Values from a row or a
/// structured filter must not become part of that diagnostic.
struct BoundText<'a>(&'a str);

impl fmt::Debug for BoundText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BoundText([redacted])")
    }
}

impl ToSql for BoundText<'_> {
    fn to_sql(
        &self,
        ty: &tokio_postgres::types::Type,
        out: &mut bytes::BytesMut,
    ) -> Result<tokio_postgres::types::IsNull, Box<dyn std::error::Error + Send + Sync>> {
        self.0.to_sql(ty, out)
    }
    fn accepts(ty: &tokio_postgres::types::Type) -> bool {
        *ty == tokio_postgres::types::Type::TEXT
    }
    tokio_postgres::types::to_sql_checked!();
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableColumn {
    pub attnum: i16,
    pub name: String,
    pub type_oid: u32,
    pub native_type: String,
    pub nullable: bool,
    pub has_default: bool,
    pub generated: bool,
    pub identity: bool,
    pub identity_always: bool,
    pub selectable: bool,
    pub insertable: bool,
    pub updatable: bool,
    type_schema: String,
    type_name: String,
    pub is_enum: bool,
    pub enum_options: Vec<String>,
    pub(crate) type_modifier: i32,
    unmodified_type: String,
    pub(crate) collation: u32,
    default_oid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableKey {
    pub index_oid: u32,
    pub columns: Vec<i16>,
    pub primary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TablePrivileges {
    pub select: bool,
    pub insert: bool,
    pub update: bool,
    pub delete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignKey {
    pub oid: u32,
    pub name: String,
    pub target_oid: u32,
    pub target_schema: String,
    pub target_name: String,
    pub columns: Vec<ForeignKeyColumn>,
    builder_enforced: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignKeyColumn {
    pub source: i16,
    pub target: i16,
    pub target_name: String,
    pub target_type_oid: u32,
    native_equality: bool,
    // Exact catalog operator operand types; varchar compares through builtin
    // text. Both fields must also supply the same comparison collation.
    builder_equality: bool,
}

impl TableColumn {
    pub fn type_modifier(&self) -> i32 {
        self.type_modifier
    }

    pub fn quoted_name(&self) -> String {
        quote(&self.name)
    }

    /// Structured matching uses the PostgreSQL B-tree order and server text input
    /// for supported builtin and enum types.
    pub fn comparable(&self) -> bool {
        self.is_enum
            || self.type_schema == "pg_catalog"
                && matches!(
                    self.type_oid,
                    16 | 17
                        | 19
                        | 20
                        | 21
                        | 23
                        | 25
                        | 26
                        | 700
                        | 701
                        | 1042
                        | 1043
                        | 1082
                        | 1083
                        | 1114
                        | 1184
                        | 1700
                        | 2950
                )
    }

    /// Parameter is bound as text. Omitting typmod leaves length, range and
    /// assignment checks to the real destination column.
    pub fn bind_text(&self, index: usize) -> String {
        format!(
            "${index}::pg_catalog.text::{}.{}",
            quote(&self.type_schema),
            quote(&self.type_name)
        )
    }
}

pub fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

impl Table {
    pub fn database_name(&self) -> &str {
        &self.database_name
    }

    /// Row-level security is enabled. Its policies can hide rows from this role.
    pub fn has_row_security(&self) -> bool {
        self.row_security
    }

    pub fn qualified_name(&self) -> String {
        format!("{}.{}", quote(&self.schema), quote(&self.name))
    }

    pub fn visible_columns(&self) -> impl Iterator<Item = &TableColumn> {
        self.columns.iter().filter(|column| column.selectable)
    }

    pub fn column(&self, attnum: i16) -> Option<&TableColumn> {
        self.columns.iter().find(|column| column.attnum == attnum)
    }

    pub fn belongs_to(&self, session: &Session) -> bool {
        self.session.0.ptr_eq(&Arc::downgrade(&session.wire))
    }

    /// The caller must also check the command/column privileges. Whole-table
    /// SELECT permits reading the system columns that authenticate a row version.
    pub fn mutable_relation(&self) -> bool {
        self.kind == "table"
            && !self.read_only_connection
            && !self.inherited
            && !self.rules
            && self.key.is_some()
            && self.privileges.select
    }

    pub async fn describe(
        session: &mut Session,
        schema: &str,
        name: &str,
    ) -> Result<Self, TableError> {
        if [schema, name]
            .iter()
            .any(|id| id.is_empty() || id.len() > 63 || id.contains('\0'))
        {
            return Err(TableError::Unavailable);
        }
        let mut read = ReadTransaction::begin(session).await?;
        let result = async {
            let initial = catalog::describe(read.session, schema, name).await?;
            initial.lock(read.session).await?;
            let locked = catalog::describe(read.session, schema, name).await?;
            if initial != locked {
                return Err(TableError::Changed);
            }
            Ok(locked)
        }
        .await;
        read.finish(result).await
    }

    /// On an existing transaction, take AccessShare through a legitimate
    /// selectable column, then re-read the catalog. DDL requiring AccessExclusive
    /// cannot swap the named target before the caller finishes the transaction.
    pub async fn verify_locked(&self, session: &mut Session) -> Result<(), TableError> {
        if !self.belongs_to(session) {
            return Err(TableError::WrongSession);
        }
        if session.transaction_status() != TransactionStatus::Active {
            return Err(TableError::Busy);
        }
        self.lock(session).await?;
        match catalog::describe(session, &self.schema, &self.name).await {
            Ok(current) if current == *self => Ok(()),
            Ok(_) | Err(TableError::Unavailable) => Err(TableError::Changed),
            Err(error) => Err(error),
        }
    }

    /// Recheck a retained descriptor (including foreign constraints) immediately
    /// before using it for navigation on its original dedicated session.
    pub async fn verify_current(&self, session: &mut Session) -> Result<(), TableError> {
        if !self.belongs_to(session) {
            return Err(TableError::WrongSession);
        }
        let mut read = ReadTransaction::begin(session).await?;
        let result = self.verify_locked(read.session).await;
        read.finish(result).await
    }

    async fn lock(&self, session: &mut Session) -> Result<(), TableError> {
        let column = self
            .visible_columns()
            .next()
            .ok_or(TableError::NoSelectableColumns)?;
        let sql = format!(
            "SELECT ds.{} FROM {} AS ds LIMIT 0",
            column.quoted_name(),
            self.qualified_name()
        );
        match command(session, &sql).await {
            Err(error)
                if matches!(
                    error.sqlstate(),
                    Some("42P01" | "42703" | "3F000" | "42809")
                ) =>
            {
                Err(TableError::Changed)
            }
            result => result,
        }
    }
}

async fn command(session: &mut Session, sql: &str) -> Result<(), TableError> {
    session
        .operation()?
        .run(sql, &[], PageLimits::default(), |_| ready(Ok(())))
        .await?;
    Ok(())
}

/// Bound catalog aggregates independently of server cardinality and encoded bytes.
async fn catalog_rows(
    session: &mut Session,
    sql: &str,
    params: &[&(dyn ToSql + Sync)],
    limit: usize,
) -> Result<Vec<Row>, TableError> {
    bounded_rows(session.operation()?, sql, params, limit).await
}

async fn bounded_rows(
    operation: crate::Operation<'_>,
    sql: &str,
    params: &[&(dyn ToSql + Sync)],
    limit: usize,
) -> Result<Vec<Row>, TableError> {
    let mut result = Vec::new();
    let mut bytes = 0;
    let mut exceeded = false;
    operation
        .run(sql, params, PageLimits::default(), |event| {
            if let Event::Page(page) = event {
                bytes += page.encoded_bytes;
                if bytes > 4 * 1024 * 1024 || result.len() + page.rows.len() > limit {
                    exceeded = true;
                } else if !exceeded {
                    result.extend(page.rows);
                }
            }
            ready(Ok(()))
        })
        .await?;
    if exceeded {
        Err(TableError::CatalogLimit)
    } else {
        Ok(result)
    }
}

struct ReadTransaction<'a> {
    session: &'a mut Session,
    armed: bool,
}

impl<'a> ReadTransaction<'a> {
    /// A Data tab read. A statement of it that is abandoned also gets a cancel request
    /// before the session settles (see `Session::settle`).
    async fn begin(session: &'a mut Session) -> Result<Self, TableError> {
        Self::start(
            session,
            "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY",
            true,
        )
        .await
    }

    /// A read that is part of an import, which never gets a cancel it does not send
    /// itself. An abandoned statement of it gets the settle only.
    async fn begin_for_import(session: &'a mut Session) -> Result<Self, TableError> {
        Self::start(
            session,
            "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY",
            false,
        )
        .await
    }

    /// The snapshot of an export or import: settle only, as for [`Self::begin_for_import`].
    async fn snapshot(session: &'a mut Session) -> Result<Self, TableError> {
        Self::start(
            session,
            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY",
            false,
        )
        .await
    }

    async fn start(
        session: &'a mut Session,
        begin: &'static str,
        cancel: bool,
    ) -> Result<Self, TableError> {
        if session.transaction_status() != TransactionStatus::Idle {
            return Err(TableError::Busy);
        }
        session.cancel_abandoned = cancel;
        let read = Self {
            session,
            armed: true,
        };
        command(read.session, begin).await?;
        let canonical = command(read.session, "SELECT pg_catalog.set_config('DateStyle','ISO,YMD',true), pg_catalog.set_config('TimeZone','UTC',true), pg_catalog.set_config('extra_float_digits','3',true), pg_catalog.set_config('bytea_output','hex',true)").await;
        if let Err(error) = canonical {
            let mut read = read;
            return read.finish(Err(error)).await;
        }
        Ok(read)
    }

    async fn finish<T>(&mut self, result: Result<T, TableError>) -> Result<T, TableError> {
        let cleanup = command(self.session, "ROLLBACK").await.and_then(|()| {
            (self.session.transaction_status() == TransactionStatus::Idle)
                .then_some(())
                .ok_or(TableError::Busy)
        });
        self.armed = cleanup.is_err();
        self.session.cancel_abandoned = false;
        // A closed connection cannot acknowledge rollback. Preserve a specific
        // primary read failure such as an oversized cell, then retire on Drop.
        result.and_then(|value| cleanup.map(|()| value))
    }
}

impl Drop for ReadTransaction<'_> {
    fn drop(&mut self) {
        // An operation abandoned inside the read has settled the session already, with
        // its cancel. Dropped between statements, nothing runs that a cancel could stop.
        if self.armed {
            self.session.retire();
        }
        self.session.cancel_abandoned = false;
    }
}
