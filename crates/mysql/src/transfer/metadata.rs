use super::{MysqlConnection, Result, TableFailure, Target};
use mysql_async::prelude::Queryable;
use sha2::{Digest, Sha256};
use tokio::time::timeout;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Compare,
    TransferRead,
    TransferWrite,
}

pub(crate) async fn comparison_target(
    c: &mut MysqlConnection,
    db: &str,
    table: &str,
) -> Result<Target> {
    timeout(super::IO_TIMEOUT, facts(c, db, table, Purpose::Compare))
        .await
        .map_err(|_| TableFailure::Connection)?
}

pub(super) async fn target(
    c: &mut MysqlConnection,
    db: &str,
    table: &str,
    write: bool,
) -> Result<Target> {
    let purpose = if write {
        Purpose::TransferWrite
    } else {
        Purpose::TransferRead
    };
    timeout(super::IO_TIMEOUT, facts(c, db, table, purpose))
        .await
        .map_err(|_| TableFailure::Connection)?
}
async fn facts(c: &mut MysqlConnection, db: &str, table: &str, purpose: Purpose) -> Result<Target> {
    let write = purpose == Purpose::TransferWrite;
    type Identity = (String, String, String, String, u32, u8, u64);
    let (uuid,db_actual,role,roles,writer,read_only,packet):Identity=c.conn.query_first(
        "SELECT @@server_uuid,DATABASE(),CURRENT_USER(),CURRENT_ROLE(),CONNECTION_ID(),@@global.read_only OR @@global.super_read_only,@@session.max_allowed_packet"
    ).await?.ok_or(TableFailure::Unavailable)?;
    if db != db_actual || uuid.len() != 36 || writer != c.conn.id() {
        return Err(TableFailure::Changed.into());
    }
    if write && read_only != 0 {
        return Err(TableFailure::Denied.into());
    }
    if write && packet < (datastratum_core::TRANSFER_MAX_CHUNK_BYTES + 64 * 1024) as u64 {
        return Err(TableFailure::Limit.into());
    }
    let table_info:Option<(String,String,String,Option<String>,String)>=c.conn.exec_first(
        "SELECT TABLE_TYPE,IFNULL(ENGINE,''),IFNULL(TABLE_COLLATION,''),DATE_FORMAT(CREATE_TIME,'%Y-%m-%d %H:%i:%s'),SHA2(JSON_ARRAY(ROW_FORMAT,CREATE_OPTIONS),256)
         FROM information_schema.tables WHERE BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ?",
         (db,table)).await?;
    let (kind, engine, collation, created, options) = table_info.ok_or(TableFailure::Changed)?;
    if kind != "BASE TABLE"
        || engine != "InnoDB"
        || collation != "utf8mb4_0900_bin"
        || created.is_none()
    {
        return Err(TableFailure::Changed.into());
    }
    type Col = (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    );
    let cols:Vec<Col>=c.conn.exec(
      "SELECT COLUMN_NAME,COLUMN_TYPE,IS_NULLABLE,IFNULL(COLLATION_NAME,''),PRIVILEGES,LEFT(EXTRA,128),IF(GENERATION_EXPRESSION='','plain','generated'),
         SHA2(JSON_ARRAY(ORDINAL_POSITION,COLUMN_NAME,COLUMN_TYPE,IS_NULLABLE,COLLATION_NAME,COLUMN_DEFAULT,EXTRA),256)
         FROM information_schema.columns WHERE BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ?
         ORDER BY ORDINAL_POSITION LIMIT 8",(db,table)).await?;
    let expected = [
        ("id", "bigint", "NO", ""),
        ("name", "text", "NO", "utf8mb4_0900_bin"),
        ("email", "varchar(254)", "NO", "utf8mb4_0900_bin"),
        ("credit_limit", "decimal(24,8)", "NO", ""),
        ("joined_at", "datetime(6)", "NO", ""),
        ("notes", "text", "YES", "utf8mb4_0900_bin"),
        ("phone", "varchar(32)", "YES", "utf8mb4_0900_bin"),
    ];
    if cols.len() != expected.len() {
        return Err(TableFailure::Changed.into());
    }
    for (name, ty, nn, coll, permissions, extra, generation, _) in &cols {
        if !expected.contains(&(name.as_str(), ty.as_str(), nn.as_str(), coll.as_str()))
            || !extra.is_empty()
            || generation != "plain"
        {
            return Err(TableFailure::Changed.into());
        }
        if !permissions.split(',').any(|p| p == "select")
            || (write && !permissions.split(',').any(|p| p == "insert"))
        {
            return Err(TableFailure::Denied.into());
        }
    }
    let definitions: Vec<_> = cols.iter().map(|row| &row.7).collect();
    // Limit the full set before comparing. Extra uniqueness constraints or mappings
    // (including functional/prefix indexes) need their own approved conflict semantics.
    type Index = (String, Option<String>, u64, Option<u64>, String, u8, String);
    let indexes:Vec<Index>=c.conn.exec("SELECT INDEX_NAME,COLUMN_NAME,SEQ_IN_INDEX,SUB_PART,INDEX_TYPE,NON_UNIQUE,
      SHA2(JSON_ARRAY(COLLATION,EXPRESSION,IS_VISIBLE),256)
      FROM information_schema.statistics WHERE BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ?
      ORDER BY BINARY INDEX_NAME,SEQ_IN_INDEX LIMIT 129",(db,table)).await?;
    let key = |i: &Index, n: &str| {
        i.1.as_deref() == Some(n) && i.2 == 1 && i.3.is_none() && i.4 == "BTREE"
    };
    if indexes.len() > 128
        || indexes.iter().filter(|i| i.0 == "PRIMARY").count() != 1
        || !indexes.iter().any(|i| i.0 == "PRIMARY" && key(i, "id"))
    {
        return Err(TableFailure::Changed.into());
    }
    if purpose != Purpose::Compare {
        if indexes.iter().filter(|i| i.5 == 0).count() != 2
            || !indexes
                .iter()
                .any(|i| i.0 != "PRIMARY" && i.5 == 0 && key(i, "email"))
        {
            return Err(TableFailure::Changed.into());
        }
        check_write_constraints(c, db, table).await?;
    }
    let origin = serde_json::to_vec(&(
        &uuid,
        db,
        table,
        &role,
        &roles,
        engine,
        collation,
        created,
        options,
        definitions,
        indexes,
    ))
    .expect("plain values serialize");
    Ok(Target {
        identity: format!("{:x}", Sha256::digest(origin)),
        database: db.into(),
        table: table.into(),
        role,
        server_uuid: uuid,
        writer,
    })
}

async fn check_write_constraints(c: &mut MysqlConnection, db: &str, table: &str) -> Result<()> {
    // Constraints that run additional server logic and visible triggers are outside this mapping.
    let extras:Option<u8>=c.conn.exec_first(
        "SELECT EXISTS(SELECT 1 FROM information_schema.table_constraints
         WHERE BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ? AND CONSTRAINT_TYPE IN ('CHECK','FOREIGN KEY'))
         OR EXISTS(SELECT 1 FROM information_schema.triggers WHERE BINARY TRIGGER_SCHEMA=BINARY ? AND BINARY EVENT_OBJECT_TABLE=BINARY ? AND EVENT_MANIPULATION='INSERT')",
        (db,table,db,table)).await?;
    if extras != Some(0) {
        return Err(TableFailure::Changed.into());
    }
    Ok(())
}
