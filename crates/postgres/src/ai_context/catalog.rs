//! Extended metadata projections under the existing metadata-only PostgreSQL role.
use super::{STALE, UNAVAILABLE, diagnostic, explore};
use crate::{Session, administration::Identity};
use serde_json::{Value, json};
use tokio_postgres::Client;

const VISIBLE: &str = r#"
    SELECT c.oid,c.relname::text AS name,c.reltuples,c.relpages
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
    JOIN pg_catalog.pg_roles r ON r.rolname=CURRENT_USER
    WHERE n.nspname::text COLLATE pg_catalog."C"=$1
      AND c.relkind IN ('r','p') AND n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
      AND r.rolname='ds_ai_meta'
      AND NOT (r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
      AND has_schema_privilege(r.oid,n.oid,'USAGE') AND has_schema_privilege($2::oid,n.oid,'USAGE')
      AND NOT has_table_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER')
      AND NOT has_any_column_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE')
      AND has_any_column_privilege(r.oid,c.oid,'REFERENCES')
      AND has_any_column_privilege($2::oid,c.oid,'SELECT,INSERT,UPDATE,REFERENCES')
"#;
// PostgreSQL records no column dependency for whole-row expression references.
// Require full column visibility for expressions and predicates. For a plain
// index, the positive attributes in indkey cover its key and INCLUDE columns.
const INDEX_VISIBILITY: &str = r#"
    AND NOT EXISTS (
        SELECT 1 FROM pg_catalog.pg_attribute a
        WHERE a.attrelid=x.indrelid AND a.attnum>0 AND NOT a.attisdropped
          AND (a.attnum=ANY(x.indkey) OR x.indexprs IS NOT NULL OR x.indpred IS NOT NULL)
          AND (pg_catalog.has_column_privilege(x.indrelid,a.attnum,'REFERENCES') IS NOT TRUE
               OR pg_catalog.has_column_privilege($2::oid,x.indrelid,a.attnum,
                   'SELECT,INSERT,UPDATE,REFERENCES') IS NOT TRUE)
    )
"#;
const MAX_DEFINITION_ITEMS: usize = 200;
const MAX_RESULTS: i64 = 26;

fn named(value: &str) -> bool {
    !value.is_empty() && value.len() <= 63 && !value.chars().any(char::is_control)
}

pub async fn list(
    session: &mut Session,
    identity: &Identity,
    schema: &str,
    search: &str,
    after: Option<&str>,
    names: Option<&[String]>,
    limit: u16,
) -> Result<Vec<String>, String> {
    if !named(schema)
        || search.len() > 63
        || search.chars().any(char::is_control)
        || after.is_some_and(|name| !named(name))
        || names.is_some_and(|values| values.len() > 64 || values.iter().any(|name| !named(name)))
        || !(1..=MAX_RESULTS as u16).contains(&limit)
    {
        return Err(STALE.into());
    }
    explore::read(session, identity, async |client| {
        let query = format!(
            r#"WITH visible AS ({VISIBLE})
            SELECT name FROM visible
            WHERE ($3::text IS NULL OR name COLLATE pg_catalog."C">$3)
              AND ($4::text[] IS NULL OR name COLLATE pg_catalog."C"=ANY($4))
              AND strpos(lower(name),lower($5))>0
            ORDER BY name COLLATE pg_catalog."C" LIMIT $6"#
        );
        let rows = client
            .query(
                &query,
                &[
                    &schema,
                    &identity.role_oid,
                    &after,
                    &names,
                    &search,
                    &i64::from(limit),
                ],
            )
            .await
            .map_err(diagnostic)?;
        rows.iter()
            .map(|row| {
                let name: String = row.get(0);
                named(&name).then_some(name).ok_or_else(|| STALE.into())
            })
            .collect()
    })
    .await
}

async fn with_table<T>(
    session: &mut Session,
    identity: &Identity,
    schema: &str,
    table: &str,
    read: impl AsyncFnOnce(&Client, u32) -> Result<T, String>,
) -> Result<T, String> {
    if !named(schema) || !named(table) {
        return Err(STALE.into());
    }
    explore::read(session, identity, async |client| {
        let lookup = format!(
            r#"WITH visible AS ({VISIBLE})
            SELECT oid FROM visible WHERE name COLLATE pg_catalog."C"=$3"#
        );
        let row = client
            .query_opt(&lookup, &[&schema, &identity.role_oid, &table])
            .await
            .map_err(diagnostic)?
            .ok_or(UNAVAILABLE)?;
        read(client, row.get::<_, u32>(0)).await
    })
    .await
}

pub async fn indexes(
    session: &mut Session,
    identity: &Identity,
    schema: &str,
    table: &str,
) -> Result<Vec<Value>, String> {
    with_table(session, identity, schema, table, async |client, oid| {
        let query = format!(r#"
            SELECT i.relname::text, am.amname::text, x.indisunique, x.indisprimary,
                   x.indisvalid, x.indpred IS NOT NULL, k.position::int4, a.attname::text,
                   k.position<=x.indnkeyatts
            FROM pg_catalog.pg_index x JOIN pg_catalog.pg_class i ON i.oid=x.indexrelid
            JOIN pg_catalog.pg_am am ON am.oid=i.relam
            CROSS JOIN LATERAL unnest(x.indkey) WITH ORDINALITY AS k(attribute,position)
            LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid=x.indrelid AND a.attnum=k.attribute AND NOT a.attisdropped
            WHERE x.indrelid=$1
            {INDEX_VISIBILITY}
            ORDER BY i.relname COLLATE pg_catalog."C",k.position LIMIT 201
        "#);
        let rows = client.query(&query, &[&oid,&identity.role_oid]).await.map_err(diagnostic)?;
        if rows.len() > MAX_DEFINITION_ITEMS {
            return Err("The index metadata exceeds the definition budget.".into());
        }
        Ok(rows.iter().map(|row| json!({
            "name": row.get::<_, String>(0),
            "method": row.get::<_, String>(1),
            "unique": row.get::<_, bool>(2),
            "primary": row.get::<_, bool>(3),
            "valid": row.get::<_, bool>(4),
            "partial": row.get::<_, bool>(5),
            "position": row.get::<_, i32>(6),
            "column": row.get::<_, Option<String>>(7),
            "key": row.get::<_, bool>(8),
        })).collect())
    }).await
}

pub async fn statistics(
    session: &mut Session,
    identity: &Identity,
    schema: &str,
    table: &str,
    health: bool,
) -> Result<Value, String> {
    with_table(session, identity, schema, table, async |client, oid| {
        let row = client.query_one(
            "SELECT CASE WHEN c.reltuples>=0 THEN c.reltuples::text END,
                    c.relpages::text, pg_catalog.pg_table_size(c.oid)::text, pg_catalog.pg_indexes_size(c.oid)::text
             FROM pg_catalog.pg_class c WHERE c.oid=$1",
            &[&oid],
        ).await.map_err(diagnostic)?;
        let mut result = json!({
            "source":"pg_class",
            "estimatedRows": row.get::<_, Option<String>>(0),
            "estimatedPages": row.get::<_, String>(1),
            "dataBytes": row.get::<_, String>(2),
            "indexBytes": row.get::<_, String>(3),
        });
        if health {
            let row = client.query_opt(
                "SELECT seq_scan::text,idx_scan::text,n_live_tup::text,n_dead_tup::text,
                        vacuum_count::text,autovacuum_count::text,analyze_count::text,autoanalyze_count::text
                 FROM pg_catalog.pg_stat_user_tables WHERE relid=$1",
                &[&oid],
            ).await.map_err(diagnostic)?.ok_or(UNAVAILABLE)?;
            result["health"] = json!({
                "source":"pg_stat_user_tables", "sequentialScans": row.get::<_, String>(0),
                "indexScans": row.get::<_, Option<String>>(1), "estimatedLiveRows":row.get::<_, String>(2),
                "estimatedDeadRows":row.get::<_, String>(3), "vacuumCount":row.get::<_, String>(4),
                "autovacuumCount":row.get::<_, String>(5), "analyzeCount":row.get::<_, String>(6),
                "autoanalyzeCount":row.get::<_, String>(7),
            });
        }
        Ok(result)
    }).await
}

pub async fn index_usage(
    session: &mut Session,
    identity: &Identity,
    schema: &str,
    table: &str,
) -> Result<Vec<Value>, String> {
    with_table(session, identity, schema, table, async |client, oid| {
        let query = format!(r#"
            SELECT m.indexrelname::text,m.idx_scan::text,m.idx_tup_read::text,m.idx_tup_fetch::text
            FROM pg_catalog.pg_stat_user_indexes m JOIN pg_catalog.pg_index x ON x.indexrelid=m.indexrelid
            WHERE m.relid=$1
            {INDEX_VISIBILITY}
            ORDER BY m.indexrelname COLLATE pg_catalog."C" LIMIT 201"#);
        let rows = client.query(&query, &[&oid,&identity.role_oid]).await.map_err(diagnostic)?;
        if rows.len() > MAX_DEFINITION_ITEMS {
            return Err("The index usage exceeds the metadata budget.".into());
        }
        Ok(rows.iter().map(|row| json!({
            "name": row.get::<_, String>(0), "scans": row.get::<_, String>(1),
            "tuplesRead": row.get::<_, String>(2), "tuplesFetched": row.get::<_, String>(3),
        })).collect())
    }).await
}

pub async fn activity(
    session: &mut Session,
    identity: &Identity,
    locks: bool,
) -> Result<Vec<Value>, String> {
    explore::read(session, identity, async |client| {
        if !client.query_one("SELECT pg_catalog.pg_has_role('pg_read_all_stats'::name,'USAGE')", &[])
            .await.map_err(diagnostic)?.get::<_, bool>(0) {
            return Err("The PostgreSQL metadata reader lacks access to activity counters.".into());
        }
        let sql = "
            WITH limited AS MATERIALIZED (
                SELECT pid,state,wait_event_type,query_start
                FROM pg_catalog.pg_stat_activity
                WHERE datid=$1 AND usesysid=$2 AND pid<>pg_catalog.pg_backend_pid()
                  AND state='active' AND (NOT $3 OR wait_event_type='Lock')
                ORDER BY query_start NULLS LAST,pid LIMIT 26
            )
            SELECT state,wait_event_type,
                   trunc(extract(epoch FROM pg_catalog.clock_timestamp()-query_start))::text,
                   CASE WHEN $3 THEN cardinality(pg_catalog.pg_blocking_pids(pid)) END
            FROM limited ORDER BY query_start NULLS LAST,pid";
        let rows = client.query(sql, &[&identity.database_oid,&identity.login_oid,&locks])
            .await.map_err(diagnostic)?;
        Ok(rows.iter().map(|row| json!({
            "state": row.get::<_, String>(0), "waitType": row.get::<_, Option<String>>(1),
            "elapsedSeconds": row.get::<_, Option<String>>(2), "blockingCount": row.get::<_, Option<i32>>(3),
        })).collect())
    }).await
}
