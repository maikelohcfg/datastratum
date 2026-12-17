//! Capture only role-visible PostgreSQL schema metadata on a dedicated session.
mod canonical;
mod catalog;
pub(crate) use catalog::SETTINGS;

pub use canonical::fingerprint;

use crate::{Error, Session, TransactionStatus, table::quote};
use datastratum_core::{
    SnapshotColumn, SnapshotContent, SnapshotCoverage, SnapshotIndex, SnapshotKey, SnapshotKeyKind,
    SnapshotTable,
};
use futures_util::TryStreamExt;
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap},
    time::Duration,
};
use tokio_postgres::{Client, Row};

pub const TABLE_LIMIT: usize = 500;
pub const ENTRY_LIMIT: usize = 10_000;
pub const BYTE_LIMIT: usize = 8 * 1024 * 1024;
pub const FIELD_LIMIT: i32 = 64 * 1024;

#[derive(Debug)]
pub struct CapturedSchema {
    pub database: String,
    pub role: String,
    pub server: String,
    pub server_version: String,
    pub database_oid: u32,
    pub schema_oid: u32,
    pub content: SnapshotContent,
    pub fingerprint: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error("The selected schema is unavailable to this role.")]
    Unavailable,
    #[error("The schema exceeds a snapshot metadata limit.")]
    Limit,
    #[error("The schema or its visibility changed during capture.")]
    Changed,
    #[error("Snapshot capture requires a dedicated idle PostgreSQL session.")]
    Busy,
    #[error("The PostgreSQL schema capture timed out.")]
    Timeout,
    #[error(transparent)]
    Database(#[from] Error),
}

impl SnapshotError {
    pub fn sqlstate(&self) -> Option<&str> {
        match self {
            Self::Database(Error::Database { sqlstate, .. }) => Some(sqlstate),
            _ => None,
        }
    }
}

impl From<tokio_postgres::Error> for SnapshotError {
    fn from(err: tokio_postgres::Error) -> Self {
        Self::Database(Error::native(err, true))
    }
}

struct Dedicated<'a> {
    session: &'a mut Session,
    finished: bool,
}

impl Drop for Dedicated<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.session.retire();
        }
    }
}

pub struct CatalogOrigin {
    pub database_oid: u32,
    pub role: String,
    pub server: String,
}

/// Read provenance on the original Explorer session only when a capture is requested.
pub async fn catalog_origin(session: &mut Session) -> Result<CatalogOrigin, Error> {
    let sql = "SELECT current_user::pg_catalog.text,
        CASE WHEN pg_catalog.inet_server_addr() IS NULL THEN 'local socket' ELSE pg_catalog.format('[%s]:%s', pg_catalog.host(pg_catalog.inet_server_addr()), pg_catalog.inet_server_port()) END,
        d.oid::pg_catalog.int8 FROM pg_catalog.pg_database d
        WHERE d.datname OPERATOR(pg_catalog.=) pg_catalog.current_database()";
    let mut origin = None;
    session
        .operation()?
        .run(sql, &[], crate::PageLimits::default(), |event| {
            if let crate::Event::Page(page) = event
                && let [row] = page.rows.as_slice()
                && let [
                    datastratum_core::Value::Text(role),
                    datastratum_core::Value::Text(server),
                    datastratum_core::Value::Int64(oid),
                ] = row.as_slice()
                && let Ok(database_oid) = oid.parse()
            {
                origin = Some(CatalogOrigin {
                    database_oid,
                    role: role.clone(),
                    server: server.clone(),
                });
            }
            std::future::ready(Ok(()))
        })
        .await?;
    origin.ok_or(Error::InvalidValue("snapshot origin".into()))
}

