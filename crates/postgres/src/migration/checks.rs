use super::{Failure, MigrationError, Result, Target};
use crate::{snapshot::CapturedSchema, table::quote};
use datastratum_core::{MigrationStep, MigrationStepKind as Kind};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tokio_postgres::Client;

pub(super) async fn lock(
    client: &Client,
    target: &Target,
    schema_oid: u32,
    steps: &[MigrationStep],
) -> Result<()> {
    let mut tables = BTreeMap::new();
    for s in steps {
        let exclusive = s.kind != Kind::CreateIndex;
        tables
            .entry(s.object.table.as_str())
            .and_modify(|v| *v |= exclusive)
            .or_insert(exclusive);
    }
    // Lock every affected table before the first catalog read in this transaction.
    // Use the maximum reviewed lock on each table and a consistent order across runs.
    for (name, exclusive) in &tables {
        let mode = if *exclusive {
            "ACCESS EXCLUSIVE"
        } else {
            "SHARE"
        };
        client
            .batch_execute(&format!(
                "LOCK TABLE ONLY {}.{} IN {mode} MODE",
                quote(&target.schema),
                quote(name)
            ))
            .await?;
    }
    // Acquire PostgreSQL's namespace object lock after the relation locks, so
    // the repeatable-read snapshot sees changes committed while waiting for them.
    // Schema-qualified DDL resolves its names again for each statement. Check
    // that the locked names still refer to the actual reviewed tables.
    let (names, modes): (Vec<_>, Vec<_>) = tables
        .into_iter()
        .map(|(name, exclusive)| {
            (
                name,
                if exclusive {
                    "AccessExclusiveLock"
                } else {
                    "ShareLock"
                },
            )
        })
        .unzip();
    let locked = client.query_one(
        "SELECT ns.objid=$2 AND NOT EXISTS (
             SELECT FROM unnest($3::text[], $4::text[]) AS required(name,mode)
             WHERE NOT EXISTS (
                 SELECT FROM pg_class c JOIN pg_locks l ON l.relation=c.oid
                 WHERE c.relnamespace=ns.objid AND c.relname::text=required.name COLLATE \"C\"
                   AND l.locktype='relation' AND l.pid=pg_backend_pid() AND l.granted AND l.mode=required.mode
             )
         ) FROM pg_get_object_address('schema', ARRAY[$1::text], ARRAY[]::text[]) ns",
        &[&target.schema, &schema_oid, &names, &modes],
    ).await?.try_get::<_, bool>(0)?;
    if !locked {
        return Err(MigrationError::stale());
    }
    Ok(())
}

