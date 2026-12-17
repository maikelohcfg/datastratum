use std::str::FromStr;
use std::sync::Arc;

use datastratum_core::{Row, Value};

use super::{
    BoundText, ForeignKey, ForeignKeyColumn, SessionKey, Table, TableColumn, TableError, TableKey,
    TablePrivileges, catalog_rows, quote,
};
use crate::Session;

// These static queries run with the system catalog search path. Use actual
// catalog OIDs and attribute numbers throughout, including composite key order.
// PostgreSQL 18 sets attnotnull for a NOT VALID NOT NULL constraint, whose
// column can still hold NULLs. Only a validated constraint excludes them.
const RELATION: &str = r#"
SELECT c.oid, n.nspname::text, c.relname::text, c.relkind::text,
       current_user::text, r.oid, d.oid, c.relfilenode,
       EXISTS (SELECT FROM pg_inherits i WHERE i.inhparent=c.oid OR i.inhrelid=c.oid),
       c.relhasrules, c.relrowsecurity, c.relforcerowsecurity,
       has_table_privilege(c.oid,'SELECT'), has_table_privilege(c.oid,'INSERT'),
       has_table_privilege(c.oid,'UPDATE'), has_table_privilege(c.oid,'DELETE'),d.datname::text,c.reltype,
       current_setting('default_transaction_read_only')::bool OR pg_is_in_recovery(),
       CASE WHEN c.relkind IN ('v','m') THEN encode(sha256(convert_to(pg_get_viewdef(c.oid),'UTF8')),'hex') ELSE '' END,
       coalesce(inet_server_addr()::text,'local'),coalesce(inet_server_port(),0)
FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
JOIN pg_roles r ON r.rolname=current_user
JOIN pg_database d ON d.datname=current_database()
WHERE n.nspname::text COLLATE "C"=$1 AND c.relname::text COLLATE "C"=$2
  AND c.relkind IN ('r','p','v','m','f')
  AND has_schema_privilege(n.oid,'USAGE') AND has_any_column_privilege(c.oid,'SELECT')
"#;

const COLUMNS: &str = "
SELECT a.attnum, a.attname::text, t.oid, n.nspname::text, t.typname::text,
       format_type(t.oid,a.atttypmod), a.atttypmod, a.attcollation,
       NOT ((a.attnotnull AND NOT EXISTS (SELECT FROM pg_constraint nn WHERE nn.conrelid=a.attrelid AND nn.contype='n' AND nn.conkey[1]=a.attnum AND NOT nn.convalidated)) OR t.typnotnull), a.atthasdef, a.attgenerated::text,
       a.attidentity::text, COALESCE(d.oid,0::oid),
       has_column_privilege(a.attrelid,a.attnum,'SELECT'),
       has_column_privilege(a.attrelid,a.attnum,'INSERT'),
       has_column_privilege(a.attrelid,a.attnum,'UPDATE'), format_type(t.oid,-1),
       t.typtype='e',
       CASE WHEN t.typtype='e' AND has_column_privilege(a.attrelid,a.attnum,'SELECT') THEN
         (SELECT CASE WHEN count(*) <= 128 AND COALESCE(sum(octet_length(e.enumlabel::text)),0) <= 8192
            THEN COALESCE(json_agg(e.enumlabel::text ORDER BY e.enumsortorder),'[]'::json)::text ELSE '[]' END
            FROM pg_enum e WHERE e.enumtypid=t.oid)
         ELSE '[]' END
FROM pg_attribute a JOIN pg_type t ON t.oid=a.atttypid
JOIN pg_namespace n ON n.oid=t.typnamespace
LEFT JOIN pg_attrdef d ON (d.adrelid,d.adnum)=(a.attrelid,a.attnum)
WHERE a.attrelid=$1 AND a.attnum>0 AND NOT a.attisdropped
ORDER BY a.attnum LIMIT 1601";

const KEY: &str = "
WITH candidate AS (
  SELECT i.indexrelid,i.indkey,i.indnkeyatts,i.indisprimary FROM pg_index i
  JOIN pg_class idx ON idx.oid=i.indexrelid JOIN pg_am am ON am.oid=idx.relam
  WHERE i.indrelid=$1 AND i.indisunique AND i.indisvalid AND i.indisready
    AND i.indislive AND i.indimmediate AND i.indpred IS NULL AND i.indexprs IS NULL
    AND am.amname='btree'
    AND NOT EXISTS (
      SELECT FROM generate_series(0,i.indnkeyatts-1) AS g(pos)
      LEFT JOIN pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=i.indkey[g.pos]
      LEFT JOIN pg_opclass op ON op.oid=i.indclass[g.pos]
      WHERE a.attnum IS NULL OR a.attnum<=0 OR a.attisdropped OR NOT a.attnotnull
         OR NOT NOT EXISTS (SELECT FROM pg_constraint nn WHERE nn.conrelid=a.attrelid AND nn.contype='n' AND nn.conkey[1]=a.attnum AND NOT nn.convalidated)
         OR NOT has_column_privilege(a.attrelid,a.attnum,'SELECT')
         OR a.atttypid NOT IN (16,17,19,20,21,23,25,26,700,701,1042,1043,1082,1083,1114,1184,1700,2950)
         OR NOT op.opcdefault OR op.opcnamespace<>'pg_catalog'::regnamespace
         OR i.indcollation[g.pos]<>a.attcollation
    )
  ORDER BY i.indisprimary DESC,i.indnkeyatts,i.indexrelid LIMIT 1
)
SELECT c.indexrelid,c.indisprimary,c.indkey[g.pos] FROM candidate c
CROSS JOIN LATERAL generate_series(0,c.indnkeyatts-1) AS g(pos) ORDER BY g.pos";

