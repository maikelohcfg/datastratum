use super::{
    CatalogObject, Family, MysqlConnection, Res, TableError, TableFailure, bounded, command,
    grid::comparison,
    input, quoted,
    rows::{CELL_BYTES, decode, expression, parameter},
    schema::{Field, Kind, Shape},
};
use datastratum_core::{Row, Value};
use mysql_async::{Conn, Value as Wire, prelude::Queryable};
use sha2::{Digest, Sha256};
use std::{future::Future, time::Duration};
use tokio::{sync::mpsc, time::timeout};

const PAGE_ROWS: usize = 256;
const PAGE_BYTES: usize = 1024 * 1024;

pub struct MovementColumn {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub writable: bool,
    pub defaulted: bool,
    pub text_chars: Option<u64>,
    pub text_bytes: Option<u64>,
    pub supported: bool,
}

pub struct MovementTable {
    pub physical: String,
    pub revision: String,
    pub columns: Vec<MovementColumn>,
    pub primary_key: Vec<String>,
    pub write_blocker: Option<&'static str>,
    shape: Shape,
}

pub enum MovementWrite {
    Committed,
    Rejected(TableError),
    Unknown(TableError),
}

pub struct MovementIndex {
    pub name: String,
    pub unique: bool,
    pub columns: Vec<(String, bool)>,
}

pub struct MovementForeignKey {
    pub name: String,
    pub schema: String,
    pub table: String,
    pub columns: Vec<String>,
    pub target_columns: Vec<String>,
    pub on_update: String,
    pub on_delete: String,
}

pub struct MovementDefinition {
    pub defaults: Vec<(String, String)>,
    pub indexes: Vec<MovementIndex>,
    pub foreign_keys: Vec<MovementForeignKey>,
    pub issues: Vec<String>,
}

async fn table(
    conn: &mut Conn,
    database: &str,
    name: &str,
) -> Res<Option<(CatalogObject, String)>> {
    if name.is_empty() || name.chars().count() > 64 || name.contains('\0') {
        return Err(TableFailure::Invalid.into());
    }
    let row: Option<(String, Option<String>, String)> = conn.exec_first(
        "SELECT TABLE_TYPE, ENGINE, COALESCE(DATE_FORMAT(CREATE_TIME,'%Y-%m-%d %H:%i:%s'),'') \
            FROM information_schema.TABLES WHERE BINARY TABLE_SCHEMA = BINARY ? AND BINARY TABLE_NAME = BINARY ?",
        (database, name),
    ).await?;
    Ok(row.map(|(object_type, engine, created)| {
        (
            CatalogObject {
                name: name.into(),
                object_type,
                engine,
            },
            created,
        )
    }))
}

