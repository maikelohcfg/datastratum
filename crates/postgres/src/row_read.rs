//! One explicit, bounded PostgreSQL row window for the desktop's external disclosure broker.
use crate::{Session, TransactionStatus, administration, table::quote};
use serde::Serialize;
use std::time::Duration;
use tokio_postgres::Client;

mod estimate;
pub use estimate::{Estimate, estimate};

pub const ROLE: &str = "ds_mcp_reader";
const UNAVAILABLE: &str =
    "The table or its column privileges are unavailable to the restricted PostgreSQL row reader.";
const STALE: &str = "The PostgreSQL row-read target changed. Review the table again.";
const OVERSIZED: &str = "The complete row page exceeds the 4 KiB disclosure limit.";
const BEGIN: &str = "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY;
    SET LOCAL search_path TO pg_catalog, pg_temp;
    SET LOCAL statement_timeout TO '5s'; SET LOCAL lock_timeout TO '1500ms';
    SET LOCAL row_security TO off; SET LOCAL constraint_exclusion TO off";

#[derive(Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    number: i16,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Options {
    pub key: String,
    pub columns: Vec<Column>,
    identity: administration::Identity,
    schema: String,
    table: String,
    namespace: u32,
    relation: u32,
    reader: u32,
    primary_index: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Page {
    pub options: Options,
    pub result_json: String,
    pub row_count: u8,
    projection: Vec<String>,
    after: Option<i64>,
    limit: u8,
}

fn diagnostic(e: tokio_postgres::Error) -> String {
    match e.code() {
        Some(code) => format!(
            "PostgreSQL withheld the row page [SQLSTATE {}].",
            code.code()
        ),
        None => "The dedicated PostgreSQL row-read connection is unavailable.".into(),
    }
}

async fn catalog(
    c: &Client,
    identity: &administration::Identity,
    schema: &str,
    table: &str,
) -> Result<Options, String> {
    let rows = c
        .query(include_str!("row_read/columns.sql"), &[&schema, &table])
        .await
        .map_err(diagnostic)?;
    let first = rows.first().ok_or(UNAVAILABLE)?;
    if rows.len() > 1600 || !first.get::<_, bool>(8) || first.get::<_, u32>(6) != 20 {
        return Err(UNAVAILABLE.into());
    }
    Ok(Options {
        key: first.get(4),
        columns: rows
            .iter()
            .map(|r| Column {
                number: r.get(5),
                name: r.get(4),
                nullable: r.get(7),
                native_type: match r.get::<_, u32>(6) {
                    20 => "bigint",
                    16 => "boolean",
                    25 => "text",
                    _ => unreachable!("catalog restricts supported built-in type OIDs"),
                }
                .into(),
            })
            .collect(),
        identity: identity.clone(),
        schema: schema.into(),
        table: table.into(),
        namespace: first.get(0),
        relation: first.get(1),
        reader: first.get(2),
        primary_index: first.get(3),
    })
}

impl Options {
    fn project(&self, names: &[String]) -> Result<Vec<&Column>, String> {
        if !(1..=3).contains(&names.len())
            || names[0] != self.key
            || names
                .iter()
                .enumerate()
                .any(|(i, name)| names[..i].contains(name))
        {
            return Err("Choose the bigint primary key first, followed by up to two distinct permitted columns.".into());
        }
        names
            .iter()
            .map(|name| {
                self.columns
                    .iter()
                    .find(|c| &c.name == name)
                    .ok_or_else(|| UNAVAILABLE.to_owned())
            })
            .collect()
    }

    fn qualified(&self) -> String {
        format!("{}.{}", quote(&self.schema), quote(&self.table))
    }
}

async fn observe<T>(
    s: &mut Session,
    expected: &administration::Identity,
    schema: &str,
    table: &str,
    work: impl AsyncFnOnce(&Client, Options) -> Result<T, String>,
) -> Result<T, String> {
    struct Read<'a>(&'a mut Session, bool);
    impl Drop for Read<'_> {
        fn drop(&mut self) {
            if !self.1 {
                self.0.retire();
            }
        }
    }
    if s.transaction_status() != TransactionStatus::Idle
        || [schema, table]
            .iter()
            .any(|s| s.is_empty() || s.len() > 63 || s.contains('\0'))
    {
        return Err(STALE.into());
    }
    let mut guard = Read(s, false);
    let c = guard.0.client.as_ref().ok_or(STALE)?;
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        c.batch_execute(BEGIN).await.map_err(diagnostic)?;
        let result = async {
            let id = administration::current(c).await.map_err(|e| e.message)?;
            if &id != expected {
                return Err(STALE.into());
            }
            c.batch_execute("SET LOCAL ROLE ds_mcp_reader")
                .await
                .map_err(diagnostic)?;
            let scope = catalog(c, &id, schema, table).await?;
            // Parse/describe acquires a relation read lock without planning or scanning rows.
            // Inspect its origin, then reread the catalogs after the lock to reject DDL races.
            let stmt = c
                .prepare(&format!(
                    "SELECT {} FROM ONLY {}",
                    quote(&scope.key),
                    scope.qualified()
                ))
                .await
                .map_err(diagnostic)?;
            let key = &stmt.columns()[0];
            if key.table_oid() != Some(scope.relation)
                || key.column_id() != Some(scope.columns[0].number)
                || catalog(c, &id, schema, table).await? != scope
            {
                return Err(STALE.into());
            }
            work(c, scope).await
        }
        .await;
        c.batch_execute("ROLLBACK").await.map_err(diagnostic)?;
        Ok::<_, String>(result)
    })
    .await
    .map_err(|_| "The PostgreSQL row-read deadline elapsed.")??;
    guard.1 = guard.0.transaction_status() == TransactionStatus::Idle;
    if !guard.1 {
        return Err(STALE.into());
    }
    result
}

