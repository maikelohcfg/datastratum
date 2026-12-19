use super::{CatalogObject, Family, Res, TableColumn, TableFailure};
use datastratum_core::MysqlTableEditKind;
use mysql_async::{Conn, Row, prelude::Queryable};

const LEGACY_COLUMNS: usize = 64;
pub(super) const MAX_GRID_COLUMNS: usize = 384;
const MAX_CATALOG_COLUMNS: usize = 4096;
const FIELDS: &str = r"SELECT /* datastratum_table_shape */
    t.TABLE_TYPE,t.ENGINE,c.ORDINAL_POSITION,c.COLUMN_NAME,
    IF(OCTET_LENGTH(c.COLUMN_TYPE)<=4096,c.COLUMN_TYPE,NULL),c.DATA_TYPE,c.IS_NULLABLE,
    COALESCE((
        SELECT k.ORDINAL_POSITION FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.STATISTICS i
        ON BINARY i.TABLE_SCHEMA=BINARY k.TABLE_SCHEMA AND BINARY i.TABLE_NAME=BINARY k.TABLE_NAME
        AND BINARY i.COLUMN_NAME=BINARY k.COLUMN_NAME AND i.SEQ_IN_INDEX=k.ORDINAL_POSITION
        AND i.INDEX_NAME='PRIMARY' AND i.NON_UNIQUE=0
        WHERE k.CONSTRAINT_NAME='PRIMARY' AND k.REFERENCED_TABLE_NAME IS NULL
        AND k.TABLE_SCHEMA=c.TABLE_SCHEMA AND k.TABLE_NAME=c.TABLE_NAME
        AND BINARY k.TABLE_SCHEMA=BINARY c.TABLE_SCHEMA AND BINARY k.TABLE_NAME=BINARY c.TABLE_NAME
        AND BINARY k.COLUMN_NAME=BINARY c.COLUMN_NAME AND i.SUB_PART IS NULL),0),
    c.EXTRA,c.CHARACTER_SET_NAME,c.COLLATION_NAME,c.PRIVILEGES,
    COALESCE(OCTET_LENGTH(c.GENERATION_EXPRESSION),0)>0,c.CHARACTER_MAXIMUM_LENGTH,c.CHARACTER_OCTET_LENGTH,
    c.COLUMN_DEFAULT IS NOT NULL
    FROM information_schema.TABLES t JOIN information_schema.COLUMNS c
    ON t.TABLE_SCHEMA=c.TABLE_SCHEMA AND t.TABLE_NAME=c.TABLE_NAME
    AND BINARY t.TABLE_SCHEMA=BINARY c.TABLE_SCHEMA AND BINARY t.TABLE_NAME=BINARY c.TABLE_NAME
    WHERE t.TABLE_SCHEMA=? AND t.TABLE_NAME=? AND BINARY t.TABLE_SCHEMA=BINARY ? AND BINARY t.TABLE_NAME=BINARY ?
    ORDER BY c.ORDINAL_POSITION LIMIT ?";
