use super::{CatalogObject, Res, TableColumn, TableFailure};
use datastratum_core::MysqlTableEditKind;
use mysql_async::{Conn, Row, prelude::Queryable};

pub(super) const MAX_COLUMNS: usize = 64;
const FIELDS: &str = r"SELECT /* datastratum_table_shape */
    t.TABLE_TYPE,t.ENGINE,c.ORDINAL_POSITION,c.COLUMN_NAME,
    IF(OCTET_LENGTH(c.COLUMN_TYPE)<=4096,c.COLUMN_TYPE,NULL),c.DATA_TYPE,c.IS_NULLABLE,
    EXISTS (
        SELECT 1 FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.STATISTICS i
        ON BINARY i.TABLE_SCHEMA=BINARY k.TABLE_SCHEMA AND BINARY i.TABLE_NAME=BINARY k.TABLE_NAME
        AND BINARY i.COLUMN_NAME=BINARY k.COLUMN_NAME AND i.SEQ_IN_INDEX=k.ORDINAL_POSITION
        AND i.INDEX_NAME='PRIMARY' AND i.NON_UNIQUE=0
        WHERE k.CONSTRAINT_NAME='PRIMARY' AND k.REFERENCED_TABLE_NAME IS NULL
        AND k.TABLE_SCHEMA=c.TABLE_SCHEMA AND k.TABLE_NAME=c.TABLE_NAME
        AND BINARY k.TABLE_SCHEMA=BINARY c.TABLE_SCHEMA AND BINARY k.TABLE_NAME=BINARY c.TABLE_NAME
        AND BINARY k.COLUMN_NAME=BINARY c.COLUMN_NAME),
    c.EXTRA,c.CHARACTER_SET_NAME,c.COLLATION_NAME,c.PRIVILEGES,
    COALESCE(OCTET_LENGTH(c.GENERATION_EXPRESSION),0)>0,c.CHARACTER_MAXIMUM_LENGTH,c.CHARACTER_OCTET_LENGTH
    FROM information_schema.TABLES t JOIN information_schema.COLUMNS c
    ON t.TABLE_SCHEMA=c.TABLE_SCHEMA AND t.TABLE_NAME=c.TABLE_NAME
    AND BINARY t.TABLE_SCHEMA=BINARY c.TABLE_SCHEMA AND BINARY t.TABLE_NAME=BINARY c.TABLE_NAME
    WHERE t.TABLE_SCHEMA=? AND t.TABLE_NAME=? AND BINARY t.TABLE_SCHEMA=BINARY ? AND BINARY t.TABLE_NAME=BINARY ?
    ORDER BY c.ORDINAL_POSITION LIMIT 65";