/// Read one keyset page directly from the Explorer catalog session, including
/// visible empty schemas. The last of 41 names is the lookahead for a 40-row page.
pub async fn schemas(session: &mut Session, after: Option<&str>) -> Result<Vec<String>, Error> {
    if after.is_some_and(|n| n.len() > 63 || n.contains('\0')) {
        return Err(Error::InvalidValue("schema cursor".into()));
    }
    let sql = r#"SELECT n.nspname::pg_catalog.text FROM pg_catalog.pg_namespace n
        WHERE pg_catalog.has_schema_privilege(n.oid,'USAGE')
          AND NOT pg_catalog.starts_with(n.nspname::pg_catalog.text,'pg_')
          AND n.nspname::pg_catalog.text OPERATOR(pg_catalog.<>) 'information_schema'::pg_catalog.text
          AND ($1::pg_catalog.text IS NULL OR n.nspname::pg_catalog.text COLLATE pg_catalog."C" OPERATOR(pg_catalog.>) $1)
        ORDER BY n.nspname::pg_catalog.text COLLATE pg_catalog."C" LIMIT 41"#;
    let mut names = Vec::new();
    session
        .operation()?
        .run(sql, &[&after], crate::PageLimits::default(), |event| {
            if let crate::Event::Page(page) = event {
                for row in page.rows {
                    match row.as_slice() {
                        [datastratum_core::Value::Text(name)] => names.push(name.clone()),
                        _ => {
                            return std::future::ready(Err(Error::InvalidValue(
                                "schema list".into(),
                            )));
                        }
                    }
                }
            }
            std::future::ready(Ok(()))
        })
        .await?;
    Ok(names)
}

/// On cancellation or any incomplete read the dedicated connection is retired.
/// A successful capture leaves the caller's session idle and settings restored.
pub async fn capture(session: &mut Session, schema: &str) -> Result<CapturedSchema, SnapshotError> {
    if schema.is_empty() || schema.len() > 63 || schema.contains('\0') {
        return Err(SnapshotError::Unavailable);
    }
    match session.transaction_status() {
        TransactionStatus::Idle => (),
        TransactionStatus::Unknown => return Err(Error::SessionClosed.into()),
        _ => return Err(SnapshotError::Busy),
    }
    let mut guard = Dedicated {
        session,
        finished: false,
    };
    let client = guard.session.client.as_ref().ok_or(Error::SessionClosed)?;
    let result = tokio::time::timeout(Duration::from_secs(40), read(client, schema))
        .await
        .map_err(|_| SnapshotError::Timeout)??;
    if guard.session.transaction_status() != TransactionStatus::Idle {
        return Err(SnapshotError::Changed);
    }
    guard.finished = true;
    Ok(result)
}

