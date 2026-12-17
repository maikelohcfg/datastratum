use crate::{Error, Session, TransactionStatus};
use datastratum_core::{
    DIAGRAM_MAX_COLUMNS, DIAGRAM_MAX_OBJECTS, DIAGRAM_MAX_PAIRS, DiagramCatalog,
    DiagramCatalogError, DiagramColumn, DiagramEngine, DiagramForeignKeyEnforcement,
    DiagramObjectRef, DiagramPage, DiagramPair, DiagramRelationship, LiveDiagram,
};
use std::collections::BTreeMap;
use tokio_postgres::Client;

const TABLES: &str = r#"
WITH visible AS NOT MATERIALIZED (
    SELECT c.oid,n.nspname::text COLLATE "C" AS schema,c.relname::text COLLATE "C" AS name
    FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
    WHERE c.relkind IN ('r','p','f') AND n.nspname !~ '^pg_(toast|temp)'
      AND has_schema_privilege(n.oid,'USAGE')
      AND (has_table_privilege(c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')
           OR has_any_column_privilege(c.oid,'SELECT,INSERT,UPDATE,REFERENCES'))
), focus AS (
    SELECT oid FROM visible WHERE schema=$8::text AND name=$9
), related AS (
    SELECT oid FROM focus
    UNION SELECT k.conrelid FROM focus f JOIN pg_constraint k ON k.confrelid=f.oid AND k.contype='f'
    UNION SELECT k.confrelid FROM focus f JOIN pg_constraint k ON k.conrelid=f.oid AND k.contype='f'
)
SELECT oid,schema,name FROM visible
WHERE (schema,name)>($1,$2)
  AND (schema NOT IN ('pg_catalog','information_schema') OR $4 OR $5::text IS NOT NULL OR oid IN (SELECT oid FROM focus))
  AND ($3='' OR strpos(lower(schema || '.' || name),lower($3))>0)
  AND ($5::text IS NULL OR (schema=$5 AND name=$6))
  AND ($8::text IS NULL OR oid IN (SELECT oid FROM related))
ORDER BY schema,name LIMIT $7
"#;

pub(super) const COLUMNS: &str = r#"
SELECT a.attrelid, a.attname::text,
       CASE WHEN octet_length(t.type_name)<=4096 THEN t.type_name END,
       NOT((a.attnotnull AND NOT EXISTS (SELECT FROM pg_constraint nn WHERE nn.conrelid=a.attrelid AND nn.contype='n' AND nn.conkey[1]=a.attnum AND NOT nn.convalidated)) OR typ.typnotnull),
       array_position(pk.conkey,a.attnum)
FROM pg_attribute a JOIN pg_type typ ON typ.oid=a.atttypid
LEFT JOIN pg_constraint pk ON pk.conrelid=a.attrelid AND pk.contype='p'
CROSS JOIN LATERAL (SELECT format_type(a.atttypid,a.atttypmod) AS type_name OFFSET 0) t
WHERE a.attrelid=ANY($1::oid[]) AND a.attnum>0 AND NOT a.attisdropped
  AND (has_table_privilege(a.attrelid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')
       OR has_column_privilege(a.attrelid,a.attnum,'SELECT,INSERT,UPDATE,REFERENCES'))
ORDER BY a.attrelid,a.attnum LIMIT $2
"#;

pub(super) const KEYS: &str = r#"
SELECT k.conrelid,k.conname::text,n.nspname::text,t.relname::text,
       CASE WHEN has_table_privilege(k.conrelid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')
                 OR has_column_privilege(k.conrelid,m.source,'SELECT,INSERT,UPDATE,REFERENCES')
            THEN s.attname::text END,
       CASE WHEN t.oid IS NOT NULL AND
                 (has_table_privilege(t.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')
                  OR has_column_privilege(t.oid,m.target,'SELECT,INSERT,UPDATE,REFERENCES'))
            THEN r.attname::text END,
       k.confupdtype::text,k.confdeltype::text,k.convalidated,k.oid::text,
       (k.condeferrable OR k.confmatchtype<>'s' OR k.conparentid<>0
        OR coalesce(jsonb_typeof(to_jsonb(k)->'confdelsetcols')='array',false)
        OR coalesce((to_jsonb(k)->>'conenforced')::bool=false,false)
        OR coalesce((to_jsonb(k)->>'conperiod')::bool,false)
        OR obj_description(k.oid,'pg_constraint') IS NOT NULL
        OR EXISTS (SELECT FROM pg_trigger tr WHERE tr.tgconstraint=k.oid AND tr.tgenabled<>'O')),
       coalesce((to_jsonb(k)->>'conenforced')::bool,true)
       AND NOT EXISTS (
           SELECT FROM pg_trigger tr
           WHERE tr.tgconstraint=k.oid AND
               tr.tgenabled NOT IN ('A', CASE
                   WHEN current_setting('session_replication_role')='replica' THEN 'R'::"char"
                   ELSE 'O'::"char" END)
       )
FROM pg_constraint k
CROSS JOIN LATERAL unnest(k.conkey,k.confkey) WITH ORDINALITY AS m(source,target,position)
JOIN pg_attribute s ON s.attrelid=k.conrelid AND s.attnum=m.source
LEFT JOIN pg_class t ON t.oid=k.confrelid AND has_schema_privilege(t.relnamespace,'USAGE')
  AND (has_table_privilege(t.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')
       OR has_any_column_privilege(t.oid,'SELECT,INSERT,UPDATE,REFERENCES'))
LEFT JOIN pg_namespace n ON n.oid=t.relnamespace
LEFT JOIN pg_attribute r ON r.attrelid=t.oid AND r.attnum=m.target
WHERE k.conrelid=ANY($1::oid[]) AND k.contype='f'
ORDER BY k.conrelid,k.conname COLLATE "C",m.position LIMIT $2
"#;

struct Read<'a> {
    session: &'a mut Session,
    finished: bool,
}
impl Drop for Read<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.session.retire();
        }
    }
}

impl Session {
    pub async fn live_diagram(&mut self, page: &DiagramPage) -> Result<LiveDiagram, Error> {
        if self.transaction_status() != TransactionStatus::Idle {
            return Err(Error::SessionClosed);
        }
        let mut read = Read {
            session: self,
            finished: false,
        };
        let client = read.session.client.as_ref().ok_or(Error::SessionClosed)?;
        client
            .batch_execute(
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
            SET LOCAL search_path TO pg_catalog, pg_temp;
            SET LOCAL statement_timeout TO '8s'",
            )
            .await
            .map_err(|error| Error::native(error, true))?;
        let result = observe(client, page).await;
        client
            .batch_execute("ROLLBACK")
            .await
            .map_err(|error| Error::native(error, true))?;
        read.finished = true;
        result
    }
}

async fn observe(client: &Client, page: &DiagramPage) -> Result<LiveDiagram, Error> {
    let native = |error| Error::native(error, true);
    let database: String = client
        .query_one("SELECT current_database()::text", &[])
        .await
        .map_err(native)?
        .try_get(0)
        .map_err(native)?;
    let (schema, name) = page.after.as_ref().map_or(("", ""), |table| {
        (table.schema.as_str(), table.name.as_str())
    });
    let exact_schema = page.exact.as_ref().map(|table| table.schema.as_str());
    let exact_name = page.exact.as_ref().map(|table| table.name.as_str());
    let related_schema = page.related_to.as_ref().map(|table| table.schema.as_str());
    let related_name = page.related_to.as_ref().map(|table| table.name.as_str());
    let mut tables = client
        .query(
            TABLES,
            &[
                &schema,
                &name,
                &page.search,
                &page.include_system_tables,
                &exact_schema,
                &exact_name,
                &(DIAGRAM_MAX_OBJECTS as i64 + 1),
                &related_schema,
                &related_name,
            ],
        )
        .await
        .map_err(native)?;
    let more = tables.len() > DIAGRAM_MAX_OBJECTS;
    tables.truncate(DIAGRAM_MAX_OBJECTS);
    let mut catalog = DiagramCatalog::new(DiagramEngine::Postgres, database);
    let mut objects = BTreeMap::<u32, DiagramObjectRef>::new();
    let mut last = None;
    for row in tables {
        let schema: String = row.try_get(1).map_err(native)?;
        let name: String = row.try_get(2).map_err(native)?;
        let name = DiagramObjectRef::new(schema, name);
        catalog.table(name.clone())?;
        objects.insert(row.try_get(0).map_err(native)?, name.clone());
        last = Some(name);
    }
    if page.names_only == Some(true) {
        let mut diagram = catalog.finish();
        diagram.next_after = last.filter(|_| more);
        return Ok(diagram);
    }
    let ids: Vec<_> = objects.keys().copied().collect();
    for row in client
        .query(COLUMNS, &[&ids, &(DIAGRAM_MAX_COLUMNS as i64 + 1)])
        .await
        .map_err(native)?
    {
        let id: u32 = row.try_get(0).map_err(native)?;
        let native_type: Option<String> = row.try_get(2).map_err(native)?;
        let position: Option<i32> = row.try_get(4).map_err(native)?;
        catalog.column(
            objects.get(&id).ok_or(DiagramCatalogError::Changed)?,
            DiagramColumn {
                name: row.try_get(1).map_err(native)?,
                native_type: native_type.ok_or(DiagramCatalogError::Limit)?,
                nullable: Some(row.try_get(3).map_err(native)?),
                primary_key_position: position.map(|position| position as u32),
            },
        )?;
    }
    for row in client
        .query(KEYS, &[&ids, &(DIAGRAM_MAX_PAIRS as i64 + 1)])
        .await
        .map_err(native)?
    {
        let id: u32 = row.try_get(0).map_err(native)?;
        let schema: Option<String> = row.try_get(2).map_err(native)?;
        let name: Option<String> = row.try_get(3).map_err(native)?;
        catalog.foreign_key(
            DiagramRelationship {
                source: objects
                    .get(&id)
                    .cloned()
                    .ok_or(DiagramCatalogError::Changed)?,
                target: schema
                    .zip(name)
                    .map(|(schema, name)| DiagramObjectRef::new(schema, name)),
                name: row.try_get(1).map_err(native)?,
                pairs: Vec::new(),
                on_update: action(row.try_get(6).map_err(native)?),
                on_delete: action(row.try_get(7).map_err(native)?),
                enforcement: if !row.try_get::<_, bool>(11).map_err(native)? {
                    DiagramForeignKeyEnforcement::Disabled
                } else if row.try_get::<_, bool>(8).map_err(native)? {
                    DiagramForeignKeyEnforcement::Enforced
                } else {
                    DiagramForeignKeyEnforcement::Unvalidated
                },
                native_id: Some(row.try_get(9).map_err(native)?),
                advanced: row.try_get(10).map_err(native)?,
            },
            DiagramPair {
                source: row.try_get(4).map_err(native)?,
                target: row.try_get(5).map_err(native)?,
            },
        )?;
    }
    let mut diagram = catalog.finish();
    if more {
        diagram.next_after = last;
    }
    Ok(diagram)
}

pub(super) fn action(code: &str) -> Option<String> {
    Some(
        match code {
            "a" => "NO ACTION",
            "r" => "RESTRICT",
            "c" => "CASCADE",
            "n" => "SET NULL",
            "d" => "SET DEFAULT",
            _ => return None,
        }
        .into(),
    )
}