pub async fn options(
    s: &mut Session,
    expected: &administration::Identity,
    schema: &str,
    table: &str,
) -> Result<Options, String> {
    observe(s, expected, schema, table, async |_, scope| Ok(scope)).await
}

#[derive(Serialize)]
struct WireColumn<'a> {
    name: &'a str,
    #[serde(rename = "type")]
    native_type: &'a str,
}

#[derive(Serialize)]
struct Header<'a> {
    schema: &'a str,
    table: &'a str,
    columns: Vec<WireColumn<'a>>,
}

// Use explicit, generated aliases even when a selected column is named like an internal field.
// A large TOAST value never reaches the wire. At most five small, fully encoded JSON rows
// are aggregated server-side. PostgreSQL returns NULL for the entire body if either limit fails.
fn window_query(scope: &Options, selected: &[&Column]) -> String {
    let mut projections = Vec::new();
    let mut size_checks = vec!["false".to_string()];
    let mut cells = Vec::new();
    for (index, column) in selected.iter().enumerate() {
        let alias = format!("c{index}");
        projections.push(format!("{} AS {alias}", quote(&column.name)));
        if column.native_type == "text" {
            size_checks.push(format!("octet_length({alias})>4096"));
        }
        let cast = if column.native_type == "bigint" {
            "::text"
        } else {
            ""
        };
        cells.push(format!("coalesce(to_json({alias}{cast})::text,'null')"));
    }
    let key = quote(&scope.key);
    let projections = projections.join(",");
    let oversized = size_checks.join(" OR ");
    let values = cells.join(" || ',' || ");
    let relation = scope.qualified();
    format!("WITH window_rows AS MATERIALIZED (
      SELECT {projections} FROM ONLY {relation}
      WHERE ($1::bigint IS NULL OR {key} > $1) ORDER BY {key} ASC LIMIT $2::bigint
    ), encoded AS MATERIALIZED (
      SELECT c0, CASE WHEN {oversized} THEN NULL ELSE '[' || {values} || ']' END AS row_json FROM window_rows
    ), payload AS (
      SELECT $3::text || coalesce(string_agg(row_json,',' ORDER BY c0),'') || ']}}' AS body,
             count(*)=count(row_json) AS complete, count(*)::int AS n FROM encoded
    ) SELECT CASE WHEN complete AND octet_length(convert_to(body,'UTF8'))<=4096 THEN body END, n,
             to_regclass($4::text)::oid=$5::oid FROM payload")
}

pub async fn page(
    s: &mut Session,
    expected: &administration::Identity,
    schema: &str,
    table: &str,
    columns: &[String],
    after: Option<i64>,
    limit: u8,
) -> Result<Page, String> {
    if !matches!(limit, 1 | 3 | 5) || !(1..=3).contains(&columns.len()) {
        return Err("Choose one, three or five rows and up to three columns.".into());
    }
    observe(s, expected, schema, table, async |c, scope| {
        let selected = scope.project(columns)?;
        let header = Header {
            schema,
            table,
            columns: selected
                .iter()
                .map(|col| WireColumn {
                    name: &col.name,
                    native_type: &col.native_type,
                })
                .collect(),
        };
        let mut prefix = serde_json::to_string(&header).map_err(|_| STALE)?;
        prefix.pop();
        prefix.push_str(",\"rows\":[");
        let row = c
            .query_one(
                &window_query(&scope, &selected),
                &[
                    &after,
                    &i64::from(limit),
                    &prefix,
                    &scope.qualified(),
                    &scope.relation,
                ],
            )
            .await
            .map_err(diagnostic)?;
        if row.get::<_, Option<bool>>(2) != Some(true)
            || catalog(c, expected, schema, table).await? != scope
        {
            return Err(STALE.into());
        }
        let result_json = row.get::<_, Option<String>>(0).ok_or(OVERSIZED)?;
        let row_count = u8::try_from(row.get::<_, i32>(1)).map_err(|_| STALE)?;
        if result_json.len() > 4096 || row_count > limit {
            return Err(OVERSIZED.into());
        }
        Ok(Page {
            options: scope,
            result_json,
            row_count,
            projection: columns.to_vec(),
            after,
            limit,
        })
    })
    .await
}
