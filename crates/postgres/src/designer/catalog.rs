use super::*;
use futures_util::TryStreamExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_postgres::Client;

// The signature includes physical IDs for all reviewed definitions. Statistics of
// data contents, storage-file addresses, and transient row counts are outside DDL.
const RECORDS: &str = include_str!("catalog.sql");
const ORIGIN: &str = r#"
SELECT current_database()::text,session_user::text,current_user::text,
       coalesce('['||host(inet_server_addr())||']:'||inet_server_port()::text,'local socket'),
       current_setting('server_version'),d.oid,n.oid,c.oid,l.oid,r.oid,
       to_char(timezone('UTC',pg_postmaster_start_time()),'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
       has_function_privilege('pg_catalog.pg_control_system()','EXECUTE'),
       current_setting('max_identifier_length')::int,
       pg_has_role(c.relowner,'USAGE') AND NOT pg_is_in_recovery()
         AND current_setting('default_transaction_read_only')='off',
       c.relkind='r' AND NOT c.relispartition AND c.relpersistence<>'t' AND c.reloftype=0
         AND c.relam=(SELECT oid FROM pg_am WHERE amname='heap')
         AND NOT EXISTS (SELECT FROM pg_inherits WHERE inhparent=c.oid OR inhrelid=c.oid)
         AND NOT EXISTS (SELECT FROM pg_depend WHERE classid='pg_class'::regclass AND objid=c.oid AND deptype='e'),
       NOT EXISTS (SELECT FROM (
         SELECT k.confrelid AS oid FROM pg_constraint k WHERE k.conrelid=c.oid AND k.contype='f'
         UNION ALL
         SELECT k.conrelid FROM pg_constraint k WHERE k.confrelid=c.oid AND k.contype='f'
         UNION ALL
         SELECT g.tgconstrrelid FROM pg_trigger g WHERE g.tgrelid=c.oid AND g.tgconstrrelid<>0
       ) related JOIN pg_class f ON f.oid=related.oid
       WHERE NOT (has_schema_privilege(f.relnamespace,'USAGE') AND has_table_privilege(f.oid,'SELECT')))
FROM pg_database d,pg_roles l,pg_roles r,pg_namespace n JOIN pg_class c ON c.relnamespace=n.oid
WHERE d.datname=current_database() AND l.rolname=session_user AND r.rolname=current_user
 AND n.nspname::text COLLATE "C"=$1 AND c.relname::text COLLATE "C"=$2
 AND has_schema_privilege(n.oid,'USAGE') AND has_table_privilege(c.oid,'SELECT')
"#;

pub(super) struct Observed {
    pub base: Baseline,
    records: Vec<Record>,
}
struct Record {
    kind: String,
    name: String,
    definition: String,
    signature: String,
    ordinal: i32,
}

impl Observed {
    pub fn fingerprint(&self, additions: Option<&DesignerDraft>) -> String {
        let mut hash = Sha256::new();
        for rec in &self.records {
            if additions.is_some_and(|d| {
                (rec.kind == "column" && rec.name == d.column)
                    || (matches!(rec.kind.as_str(), "constraint" | "index")
                        && d.unique_name.as_ref() == Some(&rec.name))
            }) {
                continue;
            }
            hash.update(rec.ordinal.to_be_bytes());
            for field in [&rec.kind, &rec.name, &rec.definition, &rec.signature] {
                hash.update((field.len() as u64).to_be_bytes());
                hash.update(field.as_bytes());
            }
        }
        format!("{:x}", hash.finalize())
    }
}

fn malformed() -> MigrationError {
    error(
        Failure::Database,
        "A native PostgreSQL definition was incomplete.",
        None,
    )
}
const RECORD_LIMIT: usize = 1024;
const BYTE_LIMIT: usize = 512 * 1024;
const FIELD_LIMIT: i32 = 64 * 1024;

pub(super) async fn authority(c: &Client, schema: &str, table: &str) -> Result<Baseline> {
    if schema.starts_with("pg_") || schema == "information_schema" {
        return Err(error(
            Failure::Denied,
            "The table designer requires a user schema.",
            None,
        ));
    }
    let r = c
        .query_opt(ORIGIN, &[&schema, &table])
        .await?
        .ok_or_else(stale)?;
    if !r.try_get::<_, bool>(14)? {
        return Err(error(
            Failure::Denied,
            "The table designer requires a standalone ordinary heap table.",
            None,
        ));
    }
    if !r.try_get::<_, bool>(15)? {
        return Err(error(
            Failure::Denied,
            "Related constraint definitions are unavailable to this role.",
            None,
        ));
    }
    let cluster = cluster(c, r.try_get(11)?).await?;
    Ok(Baseline {
        database: r.try_get(0)?,
        schema: schema.into(),
        table: table.into(),
        login: r.try_get(1)?,
        role: r.try_get(2)?,
        server: r.try_get(3)?,
        server_version: r.try_get(4)?,
        database_oid: r.try_get(5)?,
        schema_oid: r.try_get(6)?,
        table_oid: r.try_get(7)?,
        login_oid: r.try_get(8)?,
        role_oid: r.try_get(9)?,
        server_start: r.try_get(10)?,
        cluster,
        max_identifier_bytes: r
            .try_get::<_, i32>(12)?
            .try_into()
            .map_err(|_| malformed())?,
        can_alter: r.try_get(13)?,
        columns: Vec::new(),
        definitions: Vec::new(),
        fingerprint: String::new(),
    })
}

// PostgreSQL validates EXECUTE on function expressions even in an unchosen CASE arm.
async fn cluster(c: &Client, readable: bool) -> Result<Option<String>> {
    if !readable {
        return Ok(None);
    }
    Ok(Some(
        c.query_one(
            "SELECT system_identifier::text FROM pg_control_system()",
            &[],
        )
        .await?
        .try_get(0)?,
    ))
}

const SCHEMA_ORIGIN: &str = r#"
SELECT current_database()::text,session_user::text,current_user::text,
       coalesce('['||host(inet_server_addr())||']:'||inet_server_port()::text,'local socket'),
       current_setting('server_version'),d.oid,n.oid,l.oid,r.oid,
       to_char(timezone('UTC',pg_postmaster_start_time()),'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
       has_function_privilege('pg_catalog.pg_control_system()','EXECUTE'),
       current_setting('max_identifier_length')::int,
       has_schema_privilege(n.oid,'CREATE') AND NOT pg_is_in_recovery()
         AND current_setting('default_transaction_read_only')='off'
FROM pg_database d,pg_roles l,pg_roles r,pg_namespace n
WHERE d.datname=current_database() AND l.rolname=session_user AND r.rolname=current_user
 AND n.nspname::text COLLATE "C"=$1 AND has_schema_privilege(n.oid,'USAGE')
"#;

/// The schema and role a new table would belong to. `can_alter` reports whether the
/// role may create a table there; the table OID is zero and nothing is fingerprinted.
pub(super) async fn schema_authority(c: &Client, schema: &str, table: &str) -> Result<Baseline> {
    if schema.starts_with("pg_") || schema == "information_schema" {
        return Err(error(
            Failure::Denied,
            "The table designer requires a user schema.",
            None,
        ));
    }
    let r = c
        .query_opt(SCHEMA_ORIGIN, &[&schema])
        .await?
        .ok_or_else(stale)?;
    Ok(Baseline {
        database: r.try_get(0)?,
        schema: schema.into(),
        table: table.into(),
        login: r.try_get(1)?,
        role: r.try_get(2)?,
        server: r.try_get(3)?,
        server_version: r.try_get(4)?,
        database_oid: r.try_get(5)?,
        schema_oid: r.try_get(6)?,
        table_oid: 0,
        login_oid: r.try_get(7)?,
        role_oid: r.try_get(8)?,
        server_start: r.try_get(9)?,
        cluster: cluster(c, r.try_get(10)?).await?,
        max_identifier_bytes: r
            .try_get::<_, i32>(11)?
            .try_into()
            .map_err(|_| malformed())?,
        can_alter: r.try_get(12)?,
        columns: Vec::new(),
        definitions: Vec::new(),
        fingerprint: String::new(),
    })
}

/// Whether a relation or type in the schema already has this name. `CREATE TABLE` also
/// creates a row type of the same name.
pub(super) async fn occupied(c: &Client, schema_oid: u32, table: &str) -> Result<bool> {
    let r = c
        .query_one(
            r#"SELECT EXISTS(SELECT FROM pg_class WHERE relnamespace=$1 AND relname::text COLLATE "C"=$2)
                 OR EXISTS(SELECT FROM pg_type WHERE typnamespace=$1 AND typname::text COLLATE "C"=$2)"#,
            &[&schema_oid, &table],
        )
        .await?;
    Ok(r.try_get(0)?)
}

/// The relation that holds this name in the schema now, if one does.
pub(super) async fn holder(c: &Client, schema_oid: u32, table: &str) -> Result<Option<u32>> {
    let row = c
        .query_opt(
            r#"SELECT oid FROM pg_class WHERE relnamespace=$1 AND relname::text COLLATE "C"=$2"#,
            &[&schema_oid, &table],
        )
        .await?;
    Ok(match row {
        Some(row) => Some(row.try_get(0)?),
        None => None,
    })
}

/// The schema and name an ordinary table with this OID has now.
pub(super) async fn location(c: &Client, oid: u32) -> Result<Option<(String, String)>> {
    let row = c
        .query_opt(
            "SELECT n.nspname::text,c.relname::text FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE c.oid=$1 AND c.relkind='r'",
            &[&oid],
        )
        .await?;
    Ok(match row {
        Some(row) => Some((row.try_get(0)?, row.try_get(1)?)),
        None => None,
    })
}

/// The kind of the definitions that list the privileges a new table would start with.
pub(super) const DEFAULT_PRIVILEGE: &str = "default privilege";

/// Default privileges PostgreSQL would apply to a table this role creates in this schema.
async fn default_privileges(c: &Client, b: &Baseline) -> Result<Vec<DesignerDefinition>> {
    let rows = c
        .query(
            "SELECT CASE WHEN defaclnamespace=0 THEN 'every schema' ELSE 'this schema' END,defaclacl::text FROM pg_default_acl WHERE defaclobjtype='r' AND defaclrole=$1 AND defaclnamespace IN (0,$2) ORDER BY defaclnamespace",
            &[&b.role_oid, &b.schema_oid],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(DesignerDefinition {
                kind: DEFAULT_PRIVILEGE.into(),
                name: row.try_get(0)?,
                definition: row.try_get(1)?,
            })
        })
        .collect()
}

/// The reviewed starting point for a new table: its schema and role, with the name free,
/// and the default privileges the table would be created with.
pub(super) async fn vacancy(c: &Client, schema: &str, table: &str) -> Result<Baseline> {
    let mut base = schema_authority(c, schema, table).await?;
    if occupied(c, base.schema_oid, table).await? {
        return Err(occupied_name());
    }
    base.definitions = default_privileges(c, &base).await?;
    base.fingerprint = ABSENT.into();
    Ok(base)
}

pub(super) async fn admission_create(
    c: &Client,
    b: &Baseline,
    layout: &create::Layout,
) -> Result<()> {
    if !b.can_alter {
        return Err(error(
            Failure::Denied,
            "This PostgreSQL role or database cannot create a table in the selected schema.",
            None,
        ));
    }
    let names: Vec<&str> = layout.constraints.iter().map(|k| k.name.as_str()).collect();
    let r = c
        .query_one(
            r#"SELECT EXISTS(SELECT FROM pg_event_trigger WHERE evtenabled<>'D'),
                 EXISTS(SELECT FROM pg_class WHERE relnamespace=$1 AND relname::text COLLATE "C"=ANY($2))"#,
            &[&b.schema_oid, &names],
        )
        .await?;
    if r.try_get::<_, bool>(0)? {
        return Err(error(
            Failure::Denied,
            "Enabled database DDL event triggers exceed this reviewed change.",
            None,
        ));
    }
    if r.try_get::<_, bool>(1)? {
        return Err(collision());
    }
    Ok(())
}

/// Prove the created table is the reviewed one: the same columns in order with their
/// types, nullability and identity, a default exactly where one was reviewed, exactly the
/// reviewed keys, the reviewed comment, the reviewing role as owner, and no trigger, rule,
/// policy, extended statistics or security label. Privileges are granted only when the
/// review listed default privileges. The default expressions and the privileges
/// themselves are held by the fingerprint, not compared with the review here.
pub(super) async fn created_shape(
    c: &Client,
    seen: &Observed,
    layout: &create::Layout,
    reviewed: &Baseline,
) -> Result<bool> {
    let oid = seen.base.table_oid;
    let owned = c
        .query_one(
            "SELECT relowner=$2 AND (relacl IS NULL OR $3) FROM pg_class WHERE oid=$1",
            &[&oid, &reviewed.role_oid, &!reviewed.definitions.is_empty()],
        )
        .await?;
    if !owned.try_get::<_, bool>(0)? {
        return Ok(false);
    }
    let columns = c
        .query(
            r#"SELECT a.attname::text,format_type(a.atttypid,a.atttypmod),
                 a.attnotnull AND NOT EXISTS (SELECT FROM pg_constraint nn WHERE nn.conrelid=a.attrelid
                   AND nn.contype='n' AND nn.conkey[1]=a.attnum AND NOT nn.convalidated),a.atthasdef,
                 a.attidentity::text,
                 a.attgenerated='' AND a.attislocal AND a.attndims=0 AND a.attcollation=t.typcollation
                   AND col_description(a.attrelid,a.attnum) IS NULL
               FROM pg_attribute a JOIN pg_type t ON t.oid=a.atttypid
               WHERE a.attrelid=$1 AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum"#,
            &[&oid],
        )
        .await?;
    if columns.len() != layout.columns.len() {
        return Ok(false);
    }
    for (row, expected) in columns.iter().zip(&layout.columns) {
        if row.try_get::<_, String>(0)? != expected.name
            || row.try_get::<_, String>(1)? != expected.native
            || row.try_get::<_, bool>(2)? != expected.not_null
            || row.try_get::<_, bool>(3)? != expected.has_default
            || row.try_get::<_, String>(4)? != expected.identity
            || !row.try_get::<_, bool>(5)?
        {
            return Ok(false);
        }
    }
    // PostgreSQL 18 also records NOT NULL as constraints of type 'n'.
    let keys = c
        .query(
            r#"SELECT k.conname::text,k.contype::text,
                 ARRAY(SELECT a.attname::text FROM unnest(k.conkey) WITH ORDINALITY u(num,ord)
                       JOIN pg_attribute a ON a.attrelid=k.conrelid AND a.attnum=u.num ORDER BY u.ord),
                 k.convalidated AND NOT k.condeferrable AND NOT k.condeferred
               FROM pg_constraint k WHERE k.conrelid=$1 AND k.contype<>'n'"#,
            &[&oid],
        )
        .await?;
    if keys.len() != layout.constraints.len() {
        return Ok(false);
    }
    for row in &keys {
        let name: String = row.try_get(0)?;
        let kind: String = row.try_get(1)?;
        let Some(expected) = layout.constraints.iter().find(|k| k.name == name) else {
            return Ok(false);
        };
        if kind != if expected.primary { "p" } else { "u" }
            || row.try_get::<_, Vec<String>>(2)? != expected.columns
            || !row.try_get::<_, bool>(3)?
        {
            return Ok(false);
        }
    }
    let attached = seen.records.iter().filter(|r| r.kind == "index").count()
        == layout.constraints.len()
        && !seen.records.iter().any(|r| {
            matches!(
                r.kind.as_str(),
                "trigger" | "rule" | "policy" | "statistics" | "security label" | "dropped"
            )
        });
    let comment: Option<String> = c
        .query_one("SELECT obj_description($1,'pg_class')", &[&oid])
        .await?
        .try_get(0)?;
    Ok(attached && comment == layout.comment)
}

pub(super) async fn inspect(c: &Client, schema: &str, table: &str) -> Result<Observed> {
    let mut base = authority(c, schema, table).await?;
    let ns = c
        .query_one(
            "SELECT objid FROM pg_get_object_address('schema',ARRAY[$1::text],ARRAY[]::text[])",
            &[&schema],
        )
        .await?;
    if ns.try_get::<_, u32>(0)? != base.schema_oid {
        return Err(stale());
    }
    let lock=c.query_one("SELECT EXISTS (SELECT FROM pg_locks WHERE pid=pg_backend_pid() AND locktype='relation' AND relation=$1 AND granted AND mode IN ('AccessShareLock','AccessExclusiveLock'))",&[&base.table_oid]).await?;
    if !lock.try_get::<_, bool>(0)? {
        return Err(stale());
    }
    let mut records = Vec::new();
    let rows = c
        .query_raw(
            RECORDS,
            [
                &base.table_oid as &(dyn tokio_postgres::types::ToSql + Sync),
                &FIELD_LIMIT,
            ],
        )
        .await?;
    tokio::pin!(rows);
    let mut total = 0;
    while let Some(r) = rows.try_next().await? {
        let rec = Record {
            kind: r.try_get(0)?,
            name: r.try_get(1)?,
            definition: r.try_get::<_, Option<String>>(2)?.ok_or_else(limit)?,
            signature: r.try_get::<_, Option<String>>(3)?.ok_or_else(limit)?,
            ordinal: r.try_get(4)?,
        };
        total += rec.definition.len() + rec.name.len() + rec.kind.len() + rec.signature.len();
        if records.len() == RECORD_LIMIT || total > BYTE_LIMIT {
            return Err(limit());
        }
        if rec.kind == "column" {
            let sig: Value = serde_json::from_str(&rec.signature).map_err(|_| malformed())?;
            let attrs = &sig["attribute"];
            let expression = sig["expression"].as_str().map(str::to_owned);
            // PostgreSQL 18 sets attnotnull for a NOT VALID constraint, whose existing rows can hold NULL.
            let declared = attrs["attnotnull"].as_bool().ok_or_else(malformed)?;
            let unvalidated = sig["unvalidated"].as_bool().ok_or_else(malformed)?;
            base.columns.push(DesignerColumn {
                name: rec.name.clone(),
                native_type: rec.definition.clone(),
                nullable: !declared || unvalidated,
                expression: expression.clone(),
            });
            let mut details = rec.definition.clone();
            if declared {
                details.push_str(if unvalidated {
                    " NOT NULL NOT VALID"
                } else {
                    " NOT NULL"
                });
            }
            if let Some(expr) = expression {
                if attrs["attgenerated"]
                    .as_str()
                    .is_some_and(|k| !k.is_empty())
                {
                    details.push_str(&format!(
                        " GENERATED ALWAYS AS ({expr}) {}",
                        if attrs["attgenerated"] == "s" {
                            "STORED"
                        } else {
                            "VIRTUAL"
                        }
                    ));
                } else {
                    details.push_str(&format!(" DEFAULT {expr}"));
                }
            }
            if let Some(identity) = attrs["attidentity"].as_str().filter(|k| !k.is_empty()) {
                details.push_str(if identity == "a" {
                    " GENERATED ALWAYS AS IDENTITY"
                } else {
                    " GENERATED BY DEFAULT AS IDENTITY"
                });
            }
            if let Some(comment) = sig["comment"].as_str() {
                details.push_str(&format!(" · {comment}"));
            }
            base.definitions.push(DesignerDefinition {
                kind: "column".into(),
                name: rec.name.clone(),
                definition: details,
            });
        } else if rec.kind != "dropped" && (rec.kind != "table" || !rec.definition.is_empty()) {
            base.definitions.push(DesignerDefinition {
                kind: if rec.kind == "table" {
                    "comment".into()
                } else {
                    rec.kind.clone()
                },
                name: rec.name.clone(),
                definition: rec.definition.clone(),
            });
        }
        records.push(rec);
    }
    let mut observation = Observed { base, records };
    observation.base.fingerprint = observation.fingerprint(None);
    if serde_json::to_vec(&observation.base)
        .map_err(|_| malformed())?
        .len()
        > BYTE_LIMIT
    {
        return Err(limit());
    }
    Ok(observation)
}

pub(super) async fn check_additions(
    c: &Client,
    b: &Baseline,
    d: &DesignerDraft,
    native: &str,
) -> Result<bool> {
    let has_default = create::stores_default(d.default.as_ref());
    let row=c.query_one(r#"SELECT format_type(a.atttypid,a.atttypmod)=$3 AND NOT a.attnotnull
      AND a.attndims=0 AND a.atthasdef=$6 AND a.attidentity='' AND a.attgenerated='' AND a.attislocal
      AND a.attcollation=t.typcollation AND col_description(a.attrelid,a.attnum) IS NULL AND
      ($4::text IS NULL OR EXISTS (SELECT FROM pg_constraint k JOIN pg_index i ON i.indexrelid=k.conindid
       JOIN pg_class ix ON ix.oid=i.indexrelid JOIN pg_am am ON am.oid=ix.relam
       WHERE k.conrelid=a.attrelid AND k.conname::text COLLATE "C"=$4 AND k.contype='u'
         AND k.conkey=ARRAY[a.attnum] AND k.convalidated AND NOT k.condeferrable AND NOT k.condeferred
         AND i.indrelid=a.attrelid AND ix.relnamespace=$5 AND ix.relname::text COLLATE "C"=$4
         AND am.amname='btree' AND i.indisunique AND i.indisvalid AND i.indisready AND i.indislive
         AND i.indimmediate AND NOT i.indnullsnotdistinct AND i.indnatts=1 AND i.indnkeyatts=1
         AND i.indkey[0]=a.attnum AND i.indexprs IS NULL AND i.indpred IS NULL
         AND obj_description(k.oid,'pg_constraint') IS NULL AND obj_description(ix.oid,'pg_class') IS NULL))
      FROM pg_attribute a JOIN pg_type t ON t.oid=a.atttypid
      WHERE a.attrelid=$1 AND a.attname::text COLLATE "C"=$2 AND NOT a.attisdropped"#,
      &[&b.table_oid,&d.column,&native,&d.unique_name,&b.schema_oid,&has_default]).await?;
    Ok(row.try_get(0)?)
}

pub(super) async fn admission(c: &Client, b: &Baseline, d: &DesignerDraft) -> Result<()> {
    if !b.can_alter {
        return Err(error(
            Failure::Denied,
            "This PostgreSQL role or database cannot alter the selected table.",
            None,
        ));
    }
    let r=c.query_one(r#"SELECT EXISTS(SELECT FROM pg_event_trigger WHERE evtenabled<>'D'),
      EXISTS(SELECT FROM pg_class WHERE relnamespace=$1 AND relname::text COLLATE "C"=$2),
      EXISTS(SELECT FROM pg_attribute WHERE attrelid=$3 AND attname::text COLLATE "C"=$4 AND NOT attisdropped)"#,
      &[&b.schema_oid,&d.unique_name,&b.table_oid,&d.column]).await?;
    if r.try_get::<_, bool>(0)? {
        return Err(error(
            Failure::Denied,
            "Enabled database DDL event triggers exceed this reviewed change.",
            None,
        ));
    }
    if r.try_get::<_, bool>(1)? {
        return Err(collision());
    }
    if r.try_get::<_, bool>(2)? {
        return Err(duplicate());
    }
    Ok(())
}
