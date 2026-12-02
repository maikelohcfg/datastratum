use super::*;
use tokio_postgres::Client;

// Only ordinary heap tables and built-in planner/index support code participate in this tool.
// RLS policies, inheritance, expression indexes, extension access methods and operator classes
// require a different review model. A relation that changes to any of these retires the proposal.
const TABLE: &str = "SELECT n.oid,c.oid,writer.oid,reader.oid
 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace JOIN pg_am am ON am.oid=c.relam
 JOIN pg_roles writer ON writer.oid=c.relowner AND writer.rolname='ds_index_writer'
 JOIN pg_roles reader ON reader.rolname='ds_plan_reader'
 WHERE n.nspname::text=$1 AND c.relname::text=$2 AND c.relkind='r' AND c.relpersistence='p'
 AND n.nspname NOT LIKE 'pg\\_%' AND n.nspname<>'information_schema'
 AND am.amname='heap' AND NOT c.relrowsecurity AND NOT c.relforcerowsecurity
 AND NOT EXISTS (SELECT FROM pg_inherits WHERE inhparent=c.oid OR inhrelid=c.oid)
 AND NOT (writer.rolsuper OR writer.rolcreaterole OR writer.rolcreatedb OR writer.rolreplication OR writer.rolbypassrls OR writer.rolcanlogin)
 AND NOT (reader.rolsuper OR reader.rolcreaterole OR reader.rolcreatedb OR reader.rolreplication OR reader.rolbypassrls OR reader.rolcanlogin)
 AND current_user IN (reader.rolname,writer.rolname)
 AND pg_has_role(session_user,reader.oid,CASE WHEN current_setting('server_version_num')::int>=160000 THEN 'SET' ELSE 'MEMBER' END)
 AND (current_user=reader.rolname OR pg_has_role(session_user,writer.oid,
      CASE WHEN current_setting('server_version_num')::int>=160000 THEN 'SET' ELSE 'MEMBER' END))
 AND has_schema_privilege(writer.oid,n.oid,'CREATE') AND has_schema_privilege(writer.oid,n.oid,'USAGE')
 AND has_schema_privilege(reader.oid,n.oid,'USAGE') AND NOT has_schema_privilege(reader.oid,n.oid,'CREATE')
 AND NOT has_table_privilege(reader.oid,c.oid,'DELETE,TRUNCATE,TRIGGER')
 AND NOT has_any_column_privilege(reader.oid,c.oid,'INSERT,UPDATE')";

const INPUTS: &str = "SELECT ix.oid,
    pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to(pg_catalog.jsonb_build_array(ix.relname,ix.relam,ix.reloptions,i.indisvalid,i.indisready,
    i.indislive,i.indisunique,i.indnkeyatts,i.indnatts,i.indkey::text,i.indclass::text,
    i.indcollation::text,i.indoption::text)::text,'UTF8')),'hex'),
    iam.oid<16384 AND i.indexprs IS NULL AND i.indpred IS NULL
    AND NOT EXISTS (SELECT FROM unnest(i.indclass) cl WHERE cl>=16384)
    FROM pg_index i JOIN pg_class ix ON ix.oid=i.indexrelid JOIN pg_am iam ON iam.oid=ix.relam
    WHERE i.indrelid=$1 AND ix.relname::text<>$2 ORDER BY ix.oid LIMIT 65";

// Reject custom planner expressions before EXPLAIN; never inspect/deparse their text.
pub(super) async fn inputs(c: &Client, b: &Binding, proposed: &str) -> Result<Vec<(u32, String)>> {
    let expressions = c
        .query_one(
            "SELECT EXISTS (SELECT FROM pg_statistic_ext WHERE stxrelid=$1 AND stxexprs IS NOT NULL)",
            &[&b.relation],
        )
        .await
        .map_err(native)?
        .get::<_, bool>(0);
    let rows = c
        .query(INPUTS, &[&b.relation, &proposed])
        .await
        .map_err(native)?;
    if expressions || rows.len() > 64 || rows.iter().any(|r| !r.get::<_, bool>(2)) {
        return Err(
            "This table's planner inputs exceed the supported native index proposal scope.".into(),
        );
    }
    Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
}

const ATTR: &str = "SELECT a.attnum,a.atttypid,a.atttypmod,a.attnotnull
 FROM pg_attribute a JOIN pg_type t ON t.oid=a.atttypid JOIN pg_namespace n ON n.oid=t.typnamespace
 WHERE a.attrelid=$1 AND a.attnum>0 AND NOT a.attisdropped AND a.attname::text=$2
 AND n.nspname='pg_catalog' AND t.typtype='b' AND t.oid<16384 AND a.attgenerated=''
 AND has_column_privilege('ds_plan_reader',a.attrelid,a.attnum,'SELECT')";

