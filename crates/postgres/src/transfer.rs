//! The fixed customer mapping reads one bounded, repeatable PostgreSQL snapshot.
use crate::{Session, TransactionStatus, table::quote, transport::WireState};
use datastratum_core::{TRANSFER_MAX_CHUNK_BYTES, TRANSFER_MAX_CHUNK_ROWS, TransferCustomer};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Weak};
use tokio_postgres::Client;

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct TransferError {
    pub sqlstate: Option<String>,
    pub message: String,
}
impl TransferError {
    pub(crate) fn new(message: &str) -> Self {
        Self {
            sqlstate: None,
            message: message.into(),
        }
    }
}
impl From<tokio_postgres::Error> for TransferError {
    fn from(e: tokio_postgres::Error) -> Self {
        let sqlstate = e.code().map(|c| c.code().to_owned());
        Self {
            sqlstate,
            message: "PostgreSQL could not read the reviewed customer snapshot.".into(),
        }
    }
}

type Result<T> = std::result::Result<T, TransferError>;
pub struct Source {
    pub identity: String,
    pub database: String,
    pub role: String,
    qualified: String,
    wire: Weak<WireState>,
}

pub async fn begin(session: &mut Session, schema: &str, table: &str, oid: u32) -> Result<Source> {
    if session.transaction_status() != TransactionStatus::Idle
        || [schema, table]
            .iter()
            .any(|s| s.is_empty() || s.len() > 63 || s.contains('\0'))
    {
        return Err(TransferError::new(
            "A dedicated idle source and an existing PostgreSQL table are required.",
        ));
    }
    let client = session
        .client
        .as_ref()
        .ok_or_else(|| TransferError::new("The source connection closed."))?;
    let qualified = format!("{}.{}", quote(schema), quote(table));
    client.batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET LOCAL search_path=pg_catalog; SET LOCAL lock_timeout='5s'; SET LOCAL statement_timeout='30s'; SET LOCAL TIME ZONE 'UTC'").await?;
    match describe(client, &qualified, schema, table, oid).await {
        Ok((identity, database, role)) => Ok(Source {
            identity,
            database,
            role,
            qualified,
            wire: Arc::downgrade(&session.wire),
        }),
        Err(e) => {
            let _ = client.batch_execute("ROLLBACK").await;
            Err(e)
        }
    }
}