// A column grant can hide a trailing or invisible column in INFORMATION_SCHEMA. Prove a
// direct grant over the whole table separately before claiming the captured image is complete.
const WHOLE_SELECT: &str = r"SELECT /* datastratum_table_grants */ EXISTS(
   SELECT 1 FROM information_schema.USER_PRIVILEGES WHERE GRANTEE = g.account AND PRIVILEGE_TYPE='SELECT'
   UNION ALL SELECT 1 FROM information_schema.SCHEMA_PRIVILEGES WHERE GRANTEE=g.account AND PRIVILEGE_TYPE='SELECT' AND BINARY TABLE_SCHEMA=BINARY ?
   UNION ALL SELECT 1 FROM information_schema.TABLE_PRIVILEGES WHERE GRANTEE=g.account AND PRIVILEGE_TYPE='SELECT'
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
    DateTime(u8),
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
            "datetime" => {
                let precision = numbers().and_then(|v| v.parse::<u8>().ok()).unwrap_or(0);
                if precision <= 6 {
                    Self::DateTime(precision)
                } else {
                    Self::Unsupported
                }
            }
            "date" => Self::Date,
            _ => Self::Unsupported,
        }
    }
    pub(super) fn bound(&self) -> String {
        match self {
            Self::Signed => "CAST(? AS SIGNED)".into(),
            Self::Unsigned => "CAST(? AS UNSIGNED)".into(),
            Self::Decimal(p, s) => format!("CAST(? AS DECIMAL({p},{s}))"),
            Self::DateTime(n) => format!("CAST(? AS DATETIME({n}))"),
            Self::Date => "CAST(? AS DATE)".into(),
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
            Self::DateTime(_) => MysqlTableEditKind::Datetime,
            Self::Bytes | Self::Unsupported => return None,
        })
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Field {
    pub name: String,
    pub native_type: String,
    pub kind: Kind,
    pub nullable: bool,
    primary: bool,
    generated: bool,
    extra: String,
    collation: Option<String>,
    pub charset: Option<String>,
    pub text_chars: Option<u64>,
    pub text_bytes: Option<u64>,
    pub update: bool,
}
#[derive(Clone, Debug)]
pub(super) struct Shape {
    pub db: String,
    pub object: CatalogObject,
    pub fields: Vec<Field>,
    pub key: Option<usize>,
    full_select: bool,
    definition: Option<String>,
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
    pub async fn load(conn: &mut Conn, db: &str, object: &CatalogObject) -> Res<Self> {
        if !valid(db)
            || !valid(&object.name)
            || !matches!(object.object_type.as_str(), "BASE TABLE" | "VIEW")
        {
            return Err(TableFailure::Invalid.into());
        }
        let path = format!("{}.{}", quoted(db), quoted(&object.name));
        // Resolve the actual object and take a transaction-duration metadata lock before
        // reading its column definitions. DDL cannot change it between this and the DML.
        conn.query_drop(format!(
            "SELECT /* datastratum_table_lock */ 1 FROM {path} LIMIT 0"
        ))
        .await?;
        let name = object.name.as_str();
        let meta: Vec<Row> = conn.exec(FIELDS, (db, name, db, name)).await?;
        if meta.is_empty() {
            return Err(TableFailure::Changed.into());
        }
        if meta.len() > MAX_COLUMNS {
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
            let native_type = text(row, 4)?;
            let charset = nullable(row, 9)?;
            let kind = Kind::parse(&text(row, 5)?, &native_type, charset.as_deref());
            fields.push(Field {
                name,
                native_type,
                kind,
                nullable: text(row, 6)? == "YES",
                primary: flag(row, 7)?,
                generated: flag(row, 12)?,
                extra: text(row, 8)?,
                collation: nullable(row, 10)?,
                charset,
                text_chars: row
                    .get_opt::<Option<u64>, _>(13)
                    .and_then(Result::ok)
                    .flatten(),
                text_bytes: row
                    .get_opt::<Option<u64>, _>(14)
                    .and_then(Result::ok)
                    .flatten(),
                update: text(row, 11)?
                    .split(',')
                    .any(|p| p.eq_ignore_ascii_case("update")),
            });
        }
        let full_select = contiguous
            && conn
                .exec_first::<u8, _, _>(WHOLE_SELECT, (db, db, name))
                .await?
                == Some(1);
        let mut keys = fields.iter().enumerate().filter(|(_, f)| f.primary);
        let key = match (keys.next(), keys.next()) {
            (Some((index, f)), None)
                if full_select
                    && object.object_type == "BASE TABLE"
                    && matches!(f.kind, Kind::Signed | Kind::Unsigned) =>
            {
                Some(index)
            }
            _ => None,
        };
        let definition = if key.is_some() && object.engine.as_deref() == Some("InnoDB") {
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
        Ok(Self {
            db: db.to_owned(),
            object: object.clone(),
            fields,
            key,
            full_select,
            definition,
        })
    }
    pub fn same_definition(&self, other: &Self) -> bool {
        self.db == other.db
            && self.object == other.object
            && self.key == other.key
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
                    && a.kind == b.kind
            })
    }
    fn editable_column(&self, f: &Field) -> bool {
        f.kind.edit_kind().is_some() && !f.primary && !f.generated && f.update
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
            })
            .collect()
    }
    pub fn update_sql(&self, col: usize, key: usize) -> String {
        let target = &self.fields[col];
        let pk = &self.fields[key];
        let name = quoted(&target.name);
        let old = if target.kind == Kind::Text {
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