#[derive(Debug, PartialEq, Eq)]
struct Origin {
    database: String,
    role: String,
    server: String,
    server_version: String,
    database_oid: u32,
    schema_oid: u32,
    limited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Relation {
    oid: u32,
    schema: String,
    name: String,
}

impl Relation {
    fn read(row: Row) -> Result<Self, SnapshotError> {
        Ok(Self {
            oid: row.try_get(0)?,
            schema: row.try_get(1)?,
            name: row.try_get(2)?,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Scope {
    origin: Origin,
    tables: Vec<Relation>,
    references: Vec<Relation>,
}

impl Scope {
    pub(crate) fn origin_matches(
        &self,
        database: &str,
        role: &str,
        server: &str,
        database_oid: u32,
        schema_oid: Option<u32>,
    ) -> bool {
        self.origin.database == database
            && self.origin.role == role
            && self.origin.server == server
            && self.origin.database_oid == database_oid
            && schema_oid.is_none_or(|id| id == self.origin.schema_oid)
    }

    async fn inspect(client: &Client, schema: &str) -> Result<Self, SnapshotError> {
        let row = client
            .query_opt(catalog::ORIGIN, &[&schema])
            .await?
            .ok_or(SnapshotError::Unavailable)?;
        let origin = Origin {
            database: row.try_get(0)?,
            role: row.try_get(1)?,
            server: row.try_get(2)?,
            database_oid: row.try_get(3)?,
            schema_oid: row.try_get(4)?,
            limited: row.try_get(5)?,
            server_version: row.try_get(6)?,
        };
        let tables = client
            .query(catalog::TABLES, &[&origin.schema_oid])
            .await?
            .into_iter()
            .map(Relation::read)
            .collect::<Result<Vec<_>, _>>()?;
        if tables.len() > TABLE_LIMIT {
            return Err(SnapshotError::Limit);
        }
        let ids: Vec<_> = tables.iter().map(|r| r.oid).collect();
        let references = client
            .query(catalog::TARGETS, &[&ids])
            .await?
            .into_iter()
            .map(Relation::read)
            .collect::<Result<Vec<_>, _>>()?;
        if references.len() > ENTRY_LIMIT {
            return Err(SnapshotError::Limit);
        }
        Ok(Self {
            origin,
            tables,
            references,
        })
    }

    async fn lock(&self, client: &Client) -> Result<(), SnapshotError> {
        // ONLY avoids acquiring locks on inheritance children outside the grant.
        // NOWAIT rejects a concurrent exclusive DDL lock without reading through it.
        let names: BTreeSet<_> = self
            .tables
            .iter()
            .chain(&self.references)
            .map(|r| format!("ONLY {}.{}", quote(&r.schema), quote(&r.name)))
            .collect();
        if !names.is_empty() {
            let sql = format!(
                "LOCK TABLE {} IN ACCESS SHARE MODE NOWAIT",
                names.into_iter().collect::<Vec<_>>().join(", ")
            );
            client.batch_execute(&sql).await?;
        }
        Ok(())
    }
}

async fn begin(client: &Client) -> Result<(), SnapshotError> {
    client
        .batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    client.batch_execute(catalog::SETTINGS).await?;
    Ok(())
}

pub(crate) async fn discover(client: &Client, schema: &str) -> Result<Scope, SnapshotError> {
    // Discover lock targets first. An open repeatable-read snapshot acquired
    // before concurrent DDL commits can disagree with PostgreSQL's native
    // deparsers, which also consult current relation caches. The preflight
    // supplies names only and never contributes definitions to the capture.
    begin(client).await?;
    let planned = Scope::inspect(client, schema).await?;
    client.batch_execute("ROLLBACK").await?;
    Ok(planned)
}

async fn read(client: &Client, schema: &str) -> Result<CapturedSchema, SnapshotError> {
    let planned = discover(client, schema).await?;
    begin(client).await?;
    let capture = locked_content(client, schema, planned).await?;
    client.batch_execute("ROLLBACK").await?;
    Ok(capture)
}

/// The caller has started a repeatable-read transaction and has acquired any
/// stronger operation-specific locks before reading its first catalog snapshot.
pub(crate) async fn locked_content(
    client: &Client,
    schema: &str,
    planned: Scope,
) -> Result<CapturedSchema, SnapshotError> {
    planned.lock(client).await?;
    let scope = Scope::inspect(client, schema).await?;
    if planned != scope {
        return Err(SnapshotError::Changed);
    }
    let mut content = SnapshotContent {
        format_version: 1,
        schema: schema.to_owned(),
        coverage: if scope.origin.limited {
            SnapshotCoverage::Limited
        } else {
            SnapshotCoverage::CapturedScope
        },
        tables: scope
            .tables
            .iter()
            .map(|r| SnapshotTable {
                name: r.name.clone(),
                columns: vec![],
                keys: vec![],
                indexes: vec![],
            })
            .collect(),
        table_constraints: true,
    };
    let ids: Vec<_> = scope.tables.iter().map(|r| r.oid).collect();
    let reference_ids: Vec<_> = scope.references.iter().map(|r| r.oid).collect();
    let positions: HashMap<_, _> = ids.iter().enumerate().map(|(i, oid)| (*oid, i)).collect();
    let mut budget = Budget {
        entries: 0,
        bytes: json_len(&content)?,
    };
    for section in [Section::Columns, Section::Keys, Section::Indexes] {
        let limit = (ENTRY_LIMIT - budget.entries + 1) as i64;
        let params: [&(dyn tokio_postgres::types::ToSql + Sync); 4] =
            [&ids, &limit, &FIELD_LIMIT, &reference_ids];
        let count = if matches!(section, Section::Keys) {
            4
        } else {
            3
        };
        let stream = client
            .query_raw(section.sql(), params[..count].iter().copied())
            .await?;
        tokio::pin!(stream);
        while let Some(row) = stream.try_next().await? {
            let pos = positions
                .get(&row.try_get::<_, u32>(0)?)
                .ok_or(SnapshotError::Changed)?;
            if section.add(&mut content.tables[*pos], row, &mut budget)? {
                content.coverage = SnapshotCoverage::Limited;
            }
        }
    }
    // Role grants can change concurrently without an access-exclusive relation lock.
    if Scope::inspect(client, schema).await? != scope {
        return Err(SnapshotError::Changed);
    }
    let fingerprint = canonical::fingerprint(&content)?;
    Ok(CapturedSchema {
        database: scope.origin.database,
        role: scope.origin.role,
        server: scope.origin.server,
        server_version: scope.origin.server_version,
        database_oid: scope.origin.database_oid,
        schema_oid: scope.origin.schema_oid,
        content,
        fingerprint,
    })
}

fn json_len(value: &impl Serialize) -> Result<usize, SnapshotError> {
    serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .map_err(|_| SnapshotError::Changed)
}
struct Budget {
    entries: usize,
    bytes: usize,
}
impl Budget {
    fn add<T: Serialize>(&mut self, items: &mut Vec<T>, item: T) -> Result<(), SnapshotError> {
        self.entries += 1;
        self.bytes += json_len(&item)? + usize::from(!items.is_empty());
        if self.entries > ENTRY_LIMIT || self.bytes > BYTE_LIMIT {
            return Err(SnapshotError::Limit);
        }
        items.push(item);
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Section {
    Columns,
    Keys,
    Indexes,
}
impl Section {
    fn sql(self) -> &'static str {
        match self {
            Self::Columns => catalog::COLUMNS,
            Self::Keys => catalog::KEYS,
            Self::Indexes => catalog::INDEXES,
        }
    }
    fn add(
        self,
        t: &mut SnapshotTable,
        r: Row,
        budget: &mut Budget,
    ) -> Result<bool, SnapshotError> {
        let name = r.try_get(1)?;
        match self {
            Self::Columns => {
                if r.try_get::<_, bool>(5)? {
                    return Err(SnapshotError::Limit);
                }
                let column = SnapshotColumn {
                    name,
                    native_type: r.try_get(2)?,
                    nullable: r.try_get(3)?,
                    default_expression: r.try_get(4)?,
                };
                budget.add(&mut t.columns, column)?;
            }
            Self::Keys => {
                if r.try_get::<_, bool>(4)? {
                    return Err(SnapshotError::Limit);
                }
                let kind = match r.try_get::<_, &str>(2)? {
                    "p" => SnapshotKeyKind::Primary,
                    "f" => SnapshotKeyKind::Foreign,
                    "c" => SnapshotKeyKind::Check,
                    "n" => SnapshotKeyKind::NotNull,
                    "u" => SnapshotKeyKind::Unique,
                    "x" => SnapshotKeyKind::Exclusion,
                    _ => return Err(SnapshotError::Changed),
                };
                let definition: Option<String> = r.try_get(3)?;
                if definition.is_none() && r.try_get::<_, bool>(5)? {
                    return Err(SnapshotError::Changed);
                }
                let restricted = definition.is_none();
                budget.add(
                    &mut t.keys,
                    SnapshotKey {
                        name,
                        kind,
                        definition,
                    },
                )?;
                return Ok(restricted);
            }
            Self::Indexes => {
                if !r.try_get::<_, bool>(3)? {
                    return Err(SnapshotError::Changed);
                }
                let definition = r
                    .try_get::<_, Option<String>>(2)?
                    .ok_or(SnapshotError::Limit)?;
                budget.add(
                    &mut t.indexes,
                    SnapshotIndex {
                        name,
                        definition,
                        replica_identity: r.try_get::<_, bool>(4)?.then_some(true),
                    },
                )?;
            }
        }
        Ok(false)
    }
}

/// Portable capture used by CLI and scheduled jobs. It contains schema metadata only.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortableCapture {
    pub format_version: u32,
    pub fingerprint: String,
    pub content: SnapshotContent,
}

impl From<CapturedSchema> for PortableCapture {
    fn from(schema: CapturedSchema) -> Self {
        Self {
            format_version: 1,
            fingerprint: schema.fingerprint,
            content: schema.content,
        }
    }
}

impl PortableCapture {
    pub fn verify(&self) -> Result<(), SnapshotError> {
        if self.format_version != 1
            || self.content.format_version != 1
            || self.content.tables.len() > TABLE_LIMIT
            || self
                .content
                .tables
                .iter()
                .map(|t| t.columns.len() + t.indexes.len() + t.keys.len())
                .sum::<usize>()
                > ENTRY_LIMIT
            || fingerprint(&self.content)? != self.fingerprint
        {
            return Err(SnapshotError::Changed);
        }
        Ok(())
    }
}
