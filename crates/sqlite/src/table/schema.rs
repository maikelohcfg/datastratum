use super::{Column, Error, Failure, Result, catalog};
use datastratum_core::Value;
use rusqlite::Connection;
use std::collections::HashSet;

pub(super) const MAX_COLUMNS: usize = 512;
const MAX_CATALOG_COLUMNS: usize = 2000;
const MAX_KEY: usize = 16;
pub(super) fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
#[derive(PartialEq, Eq, Clone, Copy)]
pub(super) enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}
#[derive(PartialEq, Eq)]
pub(super) struct Shape {
    pub object: catalog::Object,
    pub columns: Vec<Column>,
    pub column_options: Vec<String>,
    pub key: Vec<usize>,
    /// The accessible rowid name of a table without a usable declared key.
    /// Browsing orders by it; it never authorizes an edit.
    pub rowid: Option<&'static str>,
    pub read_only: Option<String>,
    pub encoding: Encoding,
    pub can_delete: bool,
    version: i32,
    definition: String,
    selection: Option<Vec<String>>,
}
struct Field {
    column: Column,
    pk: u32,
    non_null: bool,
    generated: bool,
}
fn fields(db: &Connection, name: &str) -> Result<Vec<Field>> {
    let mut query = db.prepare(
        "SELECT cid,name,type,\"notnull\",pk,hidden,dflt_value IS NOT NULL
           FROM temp.pragma_table_xinfo(?1,'main') ORDER BY cid LIMIT ?2",
    )?;
    let mut cursor = query.query(rusqlite::params![name, MAX_CATALOG_COLUMNS as i64 + 1])?;
    let mut result = Vec::new();
    let mut size = 0;
    while let Some(r) = cursor.next()? {
        let field: String = r.get(1)?;
        let declared_type: String = r.get(2)?;
        size += field.len() + declared_type.len();
        if result.len() >= MAX_CATALOG_COLUMNS
            || field.len() > 4096
            || declared_type.len() > 4096
            || size > 512 * 1024
        {
            return Err(Failure::Limit.into());
        }
        if r.get::<_, i32>(0)? != result.len() as i32 || field.contains('\0') {
            return Err(Failure::Invalid.into());
        }
        result.push(Field {
            column: Column {
                name: field,
                declared_type,
                editable: false,
                nullable: !r.get::<_, bool>(3)?,
                has_default: r.get(6)?,
                insertable: false,
            },
            pk: r.get(4)?,
            non_null: r.get(3)?,
            generated: r.get::<_, u32>(5)? != 0,
        });
    }
    if result.is_empty() {
        return Err(Failure::Changed.into());
    }
    Ok(result)
}
fn primary_key(
    db: &Connection,
    object: &catalog::Object,
    fields: &[Field],
) -> Result<std::result::Result<Vec<usize>, &'static str>> {
    let mut indices: Vec<usize> = (0..fields.len()).filter(|&i| fields[i].pk != 0).collect();
    indices.sort_by_key(|&i| fields[i].pk);
    if indices.is_empty() {
        return Ok(Err(
            "This table has no declared primary key. Row changes are disabled.",
        ));
    }
    if indices.len() > MAX_KEY
        || indices
            .iter()
            .enumerate()
            .any(|(n, &i)| fields[i].pk as usize != n + 1)
    {
        return Ok(Err(
            "The declared primary key is outside the supported key limit.",
        ));
    }
    let mut query =
        db.prepare("SELECT name FROM temp.pragma_index_list(?1,'main') WHERE origin='pk'")?;
    let mut names = query.query([&object.name])?;
    let name = match names.next()? {
        None => {
            if !object.without_rowid
                && indices.len() == 1
                && fields[indices[0]]
                    .column
                    .declared_type
                    .eq_ignore_ascii_case("INTEGER")
            {
                return Ok(Ok(indices));
            }
            return Ok(Err("The declared key could not be verified."));
        }
        Some(row) => row.get::<_, String>(0)?,
    };
    if names.next()?.is_some() {
        return Ok(Err("The declared key could not be verified."));
    }
    if indices
        .iter()
        .any(|&i| !fields[i].non_null && !object.without_rowid && !object.strict)
    {
        return Ok(Err(
            "The declared primary key permits NULL values. Row changes are disabled.",
        ));
    }
    if indices.iter().any(|&i| {
        !["INTEGER", "TEXT"]
            .iter()
            .any(|ty| fields[i].column.declared_type.eq_ignore_ascii_case(ty))
    }) {
        return Ok(Err(
            "This declared key uses a type outside the supported INTEGER and TEXT keys.",
        ));
    }
    let mut stmt = db.prepare(
        "SELECT cid,desc,coll FROM temp.pragma_index_xinfo(?1,'main') WHERE key=1 ORDER BY seqno",
    )?;
    let mut components = stmt.query([name])?;
    for &i in &indices {
        let Some(component) = components.next()? else {
            return Ok(Err("The declared key could not be verified."));
        };
        if component.get::<_, i32>(0)? != i as i32
            || component.get::<_, bool>(1)?
            || !component
                .get::<_, String>(2)?
                .eq_ignore_ascii_case("BINARY")
        {
            return Ok(Err(
                "The declared primary key uses unsupported ordering or collation. Row changes are disabled.",
            ));
        }
    }
    if components.next()?.is_some() {
        return Ok(Err("The declared key could not be verified."));
    }
    Ok(Ok(indices))
}
fn referenced(db: &Connection, table: &str) -> Result<HashSet<String>> {
    // Only a referenced parent column with an expanding ON UPDATE action is ineligible.
    // An omitted TO clause targets the PK; PK columns are always protected already.
    let mut stmt = db.prepare(
        "SELECT DISTINCT fk.\"to\" FROM main.sqlite_schema AS t
         JOIN temp.pragma_foreign_key_list(t.name,'main') AS fk
        WHERE t.type='table' AND fk.\"table\"=?1 COLLATE NOCASE AND fk.on_update IN ('CASCADE','SET NULL','SET DEFAULT')
        AND fk.\"to\" IS NOT NULL LIMIT ?2",
    )?;
    let names = stmt
        .query_map(rusqlite::params![table, MAX_COLUMNS as i64 + 1], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if names.len() > MAX_COLUMNS {
        return Err(Failure::Limit.into());
    }
    Ok(names.into_iter().map(|s| s.to_ascii_lowercase()).collect())
}
fn expanding_deletes(db: &Connection, table: &str) -> Result<bool> {
    Ok(db
        .prepare(
            "SELECT 1 FROM main.sqlite_schema AS t
         JOIN temp.pragma_foreign_key_list(t.name,'main') AS fk
         WHERE t.type='table' AND fk.\"table\"=?1 COLLATE NOCASE
           AND fk.on_delete IN ('CASCADE','SET NULL','SET DEFAULT') LIMIT 1",
        )?
        .exists([table])?)
}
impl Shape {
    pub(super) fn load(db: &Connection, version: i32, expected: &catalog::Object) -> Result<Self> {
        Self::load_columns(db, version, expected, None)
    }
    pub(super) fn load_columns(
        db: &Connection,
        version: i32,
        expected: &catalog::Object,
        selection: Option<&[String]>,
    ) -> Result<Self> {
        if selection.is_some_and(|names| {
            !(1..=MAX_COLUMNS).contains(&names.len())
                || names
                    .iter()
                    .any(|name| name.len() > 4096 || name.contains('\0'))
        }) {
            return Err(Failure::Invalid.into());
        }
        if expected.kind == catalog::ObjectKind::Virtual {
            return Err(Failure::Denied.into());
        }
        if expected.name.len() > 4096 || expected.name.contains('\0') {
            return Err(Failure::Invalid.into());
        }
        let observed: i32 = db.query_row("PRAGMA main.schema_version", [], |r| r.get(0))?;
        if observed != version {
            return Err(Failure::Changed.into());
        }
        catalog::check_schema_size(db).map_err(|e| match e {
            catalog::Error::Limit => Error::from(Failure::Limit),
            catalog::Error::Busy(n) => Error {
                kind: Failure::Busy,
                code: Some(n),
                detail: None,
            },
            catalog::Error::File(error) => error.into(),
            catalog::Error::SchemaChanged => Failure::Changed.into(),
            catalog::Error::ModuleUnavailable(n) => Error {
                kind: Failure::Unavailable,
                code: Some(n),
                detail: None,
            },
            catalog::Error::Unavailable(code) => Error {
                kind: Failure::Unavailable,
                code,
                detail: None,
            },
        })?;
        let mut stmt = db.prepare(
            "SELECT type,ncol,wr,strict FROM temp.pragma_table_list
             WHERE schema='main' AND name=?1 COLLATE BINARY AND name NOT GLOB 'sqlite_*'",
        )?;
        let mut list = stmt.query([&expected.name])?;
        let r = list.next()?.ok_or(Failure::Changed)?;
        let kind = match r.get::<_, String>(0)?.as_str() {
            "table" => catalog::ObjectKind::Table,
            "view" => catalog::ObjectKind::View,
            _ => return Err(Failure::Denied.into()),
        };
        if expected.kind != kind
            || expected.column_count != r.get::<_, u32>(1)?
            || expected.without_rowid != r.get::<_, bool>(2)?
            || expected.strict != r.get::<_, bool>(3)?
        {
            return Err(Failure::Changed.into());
        }
        let definition: String = db.query_row(
            "SELECT sql FROM main.sqlite_schema WHERE name=?1 COLLATE BINARY AND type IN ('table','view')",
            [&expected.name],
            |r| r.get(0),
        )?;
        let encoding = match db
            .query_row("PRAGMA main.encoding", [], |r| r.get::<_, String>(0))?
            .as_str()
        {
            "UTF-8" => Encoding::Utf8,
            "UTF-16le" => Encoding::Utf16Le,
            "UTF-16be" => Encoding::Utf16Be,
            _ => return Err(Failure::Unavailable.into()),
        };
        let fields = fields(db, &expected.name)?;
        if fields.len() != expected.column_count as usize {
            return Err(Failure::Changed.into());
        }
        let (mut key, mut read_only) = if kind == catalog::ObjectKind::View {
            (vec![], Some("Views are read-only in Table Data."))
        } else {
            match primary_key(db, expected, &fields)? {
                Ok(key) => (key, None),
                Err(reason) => (vec![], Some(reason)),
            }
        };
        let column_options = fields
            .iter()
            .map(|field| field.column.name.clone())
            .collect();
        // A column of the same name hides each rowid alias.
        let rowid =
            (kind == catalog::ObjectKind::Table && !expected.without_rowid && key.is_empty())
                .then(|| {
                    ["rowid", "_rowid_", "oid"].into_iter().find(|alias| {
                        !fields
                            .iter()
                            .any(|field| field.column.name.eq_ignore_ascii_case(alias))
                    })
                })
                .flatten();
        let required: HashSet<_> = key.iter().copied().collect();
        let included = if let Some(names) = selection {
            let names_set: HashSet<_> = names.iter().map(String::as_str).collect();
            let selected: HashSet<_> = fields
                .iter()
                .enumerate()
                .filter_map(|(index, field)| {
                    names_set
                        .contains(field.column.name.as_str())
                        .then_some(index)
                })
                .collect();
            if names.len() != names_set.len() || names.len() != selected.len() {
                return Err(Failure::Invalid.into());
            }
            selected.union(&required).copied().collect::<HashSet<_>>()
        } else {
            required
                .iter()
                .copied()
                .chain((0..fields.len()).filter(|index| !required.contains(index)))
                .take(MAX_COLUMNS)
                .collect()
        };
        if included.len() > MAX_COLUMNS {
            return Err(Failure::Invalid.into());
        }
        if included.len() < fields.len() {
            read_only.get_or_insert(
                "Editing requires all table columns. This column selection is read-only.",
            );
        }
        if read_only.is_none() {
            if fields.iter().any(|f| f.generated) {
                read_only = Some("This table contains generated or hidden columns.");
            } else if db
                .prepare(
                    "SELECT 1 FROM main.sqlite_schema
                 WHERE type='trigger' AND tbl_name=?1 COLLATE NOCASE LIMIT 1",
                )?
                .exists([&expected.name])?
            {
                read_only = Some("This table has triggers that can change the effects of an edit.");
            }
        }
        let protected = if read_only.is_none() {
            referenced(db, &expected.name)?
        } else {
            HashSet::new()
        };
        let auto_key = key.len() == 1
            && !expected.without_rowid
            && fields[key[0]]
                .column
                .declared_type
                .eq_ignore_ascii_case("INTEGER")
            && !db
                .prepare("SELECT 1 FROM temp.pragma_index_list(?1,'main') WHERE origin='pk'")?
                .exists([&expected.name])?;
        let can_delete = read_only.is_none() && !expanding_deletes(db, &expected.name)?;
        let columns = fields
            .into_iter()
            .enumerate()
            .filter(|(index, _)| included.contains(index))
            .map(|(i, f)| {
                let mut column = f.column;
                column.insertable = read_only.is_none();
                column.nullable &= !key.contains(&i);
                column.has_default |= auto_key && key.contains(&i);
                column.editable = read_only.is_none()
                    && !key.contains(&i)
                    && !protected.contains(&column.name.to_ascii_lowercase());
                column
            })
            .collect();
        let positions = (0..expected.column_count as usize)
            .filter(|index| included.contains(index))
            .enumerate()
            .map(|(position, index)| (index, position))
            .collect::<std::collections::HashMap<_, _>>();
        for index in &mut key {
            *index = positions[index];
        }
        Ok(Self {
            object: expected.clone(),
            version,
            columns,
            column_options,
            key,
            rowid,
            read_only: read_only.map(str::to_owned),
            can_delete,
            encoding,
            definition,
            selection: selection.map(<[String]>::to_vec),
        })
    }
    pub fn validate(&self, db: &Connection) -> Result<()> {
        if Self::load_columns(db, self.version, &self.object, self.selection.as_deref())? != *self {
            return Err(Failure::Changed.into());
        }
        Ok(())
    }
    pub(super) fn select(&self, db: &Connection, names: &[String]) -> Result<Self> {
        Self::load_columns(db, self.version, &self.object, Some(names))
    }
    pub(super) fn same_table(&self, other: &Self) -> bool {
        self.version == other.version
            && self.object == other.object
            && self.definition == other.definition
    }
    pub fn key_type(&self, i: usize, v: &Value) -> bool {
        match self.columns[i].declared_type.to_ascii_uppercase().as_str() {
            "INTEGER" => matches!(v, Value::Int64(_)),
            "TEXT" => matches!(v, Value::Text(_) | Value::NativeBinary(_)),
            _ => false,
        }
    }
    pub fn table_sql(&self) -> String {
        format!("main.{}", quote(&self.object.name))
    }
    pub fn key_sql(&self) -> String {
        self.key
            .iter()
            .map(|&i| format!("{} COLLATE BINARY", quote(&self.columns[i].name)))
            .collect::<Vec<_>>()
            .join(", ")
    }
    pub fn predicate(&self, operator: &str) -> String {
        let vars = vec!["?"; self.key.len()].join(", ");
        format!("({}) {operator} ({vars})", self.key_sql())
    }
    pub(super) fn update_sql(&self, index: usize) -> Result<String> {
        let column = self.columns.get(index).ok_or(Failure::Invalid)?;
        if !column.editable || self.key.is_empty() {
            return Err(Failure::Denied.into());
        }
        Ok(format!(
            "UPDATE OR ABORT {} SET {} = ? WHERE {}",
            self.table_sql(),
            quote(&column.name),
            self.predicate("=")
        ))
    }
}