async fn observed_table(
    conn: &mut Conn,
    database: &str,
    name: &str,
    family: Option<Family>,
) -> Res<Option<MovementTable>> {
    let Some((object, created)) = table(conn, database, name).await? else {
        return Ok(None);
    };
    if object.object_type != "BASE TABLE"
        || !object
            .engine
            .as_deref()
            .is_some_and(|engine| engine.eq_ignore_ascii_case("innodb"))
    {
        return Err(TableFailure::Invalid.into());
    }
    let shape = Shape::load(conn, database, &object, family).await?;
    let server = match family {
        Some(Family::Mysql) => conn
            .query_first::<String, _>("SELECT @@GLOBAL.server_uuid")
            .await?
            .ok_or(TableFailure::Changed)?,
        Some(Family::Mariadb) => {
            let uid: Option<(String, String)> = conn
                .query_first("SHOW GLOBAL VARIABLES LIKE 'server_uid'")
                .await?;
            match uid {
                Some((_, uid)) if !uid.is_empty() => uid,
                _ => return Err(TableFailure::Unavailable.into()),
            }
        }
        None => return Err(TableFailure::Changed.into()),
    };
    let trigger: Option<u8> = conn.exec_first(
        "SELECT EXISTS(SELECT 1 FROM information_schema.TRIGGERS WHERE BINARY EVENT_OBJECT_SCHEMA=BINARY ? AND BINARY EVENT_OBJECT_TABLE=BINARY ?)", (database, name),
    ).await?;
    // MariaDB renders implicit NULL defaults as the unquoted string NULL.
    // A literal text default of 'NULL' includes quotes in the same metadata.
    let implicit_nulls: Vec<String> = if family == Some(Family::Mariadb) {
        conn.exec("SELECT COLUMN_NAME FROM information_schema.COLUMNS WHERE BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ? \
            AND IS_NULLABLE='YES' AND BINARY COLUMN_DEFAULT='NULL' LIMIT 65", (database, name)).await?
    } else {
        Vec::new()
    };
    let physical = format!(
        "{:x}",
        Sha256::digest(format!("{family:?}:{server:?}:{database:?}:{name:?}"))
    );
    let revision = format!(
        "{:x}",
        Sha256::digest(format!(
            "{physical}:{created:?}:{:?}:{:?}:{trigger:?}",
            shape.cursor_identity(),
            shape.fields
        ))
    );
    let columns: Vec<_> = shape
        .fields
        .iter()
        .map(|field| MovementColumn {
            name: field.name.clone(),
            native_type: field.native_type.clone(),
            nullable: field.nullable,
            writable: field.insert && !field.generated && field.kind != Kind::Unsupported,
            defaulted: field.has_default && !implicit_nulls.contains(&field.name)
                || field.generated
                || field.automatic(),
            text_chars: field.text_chars,
            text_bytes: field.text_bytes,
            supported: field.kind != Kind::Unsupported,
        })
        .collect();
    let primary_key = shape
        .keys
        .iter()
        .map(|&i| shape.fields[i].name.clone())
        .collect();
    let without_key = !shape.grid_writable()
        || shape.keys.is_empty()
        || shape.keys.iter().any(|&i| !shape.fields[i].comparable());
    let blocked_required = columns
        .iter()
        .any(|field| !field.nullable && !field.defaulted && !field.writable);
    let write_blocker = if without_key || blocked_required {
        Some(
            "The table lacks a stable primary key or a required field cannot be inserted and verified exactly.",
        )
    } else if trigger != Some(0) {
        Some("The table has triggers or trigger metadata could not be checked.")
    } else {
        None
    };
    Ok(Some(MovementTable {
        physical,
        revision,
        columns,
        primary_key,
        write_blocker,
        shape,
    }))
}

fn selections<'a>(shape: &'a Shape, columns: &[String]) -> Res<Vec<&'a Field>> {
    columns
        .iter()
        .map(|name| {
            shape
                .fields
                .iter()
                .find(|field| {
                    &field.name == name
                        && field.kind != Kind::Unsupported
                        && field.insert
                        && !field.generated
                })
                .ok_or_else(|| TableFailure::Invalid.into())
        })
        .collect()
}

fn projection(field: &Field) -> String {
    if field.kind == Kind::Unsupported {
        let name = quoted(&field.name);
        return format!(
            "CASE WHEN {name} IS NULL THEN NULL WHEN OCTET_LENGTH(CAST({name} AS BINARY))>{CELL_BYTES} THEN X'00' ELSE CONCAT(X'01', CAST({name} AS BINARY)) END"
        );
    }
    expression(field)
}

fn decoded(cell: Wire, field: &Field) -> Res<Value> {
    if field.kind != Kind::Unsupported {
        return decode(cell, field)?.ok_or_else(|| TableFailure::Limit.into());
    }
    match cell {
        Wire::NULL => Ok(Value::Null),
        Wire::Bytes(bytes) if bytes.len() <= CELL_BYTES + 1 && bytes.first() == Some(&1) => {
            Ok(Value::NativeBinary(bytes[1..].to_vec()))
        }
        _ => Err(TableFailure::Limit.into()),
    }
}

fn canonical(field: &Field, value: &Value) -> Res<Value> {
    if field.kind == Kind::Bytes
        && matches!(value, Value::Bytes(bytes) if bytes.len() <= CELL_BYTES)
    {
        return Ok(value.clone());
    }
    input::canonical(field, value).ok_or_else(|| TableFailure::Invalid.into())
}

async fn read_row(
    conn: &mut Conn,
    fields: &[&Field],
    sql: &str,
    keys: &[Wire],
) -> Res<Option<Row>> {
    let mut result = conn.exec_iter(sql, keys.to_vec()).await?;
    let row = result.next().await?;
    let repeated = result.next().await?.is_some();
    result.drop_result().await?;
    if repeated {
        return Err(TableFailure::Changed.into());
    }
    row.map(|row| {
        if row.len() != fields.len() {
            return Err(TableFailure::Changed.into());
        }
        row.unwrap()
            .into_iter()
            .zip(fields)
            .map(|(cell, field)| decoded(cell, field))
            .collect()
    })
    .transpose()
}

