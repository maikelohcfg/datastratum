//! Fixed PostgreSQL metadata tool. No model-supplied SQL or row data enters this path.
pub mod catalog;
pub mod edges;
pub mod explore;
use crate::{
    Session, TransactionStatus,
    administration::{self, Identity},
};
use datastratum_core::AiColumn;
use std::time::Duration;
use tokio_postgres::Client;

pub const ROLE: &str = "ds_ai_meta";
const UNAVAILABLE: &str = "The table is unavailable to the dedicated PostgreSQL metadata role.";
const STALE: &str =
    "The PostgreSQL database, login, or table authority changed. Reopen AI context.";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Table {
    pub schema: String,
    pub name: String,
    relation: u32,
    namespace: u32,
    principal: u32,
    pub columns: Vec<AiColumn>,
    // A drop/re-add or replacement type must invalidate a disclosure even if visible text matches.
    definitions: Vec<(i16, u32, i32)>,
}

impl Table {
    /// Includes relation, namespace, role, attribute and type identities as well as displayed metadata.
    pub fn fingerprint(&self) -> Result<[u8; 32], String> {
        use sha2::{Digest, Sha256};
        let identity = serde_json::to_vec(self).map_err(|_| UNAVAILABLE)?;
        Ok(Sha256::digest(identity).into())
    }

    pub fn scope(&self, names: &[String]) -> Result<Self, String> {
        if !(1..=3).contains(&names.len())
            || names
                .iter()
                .enumerate()
                .any(|(i, n)| names[..i].contains(n))
        {
            return Err("Choose one to three distinct metadata columns.".into());
        }
        let mut result = self.clone();
        result.columns.clear();
        result.definitions.clear();
        for (column, definition) in self.columns.iter().zip(&self.definitions) {
            if names.contains(&column.name) {
                result.columns.push(column.clone());
                result.definitions.push(*definition);
            }
        }
        if result.columns.len() != names.len() {
            return Err(STALE.into());
        }
        Ok(result)
    }
}

fn diagnostic(e: tokio_postgres::Error) -> String {
    match e.code() {
        Some(code) => format!(
            "PostgreSQL could not authorize the metadata read [SQLSTATE {}].",
            code.code()
        ),
        None => "The dedicated PostgreSQL metadata connection is unavailable.".into(),
    }
}

const BEGIN: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL search_path TO pg_catalog, pg_temp;
SET LOCAL statement_timeout TO '5s';
SET LOCAL lock_timeout TO '1500ms'";

// Resolve the exact identifiers under both source identities. Never interpolate a name.
const MANUAL_ACCESS: &str = "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
    WHERE n.nspname::text=$1 AND c.relname::text=$2 AND c.relkind IN ('r','p')
    AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'
    AND has_schema_privilege(n.oid,'USAGE')
    AND has_any_column_privilege(c.oid,'SELECT,INSERT,UPDATE,REFERENCES'))";