// Check the pg_index fields directly. A matching pg_get_indexdef string alone cannot
// establish relation identity, valid/ready status, or exact opclass/collation semantics.
const INDEX: &str = "SELECT COALESCE(ix.relkind='i' AND ix.relowner=$6 AND
 am.amname='btree' AND i.indrelid=$3 AND i.indnkeyatts=2 AND i.indnatts=2
 AND i.indkey[0]=$4 AND i.indkey[1]=$5 AND i.indoption[0]=0 AND i.indoption[1]=3
 AND i.indcollation[0]=0 AND i.indcollation[1]=0 AND i.indexprs IS NULL AND i.indpred IS NULL
 AND i.indisvalid AND i.indisready AND i.indislive AND i.indimmediate
 AND NOT (i.indisunique OR i.indisprimary OR i.indisexclusion OR i.indnullsnotdistinct)
 AND k1.opcdefault AND k1.oid<16384 AND k1.opcname='int8_ops' AND k1.opcmethod=am.oid
 AND k2.opcdefault AND k2.oid<16384 AND k2.opcname::text=$7 AND k2.opcmethod=am.oid
 AND ix.reloptions IS NULL, false)
 FROM pg_class ix LEFT JOIN pg_am am ON am.oid=ix.relam LEFT JOIN pg_index i ON i.indexrelid=ix.oid
 LEFT JOIN pg_opclass k1 ON k1.oid=i.indclass[0] LEFT JOIN pg_opclass k2 ON k2.oid=i.indclass[1]
 WHERE ix.relnamespace=$1 AND ix.relname::text=$2";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Attr {
    num: i16,
    ty: u32,
    modifier: i32,
    not_null: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Binding {
    namespace: u32,
    relation: u32,
    writer: u32,
    reader: u32,
    projection: Attr,
    equality: Attr,
    ordering: Attr,
}

/// An enabled DDL event trigger can execute additional work when CREATE INDEX runs.
/// Keep read-only recovery available even if an administrator later enables a trigger.
pub(super) async fn check_ddl_scope(c: &Client) -> Result<()> {
    let enabled: bool = c
        .query_one(
            "SELECT EXISTS (SELECT FROM pg_catalog.pg_event_trigger WHERE evtenabled <> 'D')",
            &[],
        )
        .await
        .map_err(native)?
        .get(0);
    if enabled {
        return Err("Enabled database DDL event triggers exceed this reviewed index build.".into());
    }
    Ok(())
}

async fn attr(c: &Client, relation: u32, name: &str) -> Result<Attr> {
    let r = c
        .query_opt(ATTR, &[&relation, &name])
        .await
        .map_err(native)?
        .ok_or(STALE)?;
    Ok(Attr {
        num: r.get(0),
        ty: r.get(1),
        modifier: r.get(2),
        not_null: r.get(3),
    })
}

fn ordering_class(ty: u32) -> Result<&'static str> {
    match ty {
        20 => Ok("int8_ops"),
        21 => Ok("int2_ops"),
        23 => Ok("int4_ops"),
        1082 => Ok("date_ops"),
        1114 => Ok("timestamp_ops"),
        1184 => Ok("timestamptz_ops"),
        _ => Err(
            "The sort column must have a supported native integer, date or timestamp type.".into(),
        ),
    }
}

pub(super) async fn binding(c: &Client, spec: &Spec) -> Result<Binding> {
    let r = c
        .query_opt(TABLE, &[&spec.schema, &spec.table])
        .await
        .map_err(native)?
        .ok_or(STALE)?;
    let relation = r.get(1);
    let projection = attr(c, relation, &spec.projection).await?;
    let equality = attr(c, relation, &spec.equality).await?;
    let ordering = attr(c, relation, &spec.ordering).await?;
    if equality.ty != 20
        || !matches!(
            projection.ty,
            16 | 20 | 21 | 23 | 25 | 700 | 701 | 1082 | 1114 | 1184 | 1700 | 2950
        )
    {
        return Err(
            "The estimate requires a bigint filter and a supported built-in projection column."
                .into(),
        );
    }
    ordering_class(ordering.ty)?;
    Ok(Binding {
        namespace: r.get(0),
        relation,
        writer: r.get(2),
        reader: r.get(3),
        projection,
        equality,
        ordering,
    })
}

pub(super) async fn index(c: &Client, spec: &Spec, b: &Binding) -> Result<Verification> {
    let r = c
        .query_opt(
            INDEX,
            &[
                &b.namespace,
                &spec.index,
                &b.relation,
                &b.equality.num,
                &b.ordering.num,
                &b.writer,
                &ordering_class(b.ordering.ty)?,
            ],
        )
        .await
        .map_err(native)?;
    Ok(match r {
        None => Verification::Absent,
        Some(row) if row.get::<_, bool>(0) => Verification::Matches,
        Some(_) => Verification::Different,
    })
}