struct Bindings<'a> {
    fields: Vec<&'a Field>,
    keys: Vec<usize>,
    lookup: String,
    statement: String,
}

impl<'a> Bindings<'a> {
    fn new(table: &'a MovementTable, columns: &[String]) -> Res<Self> {
        if columns.is_empty() || table.shape.keys.is_empty() || columns.len() > PAGE_ROWS {
            return Err(TableFailure::Invalid.into());
        }
        let fields = selections(&table.shape, columns)?;
        let keys = table
            .primary_key
            .iter()
            .map(|key| {
                columns
                    .iter()
                    .position(|column| column == key)
                    .ok_or(TableFailure::Invalid)
            })
            .collect::<Result<_, _>>()?;
        let names = fields
            .iter()
            .map(|field| quoted(&field.name))
            .collect::<Vec<_>>()
            .join(", ");
        let marks = fields
            .iter()
            .map(|field| field.kind.bound())
            .collect::<Vec<_>>()
            .join(", ");
        let projection = fields
            .iter()
            .map(|field| expression(field))
            .collect::<Vec<_>>()
            .join(", ");
        let predicate = table
            .shape
            .keys
            .iter()
            .map(|&index| {
                let field = &table.shape.fields[index];
                format!("{} <=> {}", quoted(&field.name), comparison(field))
            })
            .collect::<Vec<_>>()
            .join(" AND ");
        let path = table.shape.qualified();
        Ok(Self {
            fields,
            keys,
            lookup: format!("SELECT {projection} FROM {path} WHERE {predicate} LIMIT 2"),
            statement: format!("INSERT INTO {path} ({names}) VALUES ({marks})"),
        })
    }

    fn values(&self, row: &[Value]) -> Res<Row> {
        if row.len() != self.fields.len() {
            return Err(TableFailure::Changed.into());
        }
        row.iter()
            .zip(&self.fields)
            .map(|(value, field)| canonical(field, value))
            .collect()
    }

    fn key(&self, row: &[Value]) -> Res<Vec<Wire>> {
        self.keys
            .iter()
            .map(|&index| match &row[index] {
                Value::Null => Err(TableFailure::Invalid.into()),
                value => parameter(value),
            })
            .collect()
    }
}

impl MysqlConnection {
    pub async fn movement_table(&mut self, name: &str) -> Res<Option<MovementTable>> {
        if !self.usable {
            return Err(TableFailure::Connection.into());
        }
        let db = self.table_database()?.to_owned();
        bounded(observed_table(
            &mut self.conn,
            &db,
            name,
            self.report.family,
        ))
        .await
    }

    async fn movement_admit(&mut self, expected: &MovementTable) -> Res<MovementTable> {
        if self.report.database.as_deref() != Some(&expected.shape.db) {
            return Err(TableFailure::Changed.into());
        }
        bounded(async {
            // Shape::load first acquires the transaction-duration metadata lock.
            let current = observed_table(
                &mut self.conn,
                &expected.shape.db,
                &expected.shape.object.name,
                self.report.family,
            )
            .await?
            .ok_or(TableFailure::Changed)?;
            if current.physical != expected.physical || current.revision != expected.revision {
                return Err(TableFailure::Changed.into());
            }
            Ok(current)
        })
        .await
    }

    async fn movement_snapshot(&mut self) -> Res<()> {
        if !self.usable {
            return Err(TableFailure::Connection.into());
        }
        command(
            &mut self.conn,
            "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
        )
        .await?;
        self.table_begin(false).await
    }