const COLUMNS: &str = "SELECT c.oid,n.oid,r.oid,a.attnum,a.atttypid,a.atttypmod,a.attname::text,
    CASE WHEN t.oid<16384 OR a.atttypmod<0 THEN pg_catalog.format_type(a.atttypid,a.atttypmod) END,
    NOT ((a.attnotnull AND NOT EXISTS (SELECT FROM pg_catalog.pg_constraint nn WHERE nn.conrelid=a.attrelid AND nn.contype='n' AND nn.conkey[1]=a.attnum AND NOT nn.convalidated))
         OR (t.typtype='d' AND t.typnotnull))
    FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
    JOIN pg_catalog.pg_attribute a ON a.attrelid=c.oid
    JOIN pg_catalog.pg_type t ON t.oid=a.atttypid
    JOIN pg_catalog.pg_roles r ON r.rolname=CURRENT_USER
    WHERE n.nspname::text=$1 AND c.relname::text=$2 AND c.relkind IN ('r','p')
    AND r.rolname='ds_ai_meta' AND NOT (r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
    AND NOT has_table_privilege(c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER')
    AND NOT has_any_column_privilege(c.oid,'SELECT,INSERT,UPDATE')
    AND has_schema_privilege(n.oid,'USAGE') AND has_column_privilege(c.oid,a.attnum,'REFERENCES')
    AND ($4::oid IS NULL OR has_column_privilege($4::oid,c.oid,a.attnum,'SELECT,INSERT,UPDATE,REFERENCES'))
    AND a.attnum>0 AND NOT a.attisdropped AND ($3::text[] IS NULL OR a.attname::text=ANY($3)) ORDER BY a.attnum LIMIT 1601";

async fn catalog(
    c: &Client,
    expected: &Identity,
    schema: &str,
    name: &str,
    selected: Option<&[String]>,
    check_saved_columns: bool,
) -> Result<Table, String> {
    let manual = administration::current(c)
        .await
        .map_err(|e| match e.sqlstate {
            Some(code) => {
                format!("PostgreSQL could not check the database identity [SQLSTATE {code}].")
            }
            None => STALE.to_string(),
        })?;
    if manual != *expected {
        return Err(STALE.into());
    }
    let ids: &[&(dyn tokio_postgres::types::ToSql + Sync)] = &[&schema, &name];
    if !c
        .query_one(MANUAL_ACCESS, ids)
        .await
        .map_err(diagnostic)?
        .get::<_, bool>(0)
    {
        return Err(UNAVAILABLE.into());
    }
    c.batch_execute("SET LOCAL ROLE ds_ai_meta")
        .await
        .map_err(diagnostic)?;
    let saved_role = check_saved_columns.then_some(expected.role_oid);
    let rows = c
        .query(COLUMNS, &[&schema, &name, &selected, &saved_role])
        .await
        .map_err(diagnostic)?;
    let first = rows.first().ok_or(UNAVAILABLE)?;
    // PostgreSQL currently caps table columns at 1600. Fail rather than silently omit a candidate.
    if rows.len() > 1600 {
        return Err("The table exceeds the PostgreSQL metadata context limit.".into());
    }
    let mut table = Table {
        schema: schema.into(),
        name: name.into(),
        relation: first.get(0),
        namespace: first.get(1),
        principal: first.get(2),
        columns: Vec::new(),
        definitions: Vec::new(),
    };
    for r in rows {
        table.definitions.push((r.get(3), r.get(4), r.get(5)));
        let native_type = r.get::<_, Option<String>>(7).ok_or(
            "The table uses a custom type modifier that this metadata tool cannot describe.",
        )?;
        table.columns.push(AiColumn {
            name: r.get(6),
            native_type,
            nullable: r.get(8),
        });
    }
    if serde_json::to_vec(&table.columns)
        .map_err(|_| UNAVAILABLE)?
        .len()
        > 512 * 1024
    {
        return Err("The table exceeds the metadata context byte limit.".into());
    }
    Ok(table)
}

/// Observe metadata explicitly granted to the dedicated role for the selected table.
pub async fn observe(
    s: &mut Session,
    expected: &Identity,
    schema: &str,
    table: &str,
    selected: Option<&[String]>,
) -> Result<Table, String> {
    observe_columns(s, expected, schema, table, selected, false).await
}

/// Guided sharing intersects the dedicated role's column grants with the saved login's.
pub async fn observe_guided(
    s: &mut Session,
    expected: &Identity,
    schema: &str,
    table: &str,
) -> Result<Table, String> {
    observe_columns(s, expected, schema, table, None, true).await
}

// A cancelled future retires its dedicated connection and any temporary role or transaction.
async fn observe_columns(
    s: &mut Session,
    expected: &Identity,
    schema: &str,
    table: &str,
    selected: Option<&[String]>,
    check_saved_columns: bool,
) -> Result<Table, String> {
    struct Read<'a>(&'a mut Session, bool);
    impl Drop for Read<'_> {
        fn drop(&mut self) {
            if !self.1 {
                self.0.retire();
            }
        }
    }
    if selected.is_some_and(|names| !(1..=3).contains(&names.len())) {
        return Err(STALE.into());
    }
    if s.transaction_status() != TransactionStatus::Idle {
        return Err(STALE.into());
    }
    let mut guard = Read(s, false);
    let c = guard.0.client.as_ref().ok_or(STALE)?;
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        c.batch_execute(BEGIN).await.map_err(diagnostic)?;
        let observed = catalog(c, expected, schema, table, selected, check_saved_columns).await;
        c.batch_execute("ROLLBACK").await.map_err(diagnostic)?;
        Ok::<_, String>(observed)
    })
    .await
    .map_err(|_| "The PostgreSQL metadata read timed out.")??;
    guard.1 = guard.0.transaction_status() == TransactionStatus::Idle;
    if !guard.1 {
        return Err(STALE.into());
    }
    result
}