const FOREIGN_KEYS: &str = "
SELECT k.oid,k.conname::text,c.oid,n.nspname::text,c.relname::text,
       src.attnum,dst.attnum,dst.attname::text,dst.atttypid,
       o.oprnamespace='pg_catalog'::regnamespace AND o.oprname='=',
       src.attcollation=dst.attcollation
          AND (o.oprleft=dst.atttypid OR (dst.atttypid=1043 AND o.oprleft=25))
          AND (o.oprright=src.atttypid OR (src.atttypid=1043 AND o.oprright=25)),
       k.convalidated AND COALESCE((to_jsonb(k)->>'conenforced')::boolean,true)
          AND NOT COALESCE((to_jsonb(k)->>'conperiod')::boolean,false)
          AND NOT EXISTS (SELECT FROM pg_trigger tr WHERE tr.tgconstraint=k.oid
                          AND tr.tgisinternal AND tr.tgenabled NOT IN ('O','A'))
FROM pg_constraint k JOIN pg_class c ON c.oid=k.confrelid
JOIN pg_namespace n ON n.oid=c.relnamespace
CROSS JOIN LATERAL generate_subscripts(k.conkey,1) AS g(pos)
JOIN pg_attribute src ON src.attrelid=k.conrelid AND src.attnum=k.conkey[g.pos]
JOIN pg_attribute dst ON dst.attrelid=k.confrelid AND dst.attnum=k.confkey[g.pos]
JOIN pg_operator o ON o.oid=k.conpfeqop[g.pos]
WHERE k.conrelid=$1 AND k.contype='f' AND has_schema_privilege(n.oid,'USAGE')
  AND NOT EXISTS (SELECT FROM generate_subscripts(k.conkey,1) AS p(i)
                  WHERE NOT has_column_privilege(k.conrelid,k.conkey[p.i],'SELECT')
                     OR NOT has_column_privilege(k.confrelid,k.confkey[p.i],'SELECT'))
ORDER BY k.oid,g.pos LIMIT 2049";

/// A scoped search path prevents an object's schema or a role default from
/// shadowing catalog relations, functions, casts, operators, or collations.
/// Restore the caller's search path before any user DML or triggers execute.
pub(super) async fn describe(
    session: &mut Session,
    schema: &str,
    name: &str,
) -> Result<Table, TableError> {
    let mut path = catalog_rows(
        session,
        "SELECT pg_catalog.current_setting('search_path')",
        &[],
        1,
    )
    .await?;
    let original = Cells::new(path.pop().ok_or(TableError::Catalog)?).text()?;
    super::command(session, "SET LOCAL search_path TO pg_catalog, pg_temp").await?;
    let result = descriptor(session, schema, name).await;
    if session.transaction_status() == crate::TransactionStatus::Active {
        catalog_rows(
            session,
            "SELECT pg_catalog.set_config('search_path',$1,true)",
            &[&BoundText(&original)],
            1,
        )
        .await?;
    }
    result
}

