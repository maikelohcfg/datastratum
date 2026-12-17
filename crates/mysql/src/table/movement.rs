mod chunks;
mod grants;

use super::{
    CatalogObject, Family, MovementReadLimit, MysqlConnection, Res, TableError, TableFailure,
    bounded, command,
    grid::comparison as grid_comparison,
    input, quoted,
    rows::{CELL_BYTES, decode, expression, parameter},
    schema::{Field, Kind, Shape},
};
use datastratum_core::{MovementRowDisposition, MovementWriteMode, Row, Value};
use mysql_async::{Conn, Value as Wire, prelude::Queryable};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    time::Duration,
};
use tokio::{sync::mpsc, time::timeout};

const PAGE_ROWS: usize = 256;
const PAGE_BYTES: usize = 1024 * 1024;
const STATEMENT_ROWS: usize = 64;
const STATEMENT_BYTES: usize = 256 * 1024;
const STATEMENT_PARAMETERS: usize = 8192;

pub struct MovementColumn {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub writable: bool,
    pub updatable: bool,
    pub defaulted: bool,
    /// The server sets the value itself when other columns change: a
    /// generated column, or ON UPDATE CURRENT_TIMESTAMP. Such a column can
    /// still be writable.
    pub changes_itself: bool,
    pub text_chars: Option<u64>,
    pub text_bytes: Option<u64>,
    pub supported: bool,
}

pub struct MovementTable {
    pub physical: String,
    pub revision: String,
    pub columns: Vec<MovementColumn>,
    pub primary_key: Vec<String>,
    pub unique_keys: Vec<Vec<String>>,
    pub write_blocker: Option<&'static str>,
    /// Inbound foreign keys whose ON UPDATE action rewrites the referencing rows.
    pub update_references: Vec<MovementUpdateReference>,
    /// Indexed columns that foreign keys in tables this account cannot see may
    /// reference. Empty when the account can list every referencing table.
    pub unlisted_reference_columns: Vec<String>,
    shape: Shape,
    packet_bytes: usize,
    family: Option<Family>,
}

#[derive(Debug)]
pub struct MovementUpdateReference {
    pub schema: String,
    pub table: String,
    pub constraint: String,
    /// CASCADE, SET NULL or SET DEFAULT.
    pub action: String,
    pub columns: Vec<String>,
}

const UPDATE_REFERENCE_ROWS: usize = 1024;
pub const HIDDEN_TRIGGERS: &str = "This account cannot see whether the table has triggers, which could change the copied rows or other tables. Use an account with the TRIGGER privilege on this table.";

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
) -> Res<Option<(CatalogObject, String, usize)>> {
    if name.is_empty() || name.chars().count() > 64 || name.contains('\0') {
        return Err(TableFailure::Invalid.into());
    }
    let row: Option<(String, Option<String>, String, usize)> = conn.exec_first(
        "SELECT TABLE_TYPE, ENGINE, COALESCE(DATE_FORMAT(CREATE_TIME,'%Y-%m-%d %H:%i:%s'),''), @@SESSION.max_allowed_packet \
            FROM information_schema.TABLES WHERE BINARY TABLE_SCHEMA = BINARY ? AND BINARY TABLE_NAME = BINARY ?",
        (database, name),
    ).await?;
    Ok(row.map(|(object_type, engine, created, packet_bytes)| {
        (
            CatalogObject {
                name: name.into(),
                object_type,
                engine,
            },
            created,
            packet_bytes.min(conn.opts().max_allowed_packet().unwrap_or(packet_bytes)),
        )
    }))
}

