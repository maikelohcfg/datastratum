use super::{Statement, select_rows};
use crate::{Error, Kind, Tds, net::Budget};
use datastratum_core::{Row, TableColumnInfo, TableDataInfo, Value};
use std::collections::HashSet;

const CATALOG_COLUMNS: usize = 4096;

#[derive(Clone, PartialEq, Eq)]
pub struct GridTable {
    pub object_id: i32,
    pub schema: String,
    pub name: String,
    pub(super) kind: String,
    created: String,
    modified: String,
    memory_optimized: bool,
    column_options: Vec<String>,
    pub(super) selection: Option<Vec<String>>,
    pub(super) columns: Vec<GridColumn>,
    pub(super) key: Vec<usize>,
    has_primary: bool,
    pub(super) rowversion: Option<usize>,
    pub(super) can_insert: bool,
    pub(super) can_update: bool,
    pub(super) can_delete: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct GridColumn {
    pub number: i16,
    pub name: String,
    pub ty: String,
    type_schema: String,
    native_type: String,
    pub length: i32,
    pub precision: i32,
    pub scale: i32,
    pub collation: Option<String>,
    pub nullable: bool,
    has_default: bool,
    generated: bool,
    identity: bool,
}

impl GridTable {
    /// Whether rows have a unique key, so pages can be read by key in both directions.
    pub fn keyed(&self) -> bool {
        !self.key.is_empty()
    }

    pub fn seek_limit(&self) -> Option<usize> {
        (!self.key.is_empty()).then_some(super::MAX_OFFSET)
    }

    pub fn movement_version(&self) -> (&str, &str) {
        (&self.created, &self.modified)
    }

    pub fn column_options(&self) -> &[String] {
        &self.column_options
    }
    pub fn same_catalog(&self, other: &Self) -> bool {
        self.object_id == other.object_id
            && self.schema == other.schema
            && self.name == other.name
            && self.kind == other.kind
            && self.created == other.created
            && self.modified == other.modified
            && self.column_options == other.column_options
    }
    pub fn value_types(&self) -> Vec<String> {
        self.columns
            .iter()
            .map(|column| column.ty.clone())
            .collect()
    }

    pub(super) fn column(&self, number: i16) -> Result<usize, Error> {
        self.columns
            .iter()
            .position(|column| column.number == number)
            .ok_or_else(|| Error::new(Kind::Invalid))
    }

    pub(super) fn address(&self) -> String {
        format!("{}.{}", quote(&self.schema), quote(&self.name))
    }