    pub async fn movement_stream(
        &mut self,
        expected: &MovementTable,
        output: mpsc::Sender<Vec<Row>>,
    ) -> Res<()> {
        self.movement_snapshot().await?;
        let current = self.movement_admit(expected).await?;
        let fields = &current.shape.fields;
        let projections = fields.iter().map(projection).collect::<Vec<_>>().join(", ");
        let sql = format!("SELECT {projections} FROM {}", current.shape.qualified());
        let mut query = timeout(Duration::from_secs(30), self.conn.exec_iter(sql, ()))
            .await
            .map_err(|_| TableFailure::Connection)??;
        let mut page = Vec::new();
        let mut bytes = 2;
        while let Some(row) = timeout(Duration::from_secs(30), query.next())
            .await
            .map_err(|_| TableFailure::Connection)??
        {
            if row.len() != fields.len() {
                return Err(TableFailure::Changed.into());
            }
            let values = row
                .unwrap()
                .into_iter()
                .zip(fields)
                .map(|(cell, field)| decoded(cell, field))
                .collect::<Res<Row>>()?;
            let size = serde_json::to_vec(&values)
                .map_err(|_| TableFailure::Limit)?
                .len()
                + 1;
            if size + 2 > PAGE_BYTES {
                return Err(TableFailure::Limit.into());
            }
            if page.len() == PAGE_ROWS || bytes + size > PAGE_BYTES {
                output
                    .send(std::mem::take(&mut page))
                    .await
                    .map_err(|_| TableFailure::Unavailable)?;
                bytes = 2;
            }
            page.push(values);
            bytes += size;
        }
        timeout(Duration::from_secs(10), query.drop_result())
            .await
            .map_err(|_| TableFailure::Connection)??;
        self.table_rollback().await?;
        if !page.is_empty() {
            output
                .send(page)
                .await
                .map_err(|_| TableFailure::Unavailable)?;
        }
        Ok(())
    }

    pub async fn movement_append<F, V>(
        &mut self,
        expected: &MovementTable,
        columns: &[String],
        rows: &[Row],
        mut current: F,
    ) -> Res<MovementWrite>
    where
        F: FnMut() -> V,
        V: Future<Output = bool>,
    {
        if rows.is_empty() || rows.len() > PAGE_ROWS || expected.write_blocker.is_some() {
            return Err(TableFailure::Invalid.into());
        }
        self.table_begin(true).await?;
        let result = async {
            let admitted = self.movement_admit(expected).await?;
            let binding = Bindings::new(&admitted, columns)?;
            command(&mut self.conn, "SET SESSION sql_mode=IF(FIND_IN_SET('STRICT_ALL_TABLES',@@sql_mode),@@sql_mode,CONCAT_WS(',',NULLIF(@@sql_mode,''),'STRICT_ALL_TABLES'))").await?;
            command(&mut self.conn, "SET SESSION sql_mode=IF(FIND_IN_SET('NO_AUTO_VALUE_ON_ZERO',@@sql_mode),@@sql_mode,CONCAT_WS(',',NULLIF(@@sql_mode,''),'NO_AUTO_VALUE_ON_ZERO'))").await?;
            for row in rows {
                if !current().await { return Err(TableFailure::Changed.into()); }
                let values = binding.values(row)?;
                let params = values.iter().map(parameter).collect::<Res<Vec<_>>>()?;
                bounded(async {
                    self.conn.exec_drop(&binding.statement, params).await?;
                    if self.conn.affected_rows() != 1 { return Err(TableFailure::Changed.into()); }
                    let observed = read_row(&mut self.conn, &binding.fields, &binding.lookup, &binding.key(&values)?).await?;
                    if observed.as_ref() != Some(&values) { return Err(TableFailure::Changed.into()); }
                    Ok(())
                }).await?;
            }
            if !current().await { return Err(TableFailure::Changed.into()); }
            Ok(())
        }.await;
        match result {
            Ok(()) => match command(&mut self.conn, "COMMIT").await {
                Ok(()) => {
                    self.usable = true;
                    Ok(MovementWrite::Committed)
                }
                Err(error) => Ok(MovementWrite::Unknown(error)),
            },
            Err(error) => match self.table_rollback().await {
                Ok(()) => Ok(MovementWrite::Rejected(error)),
                Err(_) => Ok(MovementWrite::Unknown(error)),
            },
        }
    }

    pub async fn movement_verify(
        &mut self,
        expected: &MovementTable,
        columns: &[String],
        rows: &[Row],
    ) -> Res<u64> {
        self.movement_snapshot().await?;
        let admitted = self.movement_admit(expected).await?;
        let binding = Bindings::new(&admitted, columns)?;
        let mut verified = 0;
        for row in rows {
            let expected = binding.values(row)?;
            let observed = bounded(read_row(
                &mut self.conn,
                &binding.fields,
                &binding.lookup,
                &binding.key(&expected)?,
            ))
            .await?;
            if observed.as_ref() == Some(&expected) {
                verified += 1;
            }
        }
        self.table_rollback().await?;
        Ok(verified)
    }

