//! Catalog reads deliberately use pg_catalog across every schema. A restricted
//! role cannot establish an empty target by seeing an empty information_schema.
use super::*;
use crate::table::quote;
use tokio_postgres::Row;
pub(super) fn client(s: &Session) -> Result<&Client> {
    s.client
        .as_ref()
        .ok_or_else(|| Error::new("The database session is closed."))
}
const USER_NS: &str =
    "n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_'";
pub(super) const MAX_TABLES: usize = 256;
pub(super) const MAX_DEFS: usize = 16000;
const MAX_BASELINE: usize = 4 * 1024 * 1024;
const SAMPLE: i64 = 128;
pub(super) async fn identify(c: &Client) -> Result<Database> {
    // Probe also runs on the user's Explorer session. Fully qualify every catalog,
    // function, operator and cast, without changing that session's settings.
    let r=c.query_one("SELECT CASE WHEN pg_catalog.has_function_privilege('pg_catalog.pg_control_system()','EXECUTE') THEN (pg_catalog.pg_control_system()).system_identifier::pg_catalog.text END,
        d.oid,pg_catalog.current_database()::pg_catalog.text,current_user::pg_catalog.text,
        pg_catalog.current_setting('server_version_num')::pg_catalog.int4 OPERATOR(pg_catalog./) 10000,
        sizes.n,sizes.bytes FROM pg_catalog.pg_database d CROSS JOIN LATERAL (
           SELECT pg_catalog.count(*)::pg_catalog.int8,coalesce(pg_catalog.sum(pg_catalog.pg_total_relation_size(t.oid)),0)::pg_catalog.int8
           FROM pg_catalog.pg_class t JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) t.relnamespace
           WHERE n.nspname OPERATOR(pg_catalog.<>) 'information_schema' AND n.nspname::pg_catalog.text OPERATOR(pg_catalog.!~) '^pg_'
             AND t.relkind OPERATOR(pg_catalog.=) ANY(ARRAY['r','p','m']::pg_catalog.\"char\"[])
         ) sizes(n,bytes) WHERE d.datname OPERATOR(pg_catalog.=) pg_catalog.current_database()", &[]).await?;
    let cluster=r.get::<_,Option<String>>(0).ok_or_else(||Error::new("The login needs EXECUTE on pg_catalog.pg_control_system() to identify the cluster for backup and restore."))?;
    Ok(Database {
        cluster,
        oid: r.get(1),
        name: r.get(2),
        role: r.get(3),
        major: r.get::<_, i32>(4) as u32,
        tables: u32::try_from(r.get::<_, i64>(5)).map_err(|_| Error::new("Too many relations."))?,
        estimated_bytes: r.get::<_, i64>(6) as u64,
        scale: Scale::default(),
    })
}
pub(super) async fn empty(c: &Client) -> Result<bool> {
    // User-created local objects acquire normal OIDs. pg_depend also covers
    // stand-alone routines, casts, languages, foreign servers and event triggers.
    // Large objects, empty schemas and certain database-level objects have no
    // normal dependency row, so inspect their catalogs explicitly as well.
    let r=c.query_one("SELECT NOT EXISTS(SELECT FROM pg_catalog.pg_depend WHERE objid >= 16384::oid)
       AND NOT EXISTS(SELECT FROM pg_catalog.pg_largeobject_metadata)
       AND NOT EXISTS(SELECT FROM pg_catalog.pg_namespace WHERE nspname NOT IN ('public','pg_catalog','information_schema') AND nspname !~ '^pg_')
       AND NOT EXISTS(SELECT FROM pg_catalog.pg_publication)
       AND NOT EXISTS(SELECT oid FROM pg_catalog.pg_subscription WHERE subdbid=(SELECT oid FROM pg_database WHERE datname=current_database()))
       AND NOT EXISTS(SELECT FROM pg_catalog.pg_event_trigger)
       AND NOT EXISTS(SELECT FROM pg_catalog.pg_default_acl)
       AND pg_catalog.obj_description(2200::oid,'pg_namespace') IS NOT DISTINCT FROM 'standard public schema'
       AND NOT EXISTS(SELECT FROM pg_catalog.pg_seclabel WHERE classoid='pg_catalog.pg_namespace'::regclass AND objoid=2200::oid)", &[]).await?;
    Ok(r.get(0))
}
/// Counts what the baseline verifies and the table data pg_dump will write, from the
/// catalog and the planner's statistics, without reading any table. The caller sets
/// `search_path` to `pg_catalog,pg_temp` in a transaction it rolls back.
pub(super) async fn scale(c: &Client) -> Result<Scale> {
    // A row of an INSERT holds at least one byte per value, one separator between
    // values and its parentheses. A table without dumped columns gets one
    // `DEFAULT VALUES;` statement per row. reltuples is -1 before the first ANALYZE.
    // The baseline samples up to SAMPLE rows of every readable table whose columns
    // all have built-in types, one entry per value, plus its row count.
    let r = c
        .query_one(
            &format!(
                "WITH ns AS (SELECT n.oid FROM pg_namespace n WHERE {USER_NS}),
                 rel AS (SELECT t.oid,t.relnamespace,t.relkind,t.reltuples FROM pg_class t WHERE t.relnamespace IN (SELECT oid FROM ns)),
                 tab AS (SELECT r.oid, greatest(r.reltuples,0)::float8 AS n, r.reltuples>=0 AS analyzed, a.cols, a.dumped,
                           a.cols>0 AND a.native AND has_schema_privilege(r.relnamespace,'USAGE') AND has_table_privilege(r.oid,'SELECT') AS sampled
                         FROM rel r CROSS JOIN LATERAL (SELECT count(*) AS cols, count(*) FILTER (WHERE x.attgenerated='') AS dumped,
                             coalesce(bool_and(tn.nspname='pg_catalog' AND ty.oid<16384::oid AND ty.typtype<>'p'),true) AS native
                           FROM pg_attribute x JOIN pg_type ty ON ty.oid=x.atttypid JOIN pg_namespace tn ON tn.oid=ty.typnamespace
                           WHERE x.attrelid=r.oid AND x.attnum>0 AND NOT x.attisdropped) a
                         WHERE r.relkind='r')
                 SELECT (SELECT count(*) FROM ns)::int8, (SELECT count(*) FROM tab)::int8,
                   (SELECT count(*) FROM rel WHERE relkind IN ('v','m'))::int8, (SELECT count(*) FROM rel WHERE relkind='S')::int8,
                   (SELECT coalesce(max(cols),0) FROM tab)::int8,
                   ((SELECT count(*) FROM ns)+(SELECT count(*)+coalesce(sum(cols),0)+count(*) FILTER (WHERE sampled) FROM tab)
                     +(SELECT count(*) FROM rel WHERE relkind IN ('v','m','S'))
                     +(SELECT count(*) FROM pg_constraint k WHERE k.conrelid IN (SELECT oid FROM tab))
                     +(SELECT count(*) FROM pg_index i WHERE i.indrelid IN (SELECT oid FROM tab)))::int8,
                   (SELECT coalesce(sum(least(n,{SAMPLE})*cols) FILTER (WHERE sampled),0) FROM tab)::float8,
                   (SELECT coalesce(sum(n),0) FROM tab)::float8,
                   (SELECT coalesce(sum(n*(2*dumped+2)),0) FROM tab)::float8,
                   (SELECT coalesce(sum(n*greatest(dumped,1)),0) FROM tab)::float8,
                   (SELECT coalesce(bool_and(analyzed),true) FROM tab)"
            ),
            &[],
        )
        .await?;
    let count = |i: usize| r.get::<_, i64>(i).max(0) as u64;
    let estimate = |i: usize| r.get::<_, f64>(i).max(0.0).min(u64::MAX as f64) as u64;
    Ok(Scale {
        schemas: count(0),
        tables: count(1),
        views: count(2),
        sequences: count(3),
        widest: count(4),
        definitions: count(5),
        sampled_values: estimate(6),
        rows: estimate(7),
        sql_bytes: estimate(8),
        sql_values: estimate(9),
        analyzed: r.get(10),
    })
}
struct Builder {
    m: Manifest,
    bytes: usize,
}
impl Builder {
    fn entry(&mut self, key: String, value: String) -> Result<()> {
        self.bytes += key.len() + value.len();
        if self.bytes > MAX_BASELINE || self.m.entries.len() >= MAX_DEFS || value.len() > 8192 {
            return Err(Error::new(
                "The verification manifest exceeds its bounded catalog or sampled-data limit.",
            ));
        }
        if self.m.entries.insert(key, value).is_some() {
            return Err(Error::new("The saved verification objects were ambiguous."));
        }
        Ok(())
    }
    fn uncovered(&mut self, description: &str) {
        if !self.m.unsupported.iter().any(|s| s == description) {
            self.m.unsupported.push(description.to_owned())
        }
    }
}
fn qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", quote(schema), quote(name))
}
pub(super) async fn capture(c: &Client) -> Result<Manifest> {
    let mut b = Builder {
        m: Manifest::default(),
        bytes: 0,
    };
    let schemas=c.query(&format!("SELECT n.nspname::text FROM pg_namespace n WHERE {USER_NS} ORDER BY n.nspname COLLATE \"C\" LIMIT 257"),&[]).await?;
    if schemas.len() > 256 {
        return Err(Error::new(
            "This database exceeds the 256-schema verification limit.",
        ));
    }
    for s in schemas {
        let name: String = s.get(0);
        b.entry(format!("Schema {}", quote(&name)), name)?;
    }
    let other=c.query_one(&format!("SELECT
        EXISTS(SELECT FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace WHERE {USER_NS}),
        EXISTS(SELECT FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace WHERE {USER_NS} AND (t.relkind NOT IN ('r','i','S') OR t.relispartition OR t.relrowsecurity OR t.relhasrules OR t.relpersistence<>'p')),
        EXISTS(SELECT FROM pg_extension WHERE extname<>'plpgsql'),
        EXISTS(SELECT FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace WHERE {USER_NS} AND t.typrelid=0 AND t.typelem=0),
        EXISTS(SELECT FROM pg_trigger WHERE NOT tgisinternal),
        EXISTS(SELECT FROM pg_event_trigger) OR EXISTS(SELECT FROM pg_largeobject_metadata) OR EXISTS(SELECT FROM pg_foreign_server),
        EXISTS(SELECT FROM pg_inherits), EXISTS(SELECT FROM pg_statistic_ext),
        EXISTS(SELECT FROM pg_collation x JOIN pg_namespace n ON n.oid=x.collnamespace WHERE {USER_NS})"),&[]).await?;
    for (i, desc) in [
        "User-defined routines",
        "Nonordinary tables, views, row security or rules",
        "Database extensions",
        "User-defined types",
        "User-defined triggers",
        "Event triggers, large objects or foreign servers",
        "Inheritance or partitions",
        "Extended statistics",
        "Custom collations",
    ]
    .iter()
    .enumerate()
    {
        if other.get::<_, bool>(i) {
            b.uncovered(desc)
        }
    }
    // Inventory every normal local dependency. A class outside the verified set
    // must not be silently described as covered.
    let extra=c.query("SELECT DISTINCT classid::regclass::text FROM pg_depend WHERE objid>=16384::oid AND classid NOT IN ('pg_class'::regclass,'pg_namespace'::regclass,'pg_type'::regclass,'pg_attrdef'::regclass,'pg_constraint'::regclass,'pg_trigger'::regclass,'pg_extension'::regclass,'pg_proc'::regclass,'pg_publication'::regclass,'pg_subscription'::regclass,'pg_publication_rel'::regclass,'pg_publication_namespace'::regclass,'pg_default_acl'::regclass) ORDER BY 1 LIMIT 32",&[]).await?;
    for r in extra {
        b.uncovered(&format!(
            "Additional catalog objects in {}",
            r.get::<_, String>(0)
        ))
    }
    let tables=c.query(&format!("SELECT t.oid,n.nspname::text,t.relname::text,has_schema_privilege(n.oid,'USAGE') AND has_table_privilege(t.oid,'SELECT'),t.relreplident::text,coalesce(t.reloptions::text,''),coalesce(am.amname::text,'') FROM pg_class t JOIN pg_namespace n ON t.relnamespace=n.oid LEFT JOIN pg_am am ON t.relam=am.oid WHERE {USER_NS} AND t.relkind='r' ORDER BY n.nspname COLLATE \"C\",t.relname COLLATE \"C\" LIMIT 257"),&[]).await?;
    if tables.len() > MAX_TABLES {
        return Err(Error::new(
            "This database exceeds the 256-table verification limit.",
        ));
    }
    for row in tables {
        capture_table(c, &mut b, row).await?;
    }
    let views=c.query(&format!("SELECT n.nspname::text,t.relname::text,left(pg_get_viewdef(t.oid,false),8193),t.relkind::text FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace WHERE {USER_NS} AND t.relkind IN ('v','m') ORDER BY t.oid LIMIT 257"),&[]).await?;
    if views.len() > 256 {
        return Err(Error::new("This database exceeds the verified view limit."));
    }
    for r in views {
        b.entry(
            format!(
                "View {}",
                qualified(&r.get::<_, String>(0), &r.get::<_, String>(1))
            ),
            format!("{} {}", r.get::<_, String>(3), r.get::<_, String>(2)),
        )?;
    }
    let seq=c.query(&format!("SELECT n.nspname::text,t.relname::text,json_build_array(format_type(q.seqtypid,NULL),q.seqstart,q.seqincrement,q.seqmax,q.seqmin,q.seqcache,q.seqcycle)::text,has_sequence_privilege(t.oid,'SELECT'),coalesce((SELECT format('%I.%I.%I',sn.nspname,st.relname,a.attname) FROM pg_depend d JOIN pg_class st ON st.oid=d.refobjid JOIN pg_namespace sn ON sn.oid=st.relnamespace JOIN pg_attribute a ON a.attrelid=st.oid AND a.attnum=d.refobjsubid WHERE d.classid='pg_class'::regclass AND d.objid=t.oid AND d.refclassid='pg_class'::regclass AND d.deptype IN ('a','i')),'') FROM pg_sequence q JOIN pg_class t ON t.oid=q.seqrelid JOIN pg_namespace n ON n.oid=t.relnamespace WHERE {USER_NS} LIMIT 257"),&[]).await?;
    if seq.len() > 256 {
        return Err(Error::new(
            "This database exceeds the 256-sequence verification limit.",
        ));
    }
    for row in seq {
        let name = qualified(&row.get::<_, String>(0), &row.get::<_, String>(1));
        b.entry(
            format!("Sequence {name}"),
            format!("{} {}", row.get::<_, String>(2), row.get::<_, String>(4)),
        )?;
        // nextval/setval are nontransactional. pg_dump records the actual state
        // in the archive. A simultaneous SELECT here could observe another
        // value even while both sessions share an exported snapshot.
        b.uncovered("Sequence positions are restored from the archive and excluded from snapshot verification");
    }
    annotations(c, &mut b).await?;
    b.m.public_objects=c.query_one("SELECT EXISTS(SELECT FROM pg_depend WHERE refclassid='pg_namespace'::regclass AND refobjid=2200::oid AND objid>=16384::oid AND classid<>'pg_default_acl'::regclass)",&[]).await?.get(0);
    // Role grants, replication publications and subscriptions are omitted by the
    // utility. They still make a candidate target nonempty, but they cannot be
    // used as the expected archive contents in a later observation.
    b.m.contained_objects =
        !b.m.unsupported.is_empty() || b.m.entries.keys().any(|k| k != "Schema \"public\"");
    b.m.unsupported.sort();
    let mut hash = Sha256::new();
    for (key, value) in &b.m.entries {
        for s in [key, value] {
            hash.update((s.len() as u64).to_be_bytes());
            hash.update(s.as_bytes())
        }
    }
    b.m.digest = format!("{:x}", hash.finalize());
    Ok(b.m)
}
async fn annotations(c: &Client, b: &mut Builder) -> Result<()> {
    let default_comment: Option<String> = c
        .query_one("SELECT obj_description(2200::oid,'pg_namespace')", &[])
        .await?
        .get(0);
    if default_comment.is_none() {
        b.entry("Comment on schema public".into(), "SQL NULL".into())?
    }
    // Object OIDs can change on restore. PostgreSQL supplies the stable native
    // object identity; user annotations are compared even when row counts match.
    let rows=c.query(r#"
      WITH items(classoid,objoid,objsubid,category,value) AS (
        SELECT classoid,objoid,objsubid,'Comment',description FROM pg_description
        UNION ALL
        SELECT classoid,objoid,objsubid,'Security label ' || provider, label FROM pg_seclabel
        )
      SELECT obj.type, obj.identity, i.category,
             CASE WHEN i.category='Comment' AND octet_length(i.value)<=4096 THEN i.value
                  ELSE 'SHA-256 ' || encode(sha256(convert_to(i.value,'UTF8')),'hex') END
        FROM items i CROSS JOIN LATERAL pg_identify_object(i.classoid,i.objoid,i.objsubid) obj
       WHERE (i.objoid>=16384::oid OR (i.classoid='pg_namespace'::regclass AND i.objoid=2200::oid
              AND (i.category<>'Comment' OR i.value<>'standard public schema')))
         AND i.classoid NOT IN ('pg_publication'::regclass,'pg_subscription'::regclass,'pg_default_acl'::regclass)
       ORDER BY obj.type COLLATE "C",obj.identity COLLATE "C",i.category COLLATE "C" LIMIT 4097"#,&[]).await?;
    if rows.len() > 4096 {
        return Err(Error::new(
            "The archive exceeds the 4,096-annotation verification limit.",
        ));
    }
    for row in rows {
        b.entry(
            format!(
                "{} on {} {}",
                row.get::<_, String>(2),
                row.get::<_, String>(0),
                row.get::<_, String>(1)
            ),
            row.get(3),
        )?;
    }
    Ok(())
}
async fn capture_table(c: &Client, b: &mut Builder, r: Row) -> Result<()> {
    let oid: u32 = r.get(0);
    let q = qualified(&r.get::<_, String>(1), &r.get::<_, String>(2));
    b.m.tables += 1;
    b.entry(
        format!("Table {q}"),
        format!(
            "{} {} {}",
            r.get::<_, String>(4),
            r.get::<_, String>(5),
            r.get::<_, String>(6)
        ),
    )?;
    let cols=c.query("SELECT a.attname::text, a.attnum::int, left(json_build_array(format_type(a.atttypid,a.atttypmod),a.attnotnull,a.attidentity,a.attgenerated,pg_get_expr(d.adbin,a.attrelid),cn.nspname,coll.collname)::text,8193),tn.nspname='pg_catalog' AND ty.oid < 16384::oid AND ty.typtype <> 'p' FROM pg_attribute a JOIN pg_type ty ON ty.oid=a.atttypid JOIN pg_namespace tn ON tn.oid=ty.typnamespace LEFT JOIN pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum LEFT JOIN pg_collation coll ON coll.oid=a.attcollation LEFT JOIN pg_namespace cn ON cn.oid=coll.collnamespace WHERE a.attrelid=$1 AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum LIMIT 257",&[&oid]).await?;
    if cols.len() > 256 {
        return Err(Error::new(
            "A table exceeds the 256-column verification limit.",
        ));
    }
    let mut names = Vec::new();
    let mut native = true;
    for (order, r) in cols.into_iter().enumerate() {
        let col = r.get::<_, String>(0);
        native &= r.get::<_, bool>(3);
        b.entry(
            format!("Column {q}.{}", quote(&col)),
            format!("{order} {}", r.get::<_, String>(2)),
        )?;
        b.m.columns += 1;
        names.push(col);
    }
    for (kind, sql) in [
        (
            "Constraint",
            "SELECT conname::text,left(pg_get_constraintdef(oid),8193) FROM pg_constraint WHERE conrelid=$1 ORDER BY conname LIMIT 513",
        ),
        (
            "Index",
            "SELECT t.relname::text,left(pg_get_indexdef(i.indexrelid),8193) FROM pg_index i JOIN pg_class t ON t.oid=i.indexrelid WHERE i.indrelid=$1 ORDER BY t.relname LIMIT 513",
        ),
    ] {
        let rows = c.query(sql, &[&oid]).await?;
        if rows.len() > 512 {
            return Err(Error::new("A table exceeds the index or constraint limit."));
        }
        for row in rows {
            b.entry(
                format!("{kind} {q}.{}", quote(&row.get::<_, String>(0))),
                row.get(1),
            )?;
            if kind == "Index" {
                b.m.indexes += 1
            } else {
                b.m.constraints += 1
            }
        }
    }
    if !r.get::<_, bool>(3) || !native || names.is_empty() {
        b.uncovered("Sample values unavailable for a table or column type");
        return Ok(());
    }
    let count: i64 = c
        .query_one(&format!("SELECT count(*) FROM ONLY {q}"), &[])
        .await?
        .get(0);
    b.m.rows += count as u64;
    b.entry(format!("Row count {q}"), count.to_string())?;
    let pk=c.query("SELECT a.attname::text FROM pg_index i CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY k(att,pos) JOIN pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=k.att WHERE i.indrelid=$1 AND i.indisprimary AND k.pos<=i.indnkeyatts ORDER BY k.pos",&[&oid]).await?;
    let pknames = pk.iter().map(|r| r.get::<_, String>(0)).collect::<Vec<_>>();
    let expr = names
        .iter()
        .map(|n| format!("{}::text", quote(n)))
        .collect::<Vec<_>>()
        .join(",");
    let order = if pknames.is_empty() {
        format!("to_json(ARRAY[{expr}]::text[])::text COLLATE \"C\"")
    } else {
        pknames
            .iter()
            .map(|n| quote(n))
            .collect::<Vec<_>>()
            .join(",")
    };
    let rows=c.query(&format!("SELECT CASE WHEN octet_length(v)<=8192 THEN v END FROM (SELECT to_json(ARRAY[{expr}]::text[])::text AS v FROM ONLY {q} ORDER BY {order} LIMIT {SAMPLE}) baseline"),&[]).await?;
    let mut sampled_keys = Vec::with_capacity(rows.len());
    for (ordinal, row) in rows.iter().enumerate() {
        let text = row
            .get::<_, Option<String>>(0)
            .ok_or_else(|| Error::new("A sample row exceeds 8 KiB of canonical data."))?;
        let values: Vec<Option<String>> = serde_json::from_str(&text)
            .map_err(|_| Error::new("The native sampled values could not be read."))?;
        let key = if pknames.is_empty() {
            format!("sample {}", ordinal + 1)
        } else {
            serde_json::to_string(
                &pknames
                    .iter()
                    .map(|k| {
                        &values[names
                            .iter()
                            .position(|n| n == k)
                            .expect("primary column catalog")]
                    })
                    .collect::<Vec<_>>(),
            )
            .unwrap()
        };
        for (n, v) in names.iter().zip(values) {
            b.entry(
                format!("{q}[{key}].{}", quote(n)),
                serde_json::to_string(&v).unwrap(),
            )?;
        }
        b.m.sampled += 1;
        sampled_keys.push(key);
    }
    b.m.samples.push(TableSample {
        relation: q,
        key_columns: pknames,
        total: count as u64,
        sampled: sampled_keys.len() as u64,
        keys: sampled_keys,
    });
    Ok(())
}
