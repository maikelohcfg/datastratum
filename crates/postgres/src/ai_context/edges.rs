//! Discover only validated physical foreign keys between two explicitly selected tables.
use super::{BEGIN, STALE, diagnostic};
use crate::{
    Session, TransactionStatus,
    administration::{self, Identity},
};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub constraint: String,
    pub pairs: Vec<(String, String)>,
    // Fresh checks bind both relations/schemas, role, ordered attributes, types,
    // native comparison operators, and the actual constraint identity.
    ids: [u32; 6],
    from_attnums: Vec<i16>,
    to_attnums: Vec<i16>,
    from_types: Vec<u32>,
    to_types: Vec<u32>,
    operators: Vec<u32>,
    actions: [String; 3],
    deferrable: bool,
    deferred: bool,
}

pub async fn observe(
    s: &mut Session,
    expected: &Identity,
    from_schema: &str,
    from_table: &str,
    to_schema: &str,
    to_table: &str,
) -> Result<Vec<Edge>, String> {
    let names = [from_schema, from_table, to_schema, to_table];
    if names
        .iter()
        .any(|n| n.is_empty() || n.len() > 63 || n.chars().any(char::is_control))
        || s.transaction_status() != TransactionStatus::Idle
    {
        return Err(STALE.into());
    }
    // This caller owns a new dedicated session. Any interruption drops the
    // connection, including if it happens between SET ROLE and the rollback.
    struct Dedicated<'a>(&'a mut Session);
    impl Drop for Dedicated<'_> {
        fn drop(&mut self) {
            self.0.retire();
        }
    }
    let guard = Dedicated(s);
    let c = guard.0.client.as_ref().ok_or(STALE)?;
    tokio::time::timeout(Duration::from_secs(5), async {
        c.batch_execute(BEGIN).await.map_err(diagnostic)?;
        if administration::current(c).await.map_err(|_| STALE)? != *expected {
            return Err(STALE.into());
        }
        c.batch_execute("SET LOCAL ROLE ds_ai_meta")
            .await
            .map_err(diagnostic)?;
        let rows = c
            .query(
                include_str!("edges.sql"),
                &[
                    &from_schema,
                    &from_table,
                    &to_schema,
                    &to_table,
                    &expected.role_oid,
                ],
            )
            .await
            .map_err(diagnostic)?;
        if rows.len() > 16 {
            return Err("This table pair exceeds the 16-constraint review limit.".into());
        }
        let mut edges = Vec::new();
        for row in rows {
            let source: Vec<String> = row.get(9);
            let target: Vec<String> = row.get(10);
            let name: String = row.get(1);
            if source.len() != target.len()
                || !(1..=8).contains(&source.len())
                || std::iter::once(&name)
                    .chain(source.iter())
                    .chain(target.iter())
                    .any(|v| v.is_empty() || v.len() > 63 || v.chars().any(char::is_control))
            {
                return Err(STALE.into());
            }
            edges.push(Edge {
                constraint: name,
                pairs: source.into_iter().zip(target).collect(),
                ids: [
                    row.get(0),
                    row.get(2),
                    row.get(3),
                    row.get(4),
                    row.get(5),
                    row.get(6),
                ],
                from_attnums: row.get(7),
                to_attnums: row.get(8),
                from_types: row.get(11),
                to_types: row.get(12),
                operators: row.get(13),
                actions: [row.get(14), row.get(15), row.get(16)],
                deferrable: row.get(17),
                deferred: row.get(18),
            });
        }
        c.batch_execute("ROLLBACK").await.map_err(diagnostic)?;
        Ok(edges)
    })
    .await
    .map_err(|_| "The PostgreSQL relationship read timed out.".to_owned())?
}