// A column grant can hide a trailing or invisible column in INFORMATION_SCHEMA. Prove a
// direct grant over the whole table separately before claiming the captured image is complete.
const WHOLE_PRIVILEGE: &str = r"SELECT /* datastratum_table_grants */ EXISTS(
   SELECT 1 FROM information_schema.USER_PRIVILEGES WHERE GRANTEE = g.account AND PRIVILEGE_TYPE=?
   UNION ALL SELECT 1 FROM information_schema.SCHEMA_PRIVILEGES WHERE GRANTEE=g.account AND PRIVILEGE_TYPE=? AND BINARY TABLE_SCHEMA=BINARY ?
   UNION ALL SELECT 1 FROM information_schema.TABLE_PRIVILEGES WHERE GRANTEE=g.account AND PRIVILEGE_TYPE=?
       AND BINARY TABLE_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ?)
   FROM (SELECT CONCAT(QUOTE(LEFT(CURRENT_USER(),CHAR_LENGTH(CURRENT_USER())-CHAR_LENGTH(SUBSTRING_INDEX(CURRENT_USER(),'@',-1))-1)),
             '@',QUOTE(SUBSTRING_INDEX(CURRENT_USER(),'@',-1))) AS account) g";
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Signed,
    Unsigned,
    Decimal(u8, u8),
    Bytes,
    Text,
    Uuid,
    DateTime(u8),
    Timestamp(u8),
    Time(u8),
    Boolean,
    Enum(Vec<String>),
    Json,
    Date,
    Unsupported,
}
impl Kind {
    fn parse(data: &str, ty: &str, charset: Option<&str>) -> Self {
        let numbers = || ty.split_once('(')?.1.split_once(')').map(|p| p.0);
        match data {
            "tinyint" | "smallint" | "mediumint" | "int" | "bigint" => {
                if ty.contains("unsigned") {
                    Self::Unsigned
                } else {
                    Self::Signed
                }
            }
            "decimal" => numbers()
                .and_then(|s| s.split_once(','))
                .and_then(|(p, s)| Some((p.parse::<u8>().ok()?, s.parse::<u8>().ok()?)))
                .filter(|(p, s)| *p <= 65 && s <= p)
                .map(|(p, s)| Self::Decimal(p, s))
                .unwrap_or(Self::Unsupported),
            "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => Self::Bytes,
            "varchar" | "tinytext" | "text" | "mediumtext" | "longtext"
                if matches!(charset, Some("utf8" | "utf8mb3" | "utf8mb4" | "ascii")) =>
            {
                Self::Text
            }
            "datetime" | "time" | "timestamp" => {
                let precision = numbers().and_then(|v| v.parse::<u8>().ok()).unwrap_or(0);
                if precision <= 6 {
                    match data {
                        "time" => Self::Time(precision),
                        "timestamp" => Self::Timestamp(precision),
                        _ => Self::DateTime(precision),
                    }
                } else {
                    Self::Unsupported
                }
            }
            "date" => Self::Date,
            "bit" if ty == "bit(1)" => Self::Boolean,
            "enum" if matches!(charset, Some("utf8" | "utf8mb3" | "utf8mb4" | "ascii")) => {
                enum_options(ty)
                    .map(Self::Enum)
                    .unwrap_or(Self::Unsupported)
            }
            "json" => Self::Json,
            _ => Self::Unsupported,
        }
    }
    pub(super) fn bound(&self) -> String {
        match self {
            Self::Signed => "CAST(? AS SIGNED)".into(),
            Self::Unsigned => "CAST(? AS UNSIGNED)".into(),
            Self::Decimal(p, s) => format!("CAST(? AS DECIMAL({p},{s}))"),
            Self::DateTime(n) | Self::Timestamp(n) => format!("CAST(? AS DATETIME({n}))"),
            Self::Time(n) => format!("CAST(? AS TIME({n}))"),
            Self::Boolean => "CAST(? AS UNSIGNED)".into(),
            Self::Date => "CAST(? AS DATE)".into(),
            Self::Uuid => "CAST(CONVERT(? USING ascii) AS UUID)".into(),
            _ => "?".into(),
        }
    }
    pub(super) fn edit_kind(&self) -> Option<MysqlTableEditKind> {
        Some(match self {
            Self::Signed => MysqlTableEditKind::Int64,
            Self::Unsigned => MysqlTableEditKind::UInt64,
            Self::Decimal(..) => MysqlTableEditKind::Decimal,
            Self::Text => MysqlTableEditKind::Text,
            Self::Date => MysqlTableEditKind::Date,
            Self::DateTime(_) | Self::Timestamp(_) => MysqlTableEditKind::Datetime,
            Self::Time(_) => MysqlTableEditKind::Time,
            Self::Boolean => MysqlTableEditKind::Boolean,
            Self::Enum(_) => MysqlTableEditKind::Enum,
            Self::Json => MysqlTableEditKind::Json,
            Self::Bytes | Self::Uuid | Self::Unsupported => return None,
        })
    }
}
fn enum_options(declaration: &str) -> Option<Vec<String>> {
    let mut chars = declaration
        .strip_prefix("enum(")?
        .strip_suffix(')')?
        .chars()
        .peekable();
    let mut values = Vec::new();
    loop {
        if chars.next()? != '\'' {
            return None;
        }
        let mut value = String::new();
        loop {
            match chars.next()? {
                '\'' if chars.peek() == Some(&'\'') => {
                    chars.next();
                    value.push('\'');
                }
                '\'' => break,
                '\\' => value.push(match chars.next()? {
                    '0' => '\0',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'b' => '\u{0008}',
                    'Z' => '\u{001A}',
                    character => character,
                }),
                character => value.push(character),
            }
        }
        values.push(value);
        match chars.next() {
            Some(',') => {}
            None => return Some(values),
            _ => return None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Field {
    pub name: String,
    pub native_type: String,
    pub kind: Kind,
    pub nullable: bool,
    pub primary: usize,
    pub generated: bool,
    pub extra: String,
    pub collation: Option<String>,
    pub charset: Option<String>,
    pub text_chars: Option<u64>,
    pub text_bytes: Option<u64>,
    pub update: bool,
    pub insert: bool,
    pub has_default: bool,
}
impl Field {
    pub fn comparable(&self) -> bool {
        match self.kind {
            Kind::Unsupported | Kind::Enum(_) | Kind::Json => false,
            Kind::Text | Kind::Bytes => self
                .text_bytes
                .is_some_and(|bytes| bytes <= super::rows::CELL_BYTES as u64),
            _ => true,
        }
    }

    pub fn options(&self) -> Vec<String> {
        match &self.kind {
            Kind::Enum(values) => values.clone(),
            _ => vec![],
        }
    }

    /// ON UPDATE CURRENT_TIMESTAMP, which MySQL prints as
    /// `DEFAULT_GENERATED on update CURRENT_TIMESTAMP(6)` and MariaDB as
    /// `on update current_timestamp(6)`.
    pub fn updates_itself(&self) -> bool {
        self.extra.to_ascii_lowercase().contains("on update")
    }

    pub fn automatic(&self) -> bool {
        self.extra
            .split_ascii_whitespace()
            .any(|part| part.eq_ignore_ascii_case("auto_increment"))
    }

    pub fn grid_insertable(&self) -> bool {
        !self.generated && self.insert && self.kind.edit_kind().is_some()
    }
}

#[derive(Clone, Debug)]
pub(super) struct Shape {
    pub db: String,
    pub object: CatalogObject,
    pub fields: Vec<Field>,
    pub key: Option<usize>,
    pub keys: Vec<usize>,
    has_primary: bool,
    pub delete: bool,
    full_select: bool,
    definition: Option<String>,
    projected: bool,
}

pub(super) fn quoted(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}
fn valid(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 64 && !name.contains('\0')
}
fn text(row: &Row, n: usize) -> Res<String> {
    row.get_opt::<String, _>(n)
        .and_then(Result::ok)
        .ok_or_else(|| TableFailure::Limit.into())
}
fn flag(row: &Row, index: usize) -> Res<bool> {
    row.get_opt::<u8, _>(index)
        .and_then(Result::ok)
        .filter(|n| *n <= 1)
        .map(|n| n == 1)
        .ok_or_else(|| TableFailure::Changed.into())
}
fn nullable(row: &Row, n: usize) -> Res<Option<String>> {
    row.get_opt::<Option<String>, _>(n)
        .and_then(Result::ok)
        .ok_or_else(|| TableFailure::Unavailable.into())
}
fn stable_definition(ddl: &str) -> String {
    // SHOW CREATE puts the changing next AUTO_INCREMENT immediately after ENGINE.
    let Some((a, options)) = ddl.rsplit_once("\n) ENGINE=") else {
        return ddl.to_owned();
    };
    let Some((engine, tail)) = options.split_once(" AUTO_INCREMENT=") else {
        return ddl.to_owned();
    };
    if !engine.eq_ignore_ascii_case("InnoDB") {
        return ddl.to_owned();
    }
    let tail = tail.trim_start_matches(|c: char| c.is_ascii_digit());
    format!("{a}\n) ENGINE={engine}{tail}")
}
impl Shape {
    pub fn qualified(&self) -> String {
        format!("{}.{}", quoted(&self.db), quoted(&self.object.name))
    }
    pub fn cursor_identity(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        for field in [&self.db, &self.object.name, &self.object.object_type]
            .into_iter()
            .map(String::as_str)
            .chain(self.definition.as_deref())
            .chain(self.fields.iter().flat_map(|field| {
                [
                    &*field.name,
                    &*field.native_type,
                    field.collation.as_deref().unwrap_or(""),
                ]
            }))
        {
            hash.update(field.len().to_le_bytes());
            hash.update(field);
        }
        for field in &self.fields {
            hash.update([u8::from(field.nullable)]);
        }
        for &key in &self.keys {
            hash.update(key.to_le_bytes());
        }
        hash.finalize().into()
    }
    pub async fn load(
        conn: &mut Conn,
        db: &str,
        object: &CatalogObject,
        family: Option<Family>,
    ) -> Res<Self> {
        Self::load_bounded(conn, db, object, family, LEGACY_COLUMNS, false).await
    }

    pub async fn reload_grid_edit(
        conn: &mut Conn,
        original: &Self,
        family: Option<Family>,
    ) -> Res<Self> {
        Self::load_bounded(
            conn,
            &original.db,
            &original.object,
            family,
            MAX_GRID_COLUMNS,
            false,
        )
        .await
    }

    pub async fn load_movement(
        conn: &mut Conn,
        db: &str,
        object: &CatalogObject,
        family: Option<Family>,
    ) -> Res<Self> {
        Self::load_bounded(conn, db, object, family, MAX_CATALOG_COLUMNS, true).await
    }

    pub async fn load_grid(
        conn: &mut Conn,
        db: &str,
        object: &CatalogObject,
        family: Option<Family>,
        columns: Option<&[String]>,
    ) -> Res<(Self, Vec<String>)> {
        if columns.is_some_and(|names| {
            !(1..=MAX_GRID_COLUMNS).contains(&names.len()) || names.iter().any(|name| !valid(name))
        }) {
            return Err(TableFailure::Invalid.into());
        }
        let shape =
            Self::load_bounded(conn, db, object, family, MAX_CATALOG_COLUMNS, false).await?;
        let available = shape
            .fields
            .iter()
            .map(|field| field.name.clone())
            .collect();
        Ok((shape.project(columns)?, available))
    }

    fn project(mut self, columns: Option<&[String]>) -> Res<Self> {
        use std::collections::HashSet;

        let keys: HashSet<_> = self.keys.iter().copied().collect();
        let indices: HashSet<_> = match columns {
            Some(names) => {
                let requested: HashSet<_> = names.iter().map(String::as_str).collect();
                let selected: HashSet<_> = self
                    .fields
                    .iter()
                    .enumerate()
                    .filter_map(|(index, field)| {
                        requested.contains(field.name.as_str()).then_some(index)
                    })
                    .collect();
                if requested.len() != names.len() || selected.len() != names.len() {
                    return Err(TableFailure::Invalid.into());
                }
                selected.union(&keys).copied().collect()
            }
            None if self.fields.len() <= MAX_GRID_COLUMNS => return Ok(self),
            None => keys
                .iter()
                .copied()
                .chain((0..self.fields.len()).filter(|index| !keys.contains(index)))
                .take(MAX_GRID_COLUMNS)
                .collect(),
        };
        if indices.len() > MAX_GRID_COLUMNS {
            return Err(TableFailure::Invalid.into());
        }
        if indices.len() == self.fields.len() {
            return Ok(self);
        }
        // All edit paths require a complete row image. Keep the primary key for
        // paging but retire write privileges on a partial projection.
        let mut positions = vec![0; self.fields.len()];
        self.fields = self
            .fields
            .into_iter()
            .enumerate()
            .filter_map(|(index, field)| indices.contains(&index).then_some((index, field)))
            .enumerate()
            .map(|(position, (index, field))| {
                positions[index] = position;
                field
            })
            .collect();
        self.key = self.key.map(|index| positions[index]);
        self.keys = self
            .keys
            .into_iter()
            .map(|index| positions[index])
            .collect();
        self.delete = false;
        self.definition = None;
        self.projected = true;
        Ok(self)
    }

    /// Take the transaction-duration metadata lock on the object. The statement
    /// can wait behind pending DDL, so a cancellable read passes its marker:
    /// `KILL QUERY` then reaches the wait. A later lock in the same transaction
    /// does not wait again.
    pub(crate) async fn lock(
        conn: &mut Conn,
        db: &str,
        object: &CatalogObject,
        marker: &str,
    ) -> Res<()> {
        if !valid(db)
            || !valid(&object.name)
            || !matches!(object.object_type.as_str(), "BASE TABLE" | "VIEW")
        {
            return Err(TableFailure::Invalid.into());
        }
        let path = format!("{}.{}", quoted(db), quoted(&object.name));
        conn.query_drop(format!(
            "{marker}SELECT /* datastratum_table_lock */ 1 FROM {path} LIMIT 0"
        ))
        .await?;
        Ok(())
    }

    async fn load_bounded(
        conn: &mut Conn,
        db: &str,
        object: &CatalogObject,
        family: Option<Family>,
        capacity: usize,
        movement: bool,
    ) -> Res<Self> {
        if !valid(db)
            || !valid(&object.name)
            || !matches!(object.object_type.as_str(), "BASE TABLE" | "VIEW")
        {
            return Err(TableFailure::Invalid.into());
        }
        // Resolve the actual object and take a transaction-duration metadata lock before
        // reading its column definitions. DDL cannot change it between this and the DML.
        Self::lock(conn, db, object, "").await?;
        let path = format!("{}.{}", quoted(db), quoted(&object.name));
        let name = object.name.as_str();
        let meta: Vec<Row> = conn
            .exec(FIELDS, (db, name, db, name, capacity + 1))
            .await?;
        if meta.is_empty() {
            return Err(TableFailure::Changed.into());
        }
        if meta.len() > capacity {
            return Err(TableFailure::Limit.into());
        }
        let mut fields = Vec::with_capacity(meta.len());
        let mut contiguous = true;
        for (index, row) in meta.iter().enumerate() {
            if text(row, 0)? != object.object_type || nullable(row, 1)? != object.engine {
                return Err(TableFailure::Changed.into());
            }
            contiguous &= row.get_opt::<usize, _>(2).and_then(Result::ok) == Some(index + 1);
            let name = text(row, 3)?;
            if !valid(&name) {
                return Err(TableFailure::Changed.into());
            }
            let native_type = row
                .get_opt::<Option<String>, _>(4)
                .and_then(Result::ok)
                .ok_or(TableFailure::Changed)?;
            let data_type = text(row, 5)?;
            let charset = nullable(row, 9)?;
            let collation = nullable(row, 10)?;
            let mut kind = native_type.as_ref().map_or(Kind::Unsupported, |ty| {
                if movement
                    && family == Some(Family::Mariadb)
                    && data_type == "uuid"
                    && ty == "uuid"
                {
                    Kind::Uuid
                } else if movement
                    && matches!(
                        data_type.as_str(),
                        "varchar" | "tinytext" | "text" | "mediumtext" | "longtext"
                    )
                    && charset.as_deref() == Some("latin1")
                {
                    Kind::Text
                } else {
                    Kind::parse(&data_type, ty, charset.as_deref())
                }
            });
            if kind == Kind::Text && collation.is_none() {
                kind = Kind::Unsupported;
            }
            let privileges = text(row, 11)?;
            let has = |privilege: &str| {
                privileges
                    .split(',')
                    .any(|p| p.eq_ignore_ascii_case(privilege))
            };
            fields.push(Field {
                name,
                native_type: native_type.unwrap_or(data_type),
                kind,
                nullable: text(row, 6)? == "YES",
                primary: row
                    .get_opt::<usize, _>(7)
                    .and_then(Result::ok)
                    .ok_or(TableFailure::Changed)?,
                generated: flag(row, 12)?,
                extra: text(row, 8)?,
                collation,
                charset,
                text_chars: row
                    .get_opt::<Option<u64>, _>(13)
                    .and_then(Result::ok)
                    .flatten(),
                text_bytes: row
                    .get_opt::<Option<u64>, _>(14)
                    .and_then(Result::ok)
                    .flatten(),
                update: has("update"),
                insert: has("insert"),
                has_default: flag(row, 15)?,
            });
        }
        if family == Some(Family::Mariadb)
            && fields.iter().any(|field| field.native_type == "longtext")
        {
            // MariaDB exposes its JSON alias as LONGTEXT plus a JSON_VALID check.
            // Recognize the native check shape and retain the JSON value kind.
            let checks: Vec<Option<String>> = conn
                .exec(
                    "SELECT IF(OCTET_LENGTH(CHECK_CLAUSE)<=4096,CHECK_CLAUSE,NULL)
                 FROM information_schema.CHECK_CONSTRAINTS
                 WHERE CONSTRAINT_SCHEMA=? AND TABLE_NAME=?
                 AND BINARY CONSTRAINT_SCHEMA=BINARY ? AND BINARY TABLE_NAME=BINARY ?
                 LIMIT 129",
                    (db, name, db, name),
                )
                .await?;
            if checks.len() <= 128 {
                for field in &mut fields {
                    if field.native_type != "longtext" {
                        continue;
                    }
                    let expected = format!("json_valid({})", quoted(&field.name));
                    if checks.iter().flatten().any(|check| check == &expected) {
                        field.kind = Kind::Json;
                        field.native_type = "json".into();
                    }
                }
            }
        }
        let full_select = contiguous
            && conn
                .exec_first::<u8, _, _>(
                    WHOLE_PRIVILEGE,
                    ("SELECT", "SELECT", db, "SELECT", db, name),
                )
                .await?
                == Some(1);
        let mut primary: Vec<_> = fields
            .iter()
            .enumerate()
            .filter(|(_, field)| field.primary > 0)
            .collect();
        primary.sort_by_key(|(_, field)| field.primary);
        let has_primary = !primary.is_empty();
        let keys = if full_select
            && object.object_type == "BASE TABLE"
            && primary.iter().enumerate().all(|(ordinal, (_, field))| {
                field.primary == ordinal + 1 && !field.nullable && field.comparable()
            }) {
            primary
                .into_iter()
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        } else {
            vec![]
        };
        let key = match keys.as_slice() {
            [index] if matches!(fields[*index].kind, Kind::Signed | Kind::Unsigned) => Some(*index),
            _ => None,
        };
        let definition = if ((fields.len() <= MAX_GRID_COLUMNS && !keys.is_empty())
            || (movement && full_select))
            && object.engine.as_deref() == Some("InnoDB")
        {
            let stmt = format!("SHOW CREATE TABLE {path}");
            let row = conn
                .query_first::<Row, _>(stmt)
                .await?
                .ok_or(TableFailure::Changed)?;
            let ddl = text(&row, 1)?;
            (ddl.len() <= 128 * 1024).then(|| stable_definition(&ddl))
        } else {
            None
        };
        let delete = definition.is_some()
            && conn
                .exec_first::<u8, _, _>(
                    WHOLE_PRIVILEGE,
                    ("DELETE", "DELETE", db, "DELETE", db, name),
                )
                .await?
                == Some(1);
        Ok(Self {
            db: db.to_owned(),
            object: object.clone(),
            fields,
            key,
            keys,
            has_primary,
            delete,
            full_select,
            definition,
            projected: false,
        })
    }
    pub fn same_definition(&self, other: &Self) -> bool {
        self.db == other.db
            && self.object == other.object
            && self.keys == other.keys
            && self.definition.is_some()
            && self.definition == other.definition
            && self.fields.len() == other.fields.len()
            && self.fields.iter().zip(&other.fields).all(|(a, b)| {
                a.name == b.name
                    && a.native_type == b.native_type
                    && a.extra == b.extra
                    && a.generated == b.generated
                    && a.collation == b.collation
                    && a.charset == b.charset
                    && a.text_chars == b.text_chars
                    && a.text_bytes == b.text_bytes
                    && a.primary == b.primary
                    && a.nullable == b.nullable
                    && a.has_default == b.has_default
                    && a.kind == b.kind
            })
    }
    fn editable_column(&self, f: &Field) -> bool {
        f.kind.edit_kind().is_some() && f.primary == 0 && !f.generated && f.update
    }
    pub fn read_only(&self) -> Option<String> {
        let reason = if self.object.object_type == "VIEW" {
            "This view provides one read-only sample."
        } else if !self.full_select {
            "Full-table SELECT privileges could not be confirmed."
        } else if self.key.is_none() {
            "A single integer primary key is required. Showing one unordered sample."
        } else if self.object.engine.as_deref() != Some("InnoDB") {
            "This storage engine cannot provide a transactional edit."
        } else if self.definition.is_none() {
            "A complete table definition could not be captured."
        } else if !self.fields.iter().any(|f| self.editable_column(f)) {
            "No supported editable column has confirmed UPDATE access."
        } else {
            return None;
        };
        Some(reason.into())
    }
    pub fn columns(&self) -> Vec<TableColumn> {
        let writable = self.read_only().is_none();
        self.fields
            .iter()
            .map(|f| TableColumn {
                name: f.name.clone(),
                native_type: f.native_type.clone(),
                editable: writable && self.editable_column(f),
                nullable: f.nullable,
                edit_kind: f.kind.edit_kind(),
                comparable: f.comparable(),
                insertable: false,
                has_default: f.has_default || f.automatic(),
                options: f.options(),
            })
            .collect()
    }
    pub fn grid_writable(&self) -> bool {
        self.definition.is_some() && !self.keys.is_empty()
    }
    pub fn complete_definition(&self) -> bool {
        self.definition.is_some()
    }
    pub fn projected(&self) -> bool {
        self.projected
    }
    pub fn grid_insertable(&self) -> bool {
        self.grid_writable()
            && self.fields.iter().any(Field::grid_insertable)
            && self.fields.iter().all(|field| {
                field.nullable
                    || field.has_default
                    || field.generated
                    || field.automatic()
                    || field.grid_insertable()
            })
    }
    pub fn grid_read_only(&self) -> Option<String> {
        let reason = if self.object.object_type == "VIEW" {
            "Views are read-only in Table Data."
        } else if !self.full_select {
            "Full-table SELECT privileges could not be confirmed."
        } else if self.keys.is_empty() && !self.has_primary {
            "This table has no declared primary key. Row changes are disabled."
        } else if self.keys.is_empty() {
            "A supported, non-null primary key could not be verified. Row changes are disabled."
        } else if self.projected {
            "Editing requires all table columns. This column selection is read-only."
        } else if !self.grid_writable() {
            "An InnoDB table with a complete definition is required for edits."
        } else if !self.delete
            && !self.grid_insertable()
            && !self.fields.iter().any(|f| self.editable_column(f))
        {
            "No supported edits are available to this account."
        } else {
            return None;
        };
        Some(reason.into())
    }
    pub fn grid_columns(&self) -> Vec<TableColumn> {
        self.fields
            .iter()
            .map(|f| TableColumn {
                name: f.name.clone(),
                native_type: f.native_type.clone(),
                editable: self.grid_writable() && self.editable_column(f),
                nullable: f.nullable,
                edit_kind: f.kind.edit_kind(),
                comparable: f.comparable(),
                insertable: self.grid_insertable() && f.grid_insertable(),
                has_default: f.has_default || f.automatic(),
                options: f.options(),
            })
            .collect()
    }
    pub fn update_sql(&self, col: usize, key: usize) -> String {
        let target = &self.fields[col];
        let pk = &self.fields[key];
        let name = quoted(&target.name);
        let old = if matches!(target.kind, Kind::Text | Kind::Enum(_) | Kind::Json) {
            format!("CAST({name} AS BINARY)")
        } else {
            name.clone()
        };
        format!(
            "UPDATE /* datastratum_table_apply */ {}\nSET {} = {}\nWHERE {} = {}\n  AND {old} <=> {}",
            self.qualified(),
            name,
            target.kind.bound(),
            quoted(&pk.name),
            pk.kind.bound(),
            target.kind.bound(),
        )
    }
}