pub(super) async fn admit(
    client: &Client,
    live: &CapturedSchema,
    steps: &[MigrationStep],
) -> Result<String> {
    let tables: Vec<_> = steps.iter().map(|s| s.object.table.as_str()).collect();
    let names: Vec<_> = steps.iter().map(|s| s.object.name.as_str()).collect();
    let kinds: Vec<_> = steps
        .iter()
        .map(|s| match s.kind {
            Kind::AddColumn => "column",
            Kind::SetDefault => "default",
            Kind::CreateIndex => "index",
        })
        .collect();
    // Defaults, event triggers, extension ownership, access methods, name
    // collisions in other relation kinds, and inheritance exceed format 1.
    // Resolve them from native catalog identities without evaluating expressions.
    let row = client.query_one(r#"
        WITH work AS MATERIALIZED (
            SELECT c.oid,c.relowner,c.relam,c.relkind,c.relispartition,c.relpersistence,n.kind,n.name
            FROM unnest($2::text[],$3::text[],$4::text[]) AS n(tbl,name,kind)
            LEFT JOIN pg_class c ON c.relnamespace=$1 AND c.relname::text=n.tbl COLLATE "C"
        )
        SELECT current_setting('transaction_read_only')='off'
          AND NOT pg_is_in_recovery()
          AND NOT EXISTS (SELECT FROM work WHERE oid IS NULL OR NOT pg_has_role(relowner,'USAGE'))
          AND (NOT EXISTS (SELECT FROM work WHERE kind='index') OR has_schema_privilege($1,'CREATE')),
          NOT EXISTS (SELECT FROM pg_event_trigger WHERE evtenabled<>'D')
          AND NOT EXISTS (SELECT FROM work w WHERE
               w.relkind<>'r' OR w.relispartition OR w.relpersistence='t'
               OR w.relam<>(SELECT oid FROM pg_am WHERE amname='heap')
               OR EXISTS (SELECT FROM pg_inherits WHERE inhparent=w.oid OR inhrelid=w.oid)
               OR EXISTS (SELECT FROM pg_depend WHERE classid='pg_class'::regclass AND objid=w.oid AND deptype='e')
               OR (w.kind='index' AND EXISTS (SELECT FROM pg_class WHERE relnamespace=$1 AND relname::text=w.name COLLATE "C"))
               OR (w.kind='column' AND EXISTS (SELECT FROM pg_attribute WHERE attrelid=w.oid AND attname::text=w.name COLLATE "C" AND NOT attisdropped))
               OR (w.kind='default' AND NOT EXISTS (
                    SELECT FROM pg_attribute a WHERE a.attrelid=w.oid AND a.attname::text=w.name COLLATE "C"
                    AND a.attnum>0 AND NOT a.attisdropped AND a.attidentity='' AND a.attgenerated=''
                    AND a.atttypid IN ('int2'::regtype,'int4'::regtype,'int8'::regtype)
                    AND NOT EXISTS (SELECT FROM pg_constraint k WHERE k.conrelid=w.oid AND k.contype IN ('c','x')
                        AND (k.conkey IS NULL OR a.attnum=ANY(k.conkey)))
                )))
    "#,&[&live.schema_oid,&tables,&names,&kinds]).await?;
    if !row.try_get::<_, bool>(0)? {
        return Err(MigrationError::new(
            Failure::Denied,
            "The live PostgreSQL role or database does not permit all reviewed schema changes.",
        ));
    }
    if !row.try_get::<_, bool>(1)? {
        return Err(MigrationError::new(
            Failure::Stale,
            "A live object, constraint, index name, or DDL hook does not meet the reviewed transaction's preconditions.",
        ));
    }
    // Logical fingerprints intentionally ignore cluster-local OIDs. Also bind the
    // approved native objects for the interval between preflight and dispatch.
    // Each affected visible column was already counted in the bounded snapshot.
    let rows = client.query(r#"
        SELECT c.oid,c.relowner,c.reltype,a.attnum,a.attname::text,a.atttypid,
               d.oid
        FROM pg_class c LEFT JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum>0 AND NOT a.attisdropped
        LEFT JOIN pg_attrdef d ON (d.adrelid,d.adnum)=(a.attrelid,a.attnum)
        WHERE c.relnamespace=$1 AND c.relname::text COLLATE "C"=ANY($2)
        ORDER BY c.oid,a.attnum LIMIT 10501
    "#,&[&live.schema_oid,&tables]).await?;
    if rows.len() > crate::snapshot::ENTRY_LIMIT + crate::snapshot::TABLE_LIMIT {
        return Err(MigrationError::stale());
    }
    let mut digest = Sha256::new();
    for row in rows {
        for col in 0..3 {
            digest.update(row.try_get::<_, u32>(col)?.to_be_bytes());
        }
        digest.update(row.try_get::<_, Option<i16>>(3)?.unwrap_or(0).to_be_bytes());
        let name = row.try_get::<_, Option<String>>(4)?.unwrap_or_default();
        digest.update([name.len() as u8]);
        digest.update(name.as_bytes());
        digest.update(row.try_get::<_, Option<u32>>(5)?.unwrap_or(0).to_be_bytes());
        digest.update(row.try_get::<_, Option<u32>>(6)?.unwrap_or(0).to_be_bytes());
    }
    Ok(format!("{:x}", digest.finalize()))
}