    pub async fn movement_ddl(&mut self, statement: &str) -> Res<MovementWrite> {
        if !self.usable || self.table_database()?.is_empty() {
            return Err(TableFailure::Connection.into());
        }
        command(&mut self.conn, "SET SESSION default_storage_engine=InnoDB").await?;
        // This socket is dedicated to the reviewed statement and is retired
        // regardless of whether the server acknowledges its implicit commit.
        self.usable = false;
        Ok(
            match timeout(Duration::from_secs(15), self.conn.query_drop(statement)).await {
                Ok(Ok(())) => MovementWrite::Committed,
                Ok(Err(error)) => {
                    let error = TableError::from(error);
                    if error.kind == TableFailure::Connection {
                        MovementWrite::Unknown(error)
                    } else {
                        MovementWrite::Rejected(error)
                    }
                }
                Err(_) => MovementWrite::Unknown(TableFailure::Connection.into()),
            },
        )
    }
}

impl MysqlConnection {
    pub async fn movement_definition(
        &mut self,
        expected: &MovementTable,
    ) -> Res<MovementDefinition> {
        self.movement_snapshot().await?;
        let current = self.movement_admit(expected).await?;
        let observed = bounded(migration_definition(&mut self.conn, &current)).await;
        self.table_rollback().await?;
        observed
    }
}

