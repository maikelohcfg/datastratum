use super::{Failure, MigrationError, Result, Target};
use crate::{snapshot::CapturedSchema, table::quote};
use datastratum_core::{MigrationStep, MigrationStepKind as Kind};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tokio_postgres::Client;

/// Lock strength ordered from weakest to strongest.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mode {
    ShareUpdateExclusive,
    Share,
    AccessExclusive,
}
impl Mode {
    fn of(kind: Kind) -> Self {
        match kind {
            Kind::CreateIndex | Kind::BuildReplacementIndex => Self::Share,
            Kind::ValidateCheck => Self::ShareUpdateExclusive,
            _ => Self::AccessExclusive,
        }
    }
    fn sql(self) -> &'static str {
        match self {
            Self::ShareUpdateExclusive => "SHARE UPDATE EXCLUSIVE",
            Self::Share => "SHARE",
            Self::AccessExclusive => "ACCESS EXCLUSIVE",
        }
    }
    fn native(self) -> &'static str {
        match self {
            Self::ShareUpdateExclusive => "ShareUpdateExclusiveLock",
            Self::Share => "ShareLock",
            Self::AccessExclusive => "AccessExclusiveLock",
        }
    }
}

/// The caller passes the steps of one transaction.
pub(super) async fn lock(
    client: &Client,
    target: &Target,
    schema_oid: u32,
    steps: &[MigrationStep],
) -> Result<()> {
    let mut tables = BTreeMap::new();
    for s in steps {
        let mode = Mode::of(s.kind);
        tables
            .entry(s.object.table.as_str())
            .and_modify(|v: &mut Mode| *v = (*v).max(mode))
            .or_insert(mode);
    }
    // Lock every affected table before the first catalog read in this transaction.
    // Use the maximum reviewed lock on each table and a consistent order across runs.
    for (name, mode) in &tables {
        let mode = mode.sql();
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
        .map(|(name, mode)| (name, mode.native()))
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

/// After the first transaction commits, the validation transaction binds to the
/// exact constraints the plan validates: each must still be a local CHECK
/// constraint marked NOT VALID on the reviewed table, with the reviewed expression.
pub(super) async fn validation(
    client: &Client,
    target: &Target,
    schema_oid: u32,
    steps: &[MigrationStep],
    same_check: fn(&str, &str) -> bool,
) -> Result<()> {
    lock(client, target, schema_oid, steps).await?;
    let tables: Vec<_> = steps.iter().map(|s| s.object.table.as_str()).collect();
    let names: Vec<_> = steps.iter().map(|s| s.object.name.as_str()).collect();
    let pending = client
        .query(
            r#"SELECT CASE WHEN octet_length(d.definition)<=4096 THEN d.definition END
               FROM unnest($2::text[],$3::text[]) WITH ORDINALITY AS n(tbl,name,position)
               JOIN pg_class c ON c.relnamespace=$1 AND c.relname::text=n.tbl COLLATE "C"
               JOIN pg_constraint k ON k.conrelid=c.oid AND k.conname::text=n.name COLLATE "C"
               CROSS JOIN LATERAL (SELECT pg_get_constraintdef(k.oid) AS definition) d
               WHERE k.contype='c' AND NOT k.convalidated AND k.conislocal AND k.coninhcount=0
               ORDER BY n.position"#,
            &[&schema_oid, &tables, &names],
        )
        .await?;
    if pending.len() != steps.len() {
        return Err(MigrationError::stale());
    }
    for (step, row) in steps.iter().zip(pending) {
        let live: Option<String> = row.try_get(0)?;
        let reviewed = step.definition.as_deref();
        if !reviewed
            .zip(live.as_deref())
            .is_some_and(|(r, l)| same_check(r, l))
        {
            return Err(MigrationError::new(
                Failure::Stale,
                "A constraint to validate no longer has the reviewed expression. It stays NOT VALID.",
            ));
        }
    }
    Ok(())
}

pub(super) async fn admit(
    client: &Client,
    live: &CapturedSchema,
    steps: &[MigrationStep],
) -> Result<String> {
    // One precondition row per live object that a step creates, changes or
    // removes. A later step on an object an earlier step creates needs none.
    let earlier = |kind: Kind, s: &MigrationStep| {
        steps
            .iter()
            .any(|o| o.kind == kind && o.object == s.object && o.number < s.number)
    };
    let mut work: Vec<(&str, String, &str)> = Vec::new();
    for s in steps {
        let table = s.object.table.as_str();
        let name = s.object.name.clone();
        match s.kind {
            Kind::AddColumn => work.push((table, name, "column")),
            Kind::SetDefault | Kind::DropDefault => work.push((table, name, "default")),
            Kind::DropColumn => work.push((table, name, "drop_column")),
            Kind::CreateIndex => work.push((table, name, "index")),
            Kind::BuildReplacementIndex => {
                work.push((table, super::replacement_index_name(&name), "index"));
                work.push((table, name, "drop_index"));
            }
            Kind::DropIndex if !earlier(Kind::BuildReplacementIndex, s) => {
                work.push((table, name, "drop_index"))
            }
            Kind::DropIndex | Kind::RenameIndex => (),
            Kind::AddCheck if earlier(Kind::DropCheck, s) => (),
            Kind::AddCheck => work.push((table, name, "check")),
            Kind::DropCheck => work.push((table, name, "drop_check")),
            Kind::ValidateCheck if earlier(Kind::AddCheck, s) => (),
            Kind::ValidateCheck => work.push((table, name, "validate_check")),
        }
    }
    let tables: Vec<_> = work.iter().map(|w| w.0).collect();
    let names: Vec<_> = work.iter().map(|w| w.1.as_str()).collect();
    let kinds: Vec<_> = work.iter().map(|w| w.2).collect();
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
                    AND a.atttypid IN ('int2'::regtype,'int4'::regtype,'int8'::regtype,'text'::regtype,
                        'varchar'::regtype,'bpchar'::regtype,'numeric'::regtype,'bool'::regtype,'date'::regtype,
                        'time'::regtype,'timestamp'::regtype,'timestamptz'::regtype,'uuid'::regtype,
                        'json'::regtype,'jsonb'::regtype,'float4'::regtype,'float8'::regtype)
                    AND NOT EXISTS (SELECT FROM pg_constraint k WHERE k.conrelid=w.oid AND k.contype='x'
                        AND (k.conkey IS NULL OR a.attnum=ANY(k.conkey)))
                ))
               -- A dropped column must exist and nothing but its own default may depend on it.
               OR (w.kind='drop_column' AND NOT EXISTS (
                    SELECT FROM pg_attribute a WHERE a.attrelid=w.oid AND a.attname::text=w.name COLLATE "C"
                    AND a.attnum>0 AND NOT a.attisdropped AND a.attinhcount=0
                    AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.refclassid='pg_class'::regclass
                        AND d.refobjid=w.oid AND d.refobjsubid=a.attnum AND d.classid<>'pg_attrdef'::regclass)
                ))
               -- A dropped or replaced index must be standalone. No constraint may use it.
               OR (w.kind='drop_index' AND NOT EXISTS (
                    SELECT FROM pg_index x JOIN pg_class i ON i.oid=x.indexrelid
                    WHERE x.indrelid=w.oid AND i.relnamespace=$1 AND i.relname::text=w.name COLLATE "C"
                    AND NOT EXISTS (SELECT FROM pg_constraint k WHERE k.conindid=i.oid)
                    AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.refclassid='pg_class'::regclass
                        AND d.refobjid=i.oid AND d.deptype IN ('n','i'))
                ))
               OR (w.kind='check' AND EXISTS (SELECT FROM pg_constraint k WHERE k.conrelid=w.oid
                    AND k.conname::text=w.name COLLATE "C"))
               OR (w.kind IN ('drop_check','validate_check') AND NOT EXISTS (
                    SELECT FROM pg_constraint k WHERE k.conrelid=w.oid AND k.conname::text=w.name COLLATE "C"
                    AND k.contype='c' AND k.conislocal AND k.coninhcount=0
                    AND (w.kind='drop_check' OR NOT k.convalidated)
                ))),
          -- Dropping the REPLICA IDENTITY USING INDEX index needs its own decision.
          NOT EXISTS (SELECT FROM work w JOIN pg_index x ON x.indrelid=w.oid
               JOIN pg_class i ON i.oid=x.indexrelid
               WHERE w.kind='drop_index' AND x.indisreplident
                 AND i.relnamespace=$1 AND i.relname::text=w.name COLLATE "C")
    "#,&[&live.schema_oid,&tables,&names,&kinds]).await?;
    if !row.try_get::<_, bool>(0)? {
        return Err(MigrationError::new(
            Failure::Denied,
            "The live PostgreSQL role or database does not permit all reviewed schema changes.",
        ));
    }
    if !row.try_get::<_, bool>(2)? {
        return Err(MigrationError::new(
            Failure::Stale,
            "A reviewed step would drop or replace an index that is the table's replica identity. Capture the target again and review the new comparison.",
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