    pub(super) fn projection(&self) -> String {
        self.columns
            .iter()
            .map(GridColumn::selected)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// A table for statement tests: `columns` are (name, type, nullable); `key` indexes them.
    #[cfg(test)]
    pub(super) fn sample(columns: &[(&str, &str, bool)], key: &[usize]) -> Self {
        Self {
            object_id: 7,
            schema: "dbo".into(),
            name: "sample".into(),
            kind: "U".into(),
            created: String::new(),
            modified: String::new(),
            memory_optimized: false,
            column_options: Vec::new(),
            selection: None,
            columns: columns
                .iter()
                .enumerate()
                .map(|(index, (name, ty, nullable))| GridColumn {
                    number: index as i16 + 1,
                    name: (*name).into(),
                    ty: (*ty).into(),
                    type_schema: "sys".into(),
                    native_type: (*ty).into(),
                    length: if ty.contains("char") { 100 } else { 8 },
                    precision: 0,
                    scale: 0,
                    collation: None,
                    nullable: *nullable,
                    has_default: false,
                    generated: false,
                    identity: false,
                })
                .collect(),
            key: key.to_vec(),
            has_primary: !key.is_empty(),
            rowversion: None,
            can_insert: false,
            can_update: false,
            can_delete: false,
        }
    }

    pub fn info(&self, tab_id: String, connection_id: String, role: String) -> TableDataInfo {
        let read_only_reason = if self.kind == "view" {
            Some("Views are read-only in Table Data.")
        } else if !self.has_primary {
            Some("This table has no declared primary key. Row changes are disabled.")
        } else if self.key.is_empty() {
            Some("A supported, non-null primary key could not be verified. Row changes are disabled.")
        } else if self.columns.len() < self.column_options.len() {
            Some("Editing requires all table columns. This column selection is read-only.")
        } else if self.memory_optimized {
            Some("Memory-optimized tables open in read-only mode.")
        } else if !self.can_insert && !self.can_update && !self.can_delete {
            Some("The current database role has no supported write permission on this table.")
        } else {
            None
        }
        .map(str::to_owned);
        TableDataInfo {
            tab_id,
            connection_id,
            connection_revision: 0,
            schema: self.schema.clone(),
            name: self.name.clone(),
            kind: self.kind.clone(),
            role,
            columns: self
                .columns
                .iter()
                .enumerate()
                .map(|(index, column)| TableColumnInfo {
                    number: column.number,
                    name: column.name.clone(),
                    native_type: column.display_type(),
                    comparable: column.comparable(),
                    nullable: column.nullable,
                    has_default: column.has_default,
                    generated: column.generated || column.ty == "timestamp",
                    enum_options: None,
                    identity: column.identity,
                    insertable: self.can_insert && column.writable(),
                    updatable: self.can_update && column.writable() && !self.key.contains(&index),
                })
                .collect(),
            key_columns: self.key.iter().map(|&n| self.columns[n].number).collect(),
            foreign_keys: vec![],
            can_insert: self.can_insert,
            can_update: self.can_update,
            can_delete: self.can_delete,
            read_only_reason,
        }
    }
}

impl GridColumn {
    pub(super) fn declaration(&self) -> Option<String> {
        let ty = self.ty.as_str();
        let length = |len| {
            if len == -1 {
                "max".to_owned()
            } else {
                format!("{len}")
            }
        };
        Some(match ty {
            "nvarchar" | "nchar" => {
                let len = if self.length == -1 {
                    -1
                } else {
                    self.length / 2
                };
                format!("{ty}({})", length(len))
            }
            "varchar" | "char" | "varbinary" | "binary" => format!("{ty}({})", length(self.length)),
            "decimal" | "numeric" => format!("{ty}({},{})", self.precision, self.scale),
            "float" => format!("float({})", self.precision),
            "time" | "datetime2" | "datetimeoffset" => format!("{ty}({})", self.scale),
            "timestamp" => "binary(8)".to_owned(),
            "bigint" | "int" | "smallint" | "tinyint" | "bit" | "real" | "money" | "smallmoney"
            | "uniqueidentifier" | "date" | "datetime" | "smalldatetime" | "xml" => ty.to_owned(),
            _ => return None,
        })
    }

    /// The column as the grid reads it, with exact types for money and rowversion.
    pub(super) fn selected(&self) -> String {
        let name = quote(&self.name);
        match self.ty.as_str() {
            "money" => format!("CONVERT(decimal(19,4),{name})"),
            "smallmoney" => format!("CONVERT(decimal(10,4),{name})"),
            "timestamp" => format!("CONVERT(binary(8),{name})"),
            _ => name,
        }
    }

    pub(super) fn comparable(&self) -> bool {
        self.ty != "xml" && self.declaration().is_some()
    }

    pub(super) fn writable(&self) -> bool {
        !self.generated && !self.identity && self.ty != "timestamp" && self.comparable()
    }