async fn observed_table(
    conn: &mut Conn,
    database: &str,
    name: &str,
    family: Option<Family>,
) -> Res<Option<MovementTable>> {
    let Some((object, created, packet_bytes)) = table(conn, database, name).await? else {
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
    let shape = Shape::load_movement(conn, database, &object, family).await?;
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
    let grants = grants::Grants::load(conn, family).await?;
    let observes_triggers = observes_triggers(conn, database, name, grants.as_ref()).await?;
    // MariaDB renders implicit NULL defaults as the unquoted string NULL.
    // A literal text default of 'NULL' includes quotes in the same metadata.
    let implicit_nulls: Vec<String> = if family == Some(Family::Mariadb) {
        let names: Vec<String> = conn.exec(
            "SELECT COLUMN_NAME FROM information_schema.COLUMNS WHERE BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ? \
            AND IS_NULLABLE='YES' AND BINARY COLUMN_DEFAULT='NULL' LIMIT ?",
            (database, name, shape.fields.len() + 1),
        ).await?;
        if names.len() > shape.fields.len() {
            return Err(TableFailure::Changed.into());
        }
        names
    } else {
        Vec::new()
    };
    let unique_keys = if shape.complete_definition() {
        movement_unique_keys(conn, &shape, family).await?
    } else {
        Vec::new()
    };
    let (update_references, unlisted_reference_columns) =
        update_references(conn, family, database, name, grants.as_ref()).await?;
    // Tables without update actions keep the revision of earlier receipts.
    let references = if update_references.is_empty() && unlisted_reference_columns.is_empty() {
        String::new()
    } else {
        format!(":{update_references:?}:{unlisted_reference_columns:?}")
    };
    let physical = format!(
        "{:x}",
        Sha256::digest(format!("{family:?}:{server:?}:{database:?}:{name:?}"))
    );
    let revision = format!(
        "{:x}",
        Sha256::digest(format!(
            "{physical}:{created:?}:{:?}:{:?}:{trigger:?}:{unique_keys:?}{references}{}",
            shape.cursor_identity(),
            shape.fields,
            // Accounts that can see triggers keep the revision of earlier receipts.
            if observes_triggers {
                ""
            } else {
                ":hidden triggers"
            },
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
            updatable: field.update && !field.generated && field.kind != Kind::Unsupported,
            defaulted: field.has_default && !implicit_nulls.contains(&field.name)
                || field.generated
                || field.automatic(),
            changes_itself: field.generated || field.updates_itself(),
            text_chars: field.text_chars,
            text_bytes: field.text_bytes,
            supported: field.kind != Kind::Unsupported,
        })
        .collect();
    let primary_key = shape
        .keys
        .iter()
        .map(|&i| shape.fields[i].name.clone())
        .collect::<Vec<_>>();
    let without_key =
        !shape.complete_definition() || (primary_key.is_empty() && unique_keys.is_empty());
    let blocked_required = columns
        .iter()
        .any(|field| !field.nullable && !field.defaulted && !field.writable);
    let write_blocker = if without_key {
        Some("The table lacks a stable nonnull key or a complete native definition.")
    } else if trigger != Some(0) {
        Some("The table has triggers or trigger metadata could not be checked.")
    } else if !observes_triggers {
        Some(HIDDEN_TRIGGERS)
    } else if blocked_required {
        Some(INSERT_BLOCKER)
    } else {
        None
    };
    Ok(Some(MovementTable {
        physical,
        revision,
        columns,
        primary_key,
        unique_keys,
        write_blocker,
        update_references,
        unlisted_reference_columns,
        shape,
        packet_bytes,
        family,
    }))
}

/// INFORMATION_SCHEMA.TRIGGERS silently hides definitions when the session
/// lacks TRIGGER. An empty result alone cannot prove the table has none.
/// TRIGGER counts when granted on the table or schema, to the account or an
/// active role, or globally without a partial revoke on the schema.
async fn observes_triggers(
    conn: &mut Conn,
    database: &str,
    name: &str,
    grants: Option<&grants::Grants>,
) -> Res<bool> {
    if grants.is_some_and(|grants| grants.sees_triggers(database, name)) {
        return Ok(true);
    }
    let observed: Option<u8> = conn.exec_first(
        "SELECT EXISTS(SELECT 1 FROM information_schema.SCHEMA_PRIVILEGES WHERE GRANTEE=g.account AND PRIVILEGE_TYPE='TRIGGER' AND BINARY TABLE_SCHEMA=BINARY ? \
         UNION ALL SELECT 1 FROM information_schema.TABLE_PRIVILEGES WHERE GRANTEE=g.account AND PRIVILEGE_TYPE='TRIGGER' AND BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ?) \
         FROM (SELECT CONCAT(QUOTE(LEFT(CURRENT_USER(),CHAR_LENGTH(CURRENT_USER())-CHAR_LENGTH(SUBSTRING_INDEX(CURRENT_USER(),'@',-1))-1)), \
                   '@',QUOTE(SUBSTRING_INDEX(CURRENT_USER(),'@',-1))) AS account) g",
        (database, database, name),
    ).await?;
    Ok(observed == Some(1))
}

async fn update_references(
    conn: &mut Conn,
    family: Option<Family>,
    database: &str,
    name: &str,
    grants: Option<&grants::Grants>,
) -> Res<(Vec<MovementUpdateReference>, Vec<String>)> {
    let rows: Vec<(String, String, String, String, String)> = conn
        .exec(
            format!(
                "SELECT rc.CONSTRAINT_SCHEMA, rc.TABLE_NAME, rc.CONSTRAINT_NAME, rc.UPDATE_RULE, k.REFERENCED_COLUMN_NAME \
                 FROM information_schema.REFERENTIAL_CONSTRAINTS rc JOIN information_schema.KEY_COLUMN_USAGE k \
                   ON BINARY k.CONSTRAINT_SCHEMA=BINARY rc.CONSTRAINT_SCHEMA AND BINARY k.TABLE_NAME=BINARY rc.TABLE_NAME \
                  AND BINARY k.CONSTRAINT_NAME=BINARY rc.CONSTRAINT_NAME AND k.REFERENCED_COLUMN_NAME IS NOT NULL \
                 WHERE BINARY rc.UNIQUE_CONSTRAINT_SCHEMA=BINARY ? AND BINARY rc.REFERENCED_TABLE_NAME=BINARY ? \
                   AND rc.UPDATE_RULE NOT IN ('RESTRICT','NO ACTION') \
                 ORDER BY BINARY rc.CONSTRAINT_SCHEMA, BINARY rc.TABLE_NAME, BINARY rc.CONSTRAINT_NAME, k.ORDINAL_POSITION \
                 LIMIT {}",
                UPDATE_REFERENCE_ROWS + 1
            ),
            (database, name),
        )
        .await?;
    if rows.len() > UPDATE_REFERENCE_ROWS {
        return Err(TableFailure::Invalid.into());
    }
    let mut references: Vec<MovementUpdateReference> = Vec::new();
    for (schema, table, constraint, action, column) in rows {
        match references.last_mut() {
            Some(last)
                if last.schema == schema
                    && last.table == table
                    && last.constraint == constraint =>
            {
                last.columns.push(column);
            }
            _ => references.push(MovementUpdateReference {
                schema,
                table,
                constraint,
                action,
                columns: vec![column],
            }),
        }
    }
    // PROCESS reads every InnoDB foreign key on the server. Otherwise a
    // global table privilege lists them, unless a partial revoke on any
    // schema can hide a referencing table there.
    let dictionary = if grants.is_some_and(grants::Grants::reads_innodb_dictionary) {
        grants::innodb_update_references(conn, family, database, name, UPDATE_REFERENCE_ROWS)
            .await?
    } else {
        None
    };
    let unlisted = if let Some(found) = dictionary {
        for reference in found {
            let listed = references.iter().any(|known| {
                known.schema.to_lowercase() == reference.schema.to_lowercase()
                    && known.table.to_lowercase() == reference.table.to_lowercase()
                    && known.constraint.to_lowercase() == reference.constraint.to_lowercase()
            });
            if !listed {
                references.push(reference);
            }
        }
        Vec::new()
    } else if grants.is_some_and(grants::Grants::sees_every_table) {
        Vec::new()
    } else {
        // InnoDB requires an index whose leading columns are the referenced columns.
        let mut columns: Vec<String> = conn
            .exec(
                format!(
                    "SELECT DISTINCT COLUMN_NAME FROM information_schema.STATISTICS \
                     WHERE BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ? AND COLUMN_NAME IS NOT NULL LIMIT {}",
                    UPDATE_REFERENCE_ROWS + 1
                ),
                (database, name),
            )
            .await?;
        if columns.len() > UPDATE_REFERENCE_ROWS {
            return Err(TableFailure::Invalid.into());
        }
        columns.sort_unstable();
        columns
    };
    Ok((references, unlisted))
}

async fn movement_unique_keys(
    conn: &mut Conn,
    shape: &Shape,
    family: Option<Family>,
) -> Res<Vec<Vec<String>>> {
    let visible = match family {
        Some(Family::Mysql) => "IS_VISIBLE='YES'",
        Some(Family::Mariadb) => "IGNORED='NO'",
        None => return Err(TableFailure::Changed.into()),
    };
    // Read every index part before accepting the key. Prefix and expression
    // parts change native uniqueness and cannot be omitted from a lookup.
    let rows: Vec<mysql_async::Row> = conn
        .exec(
            format!(
        "SELECT INDEX_NAME,SEQ_IN_INDEX,COLUMN_NAME,SUB_PART FROM information_schema.STATISTICS
         WHERE BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ? AND NON_UNIQUE=0
           AND INDEX_NAME<>'PRIMARY' AND INDEX_TYPE='BTREE' AND {visible}
         ORDER BY BINARY INDEX_NAME, SEQ_IN_INDEX LIMIT 2049"
    ),
            (&shape.db, &shape.object.name),
        )
        .await?;
    if rows.len() > 2048 {
        return Ok(Vec::new());
    }
    let mut keys = BTreeMap::<String, Option<Vec<String>>>::new();
    for row in rows {
        let name = column::<String>(&row, 0)?;
        let ordinal = column::<usize>(&row, 1)?;
        let field = column::<Option<String>>(&row, 2)?;
        let prefix = column::<Option<u64>>(&row, 3)?;
        let key = keys.entry(name).or_insert_with(|| Some(Vec::new()));
        let Some(parts) = key else { continue };
        if let Some(field) = field
            && ordinal == parts.len() + 1
            && prefix.is_none()
            && !parts.contains(&field)
            && shape.fields.iter().any(|column| {
                column.name == field
                    && !column.nullable
                    && !column.generated
                    && matches!(
                        column.kind,
                        Kind::Signed | Kind::Unsigned | Kind::Boolean | Kind::Text | Kind::Uuid
                    )
            })
        {
            parts.push(field);
        } else {
            *key = None;
        }
    }
    let mut result = keys.into_values().flatten().collect::<Vec<_>>();
    result.sort();
    result.dedup();
    Ok(result)
}

pub const INSERT_BLOCKER: &str = "A required field cannot be inserted and verified exactly.";

fn selections<'a>(shape: &'a Shape, columns: &[String]) -> Res<Vec<&'a Field>> {
    columns
        .iter()
        .map(|name| {
            shape
                .fields
                .iter()
                .find(|field| {
                    &field.name == name && field.kind != Kind::Unsupported && !field.generated
                })
                .ok_or_else(|| TableFailure::Invalid.into())
        })
        .collect()
}

