//! Fixed catalog reads for a bounded exploration: the tables of one schema and the validated
//! foreign keys among explicitly approved tables. Nothing is named or counted that the saved login
//! and the metadata role could not both see. Names are bound as parameters. Every read runs
//! as `ds_ai_meta` in a read-only transaction that is rolled back.
use super::{BEGIN, STALE, UNAVAILABLE, diagnostic};
use crate::{
    Session, TransactionStatus,
    administration::{self, Identity},
};
use std::time::Duration;
use tokio_postgres::Client;

/// Tables of one schema that the metadata role can describe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tables {
    /// At most 256 names in byte order.
    pub names: Vec<String>,
    /// Further tables that matched and are not in `names`.
    pub more: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub constraint: String,
    /// The table that holds the foreign key.
    pub from: String,
    /// The table it references.
    pub to: String,
    pub columns: Vec<String>,
    pub referenced: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    /// At most 32 validated foreign keys that involve the table and stay within the approved set.
    pub keys: Vec<Key>,
    /// Further validated foreign keys of the table that are not in `keys`: those to or from a
    /// table of the same schema outside the approved set, on columns both roles may know about,
    /// and any beyond the 32 named. Keys the roles cannot see are not counted.
    pub outside: u32,
}

fn named(names: &[&str]) -> bool {
    names
        .iter()
        .all(|n| !n.is_empty() && n.len() <= 63 && !n.chars().any(char::is_control))
}

/// Run one read as the metadata role. If the future is interrupted, or the transaction does not
/// end idle, the connection is retired so a temporary role can never be reused.
pub(super) async fn read<T>(
    s: &mut Session,
    expected: &Identity,
    work: impl AsyncFnOnce(&Client) -> Result<T, String>,
) -> Result<T, String> {
    struct Read<'a>(&'a mut Session, bool);
    impl Drop for Read<'_> {
        fn drop(&mut self) {
            if !self.1 {
                self.0.retire();
            }
        }
    }
    if s.transaction_status() != TransactionStatus::Idle {
        return Err(STALE.into());
    }
    let mut guard = Read(s, false);
    let c = guard.0.client.as_ref().ok_or(STALE)?;
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        c.batch_execute(BEGIN).await.map_err(diagnostic)?;
        let observed = async {
            if administration::current(c).await.map_err(|_| STALE)? != *expected {
                return Err(STALE.into());
            }
            c.batch_execute("SET LOCAL ROLE ds_ai_meta")
                .await
                .map_err(diagnostic)?;
            work(c).await
        }
        .await;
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

async fn listed(
    c: &Client,
    expected: &Identity,
    schema: &str,
    only: Option<&str>,
) -> Result<Tables, String> {
    let rows = c
        .query(
            include_str!("tables.sql"),
            &[&schema, &expected.role_oid, &only],
        )
        .await
        .map_err(diagnostic)?;
    let total = rows.first().map_or(0, |r| r.get::<_, i32>(1)).max(0) as u32;
    let names: Vec<String> = rows.iter().map(|r| r.get(0)).collect();
    if !named(&names.iter().map(String::as_str).collect::<Vec<_>>()) {
        return Err(STALE.into());
    }
    Ok(Tables {
        more: total.saturating_sub(names.len() as u32),
        names,
    })
}

/// List the tables of `schema` that both the saved login and the metadata role can see.
pub async fn tables(s: &mut Session, expected: &Identity, schema: &str) -> Result<Tables, String> {
    if !named(&[schema]) {
        return Err(STALE.into());
    }
    read(s, expected, async |c| {
        listed(c, expected, schema, None).await
    })
    .await
}

/// List the validated foreign keys that involve `table` and whose other table is in `approved`.
pub async fn keys(
    s: &mut Session,
    expected: &Identity,
    schema: &str,
    table: &str,
    approved: &[String],
) -> Result<Keys, String> {
    keys_with_scope(s, expected, schema, table, Some(approved), (false, 0, 32)).await
}

/// For an external scope, do not count keys that reach outside the approved set.
pub async fn keys_in_scope(
    s: &mut Session,
    expected: &Identity,
    schema: &str,
    table: &str,
    approved: &[String],
) -> Result<Keys, String> {
    keys_with_scope(s, expected, schema, table, Some(approved), (true, 0, 200)).await
}

/// Page eligible constraints for the selected table without enumerating all
/// tables in the schema. An explicit scope is applied to both endpoints.
pub async fn key_page(
    s: &mut Session,
    expected: &Identity,
    schema: &str,
    table: &str,
    approved: Option<&[String]>,
    offset: usize,
    limit: usize,
) -> Result<Keys, String> {
    if offset > 1600 || !(1..=26).contains(&limit) {
        return Err(STALE.into());
    }
    keys_with_scope(s, expected, schema, table, approved, (true, offset, limit)).await
}

async fn keys_with_scope(
    s: &mut Session,
    expected: &Identity,
    schema: &str,
    table: &str,
    approved: Option<&[String]>,
    options: (bool, usize, usize),
) -> Result<Keys, String> {
    let (only_approved, offset, limit) = options;
    let names: Vec<&str> = approved
        .unwrap_or_default()
        .iter()
        .map(String::as_str)
        .collect();
    if !named(&[schema, table])
        || !named(&names)
        || approved.is_some()
            && (!(1..=if only_approved { 128 } else { 64 }).contains(&names.len())
                || !names.contains(&table))
    {
        return Err(STALE.into());
    }
    read(s, expected, async |c| {
        if listed(c, expected, schema, Some(table)).await?.names != [table] {
            return Err(UNAVAILABLE.into());
        }
        let rows = c
            .query(
                include_str!("keys.sql"),
                &[
                    &schema,
                    &table,
                    &approved,
                    &expected.role_oid,
                    &only_approved,
                    &(limit as i64),
                    &(offset as i64),
                ],
            )
            .await
            .map_err(diagnostic)?;
        let total = rows.first().map_or(0, |r| r.get::<_, i32>(6)).max(0) as u32;
        let mut keys = Vec::new();
        // Keys that reach outside the approved set are counted and never named.
        for row in rows.iter().filter(|r| r.get::<_, bool>(5)) {
            let key = Key {
                constraint: row.get(0),
                from: row.get(1),
                to: row.get(2),
                columns: row.get(3),
                referenced: row.get(4),
            };
            let parts: Vec<&str> = [&key.constraint, &key.from, &key.to]
                .into_iter()
                .chain(&key.columns)
                .chain(&key.referenced)
                .map(String::as_str)
                .collect();
            if !named(&parts)
                || key.columns.len() != key.referenced.len()
                || !(1..=8).contains(&key.columns.len())
                || approved.is_some()
                    && (!names.contains(&key.from.as_str()) || !names.contains(&key.to.as_str()))
            {
                return Err(STALE.into());
            }
            keys.push(key);
        }
        Ok(Keys {
            outside: total.saturating_sub(keys.len() as u32),
            keys,
        })
    })
    .await
}