async fn descriptor(session: &mut Session, schema: &str, name: &str) -> Result<Table, TableError> {
    let mut relation = catalog_rows(
        session,
        RELATION,
        &[&BoundText(schema), &BoundText(name)],
        1,
    )
    .await?;
    let mut row = Cells::new(relation.pop().ok_or(TableError::Unavailable)?);
    let oid = row.number()?;
    let schema = row.text()?;
    let name = row.text()?;
    let kind = match row.text()?.as_str() {
        "r" => "table",
        "p" => "partitioned_table",
        "v" => "view",
        "m" => "materialized_view",
        "f" => "foreign_table",
        _ => return Err(TableError::Catalog),
    }
    .to_owned();
    let role = row.text()?;
    let role_oid = row.number()?;
    let database_oid = row.number()?;
    let file_node = row.number()?;
    let inherited = row.flag()?;
    let rules = row.flag()?;
    let row_security = row.flag()?;
    let force_row_security = row.flag()?;
    let privileges = TablePrivileges {
        select: row.flag()?,
        insert: row.flag()?,
        update: row.flag()?,
        delete: row.flag()?,
    };
    let database_name = row.text()?;
    let row_type_oid = row.number()?;
    let read_only_connection = row.flag()?;
    let view_definition_digest = row.text()?;
    let server_address = row.text()?;
    let server_port = row.number()?;
    let columns = catalog_rows(session, COLUMNS, &[&oid], 1600)
        .await?
        .into_iter()
        .map(column)
        .collect::<Result<Vec<_>, _>>()?;
    let mut key: Option<TableKey> = None;
    // An ordinary parent's unique indexes do not enforce uniqueness across
    // child tables. Unkeyed relations still expose their readable values.
    if kind == "partitioned_table" || (kind == "table" && !inherited) {
        for raw in catalog_rows(session, KEY, &[&oid], 32).await? {
            let mut r = Cells::new(raw);
            let index_oid = r.number()?;
            let primary = r.flag()?;
            key.get_or_insert_with(|| TableKey {
                index_oid,
                primary,
                columns: Vec::new(),
            })
            .columns
            .push(r.number()?);
        }
    }
    let mut foreign_keys: Vec<ForeignKey> = Vec::new();
    for raw in catalog_rows(session, FOREIGN_KEYS, &[&oid], 2048).await? {
        let mut r = Cells::new(raw);
        let constraint_oid = r.number()?;
        let constraint_name = r.text()?;
        let target_oid = r.number()?;
        let target_schema = r.text()?;
        let target_name = r.text()?;
        let pair = ForeignKeyColumn {
            source: r.number()?,
            target: r.number()?,
            target_name: r.text()?,
            target_type_oid: r.number()?,
            native_equality: r.flag()?,
            builder_equality: r.flag()?,
        };
        let builder_enforced = r.flag()?;
        match foreign_keys.last_mut() {
            Some(fk) if fk.oid == constraint_oid => fk.columns.push(pair),
            _ => foreign_keys.push(ForeignKey {
                oid: constraint_oid,
                name: constraint_name,
                target_oid,
                target_schema,
                target_name,
                columns: vec![pair],
                builder_enforced,
            }),
        }
    }
    Ok(Table {
        session: SessionKey(Arc::downgrade(&session.wire)),
        definition: Arc::new(super::TableDefinition {
            oid,
            schema,
            name,
            kind,
            role,
            columns,
            key,
            privileges,
            foreign_keys,
            database_oid,
            database_name,
            server_address,
            server_port,
            row_type_oid,
            view_definition_digest,
            read_only_connection,
            role_oid,
            file_node,
            inherited,
            rules,
            row_security,
            force_row_security,
        }),
    })
}

fn column(raw: Row) -> Result<TableColumn, TableError> {
    let mut r = Cells::new(raw);
    let attnum = r.number()?;
    let name = r.text()?;
    let type_oid = r.number()?;
    let type_schema = r.text()?;
    let type_name = r.text()?;
    let display = r.text()?;
    let native_type = if type_schema == "pg_catalog" {
        display
    } else {
        format!("{}.{}", quote(&type_schema), quote(&type_name))
    };
    let type_modifier = r.number()?;
    let collation = r.number()?;
    let nullable = r.flag()?;
    let has_default = r.flag()?;
    let generated = !r.text()?.is_empty();
    let identity_mode = r.text()?;
    Ok(TableColumn {
        attnum,
        name,
        type_oid,
        native_type,
        type_schema,
        type_name,
        type_modifier,
        collation,
        nullable,
        has_default,
        generated,
        identity: !identity_mode.is_empty(),
        identity_always: identity_mode == "a",
        default_oid: r.number()?,
        selectable: r.flag()?,
        insertable: r.flag()?,
        updatable: r.flag()?,
        unmodified_type: r.text()?,
        is_enum: r.flag()?,
        enum_options: serde_json::from_str(&r.text()?).map_err(|_| TableError::Catalog)?,
    })
}

struct Cells(std::vec::IntoIter<Value>);

impl Cells {
    fn new(row: Row) -> Self {
        Self(row.into_iter())
    }
    fn text(&mut self) -> Result<String, TableError> {
        match self.0.next() {
            Some(Value::Text(s)) => Ok(s),
            _ => Err(TableError::Catalog),
        }
    }
    fn flag(&mut self) -> Result<bool, TableError> {
        match self.0.next() {
            Some(Value::Bool(b)) => Ok(b),
            _ => Err(TableError::Catalog),
        }
    }
    fn number<N: FromStr>(&mut self) -> Result<N, TableError> {
        match self.0.next() {
            Some(Value::Int64(n) | Value::UInt64(n)) => n.parse().map_err(|_| TableError::Catalog),
            _ => Err(TableError::Catalog),
        }
    }
}