fn projection(field: &Field) -> String {
    if field.kind == Kind::Text {
        let name = quoted(&field.name);
        let raw = text_bytes(&name);
        return format!(
            "CASE WHEN {name} IS NULL THEN NULL \
             WHEN OCTET_LENGTH({raw})>{CELL_BYTES} THEN X'00' \
             ELSE CONCAT(X'01', {raw}) END"
        );
    }
    if field.kind == Kind::Unsupported {
        let name = quoted(&field.name);
        return format!(
            "CASE WHEN {name} IS NULL THEN NULL WHEN OCTET_LENGTH(CAST({name} AS BINARY))>{CELL_BYTES} THEN X'00' ELSE CONCAT(X'01', CAST({name} AS BINARY)) END"
        );
    }
    expression(field)
}

fn text_bytes(name: &str) -> String {
    format!("CAST(CONVERT({name} USING utf8mb4) AS BINARY)")
}

fn movement_bound(field: &Field) -> String {
    if field.kind == Kind::Text {
        "CONVERT(? USING utf8mb4)".into()
    } else {
        field.kind.bound()
    }
}

fn comparison(field: &Field) -> String {
    if field.kind == Kind::Text && field.charset.as_deref() == Some("latin1") {
        let collation = quoted(field.collation.as_ref().expect("text collation"));
        format!("CONVERT(CONVERT(? USING utf8mb4) USING latin1) COLLATE {collation}")
    } else {
        grid_comparison(field)
    }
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

fn decode_source(cell: Wire, field: &Field) -> Res<Value> {
    if let Wire::Bytes(bytes) = &cell
        && (bytes == &[0] || (bytes.first() == Some(&1) && bytes.len() > CELL_BYTES + 1))
    {
        return Err(TableError::from_movement_read_limit(
            MovementReadLimit::Cell {
                column: field.name.clone(),
                bytes: CELL_BYTES,
            },
        ));
    }
    decoded(cell, field)
}

fn canonical(field: &Field, value: &Value) -> Res<Value> {
    if field.kind == Kind::Bytes
        && matches!(value, Value::Bytes(bytes) if bytes.len() <= CELL_BYTES)
    {
        return Ok(value.clone());
    }
    if field.kind == Kind::Text
        && field.charset.as_deref() == Some("latin1")
        && let Value::Text(text) = value
        && text.len() <= CELL_BYTES
        && field
            .text_chars
            .is_some_and(|limit| text.chars().count() as u64 <= limit)
        && text.chars().all(mysql_latin1_character)
    {
        return Ok(value.clone());
    }
    input::canonical(field, value).ok_or_else(|| TableFailure::Invalid.into())
}

fn mysql_latin1_character(ch: char) -> bool {
    matches!(
        ch,
        '\0'..='\u{007f}' | '\u{00a0}'..='\u{00ff}' | '\u{0081}' | '\u{008d}' | '\u{008f}'
            | '\u{0090}' | '\u{009d}' | '€' | '‚' | 'ƒ' | '„' | '…' | '†' | '‡' | 'ˆ'
            | '‰' | 'Š' | '‹' | 'Œ' | 'Ž' | '‘' | '’' | '“' | '”' | '•' | '–' | '—'
            | '˜' | '™' | 'š' | '›' | 'œ' | 'ž' | 'Ÿ'
    )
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
    path: String,
    projection: String,
    lookup: String,
    insert: String,
    marks: String,
    predicate: String,
    packet_payload: usize,
}

#[derive(Clone, Copy)]
enum KeyLookup {
    Exists(&'static str),
    Values { equivalent_keys: bool },
}

impl<'a> Bindings<'a> {
    fn new(table: &'a MovementTable, match_columns: &[String], columns: &[String]) -> Res<Self> {
        if columns.is_empty()
            || match_columns.is_empty()
            || columns.len() > table.columns.len()
            || (match_columns != table.primary_key
                && !table.unique_keys.iter().any(|key| key == match_columns))
        {
            return Err(TableFailure::Invalid.into());
        }
        let fields = selections(&table.shape, columns)?;
        if columns
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            != columns.len()
        {
            return Err(TableFailure::Invalid.into());
        }
        let keys: Vec<usize> = match_columns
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
            .map(|field| movement_bound(field))
            .collect::<Vec<_>>()
            .join(", ");
        let projection = fields
            .iter()
            .map(|field| projection(field))
            .collect::<Vec<_>>()
            .join(", ");
        let predicate = keys
            .iter()
            .map(|&index| {
                let field = fields[index];
                // Match keys and their bindings are non-null. MariaDB can miss
                // a prepared unsigned BIGINT above i64::MAX with the null-safe
                // operator on an indexed lookup.
                format!("{} = {}", quoted(&field.name), comparison(field))
            })
            .collect::<Vec<_>>()
            .join(" AND ");
        let path = table.shape.qualified();
        Ok(Self {
            fields,
            keys,
            lookup: format!("SELECT {projection} FROM {path} WHERE {predicate} LIMIT 2"),
            insert: format!("INSERT INTO {path} ({names}) VALUES "),
            marks: format!("({marks})"),
            path,
            projection,
            predicate,
            packet_payload: table.packet_bytes.saturating_sub(32),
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

    fn matches(&self, actual: &Row, expected: &Row, equivalent_keys: bool) -> bool {
        actual
            .iter()
            .zip(expected)
            .enumerate()
            .all(|(i, (left, right))| {
                left == right
                    || equivalent_keys
                        && self.keys.contains(&i)
                        && self.fields[i].kind == Kind::Text
            })
    }

    fn distinct_exact_keys(&self, rows: &[Row]) -> Res<bool> {
        if self.keys.iter().any(|&i| {
            !matches!(
                self.fields[i].kind,
                Kind::Signed | Kind::Unsigned | Kind::Boolean | Kind::Uuid
            )
        }) {
            return Ok(false);
        }
        let mut seen = BTreeSet::new();
        for row in rows {
            let key = self.keys.iter().map(|&i| &row[i]).collect::<Vec<_>>();
            let key = serde_json::to_vec(&key).map_err(|_| TableFailure::Invalid)?;
            if !seen.insert(key) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn lookup_rows(
        &self,
        conn: &mut Conn,
        rows: &[&Row],
        lookup: KeyLookup,
    ) -> Res<Vec<bool>> {
        let fields = if matches!(lookup, KeyLookup::Values { .. }) {
            self.projection.len()
        } else {
            0
        };
        let statement_rows = statement_rows(
            self.keys.len(),
            self.path.len() + self.predicate.len() + fields + 96,
            self.packet_payload,
        )
        .min(self.packet_payload / self.key_parameter_bytes())
        .max(1);
        let mut matches = Vec::with_capacity(rows.len());
        for batch in rows.chunks(statement_rows) {
            if let [row] = batch {
                let key = self.key(row)?;
                let matched = match lookup {
                    KeyLookup::Exists(lock) => {
                        let sql = format!(
                            "SELECT 1 FROM {} WHERE {} LIMIT 1 {lock}",
                            self.path, self.predicate
                        );
                        bounded(async {
                            Ok(conn.exec_first::<u8, _, _>(sql, key).await?.is_some())
                        })
                        .await?
                    }
                    KeyLookup::Values { equivalent_keys } => {
                        bounded(read_row(conn, &self.fields, &self.lookup, &key))
                            .await?
                            .is_some_and(|actual| self.matches(&actual, row, equivalent_keys))
                    }
                };
                matches.push(matched);
                continue;
            }
            let mut parameters = Vec::new();
            let mut statements = Vec::with_capacity(batch.len());
            for (ordinal, row) in batch.iter().enumerate() {
                let statement = match lookup {
                    KeyLookup::Exists(lock) => format!(
                        "(SELECT {ordinal} FROM {} WHERE {} LIMIT 1 {lock})",
                        self.path, self.predicate,
                    ),
                    KeyLookup::Values { .. } => format!(
                        "(SELECT {ordinal}, {} FROM {} WHERE {} LIMIT 2)",
                        self.projection, self.path, self.predicate,
                    ),
                };
                statements.push(statement);
                parameters.extend(self.key(row)?);
            }
            let sql = statements.join(" UNION ALL ");
            let observed = bounded(async {
                let mut result = conn.exec_iter(sql, parameters).await?;
                let mut observed = vec![None; batch.len()];
                while let Some(row) = result.next().await? {
                    let ordinal = column::<usize>(&row, 0)?;
                    let slot = observed.get_mut(ordinal).ok_or(TableFailure::Changed)?;
                    if slot.is_some() {
                        return Err(TableFailure::Changed.into());
                    }
                    let matched = match lookup {
                        KeyLookup::Exists(_) if row.len() == 1 => true,
                        KeyLookup::Values { equivalent_keys }
                            if row.len() == self.fields.len() + 1 =>
                        {
                            // Column zero identifies the requested key even when
                            // another spelling matches under the destination collation.
                            let actual = row
                                .unwrap()
                                .into_iter()
                                .skip(1)
                                .zip(&self.fields)
                                .map(|(cell, field)| decoded(cell, field))
                                .collect::<Res<Row>>()?;
                            self.matches(&actual, batch[ordinal], equivalent_keys)
                        }
                        _ => return Err(TableFailure::Changed.into()),
                    };
                    *slot = Some(matched);
                }
                result.drop_result().await?;
                Ok::<_, TableError>(observed)
            })
            .await?;
            matches.extend(observed.into_iter().map(|matched| matched.unwrap_or(false)));
        }
        Ok(matches)
    }

    async fn insert_rows<F, V>(&self, conn: &mut Conn, rows: &[&Row], current: &mut F) -> Res<()>
    where
        F: FnMut() -> V,
        V: Future<Output = bool>,
    {
        let max_rows = statement_rows(
            self.fields.len(),
            self.marks.len() + 2,
            self.packet_payload
                .min(STATEMENT_BYTES)
                .saturating_sub(self.insert.len()),
        );
        let byte_limit = PAGE_BYTES.min(self.packet_payload);
        let mut start = 0;
        while start < rows.len() {
            let mut parameters = Vec::new();
            let mut bytes = 0;
            let mut count = 0;
            for row in &rows[start..] {
                let next = row.iter().map(parameter).collect::<Res<Vec<_>>>()?;
                let size = next
                    .iter()
                    .map(|value| match value {
                        Wire::Bytes(bytes) => bytes.len() + 12,
                        _ => 12,
                    })
                    .sum::<usize>();
                if count != 0 && (count >= max_rows || bytes + size > byte_limit) {
                    break;
                }
                parameters.extend(next);
                count += 1;
                bytes += size;
            }
            let sql = format!(
                "{}{}",
                self.insert,
                vec![self.marks.as_str(); count].join(", ")
            );
            if !current().await {
                return Err(TableFailure::Changed.into());
            }
            bounded(async {
                conn.exec_drop(sql, parameters).await?;
                if conn.affected_rows() != count as u64 {
                    return Err(TableFailure::Changed.into());
                }
                Ok(())
            })
            .await?;
            start += count;
        }
        Ok(())
    }

    fn key_parameter_bytes(&self) -> usize {
        self.keys
            .iter()
            .map(|&index| {
                let field = self.fields[index];
                12 + match field.kind {
                    Kind::Signed | Kind::Unsigned | Kind::Boolean => 0,
                    Kind::Uuid => 36,
                    Kind::Decimal(..)
                    | Kind::Date
                    | Kind::DateTime(_)
                    | Kind::Time(_)
                    | Kind::Timestamp(_) => 128,
                    Kind::Text => field
                        .text_bytes
                        .unwrap_or(CELL_BYTES as u64)
                        .min(CELL_BYTES as u64) as usize,
                    _ => CELL_BYTES,
                }
            })
            .sum()
    }
}

fn statement_rows(parameters: usize, bytes: usize, available: usize) -> usize {
    STATEMENT_ROWS
        .min(STATEMENT_PARAMETERS / parameters)
        .min(available.min(STATEMENT_BYTES) / bytes)
        .max(1)
}

#[test]
fn movement_statement_respects_width_and_uses_single_row_fallback() {
    assert_eq!(statement_rows(1, 200, 1024 * 1024), 64);
    assert_eq!(statement_rows(272, 200, 1024 * 1024), 30);
    assert_eq!(statement_rows(3, 320, 4096), 12);
    assert_eq!(statement_rows(3, 512 * 1024, 1024 * 1024), 1);
}

impl MysqlConnection {
    /// Uses a session-local unique index so padding and equivalence are the
    /// same as on the reviewed InnoDB index, even for collations with expansions.
    pub async fn movement_check_text_keys(
        &mut self,
        expected: &MovementTable,
        match_columns: &[String],
        mut keys: mpsc::Receiver<Vec<Row>>,
    ) -> Res<()> {
        let name = quoted(&format!("ds_movement_{}", uuid::Uuid::new_v4().simple()));
        let stage = format!("{}.{name}", quoted(&expected.shape.db));
        self.table_begin(true).await?;
        let mut created = false;
        let result = async {
            let admitted = self.movement_admit(expected).await?;
            let binding = Bindings::new(&admitted, match_columns, match_columns)?;
            let mut names = Vec::with_capacity(binding.fields.len());
            let mut declarations = Vec::with_capacity(binding.fields.len());
            for (i, field) in binding.fields.iter().enumerate() {
                let column = format!("k{i}");
                let declaration = match field.kind {
                    Kind::Signed => "BIGINT".into(),
                    Kind::Unsigned => "BIGINT UNSIGNED".into(),
                    Kind::Boolean => "BIT(1)".into(),
                    Kind::Uuid => "UUID".into(),
                    Kind::Text => {
                        let width = field.text_chars.ok_or(TableFailure::Invalid)?;
                        let charset = field.charset.as_deref().ok_or(TableFailure::Invalid)?;
                        let collation = field.collation.as_deref().ok_or(TableFailure::Invalid)?;
                        format!("VARCHAR({width}) CHARACTER SET {} COLLATE {}", quoted(charset), quoted(collation))
                    }
                    _ => return Err(TableFailure::Invalid.into()),
                };
                declarations.push(format!("{column} {declaration} NOT NULL"));
                names.push(column);
            }
            command(&mut self.conn, &format!(
                "CREATE TEMPORARY TABLE {stage} ({}, PRIMARY KEY ({})) ENGINE=InnoDB ROW_FORMAT=DYNAMIC",
                declarations.join(", "), names.join(", ")
            )).await?;
            created = true;
            let marks = format!("({})", binding.fields.iter().map(|field| movement_bound(field)).collect::<Vec<_>>().join(", "));
            while let Some(page) = keys.recv().await {
                if !(1..=PAGE_ROWS).contains(&page.len()) {
                    return Err(TableFailure::Invalid.into());
                }
                let mut parameters = Vec::new();
                for row in &page {
                    parameters.extend(binding.key(&binding.values(row)?)?);
                }
                let insert = format!("INSERT INTO {stage} VALUES {}", vec![marks.as_str(); page.len()].join(", "));
                bounded(async { self.conn.exec_drop(insert, parameters).await.map_err(Into::into) }).await?;
            }
            Ok(())
        }.await;
        let cleanup = if created {
            command(&mut self.conn, &format!("DROP TEMPORARY TABLE {stage}")).await
        } else {
            Ok(())
        };
        let rollback = self.table_rollback().await;
        result.and(cleanup).and(rollback)
    }

    pub async fn movement_table(&mut self, name: &str) -> Res<Option<MovementTable>> {
        let db = self.table_database()?.to_owned();
        // Review and execution must observe metadata with the same session
        // timezone and transaction-duration table lock.
        self.movement_snapshot().await?;
        let observed = bounded(observed_table(
            &mut self.conn,
            &db,
            name,
            self.report.family,
        ))
        .await;
        self.table_rollback().await?;
        observed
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
        let keys = if current.primary_key.is_empty() {
            current.unique_keys.first().map_or(&[][..], Vec::as_slice)
        } else {
            current.primary_key.as_slice()
        };
        let mut sql = format!("SELECT {projections} FROM {}", current.shape.qualified());
        if !keys.is_empty() {
            let order = keys
                .iter()
                .map(|name| quoted(name))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(" ORDER BY ");
            sql.push_str(&order);
        }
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
                .map(|(cell, field)| decode_source(cell, field))
                .collect::<Res<Row>>()?;
            let size = serde_json::to_vec(&values)
                .map_err(|_| TableFailure::Limit)?
                .len()
                + 1;
            if size + 2 > PAGE_BYTES {
                return Err(TableError::from_movement_read_limit(
                    MovementReadLimit::Row { bytes: PAGE_BYTES },
                ));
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
        current: F,
    ) -> Res<MovementWrite>
    where
        F: FnMut() -> V,
        V: Future<Output = bool>,
    {
        self.movement_write(
            expected,
            &expected.primary_key,
            columns,
            rows,
            MovementWriteMode::Append,
            current,
        )
        .await
        .map(|(write, _)| write)
    }

    pub async fn movement_write<F, V>(
        &mut self,
        expected: &MovementTable,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
        mut current: F,
    ) -> Res<(MovementWrite, Vec<MovementRowDisposition>)>
    where
        F: FnMut() -> V,
        V: Future<Output = bool>,
    {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{Append, InsertMissing, UpdateOnly, Upsert};
        if rows.is_empty()
            || rows.len() > PAGE_ROWS
            || expected
                .write_blocker
                .is_some_and(|reason| mode != UpdateOnly || reason != INSERT_BLOCKER)
        {
            return Err(TableFailure::Invalid.into());
        }
        if mode != Append {
            command(
                &mut self.conn,
                "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            )
            .await?;
        }
        self.table_begin(true).await?;
        let result = async {
            let admitted = self.movement_admit(expected).await?;
            let binding = Bindings::new(&admitted, match_columns, columns)?;
            if mode != UpdateOnly && binding.fields.iter().any(|field| !field.insert) {
                return Err(TableFailure::Invalid.into());
            }
            let updates = binding.fields.iter().enumerate()
                .filter(|(index, _)| !binding.keys.contains(index))
                .collect::<Vec<_>>();
            if matches!(mode, UpdateOnly | Upsert) && updates.iter().any(|(_, field)| !field.update) {
                return Err(TableFailure::Invalid.into());
            }
            let assignments = updates.iter().map(|(_, field)| {
                format!("{} = {}", quoted(&field.name), movement_bound(field))
            }).collect::<Vec<_>>().join(", ");
            let update = format!("UPDATE {} SET {assignments} WHERE {}", admitted.shape.qualified(), binding.predicate);
            let key_lock = match (mode, self.report.family) {
                (InsertMissing, Some(Family::Mysql)) => "FOR SHARE",
                (InsertMissing, Some(Family::Mariadb)) => "LOCK IN SHARE MODE",
                _ => "FOR UPDATE",
            };
            let locking_lookup = format!(
                "SELECT 1 FROM {} WHERE {} LIMIT 1 {key_lock}",
                admitted.shape.qualified(), binding.predicate
            );
            command(&mut self.conn, "SET SESSION sql_mode=CONCAT_WS(',',NULLIF(@@sql_mode,''),IF(FIND_IN_SET('STRICT_ALL_TABLES',@@sql_mode),NULL,'STRICT_ALL_TABLES'),IF(FIND_IN_SET('NO_AUTO_VALUE_ON_ZERO',@@sql_mode),NULL,'NO_AUTO_VALUE_ON_ZERO'))").await?;
            let values = rows.iter().map(|row| binding.values(row)).collect::<Res<Vec<_>>>()?;
            // In particular, an explicit NULL must never reserve an automatic primary key.
            if values.iter().any(|row| binding.keys.iter().any(|&index| row[index] == Value::Null)) {
                return Err(TableFailure::Invalid.into());
            }
            if mode == Append || mode == InsertMissing && binding.distinct_exact_keys(&values)? {
                if !current().await { return Err(TableFailure::Changed.into()); }
                let reviewed = values.iter().collect::<Vec<_>>();
                let existing = if mode == InsertMissing {
                    binding.lookup_rows(&mut self.conn, &reviewed, KeyLookup::Exists(key_lock)).await?
                } else {
                    vec![false; rows.len()]
                };
                let inserts = reviewed.into_iter().zip(&existing)
                    .filter_map(|(row, &exists)| (!exists).then_some(row))
                    .collect::<Vec<_>>();
                binding.insert_rows(&mut self.conn, &inserts, &mut current).await?;
                if !current().await { return Err(TableFailure::Changed.into()); }
                if !binding.lookup_rows(&mut self.conn, &inserts, KeyLookup::Values { equivalent_keys: false }).await?
                    .into_iter().all(|matched| matched)
                {
                    return Err(TableFailure::Changed.into());
                }
                if !current().await { return Err(TableFailure::Changed.into()); }
                return Ok(existing.into_iter().map(|exists| if exists { Skipped } else { Inserted }).collect());
            }
            let insert = format!("{}{}", binding.insert, binding.marks);
            let mut dispositions = Vec::with_capacity(rows.len());
            for values in values {
                if !current().await { return Err(TableFailure::Changed.into()); }
                let keys = binding.key(&values)?;
                dispositions.push(bounded(async {
                    // Lock the reviewed primary key or its InnoDB gap. DML against
                    // any other unique constraint still raises the native error.
                    let exists = mode != Append && self.conn.exec_first::<u8, _, _>(
                        &locking_lookup, keys.clone()
                    ).await?.is_some();
                    let disposition = match (mode, exists) {
                        (InsertMissing, true) | (UpdateOnly, false) => return Ok(Skipped),
                        (_, true) if updates.is_empty() => return Ok(Skipped),
                        (_, true) => {
                            let mut params = updates.iter().map(|(i, _)| parameter(&values[*i])).collect::<Res<Vec<_>>>()?;
                            params.extend_from_slice(&keys);
                            self.conn.exec_drop(&update, params).await?;
                            if self.conn.affected_rows() > 1 { return Err(TableFailure::Changed.into()); }
                            Updated
                        }
                        (_, false) => {
                            let params = values.iter().map(parameter).collect::<Res<Vec<_>>>()?;
                            self.conn.exec_drop(&insert, params).await?;
                            if self.conn.affected_rows() != 1 { return Err(TableFailure::Changed.into()); }
                            Inserted
                        }
                    };
                    let observed = read_row(&mut self.conn, &binding.fields, &binding.lookup, &keys).await?;
                    if !observed.as_ref().is_some_and(|actual| binding.matches(actual, &values, disposition == Updated)) { return Err(TableFailure::Changed.into()); }
                    Ok(disposition)
                }).await?);
            }
            if !current().await { return Err(TableFailure::Changed.into()); }
            Ok(dispositions)
        }.await;
        // Describe the table again before COMMIT, as PostgreSQL does, so a
        // trigger or foreign key added during the write rolls it back.
        // INFORMATION_SCHEMA reads the current dictionary, not the snapshot.
        let result = match result {
            Ok(dispositions) => self.movement_admit(expected).await.map(|_| dispositions),
            Err(error) => Err(error),
        };
        match result {
            Ok(dispositions) => match command(&mut self.conn, "COMMIT").await {
                Ok(()) => {
                    self.usable = true;
                    Ok((MovementWrite::Committed, dispositions))
                }
                Err(error) => Ok((MovementWrite::Unknown(error), Vec::new())),
            },
            Err(error) => match self.table_rollback().await {
                Ok(()) => Ok((MovementWrite::Rejected(error), Vec::new())),
                Err(_) => Ok((MovementWrite::Unknown(error), Vec::new())),
            },
        }
    }

    pub async fn movement_verify(
        &mut self,
        expected: &MovementTable,
        columns: &[String],
        rows: &[Row],
    ) -> Res<u64> {
        self.movement_verify_rows(
            expected,
            &expected.primary_key,
            columns,
            rows,
            KeyLookup::Values {
                equivalent_keys: false,
            },
            true,
        )
        .await
    }

    pub async fn movement_verify_keyed(
        &mut self,
        expected: &MovementTable,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
    ) -> Res<u64> {
        self.movement_verify_rows(
            expected,
            match_columns,
            columns,
            rows,
            KeyLookup::Values {
                equivalent_keys: true,
            },
            true,
        )
        .await
    }

    async fn movement_verify_rows(
        &mut self,
        expected: &MovementTable,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        lookup: KeyLookup,
        expected_match: bool,
    ) -> Res<u64> {
        self.movement_snapshot().await?;
        let result = async {
            let admitted = self.movement_admit(expected).await?;
            let binding = Bindings::new(&admitted, match_columns, columns)?;
            let mut verified = 0;
            for page in rows.chunks(PAGE_ROWS) {
                let reviewed = page
                    .iter()
                    .map(|row| binding.values(row))
                    .collect::<Res<Vec<_>>>()?;
                let reviewed = reviewed.iter().collect::<Vec<_>>();
                let observed = binding
                    .lookup_rows(&mut self.conn, &reviewed, lookup)
                    .await?;
                verified += observed
                    .into_iter()
                    .filter(|&matched| matched == expected_match)
                    .count() as u64;
            }
            Ok(verified)
        }
        .await;
        let rollback = self.table_rollback().await;
        result.and_then(|verified| rollback.map(|()| verified))
    }

    pub async fn movement_observe(
        &mut self,
        expected: &MovementTable,
        match_columns: &[String],
        columns: &[String],
        keys: &[Row],
        mut observe: impl FnMut(Option<Row>) + Send,
    ) -> Res<()> {
        if !(1..=PAGE_ROWS).contains(&keys.len()) {
            return Err(TableFailure::Limit.into());
        }
        self.movement_snapshot().await?;
        let admitted = self.movement_admit(expected).await?;
        let binding = Bindings::new(&admitted, match_columns, columns)?;
        for key in keys {
            if key.len() != binding.keys.len() {
                return Err(TableFailure::Invalid.into());
            }
            let key = key
                .iter()
                .zip(&binding.keys)
                .map(|(value, &index)| {
                    if value == &Value::Null {
                        return Err(TableFailure::Invalid.into());
                    }
                    parameter(&canonical(binding.fields[index], value)?)
                })
                .collect::<Res<Vec<_>>>()?;
            let observed = bounded(read_row(
                &mut self.conn,
                &binding.fields,
                &binding.lookup,
                &key,
            ))
            .await?;
            observe(observed);
        }
        self.table_rollback().await
    }

    pub async fn movement_verify_skipped(
        &mut self,
        expected: &MovementTable,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Res<u64> {
        let exists = match mode {
            MovementWriteMode::InsertMissing | MovementWriteMode::Upsert => true,
            MovementWriteMode::UpdateOnly => false,
            MovementWriteMode::Append => return Err(TableFailure::Invalid.into()),
        };
        self.movement_verify_rows(
            expected,
            match_columns,
            columns,
            rows,
            KeyLookup::Exists(""),
            exists,
        )
        .await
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
    let grants = grants::Grants::load(conn, table.family).await?;
    if !observes_triggers(conn, db, name, grants.as_ref()).await? {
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
        "SELECT COLUMN_NAME, IF(OCTET_LENGTH(COLUMN_DEFAULT)<=4096,COLUMN_DEFAULT,NULL), EXTRA FROM information_schema.COLUMNS {INFO} ORDER BY ORDINAL_POSITION LIMIT ?"
    ), (db, name, table.columns.len() + 1)).await?;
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