async fn describe(
    client: &Client,
    qualified: &str,
    schema: &str,
    table: &str,
    oid: u32,
) -> Result<(String, String, String)> {
    client
        .batch_execute(&format!("LOCK TABLE ONLY {qualified} IN ACCESS SHARE MODE"))
        .await?;
    let facts = client.query_opt(
      "SELECT current_database()::text, current_user::text, d.oid, n.oid, r.oid,
              coalesce(inet_server_addr()::text,'local'), coalesce(inet_server_port(),0),
              pg_relation_filenode(c.oid), c.relowner,
              CASE WHEN has_function_privilege('pg_catalog.pg_control_system()','EXECUTE')
                   THEN (pg_control_system()).system_identifier::text END
         FROM pg_get_object_address('schema',ARRAY[$1::text],ARRAY[]::text[]) ns
         JOIN pg_namespace n ON n.oid=ns.objid
         JOIN pg_class c ON c.relnamespace=n.oid
         JOIN pg_roles r ON r.rolname=current_user
         JOIN pg_database d ON d.datname=current_database()
        WHERE c.oid=$3 AND c.relname::text=$2 COLLATE \"C\" AND n.nspname::text=$1 COLLATE \"C\"
          AND c.relkind='r' AND c.relpersistence='p' AND NOT c.relrowsecurity
          AND NOT c.relispartition AND NOT EXISTS(SELECT FROM pg_inherits WHERE inhparent=c.oid OR inhrelid=c.oid)
          AND EXISTS(SELECT FROM pg_locks l WHERE l.pid=pg_backend_pid() AND l.relation=c.oid AND l.granted AND l.mode='AccessShareLock')
          AND pg_encoding_to_char(d.encoding)='UTF8'
          AND EXISTS(SELECT FROM pg_index i JOIN pg_attribute a ON a.attrelid=c.oid AND a.attname='id'
                     WHERE i.indrelid=c.oid AND i.indisprimary AND i.indisvalid AND i.indnkeyatts=1 AND i.indkey[0]=a.attnum)
          AND EXISTS(SELECT FROM pg_index i JOIN pg_attribute a ON a.attrelid=c.oid AND a.attname='email'
                     WHERE i.indrelid=c.oid AND i.indisunique AND i.indisvalid AND i.indimmediate AND i.indpred IS NULL
                       AND i.indnkeyatts=1 AND i.indkey[0]=a.attnum)",
     &[&schema,&table,&oid]).await?.ok_or_else(||TransferError::new("The selected ordinary table needs a stable bigint primary key and unique email in a UTF-8 source."))?;
    let expected = [
        ("id", "bigint", true),
        ("name", "text", true),
        ("email", "text", true),
        ("credit_limit", "numeric(24,8)", true),
        ("joined_at", "timestamp with time zone", true),
        ("notes", "text", false),
        ("phone", "text", false),
    ];
    // PostgreSQL 18 sets attnotnull for a NOT VALID NOT NULL constraint too,
    // while earlier rows can still hold NULL. Only a validated one counts.
    let cols=client.query("SELECT attname::text, format_type(atttypid,atttypmod),
        attnotnull AND NOT EXISTS(SELECT FROM pg_constraint nn WHERE nn.conrelid=attrelid
          AND nn.contype='n' AND nn.conkey[1]=attnum AND NOT nn.convalidated),
        has_column_privilege(attrelid,attnum,'SELECT'),
        encode(sha256(convert_to(jsonb_build_array(attnum,attcollation,attidentity,attgenerated,
          (SELECT pg_get_expr(adbin,adrelid) FROM pg_attrdef WHERE adrelid=attrelid AND adnum=attnum))::text,'UTF8')),'hex')
        FROM pg_attribute WHERE attrelid=$1 AND attnum>0 AND NOT attisdropped ORDER BY attnum LIMIT 8",&[&oid]).await?;
    if cols.len() != expected.len()
        || !cols.iter().all(|r| {
            let name: String = r.get(0);
            expected.iter().any(|&(n, ty, nn)| {
                name == n && r.get::<_, String>(1) == ty && r.get::<_, bool>(2) == nn
            }) && r.get::<_, bool>(3)
        })
    {
        return Err(TransferError::new(
            "The seven source column definitions or SELECT privileges do not match the reviewed mapping.",
        ));
    }
    let mut definitions: Vec<String> = cols.iter().map(|r| r.get(4)).collect();
    // Hash definitions in PostgreSQL so expressions and defaults are never unbounded
    // native wire fields. Freeze the complete catalogue shape when re-opening a source.
    let dependencies = client.query(
        "SELECT encode(sha256(convert_to(definition,'UTF8')),'hex') FROM (
           SELECT 'i' AS kind,indexrelid AS id,pg_get_indexdef(indexrelid) AS definition FROM pg_index WHERE indrelid=$1
           UNION ALL SELECT 'c',oid,pg_get_constraintdef(oid)||conname FROM pg_constraint WHERE conrelid=$1
         ) x ORDER BY kind,id LIMIT 129",&[&oid]).await?;
    if dependencies.len() > 128 {
        return Err(TransferError::new(
            "The source definition exceeds the transfer metadata limit.",
        ));
    }
    definitions.extend(dependencies.iter().map(|r| r.get::<_, String>(0)));
    let database: String = facts.try_get(0)?;
    let role: String = facts.try_get(1)?;
    let origin = serde_json::to_vec(&(
        &database,
        &role,
        schema,
        table,
        oid,
        facts.try_get::<_, u32>(2)?,
        facts.try_get::<_, u32>(3)?,
        facts.try_get::<_, u32>(4)?,
        facts.try_get::<_, String>(5)?,
        facts.try_get::<_, i32>(6)?,
        facts.try_get::<_, Option<u32>>(7)?,
        facts.try_get::<_, u32>(8)?,
        facts.try_get::<_, Option<String>>(9)?,
        definitions,
    ))
    .expect("plain values serialize");
    Ok((format!("{:x}", Sha256::digest(origin)), database, role))
}

pub async fn page(
    session: &mut Session,
    source: &Source,
    after: Option<i64>,
) -> Result<Vec<TransferCustomer>> {
    if session.transaction_status() != TransactionStatus::Active
        || !source.wire.ptr_eq(&Arc::downgrade(&session.wire))
    {
        return Err(TransferError::new(
            "The reviewed source snapshot has ended.",
        ));
    }
    let client = session
        .client
        .as_ref()
        .ok_or_else(|| TransferError::new("The source connection closed."))?;
    read_page(client, &source.qualified, after).await
}

pub(crate) const SUPPORTED: &str = "(octet_length(name)<=65535 AND octet_length(email)<=1016 AND length(email)<=254
          AND coalesce(octet_length(notes),0)<=65535 AND coalesce(octet_length(phone),0)<=128 AND coalesce(length(phone),0)<=32
          AND credit_limit::text NOT IN ('NaN','Infinity','-Infinity')
          AND joined_at >= '1000-01-01 UTC'::timestamptz AND joined_at < '10000-01-01 UTC'::timestamptz)";