    fn display_type(&self) -> String {
        if self.type_schema != "sys" {
            format!("{}.{}", self.type_schema, self.native_type)
        } else if self.ty == "timestamp" {
            "rowversion".to_owned()
        } else {
            self.declaration()
                .unwrap_or_else(|| self.native_type.clone())
        }
    }
}

pub(super) fn quote(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

pub(super) async fn inspect(
    client: &mut Tds,
    budget: &Budget,
    object_id: i32,
) -> Result<GridTable, Error> {
    inspect_projected(client, budget, object_id, None).await
}

pub(super) async fn inspect_projected(
    client: &mut Tds,
    budget: &Budget,
    object_id: i32,
    selection: Option<&[String]>,
) -> Result<GridTable, Error> {
    if object_id <= 0 {
        return Err(Error::new(Kind::Invalid));
    }
    let sql = "SELECT TOP (@P2) s.name,o.name,CONVERT(nvarchar(5),CASE o.type WHEN 'U' THEN 'table' ELSE 'view' END),
            CONVERT(nvarchar(30),o.create_date,126), CONVERT(nvarchar(30),o.modify_date,126),
            CONVERT(bit,COALESCE(tb.is_memory_optimized,0)),
            CONVERT(bit,COALESCE(HAS_PERMS_BY_NAME(QUOTENAME(s.name)+N'.'+QUOTENAME(o.name),'OBJECT','INSERT'),0)),
            CONVERT(bit,COALESCE(HAS_PERMS_BY_NAME(QUOTENAME(s.name)+N'.'+QUOTENAME(o.name),'OBJECT','UPDATE'),0)),
            CONVERT(bit,COALESCE(HAS_PERMS_BY_NAME(QUOTENAME(s.name)+N'.'+QUOTENAME(o.name),'OBJECT','DELETE'),0)),
            c.column_id,c.name,COALESCE(base.name,t.name), SCHEMA_NAME(t.schema_id), t.name,
            CONVERT(int,c.max_length),CONVERT(int,c.precision),CONVERT(int,c.scale),c.collation_name,
            c.is_nullable,CONVERT(bit,CASE WHEN c.default_object_id<>0 OR t.default_object_id<>0 THEN 1 ELSE 0 END),
            CONVERT(bit,CASE WHEN c.is_computed=1 OR c.generated_always_type<>0 OR c.is_hidden=1 OR c.is_column_set=1 THEN 1 ELSE 0 END),
            c.is_identity,CONVERT(int,pk.key_ordinal),CONVERT(bit,CASE WHEN c.encryption_type IS NULL THEN 0 ELSE 1 END),
            CONVERT(bit,COALESCE(pk.is_disabled,0))
        FROM sys.objects AS o JOIN sys.schemas AS s ON s.schema_id=o.schema_id
        LEFT JOIN sys.tables AS tb ON tb.object_id=o.object_id
        JOIN sys.columns AS c ON c.object_id=o.object_id
        JOIN sys.types AS t ON t.user_type_id=c.user_type_id
        LEFT JOIN sys.types AS base ON base.user_type_id=c.system_type_id AND base.system_type_id=c.system_type_id
        OUTER APPLY (SELECT ic.key_ordinal,i.is_disabled FROM sys.indexes AS i JOIN sys.index_columns AS ic
            ON i.object_id=ic.object_id AND i.index_id=ic.index_id
            WHERE i.object_id=o.object_id AND i.is_primary_key=1
                AND ic.column_id=c.column_id AND ic.key_ordinal>0) AS pk
        WHERE o.object_id=@P1 AND o.type IN ('U','V') AND o.is_ms_shipped=0 ORDER BY c.column_id";
    let mut statement = Statement::new(sql);
    statement.int(object_id);
    statement.int(CATALOG_COLUMNS as i32 + 1);
    let result = select_rows(client, budget, &statement, CATALOG_COLUMNS + 1).await?;
    if result.limited || result.rows.len() > CATALOG_COLUMNS {
        return Err(Error::new(Kind::Limit));
    }
    let first = result
        .rows
        .first()
        .ok_or_else(|| Error::new(Kind::TargetChanged))?;
    let mut columns = Vec::with_capacity(result.rows.len());
    let mut keys = Vec::new();
    let mut has_primary = false;
    for row in &result.rows {
        if flag(row, 23)? {
            return Err(Error::new(Kind::UnsupportedType));
        }
        let column = GridColumn {
            number: number(row, 9)?
                .try_into()
                .map_err(|_| Error::new(Kind::Limit))?,
            name: text(row, 10)?.to_owned(),
            ty: text(row, 11)?.to_owned(),
            type_schema: text(row, 12)?.to_owned(),
            native_type: text(row, 13)?.to_owned(),
            length: number(row, 14)?,
            precision: number(row, 15)?,
            scale: number(row, 16)?,
            collation: match &row[17] {
                Value::Text(value)
                    if value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
                {
                    Some(value.clone())
                }
                Value::Null => None,
                _ => return Err(Error::new(Kind::UnsupportedType)),
            },
            nullable: flag(row, 18)?,
            has_default: flag(row, 19)?,
            generated: flag(row, 20)?,
            identity: flag(row, 21)?,
        };
        if !matches!(row[22], Value::Null) {
            has_primary = true;
            if !flag(row, 24)? {
                keys.push((number(row, 22)?, columns.len()));
            }
        }
        columns.push(column);
    }
    keys.sort_unstable();
    let key = if keys
        .iter()
        .enumerate()
        .all(|(position, &(ordinal, index))| {
            ordinal == position as i32 + 1
                && columns[index].comparable()
                && !columns[index].nullable
        }) {
        keys.into_iter().map(|(_, index)| index).collect::<Vec<_>>()
    } else {
        vec![]
    };
    let column_options = columns
        .iter()
        .map(|column| column.name.clone())
        .collect::<Vec<_>>();
    let (columns, key) = project_columns(columns, key, selection)?;
    let rowversion = columns.iter().position(|column| column.ty == "timestamp");
    let kind = text(first, 2)?.to_owned();
    let memory_optimized = flag(first, 5)?;
    let projected = columns.len() < column_options.len();
    let writable = kind == "table" && !key.is_empty() && !memory_optimized && !projected;
    Ok(GridTable {
        object_id,
        schema: text(first, 0)?.to_owned(),
        name: text(first, 1)?.to_owned(),
        kind,
        created: text(first, 3)?.to_owned(),
        modified: text(first, 4)?.to_owned(),
        memory_optimized,
        column_options,
        selection: selection.filter(|_| projected).map(<[String]>::to_vec),
        columns,
        key,
        has_primary,
        rowversion,
        can_insert: writable && flag(first, 6)?,
        can_update: writable && flag(first, 7)?,
        can_delete: writable && flag(first, 8)?,
    })
}

fn project_columns(
    columns: Vec<GridColumn>,
    key: Vec<usize>,
    selection: Option<&[String]>,
) -> Result<(Vec<GridColumn>, Vec<usize>), Error> {
    let limit = super::GRID_COLUMN_LIMIT;
    if selection.is_none() && columns.len() <= limit {
        return Ok((columns, key));
    }
    let required: HashSet<_> = key.iter().copied().collect();
    let picked: HashSet<_> = if let Some(names) = selection {
        if !(1..=limit).contains(&names.len())
            || names
                .iter()
                .any(|name| name.encode_utf16().count() > 128 || name.contains('\0'))
        {
            return Err(Error::new(Kind::Invalid));
        }
        let names_set: HashSet<_> = names.iter().map(String::as_str).collect();
        let indices: HashSet<_> = columns
            .iter()
            .enumerate()
            .filter_map(|(index, column)| names_set.contains(column.name.as_str()).then_some(index))
            .collect();
        if names_set.len() != names.len() || indices.len() != names.len() {
            return Err(Error::new(Kind::Invalid));
        }
        required.union(&indices).copied().collect()
    } else {
        required
            .iter()
            .copied()
            .chain((0..columns.len()).filter(|index| !required.contains(index)))
            .take(limit)
            .collect()
    };
    if picked.len() > limit {
        return Err(Error::new(Kind::Invalid));
    }
    let mut positions = vec![0; columns.len()];
    let projected = columns
        .into_iter()
        .enumerate()
        .filter(|(index, _)| picked.contains(index))
        .enumerate()
        .map(|(new, (old, column))| {
            positions[old] = new;
            column
        })
        .collect();
    Ok((
        projected,
        key.into_iter().map(|index| positions[index]).collect(),
    ))
}

fn text(row: &Row, index: usize) -> Result<&str, Error> {
    match row.get(index) {
        Some(Value::Text(s)) => Ok(s),
        _ => Err(Error::new(Kind::UnsupportedType)),
    }
}

fn number(row: &Row, index: usize) -> Result<i32, Error> {
    match row.get(index) {
        Some(Value::Int64(s)) => s.parse().map_err(|_| Error::new(Kind::UnsupportedType)),
        _ => Err(Error::new(Kind::UnsupportedType)),
    }
}

fn flag(row: &Row, index: usize) -> Result<bool, Error> {
    match row.get(index) {
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err(Error::new(Kind::UnsupportedType)),
    }
}