async fn migration_definition(conn: &mut Conn, table: &MovementTable) -> Res<MovementDefinition> {
    const INFO: &str = "WHERE BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ?";
    let db = table.shape.db.as_str();
    let name = table.shape.object.name.as_str();
    let mut definition = MovementDefinition {
        defaults: vec![],
        indexes: vec![],
        foreign_keys: vec![],
        issues: vec![],
    };
    // INFORMATION_SCHEMA.TRIGGERS can silently hide definitions when the
    // account lacks TRIGGER. An empty result alone cannot prove schema fidelity.
    let observes_triggers: Option<u8> = conn.exec_first(
        "SELECT EXISTS(SELECT 1 FROM information_schema.USER_PRIVILEGES WHERE GRANTEE=g.account AND PRIVILEGE_TYPE='TRIGGER' \
         UNION ALL SELECT 1 FROM information_schema.SCHEMA_PRIVILEGES WHERE GRANTEE=g.account AND PRIVILEGE_TYPE='TRIGGER' AND BINARY TABLE_SCHEMA=BINARY ? \
         UNION ALL SELECT 1 FROM information_schema.TABLE_PRIVILEGES WHERE GRANTEE=g.account AND PRIVILEGE_TYPE='TRIGGER' AND BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ?) \
         FROM (SELECT CONCAT(QUOTE(LEFT(CURRENT_USER(),CHAR_LENGTH(CURRENT_USER())-CHAR_LENGTH(SUBSTRING_INDEX(CURRENT_USER(),'@',-1))-1)), \
                   '@',QUOTE(SUBSTRING_INDEX(CURRENT_USER(),'@',-1))) AS account) g",
        (db, db, name),
    ).await?;
    if observes_triggers != Some(1) {
        definition
            .issues
            .push("This account cannot confirm whether the table has native triggers.".into());
    }
    for field in &table.shape.fields {
        if field.generated || field.automatic() {
            definition.issues.push(format!(
                "Column {} has a generated or automatic definition without an exact portable representation.",
                field.name
            ));
        }
    }
    if !table.shape.grid_writable()
        || table
            .write_blocker
            .is_some_and(|reason| reason.contains("triggers"))
    {
        definition.issues.push("The complete table definition could not be confirmed or the table has native triggers.".into());
    }
    let flags: Option<(u8, u8)> = conn.exec_first(format!(
        "SELECT EXISTS(SELECT 1 FROM information_schema.PARTITIONS {INFO} AND PARTITION_NAME IS NOT NULL), \
         EXISTS(SELECT 1 FROM information_schema.TABLE_CONSTRAINTS {INFO} AND CONSTRAINT_TYPE NOT IN ('PRIMARY KEY','UNIQUE','FOREIGN KEY'))"
    ), (db, name, db, name)).await?;
    match flags {
        Some((0, 0)) => (),
        Some(_) => definition.issues.push(
            "Partition or check constraints require an exact native schema migration.".into(),
        ),
        None => return Err(TableFailure::Changed.into()),
    }
    let defaults: Vec<(String, Option<String>, String)> = conn.exec(format!(
        "SELECT COLUMN_NAME, IF(OCTET_LENGTH(COLUMN_DEFAULT)<=4096,COLUMN_DEFAULT,NULL), EXTRA FROM information_schema.COLUMNS {INFO} ORDER BY ORDINAL_POSITION LIMIT 257"
    ), (db, name)).await?;
    if defaults.len() != table.columns.len() {
        return Err(TableFailure::Changed.into());
    }
    for (column, default, extra) in defaults {
        if !extra.is_empty() {
            if !table
                .shape
                .fields
                .iter()
                .any(|field| field.name == column && (field.generated || field.automatic()))
            {
                definition.issues.push(format!(
                    "Column {column} uses an expression-based or nonportable native option."
                ));
            }
            continue;
        }
        if let Some(default) = default {
            definition.defaults.push((column, default));
        }
    }
    let indexes: Vec<mysql_async::Row> = conn.exec(format!(
        "SELECT INDEX_NAME,COLUMN_NAME,NON_UNIQUE,INDEX_TYPE,COLLATION,SUB_PART FROM information_schema.STATISTICS {INFO} \
         AND INDEX_NAME<>'PRIMARY' ORDER BY BINARY INDEX_NAME, SEQ_IN_INDEX LIMIT 2049"
    ), (db, name)).await?;
    if indexes.len() > 2048 {
        return Err(TableFailure::Limit.into());
    }
    for row in indexes {
        let name = column::<String>(&row, 0)?;
        let indexed = column::<Option<String>>(&row, 1)?;
        let unique = column::<u8>(&row, 2)? == 0;
        let index_type = column::<String>(&row, 3)?;
        let direction = column::<Option<String>>(&row, 4)?;
        let prefix = column::<Option<u64>>(&row, 5)?;
        if let (Some(indexed), Some(direction), true, None) =
            (indexed, direction, index_type == "BTREE", prefix)
        {
            if !matches!(direction.as_str(), "A" | "D") {
                return Err(TableFailure::Changed.into());
            }
            if definition
                .indexes
                .last()
                .is_none_or(|index| index.name != name)
            {
                definition.indexes.push(MovementIndex {
                    name,
                    unique,
                    columns: vec![],
                });
            }
            definition
                .indexes
                .last_mut()
                .expect("index was established")
                .columns
                .push((indexed, direction == "D"));
        } else {
            definition.issues.push(format!("Index {name} has a prefix, expression or native indexing method that cannot be migrated exactly."));
        }
    }
    let foreign: Vec<mysql_async::Row> = conn.exec(
        "SELECT k.CONSTRAINT_NAME,k.REFERENCED_TABLE_SCHEMA,k.REFERENCED_TABLE_NAME,k.COLUMN_NAME,k.REFERENCED_COLUMN_NAME,r.UPDATE_RULE,r.DELETE_RULE \
         FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.REFERENTIAL_CONSTRAINTS r \
         ON BINARY r.CONSTRAINT_SCHEMA=BINARY k.CONSTRAINT_SCHEMA AND BINARY r.TABLE_NAME=BINARY k.TABLE_NAME AND BINARY r.CONSTRAINT_NAME=BINARY k.CONSTRAINT_NAME \
         WHERE BINARY k.TABLE_SCHEMA=BINARY ? AND BINARY k.TABLE_NAME=BINARY ? AND k.REFERENCED_TABLE_NAME IS NOT NULL \
         ORDER BY BINARY k.CONSTRAINT_NAME,k.ORDINAL_POSITION LIMIT 2049", (db, name),
    ).await?;
    if foreign.len() > 2048 {
        return Err(TableFailure::Limit.into());
    }
    for row in foreign {
        let name = column::<String>(&row, 0)?;
        if definition
            .foreign_keys
            .last()
            .is_none_or(|key| key.name != name)
        {
            definition.foreign_keys.push(MovementForeignKey {
                name,
                schema: column(&row, 1)?,
                table: column(&row, 2)?,
                on_update: column(&row, 5)?,
                on_delete: column(&row, 6)?,
                columns: vec![],
                target_columns: vec![],
            });
        }
        let key = definition
            .foreign_keys
            .last_mut()
            .expect("foreign key was established");
        key.columns.push(column(&row, 3)?);
        key.target_columns.push(column(&row, 4)?);
    }
    definition.issues.sort();
    definition.issues.dedup();
    Ok(definition)
}

fn column<T: mysql_async::prelude::FromValue>(row: &mysql_async::Row, index: usize) -> Res<T> {
    row.get_opt(index)
        .and_then(Result::ok)
        .ok_or_else(|| TableFailure::Changed.into())
}