pub(crate) const PROJECTION: &str = "id,ok,CASE WHEN ok THEN name END, CASE WHEN ok THEN email END,credit_limit::text,
              CASE WHEN ok THEN to_char(joined_at AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS.US') END,
              CASE WHEN ok THEN notes END,CASE WHEN ok THEN phone END";

pub(crate) async fn read_page(
    client: &Client,
    qualified: &str,
    after: Option<i64>,
) -> Result<Vec<TransferCustomer>> {
    // Only a prefix of the candidate rows is returned. Never fetch an over-limit native text field
    // into Rust, even if the server holds a single very large TOASTed value.
    let sql=format!("WITH candidates AS MATERIALIZED (
       SELECT * FROM ONLY {qualified} WHERE $1::bigint IS NULL OR id>$1 ORDER BY id LIMIT $2
     ), sized AS (
       SELECT *, (octet_length(name)::bigint+octet_length(email)+coalesce(octet_length(notes),0)+coalesce(octet_length(phone),0)+160) AS bytes,
         {SUPPORTED} AS ok
         FROM candidates
     ), budget AS (
       SELECT *,sum(bytes) OVER(ORDER BY id ROWS UNBOUNDED PRECEDING) AS total FROM sized
     ) SELECT {PROJECTION}
        FROM budget WHERE total-bytes < $3::bigint AND (total <= $3::bigint OR total=bytes) ORDER BY id");
    let rows = client
        .query(
            &sql,
            &[
                &KeyCursor(after),
                &(TRANSFER_MAX_CHUNK_ROWS as i64),
                &(TRANSFER_MAX_CHUNK_BYTES as i64),
            ],
        )
        .await?;
    rows.into_iter().map(decode_row).collect()
}

pub(crate) fn decode_row(r: tokio_postgres::Row) -> Result<TransferCustomer> {
    if !r.try_get::<_, bool>(1)? {
        return Err(TransferError::new(
            "A source value exceeds its destination text, decimal or UTC datetime limits.",
        ));
    }
    Ok(TransferCustomer {
        id: r.try_get(0)?,
        name: r.try_get(2)?,
        email: r.try_get(3)?,
        credit_limit: r.try_get(4)?,
        joined_at: r.try_get(5)?,
        notes: r.try_get(6)?,
        phone: r.try_get(7)?,
    })
}

// tokio-postgres includes bound values in trace output. The cursor is a customer key.
struct KeyCursor(Option<i64>);

impl std::fmt::Debug for KeyCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("customer cursor")
    }
}

impl crate::ToSql for KeyCursor {
    fn to_sql(
        &self,
        ty: &tokio_postgres::types::Type,
        out: &mut bytes::BytesMut,
    ) -> std::result::Result<tokio_postgres::types::IsNull, Box<dyn std::error::Error + Sync + Send>>
    {
        self.0.to_sql(ty, out)
    }

    fn accepts(ty: &tokio_postgres::types::Type) -> bool {
        *ty == tokio_postgres::types::Type::INT8
    }

    tokio_postgres::types::to_sql_checked!();
}
