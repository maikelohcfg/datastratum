//! Snapshot streaming and typed writes on file-bound DuckDB connections.
mod blobs;
use super::{
    Engine, Kind, Result, Selection, Session, SourceKind, data::cast_type, identifier, literal,
    preview,
};
pub use blobs::{BlobBatch, BlobObservation};
use datastratum_core::{
    DiagramObjectRef, MovementObjects, MovementRowDisposition, MovementWriteMode, Row, Value,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, time::Duration};

const PAGE_BYTES: usize = 1024 * 1024;
const COLUMNS: usize = 256;
const METADATA_BYTES: usize = 512 * 1024;
const ROWS: usize = 256;

#[derive(Debug)]
pub enum StreamError {
    Native(super::Error),
    Cell { column: String, bytes: usize },
    RowBytes(usize),
}

impl From<StreamError> for String {
    fn from(error: StreamError) -> Self {
        match error {
            StreamError::Native(error) => error.to_string(),
            StreamError::Cell { column, bytes } => format!(
                "A value in DuckDB column {column:?} exceeds the {bytes}-byte transfer limit. Prepare a source with smaller values."
            ),
            StreamError::RowBytes(bytes) => format!(
                "A DuckDB row exceeds the {bytes}-byte encoded transfer row limit. Prepare a narrower source or use smaller values."
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Column {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub generated: bool,
    pub default: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relation {
    pub object: DiagramObjectRef,
    pub physical_identity: String,
    pub revision: String,
    pub columns: Vec<Column>,
    pub primary_key: Vec<String>,
    definition: String,
}

impl Relation {
    pub fn supports_text_match(&self) -> bool {
        // DuckDB's unique index does not necessarily enforce the collation
        // applied by a text comparison. Refuse a declared collation on key
        // tables until both sides can be proven to implement the same equality.
        !self
            .definition
            .split_ascii_whitespace()
            .any(|word| word.eq_ignore_ascii_case("COLLATE"))
            || !self.columns.iter().any(|column| {
                column.native_type == "VARCHAR" && self.primary_key.contains(&column.name)
            })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub relation: Relation,
    pub columns: Vec<String>,
    pub rows: Vec<Row>,
}

#[derive(Serialize, Deserialize)]
pub enum Outcome {
    Committed,
    Unknown,
}

pub struct Index {
    pub name: String,
    pub columns: Vec<(String, bool)>,
    pub unique: bool,
}

pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub target: DiagramObjectRef,
    pub target_columns: Vec<String>,
}

pub struct Schema {
    pub indexes: Vec<Index>,
    pub foreign_keys: Vec<ForeignKey>,
    pub issues: Vec<String>,
}

fn admitted(object: &DiagramObjectRef) -> bool {
    !object.schema.is_empty()
        && !object.name.is_empty()
        && object.schema.len() <= 4096
        && object.name.len() <= 4096
        && !object.schema.contains('\0')
        && !object.name.contains('\0')
}

fn parquet_relation() -> DiagramObjectRef {
    DiagramObjectRef::new("main", "parquet")
}

impl Session {
    pub fn movement_selection(&self) -> Result<Selection> {
        self.status()?;
        Ok(self.selection.clone())
    }

    pub fn movement_list(&self, after: Option<&DiagramObjectRef>) -> Result<MovementObjects> {
        self.status()?;
        if after.is_some_and(|object| !admitted(object)) {
            return Err(Kind::Invalid.into());
        }
        if self.kind() == SourceKind::Parquet {
            return Ok(MovementObjects {
                objects: if after.is_none() {
                    vec![parquet_relation()]
                } else {
                    vec![]
                },
                next_after: None,
            });
        }
        let (schema, table) = after.map_or(("", ""), |object| {
            (object.schema.as_str(), object.name.as_str())
        });
        let schema = literal(schema);
        let table = literal(table);
        let sql = format!(
            "SELECT schema_name,table_name FROM system.main.duckdb_tables()
             WHERE database_name={} AND NOT internal AND NOT temporary
               AND (schema_name>{schema} OR (schema_name={schema} AND table_name>{table}))
             ORDER BY schema_name,table_name LIMIT 101",
            literal(&self.database)
        );
        let (rows, more) = self
            .engine
            .read(|| self.engine.strings(&sql, 2, 100, METADATA_BYTES))?;
        let mut objects = Vec::with_capacity(rows.len());
        for row in rows {
            let object = DiagramObjectRef::new(text(&row, 0)?, text(&row, 1)?);
            if !admitted(&object) {
                return Err(Kind::Limit.into());
            }
            objects.push(object);
        }
        self.status()?;
        let next_after = more.then(|| objects.last().cloned()).flatten();
        Ok(MovementObjects {
            objects,
            next_after,
        })
    }

    pub fn movement_inspect(&self, object: &DiagramObjectRef) -> Result<Option<Relation>> {
        self.status()?;
        let result = self.engine.read(|| self.inspect_movement(object));
        self.status()?;
        result
    }

    fn inspect_movement(&self, object: &DiagramObjectRef) -> Result<Option<Relation>> {
        if !admitted(object) {
            return Err(Kind::Invalid.into());
        }
        let (columns, primary_key, definition) = if self.kind() == SourceKind::Parquet {
            if *object != parquet_relation() {
                return Ok(None);
            }
            self.selection.file.check_parquet()?;
            let path = self.native_path.path.to_str().ok_or(Kind::Invalid)?;
            let (columns, limited) = preview::parquet_columns_bounded(&self.engine, path, COLUMNS)?;
            if limited {
                return Err(Kind::Limit.into());
            }
            (
                columns
                    .into_iter()
                    .map(|column| Column {
                        name: column.name,
                        native_type: column.native_type,
                        nullable: true,
                        generated: false,
                        default: None,
                    })
                    .collect::<Vec<_>>(),
                Vec::new(),
                "parquet".into(),
            )
        } else {
            let object_filter = self.movement_filter(object);
            let (rows, limited) = self.engine.strings(&format!(
                "SELECT sql::VARCHAR FROM system.main.duckdb_tables() WHERE {object_filter} AND NOT internal AND NOT temporary"
            ), 1, 2, METADATA_BYTES)?;
            if limited || rows.len() > 1 {
                return Err(Kind::Limit.into());
            }
            let Some(row) = rows.first() else {
                return Ok(None);
            };
            let definition = text(row, 0)?.to_owned();
            let columns = self.movement_columns(object, &object_filter)?;
            let (rows, limited) = self.engine.strings(&format!(
                "SELECT unnest(constraint_column_names)::VARCHAR FROM system.main.duckdb_constraints()
                 WHERE {object_filter} AND constraint_type='PRIMARY KEY'"
            ), 1, 16, METADATA_BYTES)?;
            let primary_key = if limited {
                Vec::new()
            } else {
                rows.iter()
                    .map(|row| text(row, 0).map(str::to_owned))
                    .collect::<Result<Vec<_>>>()?
            };
            (columns, primary_key, definition)
        };
        let (device, inode) = self.selection.identity();
        let mut hash = Sha256::new();
        hash.update(device.to_le_bytes());
        hash.update(inode.to_le_bytes());
        hash.update(object.schema.len().to_le_bytes());
        hash.update(object.schema.as_bytes());
        hash.update(object.name.as_bytes());
        let physical_identity = format!("duckdb:{:x}", hash.finalize_reset());
        hash.update(definition.as_bytes());
        hash.update(serde_json::to_vec(&columns).map_err(|_| Kind::Invalid)?);
        let revision = format!("{:x}", hash.finalize());
        Ok(Some(Relation {
            object: object.clone(),
            physical_identity,
            revision,
            columns,
            primary_key,
            definition,
        }))
    }

    fn movement_filter(&self, object: &DiagramObjectRef) -> String {
        format!(
            "database_name={} AND schema_name={} AND table_name={}",
            literal(&self.database),
            literal(&object.schema),
            literal(&object.name)
        )
    }

    fn movement_columns(
        &self,
        object: &DiagramObjectRef,
        object_filter: &str,
    ) -> Result<Vec<Column>> {
        let query = format!(
            "SELECT column_name,data_type,is_nullable::VARCHAR,column_default,(column_index-1)::VARCHAR
             FROM system.main.duckdb_columns() WHERE {object_filter} AND NOT internal ORDER BY column_index LIMIT {}",
            COLUMNS + 1
        );
        let (rows, limited) = self.engine.strings(&query, 5, COLUMNS, METADATA_BYTES)?;
        if limited || rows.is_empty() {
            return Err(Kind::Limit.into());
        }
        let description = self
            .engine
            .description(&self.database, &object.schema, &object.name)?;
        rows.into_iter()
            .map(|row| {
                let index = text(&row, 4)?.parse::<u64>().map_err(|_| Kind::Stale)?;
                let nullable = text(&row, 2)? == "true";
                let default = row[3].clone();
                let generated = default.is_some() && !description.has_default(index)?;
                Ok(Column {
                    name: text(&row, 0)?.into(),
                    native_type: text(&row, 1)?.into(),
                    nullable,
                    generated,
                    default: if generated { None } else { default },
                })
            })
            .collect()
    }

    fn movement_from(&self, object: &DiagramObjectRef) -> Result<String> {
        if self.kind() == SourceKind::Parquet {
            let path = self.native_path.path.to_str().ok_or(Kind::Invalid)?;
            Ok(preview::parquet(path))
        } else {
            Ok(format!(
                "{}.{}.{}",
                identifier(&self.database),
                identifier(&object.schema),
                identifier(&object.name)
            ))
        }
    }

    fn check_relation(&self, relation: &Relation) -> Result<()> {
        if self.inspect_movement(&relation.object)?.as_ref() != Some(relation) {
            return Err(Kind::Changed.into());
        }
        Ok(())
    }

    pub fn movement_stream(
        &self,
        relation: &Relation,
        send: impl FnMut(Row) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        self.movement_stream_with_limits(relation, send)
    }

    pub fn movement_stream_with_limits<E: From<StreamError>>(
        &self,
        relation: &Relation,
        mut send: impl FnMut(Row) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.status().map_err(StreamError::Native)?;
        let columns = relation
            .columns
            .iter()
            .map(native_column)
            .collect::<Vec<_>>();
        let mut output_error = None;
        let mut read_limit = None;
        let result = self.engine.read_for(Duration::from_secs(600), || {
            self.check_relation(relation)?;
            let mut from = self.movement_from(&relation.object)?;
            if !relation.primary_key.is_empty() {
                let order = relation
                    .primary_key
                    .iter()
                    .map(|name| identifier(name))
                    .collect::<Vec<_>>()
                    .join(", ");
                from = format!("(SELECT * FROM {from} ORDER BY {order})");
            }
            preview::stream_movement(
                &self.engine,
                &from,
                &columns,
                |row| {
                    send(row).map_err(|reason| {
                        output_error = Some(reason);
                        Kind::Unavailable.into()
                    })
                },
                |limit| read_limit = Some(limit),
            )
        });
        self.status().map_err(StreamError::Native)?;
        result.map_err(|error| {
            output_error.unwrap_or_else(|| read_limit.unwrap_or(StreamError::Native(error)).into())
        })
    }

    pub fn movement_append(&self, batch: &Batch) -> Result<Outcome> {
        self.movement_write_keyed(batch, MovementWriteMode::Append)
            .map(|(outcome, _)| outcome)
    }

    pub fn movement_write_keyed(
        &self,
        batch: &Batch,
        mode: MovementWriteMode,
    ) -> Result<(Outcome, Vec<MovementRowDisposition>)> {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{Append, InsertMissing, UpdateOnly};
        if mode != Append && !batch.relation.supports_text_match() {
            return Err(Kind::Invalid.into());
        }
        let statement = Write::new(batch)?;
        let mut dispositions = Vec::with_capacity(batch.rows.len());
        let outcome = self.movement_write(|| {
            self.check_relation(&batch.relation)?;
            let from = self.movement_from(&batch.relation.object)?;
            let insert = format!(
                "INSERT INTO {from} ({}) VALUES ({})",
                statement.names, statement.casts
            );
            let lookup = statement.exists_lookup(&from);
            let updates = (0..statement.columns.len())
                .filter(|i| !statement.keys.contains(i))
                .collect::<Vec<_>>();
            let assignments = updates
                .iter()
                .map(|&i| {
                    let column = &statement.columns[i];
                    format!(
                        "{} = CAST(? AS {})",
                        identifier(&column.name),
                        column.native_type
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let update = format!(
                "UPDATE {from} SET {assignments} WHERE {}",
                statement.predicate
            );
            for row in &batch.rows {
                let keys = statement.key(row);
                let exists = mode != Append && Write::exists(&self.engine, &lookup, &keys)?;
                let (changed, disposition) = match (mode, exists) {
                    (InsertMissing, true) | (UpdateOnly, false) => (1, Skipped),
                    (_, true) if updates.is_empty() => (1, Skipped),
                    (_, true) => {
                        let mut values = updates.iter().map(|&i| row[i].clone()).collect::<Row>();
                        values.extend(keys);
                        (self.engine.changed(&update, &values)?, Updated)
                    }
                    (_, false) => (self.engine.changed(&insert, row)?, Inserted),
                };
                if changed != 1 {
                    return Err(Kind::Unavailable.into());
                }
                dispositions.push(disposition);
            }
            let affected = batch
                .rows
                .iter()
                .zip(&dispositions)
                .filter_map(|(row, disposition)| (*disposition != Skipped).then_some(row))
                .collect::<Vec<_>>();
            if statement.verify(&self.engine, &from, affected.iter().copied())?
                != affected.len() as u64
            {
                return Err(Kind::Invalid.into());
            }
            Ok(())
        })?;
        Ok((outcome, dispositions))
    }

    pub fn movement_verify(&self, batch: &Batch) -> Result<u64> {
        self.status()?;
        let statement = Write::new(batch)?;
        let verified = self.engine.read_for(Duration::from_secs(8), || {
            self.check_relation(&batch.relation)?;
            let from = self.movement_from(&batch.relation.object)?;
            statement.verify(&self.engine, &from, batch.rows.iter())
        });
        self.status()?;
        verified
    }

    pub fn movement_observe(
        &self,
        relation: &Relation,
        columns: &[String],
        keys: &[Row],
    ) -> Result<Vec<Option<Row>>> {
        self.status()?;
        let statement = Write::bind(relation, columns)?;
        if !(1..=ROWS).contains(&keys.len())
            || keys
                .iter()
                .any(|key| key.len() != statement.keys.len() || key.contains(&Value::Null))
        {
            return Err(Kind::Invalid.into());
        }
        let result = self.engine.read_for(Duration::from_secs(8), || {
            self.check_relation(relation)?;
            let query = statement.lookup(&self.movement_from(&relation.object)?);
            let mut bytes = 0;
            let mut observed = Vec::with_capacity(keys.len());
            for key in keys {
                let row =
                    preview::movement_lookup(&self.engine, &query, statement.columns.clone(), key)?;
                bytes += serde_json::to_vec(&row).map_err(|_| Kind::Invalid)?.len() + 1;
                if bytes > 7 * PAGE_BYTES {
                    return Err(Kind::Limit.into());
                }
                observed.push(row);
            }
            Ok(observed)
        });
        self.status()?;
        result
    }

    pub fn movement_verify_skipped(&self, batch: &Batch, mode: MovementWriteMode) -> Result<u64> {
        let exists = match mode {
            MovementWriteMode::InsertMissing | MovementWriteMode::Upsert => true,
            MovementWriteMode::UpdateOnly => false,
            MovementWriteMode::Append => return Err(Kind::Invalid.into()),
        };
        self.status()?;
        let statement = Write::new(batch)?;
        let verified = self.engine.read_for(Duration::from_secs(8), || {
            self.check_relation(&batch.relation)?;
            let lookup = statement.exists_lookup(&self.movement_from(&batch.relation.object)?);
            let mut verified = 0;
            for row in &batch.rows {
                let found = Write::exists(&self.engine, &lookup, &statement.key(row))?;
                verified += u64::from(found == exists);
            }
            Ok(verified)
        });
        self.status()?;
        verified
    }

    pub fn movement_schema(&self, relation: &Relation) -> Result<Schema> {
        self.status()?;
        let result = self.engine.read(|| {
            self.check_relation(relation)?;
            let mut schema = Schema { indexes:Vec::new(), foreign_keys:Vec::new(), issues:Vec::new() };
            if self.kind() == SourceKind::Parquet {
                return Ok(schema);
            }
            let filter = self.movement_filter(&relation.object);
            if relation.columns.iter().any(|column| column.generated) {
                schema.issues.push("The DuckDB table contains generated columns.".into());
            }
            let (constraints, limited) = self.engine.strings(&format!(
                "SELECT constraint_type,constraint_name,to_json(constraint_column_names)::VARCHAR,
                        referenced_table,to_json(referenced_column_names)::VARCHAR
                 FROM system.main.duckdb_constraints() WHERE {filter} ORDER BY constraint_index LIMIT 257"
            ), 5, 256, METADATA_BYTES)?;
            if limited {return Err(Kind::Limit.into());}
            for row in constraints {
                match text(&row, 0)? {
                    "NOT NULL" => {}
                    "PRIMARY KEY" if !relation.primary_key.is_empty() => {}
                    "FOREIGN KEY" => {
                        let columns = serde_json::from_str::<Vec<String>>(text(&row,2)?).map_err(|_| Kind::Stale)?;
                        let target_columns = serde_json::from_str::<Vec<String>>(text(&row,4)?).map_err(|_| Kind::Stale)?;
                        let target = DiagramObjectRef::new(&relation.object.schema,text(&row,3)?);
                        if self.inspect_movement(&target)?.is_some_and(|parent| {
                            target_columns.iter().all(|name| parent.columns.iter().any(|c| &c.name == name))
                        }) {
                            schema.foreign_keys.push(ForeignKey {name:text(&row,1)?.into(),columns,target,target_columns});
                        } else {
                            schema.issues.push("A DuckDB foreign key does not resolve to an exact parent definition.".into());
                        }
                    }
                    _ => schema.issues.push(format!(
                        "DuckDB constraint {} has no exact portable definition.", text(&row,1)?
                    )),
                }
            }
            let (indexes, limited) = self.engine.strings(&format!(
                "SELECT index_name,is_unique::VARCHAR,expressions FROM system.main.duckdb_indexes()
                 WHERE {filter} ORDER BY index_name LIMIT 129"
            ), 3, 128, METADATA_BYTES)?;
            if limited { return Err(Kind::Limit.into()); }
            for row in indexes {
                let name = text(&row,0)?.to_owned();
                let columns = text(&row,2)?.strip_prefix('[').and_then(|value| value.strip_suffix(']'))
                    .and_then(|fields| fields.split(',').map(|field| {
                        let field = field.trim();
                        relation.columns.iter().find(|column| column.name == field
                            && field.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
                            .map(|column| (column.name.clone(),false))
                    }).collect::<Option<Vec<_>>>());
                if let Some(columns) = columns {
                    schema.indexes.push(Index {name,columns,unique:text(&row,1)? == "true"});
                } else {
                    schema.issues.push(format!("DuckDB index {name} contains an expression outside the portable limits."));
                }
            }
            Ok(schema)
        });
        self.status()?;
        result
    }

    pub fn movement_apply_schema(&self, statements: &[String]) -> Result<Outcome> {
        if statements.is_empty()
            || statements.len() > 64
            || statements.iter().map(String::len).sum::<usize>() > METADATA_BYTES
        {
            return Err(Kind::Limit.into());
        }
        self.movement_write(|| {
            for statement in statements {
                if !statement.starts_with("CREATE TABLE \"")
                    && !statement.starts_with("CREATE INDEX \"")
                    && !statement.starts_with("CREATE UNIQUE INDEX \"")
                    || self.engine.statement_count(statement)? != 1
                {
                    return Err(Kind::Invalid.into());
                }
                self.engine.execute(statement)?;
            }
            Ok(())
        })
    }

    fn movement_write(&self, write: impl FnOnce() -> Result<()>) -> Result<Outcome> {
        if !self.writable || self.kind() == SourceKind::Parquet {
            return Err(Kind::Permission.into());
        }
        self.status()?;
        self.engine.execute("BEGIN TRANSACTION")?;
        let result = self.engine.timed_for(Duration::from_secs(8), || {
            write()?;
            self.status()
        });
        if let Err(error) = result {
            return if self.engine.execute("ROLLBACK").is_ok() {
                Err(error)
            } else {
                Ok(Outcome::Unknown)
            };
        }
        match self.engine.execute("COMMIT") {
            Ok(()) if self.status().is_ok() => Ok(Outcome::Committed),
            Err(error) if self.engine.execute("ROLLBACK").is_ok() => Err(error),
            _ => Ok(Outcome::Unknown),
        }
    }
}

fn text(row: &[Option<String>], index: usize) -> Result<&str> {
    row.get(index)
        .and_then(Option::as_deref)
        .ok_or_else(|| Kind::Stale.into())
}

fn native_column(column: &Column) -> super::Column {
    super::Column {
        name: column.name.clone(),
        native_type: column.native_type.clone(),
    }
}

struct Write {
    columns: Vec<super::Column>,
    names: String,
    casts: String,
    keys: Vec<usize>,
    predicate: String,
}

impl Write {
    fn new(batch: &Batch) -> Result<Self> {
        let statement = Self::bind(&batch.relation, &batch.columns)?;
        if batch.rows.is_empty()
            || batch.rows.len() > ROWS
            || batch
                .rows
                .iter()
                .any(|row| row.len() != batch.columns.len())
        {
            return Err(Kind::Invalid.into());
        }
        let mut size = 0;
        for row in &batch.rows {
            if statement
                .keys
                .iter()
                .any(|&index| row[index] == Value::Null)
            {
                return Err(Kind::Invalid.into());
            }
            if !offsets_stated(&statement.columns, row) {
                return Err(Kind::Invalid.into());
            }
            for value in row {
                size += 16
                    + match value {
                        Value::Null | Value::Bool(_) => 8,
                        Value::Bytes(data) | Value::NativeBinary(data) => data.len(),
                        Value::Int64(text)
                        | Value::UInt64(text)
                        | Value::Decimal(text)
                        | Value::Float(text)
                        | Value::Text(text)
                        | Value::Temporal(text)
                        | Value::Uuid(text)
                        | Value::Json(text)
                        | Value::NativeText(text) => text.len(),
                    };
                if size > PAGE_BYTES {
                    return Err(Kind::Limit.into());
                }
            }
        }
        Ok(statement)
    }

    fn bind(relation: &Relation, mapped_columns: &[String]) -> Result<Self> {
        if mapped_columns.is_empty()
            || mapped_columns.len() > COLUMNS
            || relation.primary_key.is_empty()
        {
            return Err(Kind::Invalid.into());
        }
        let mut seen = HashSet::new();
        let columns = mapped_columns
            .iter()
            .map(|name| {
                if !seen.insert(name) {
                    return Err(Kind::Invalid.into());
                }
                relation
                    .columns
                    .iter()
                    .find(|column| {
                        column.name == *name
                            && !column.generated
                            && cast_type(&column.native_type).is_some()
                    })
                    .map(native_column)
                    .ok_or_else(|| Kind::Invalid.into())
            })
            .collect::<Result<Vec<_>>>()?;
        let keys = relation
            .primary_key
            .iter()
            .map(|name| {
                mapped_columns
                    .iter()
                    .position(|column| column == name)
                    .ok_or_else(|| Kind::Invalid.into())
            })
            .collect::<Result<Vec<_>>>()?;
        let names = columns
            .iter()
            .map(|column| identifier(&column.name))
            .collect::<Vec<_>>()
            .join(", ");
        let casts = columns
            .iter()
            .map(|column| format!("CAST(? AS {})", column.native_type))
            .collect::<Vec<_>>()
            .join(", ");
        let predicate = keys
            .iter()
            .map(|&index| {
                let column = &columns[index];
                format!(
                    "{} = CAST(? AS {})",
                    identifier(&column.name),
                    column.native_type
                )
            })
            .collect::<Vec<_>>()
            .join(" AND ");
        Ok(Self {
            columns,
            names,
            casts,
            keys,
            predicate,
        })
    }

    fn lookup(&self, from: &str) -> String {
        format!(
            "SELECT {} FROM {from} WHERE {} LIMIT 2",
            self.names, self.predicate
        )
    }

    fn exists_lookup(&self, from: &str) -> String {
        format!("SELECT '1' FROM {from} WHERE {} LIMIT 2", self.predicate)
    }

    fn exists(engine: &Engine, sql: &str, keys: &[Value]) -> Result<bool> {
        let (rows, limited) = engine.bound_strings(sql, keys, 1, 2, 1024)?;
        if limited || rows.len() > 1 {
            return Err(Kind::Stale.into());
        }
        Ok(rows.len() == 1)
    }

    fn key(&self, row: &Row) -> Row {
        self.keys.iter().map(|&index| row[index].clone()).collect()
    }

    fn verify<'a>(
        &self,
        engine: &Engine,
        from: &str,
        rows: impl Iterator<Item = &'a Row>,
    ) -> Result<u64> {
        let query = self.lookup(from);
        let mut matched = 0;
        for row in rows {
            let keys = self.key(row);
            let current = preview::movement_lookup(engine, &query, self.columns.clone(), &keys)?;
            if current.as_ref().is_some_and(|current| {
                current
                    .iter()
                    .zip(row)
                    .all(|(left, right)| equal(left, right))
            }) {
                matched += 1;
            }
        }
        Ok(matched)
    }
}

fn equal(left: &Value, right: &Value) -> bool {
    if left == right {
        return true;
    }
    match (left, right) {
        (Value::Float(a), Value::Float(b)) => a
            .parse::<f64>()
            .ok()
            .zip(b.parse::<f64>().ok())
            .is_some_and(|(a, b)| a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan()),
        (Value::Decimal(a), Value::Decimal(b)) => {
            let canonical = |text: &str| {
                if text.contains('.') {
                    text.trim_end_matches('0').trim_end_matches('.').to_owned()
                } else {
                    text.to_owned()
                }
            };
            canonical(a) == canonical(b)
        }
        (Value::Temporal(a), Value::Temporal(b)) => temporal(a) == temporal(b),
        _ => false,
    }
}

/// Where the clock starts, for finding an offset after it.
fn clock(text: &str) -> Option<usize> {
    text.find(':')
}

/// One spelling for a temporal value: `T` between date and time, no trailing
/// fraction zeros, `Z` for a zero UTC offset and no trailing zero offset parts.
fn temporal(text: &str) -> String {
    let mut text = match text.split_once(' ') {
        Some((day, time)) if time.starts_with(|c: char| c.is_ascii_digit()) => {
            format!("{day}T{time}")
        }
        _ => text.to_owned(),
    };
    if let Some(start) = clock(&text)
        && let Some(at) = text[start..].find(['+', '-', 'Z']).map(|i| start + i)
    {
        let parts = text[at + 1..].split(':').collect::<Vec<_>>();
        let zero = |part: &str| !part.is_empty() && part.bytes().all(|b| b == b'0');
        if text[at..].starts_with('Z') || parts.iter().all(|part| zero(part)) {
            text.replace_range(at.., "Z");
        } else {
            let kept = parts.len()
                - parts
                    .iter()
                    .skip(1)
                    .rev()
                    .take_while(|part| zero(part))
                    .count();
            let offset = format!("{}{}", &text[at..=at], parts[..kept].join(":"));
            text.replace_range(at.., &offset);
        }
    }
    if let Some(dot) = text.find('.') {
        let end = text[dot + 1..]
            .find(|c: char| !c.is_ascii_digit())
            .map_or(text.len(), |i| dot + 1 + i);
        let kept = text[dot + 1..end].trim_end_matches('0').len();
        let cut = if kept == 0 { dot } else { dot + 1 + kept };
        text.replace_range(cut..end, "");
    }
    text
}

/// A TIMESTAMPTZ written from text without an offset would take the host's
/// time zone. Transfers only write instants that state their offset.
fn states_offset(text: &str) -> bool {
    matches!(text, "infinity" | "-infinity")
        || clock(text).is_some_and(|start| text[start..].contains(['+', '-', 'Z']))
}

fn offsets_stated(columns: &[super::Column], row: &[Value]) -> bool {
    columns.iter().zip(row).all(|(column, value)| match value {
        Value::Temporal(text) if column.native_type == "TIMESTAMP WITH TIME ZONE" => {
            states_offset(text)
        }
        _ => true,
    })
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    /// On macOS the DuckDB writer changes the process working directory to
    /// open its file and requires a private file, directory and WAL. The app
    /// runs it in its own process with a private umask, so a writer test runs
    /// alone in a child process the same way. A test that sets the host time
    /// zone also runs in a child process. Returns whether the caller should run
    /// the test body.
    fn writer_process(test: &str, database: &std::path::Path, zone: Option<&str>) -> bool {
        if cfg!(not(target_os = "macos")) && zone.is_none() {
            return true;
        }
        use std::{fs, os::unix::fs::PermissionsExt};
        fs::set_permissions(database, fs::Permissions::from_mode(0o600)).unwrap();
        let directory = database.parent().unwrap();
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        if std::env::var_os("DS_DUCK_WRITER_TEST").is_some() {
            // As in the app's writer process, the adjacent WAL is created private.
            unsafe { libc::umask(0o077) };
            return true;
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                &format!("movement::tests::{test}"),
                "--test-threads=1",
            ])
            .env("DS_DUCK_WRITER_TEST", "1");
        if let Some(zone) = zone {
            child.env("TZ", zone);
        }
        let output = child.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    #[test]
    fn duckdb_transfer_reports_native_cell_and_encoded_row_limits() {
        let fixture = tempfile::tempdir().unwrap();
        let database = fixture.path().join("source.duckdb");
        let parquet = fixture.path().join("source.parquet");
        let private = fixture.path().join("private");
        let engine = Engine::open_mode(Some(database.to_str().unwrap()), true).unwrap();
        engine.execute(
            "CREATE TABLE wide AS SELECT repeat('x', 800000) AS a, repeat('y', 800000) AS b, repeat('z', 800000) AS c;"
        ).unwrap();
        drop(engine);
        let engine = Engine::open(None).unwrap();
        engine.execute("LOAD parquet").unwrap();
        engine
            .execute(&format!(
                "COPY (SELECT from_hex(repeat('A5', 524289)) AS payload) TO {} (FORMAT PARQUET)",
                literal(parquet.to_str().unwrap())
            ))
            .unwrap();
        drop(engine);
        let report = |path: &std::path::Path, kind, table| {
            let source = Selection::capture(path, &private, kind)
                .unwrap()
                .open()
                .unwrap();
            let table = source
                .movement_inspect(&DiagramObjectRef::new("main", table))
                .unwrap()
                .unwrap();
            source
                .movement_stream_with_limits(&table, |_| -> std::result::Result<(), StreamError> {
                    panic!("an oversized source row reached the receiver");
                })
                .unwrap_err()
        };
        assert!(matches!(
            report(&database, SourceKind::Database, "wide"),
            StreamError::RowBytes(2_097_152)
        ));
        assert!(matches!(
            report(&parquet, SourceKind::Parquet, "parquet"),
            StreamError::Cell { column, bytes: 524_288 } if column == "payload"
        ));
    }

    #[test]
    fn duckdb_movement_accepts_binary_text_with_uuid_and_rejects_declared_key_collation() {
        use MovementRowDisposition::{Inserted, Skipped};
        let fixture = tempfile::tempdir().unwrap();
        let database = fixture.path().join("destination.duckdb");
        let engine = Engine::open_mode(Some(database.to_str().unwrap()), true).unwrap();
        engine.execute("CREATE TABLE binary_codes(code VARCHAR, id UUID, note VARCHAR, PRIMARY KEY(code,id));
                        CREATE TABLE collated_codes(code VARCHAR COLLATE NOCASE PRIMARY KEY);").unwrap();
        drop(engine);
        if !writer_process(
            "duckdb_movement_accepts_binary_text_with_uuid_and_rejects_declared_key_collation",
            &database,
            None,
        ) {
            return;
        }
        let selected = Selection::capture(
            &database,
            &fixture.path().join("private"),
            SourceKind::Database,
        )
        .unwrap();
        let reader = selected.open().unwrap();
        let relation = reader
            .movement_inspect(&DiagramObjectRef::new("main", "binary_codes"))
            .unwrap()
            .unwrap();
        let collated = reader
            .movement_inspect(&DiagramObjectRef::new("main", "collated_codes"))
            .unwrap()
            .unwrap();
        assert!(relation.supports_text_match());
        assert!(!collated.supports_text_match());
        reader.close();
        let row = |code: &str| {
            vec![
                Value::Text(code.into()),
                Value::Uuid("f81d4fae-7dec-11d0-a765-00a0c91e6bf6".into()),
                Value::Text("payload".into()),
            ]
        };
        let batch = Batch {
            relation,
            columns: vec!["code".into(), "id".into(), "note".into()],
            rows: vec![row("Case"), row("case"), row("case ")],
        };
        let writer = selected.open_writer().unwrap();
        let (_, first) = writer
            .movement_write_keyed(&batch, MovementWriteMode::InsertMissing)
            .unwrap();
        let (_, repeated) = writer
            .movement_write_keyed(&batch, MovementWriteMode::InsertMissing)
            .unwrap();
        assert_eq!(first, [Inserted; 3]);
        assert_eq!(repeated, [Skipped; 3]);
        writer.close();
        assert_eq!(
            selected
                .open_verifier()
                .unwrap()
                .movement_verify(&batch)
                .unwrap(),
            3
        );
    }

    #[test]
    fn duckdb_movement_copies_parquet_into_a_pinned_table_and_verifies_from_a_fresh_handle() {
        let fixture = tempfile::tempdir().unwrap();
        let database = fixture.path().join("destination.duckdb");
        let parquet = fixture.path().join("source.parquet");
        let private = fixture.path().join("private");
        let engine = Engine::open_mode(Some(database.to_str().unwrap()), true).unwrap();
        engine.execute("CREATE TABLE sample(id BIGINT PRIMARY KEY, amount DECIMAL(24,6), note VARCHAR, payload BLOB);
                        CREATE INDEX sample_note ON sample(note);").unwrap();
        drop(engine);
        if !writer_process(
            "duckdb_movement_copies_parquet_into_a_pinned_table_and_verifies_from_a_fresh_handle",
            &database,
            None,
        ) {
            return;
        }
        let engine = Engine::open(None).unwrap();
        engine.execute("LOAD parquet").unwrap();
        engine
            .execute(&format!(
                "COPY (
            SELECT 9007199254740993::BIGINT + i AS id,(-12.345678)::DECIMAL(24,6) AS amount,
            'λ'::VARCHAR AS note,from_hex('00FF') AS payload FROM range(70) AS ids(i)
        ) TO {} (FORMAT PARQUET)",
                literal(parquet.to_str().unwrap())
            ))
            .unwrap();
        drop(engine);
        let source = Selection::capture(&parquet, &private, SourceKind::Parquet)
            .unwrap()
            .open()
            .unwrap();
        let objects = source.movement_list(None).unwrap();
        let from = source
            .movement_inspect(&objects.objects[0])
            .unwrap()
            .unwrap();
        let mut rows = Vec::new();
        source
            .movement_stream(&from, |row| {
                rows.push(row);
                Ok(())
            })
            .unwrap();
        assert_eq!(
            rows[0],
            [
                Value::Int64("9007199254740993".into()),
                Value::Decimal("-12.345678".into()),
                Value::Text("λ".into()),
                Value::Bytes(vec![0, 255])
            ]
        );
        assert_eq!(rows.len(), 70);
        let selected = Selection::capture(&database, &private, SourceKind::Database).unwrap();
        let inspect = selected.open().unwrap();
        let target = inspect
            .movement_inspect(&DiagramObjectRef::new("main", "sample"))
            .unwrap()
            .unwrap();
        let schema = inspect.movement_schema(&target).unwrap();
        assert_eq!(schema.indexes[0].columns, [("note".into(), false)]);
        assert!(schema.issues.is_empty(), "{:?}", schema.issues);
        inspect.close();
        let batch = Batch {
            relation: target,
            columns: vec![
                "id".into(),
                "amount".into(),
                "note".into(),
                "payload".into(),
            ],
            rows,
        };
        let writer = selected.open_writer().unwrap();
        assert!(matches!(
            writer.movement_append(&batch).unwrap(),
            Outcome::Committed
        ));
        assert!(writer.movement_append(&batch).is_err());
        assert!(matches!(writer.movement_apply_schema(&[
            "CREATE TABLE \"main\".\"copied_schema\" (\"id\" BIGINT PRIMARY KEY, \"note\" VARCHAR)".into(),
            "CREATE INDEX \"copied_note\" ON \"main\".\"copied_schema\" (\"note\")".into(),
        ]).unwrap(),Outcome::Committed));
        writer.close();
        let readback = selected.open_verifier().unwrap();
        assert_eq!(readback.movement_verify(&batch).unwrap(), 70);
        let observed = readback
            .movement_observe(
                &batch.relation,
                &batch.columns,
                &[
                    vec![batch.rows[0][0].clone()],
                    vec![Value::Int64("0".into())],
                ],
            )
            .unwrap();
        assert_eq!(observed, [Some(batch.rows[0].clone()), None]);
        let mut reread = Vec::new();
        readback
            .movement_stream(&batch.relation, |row| {
                reread.push(row);
                Ok(())
            })
            .unwrap();
        reread.sort_by_key(|row| match &row[0] {
            Value::Int64(id) => id.parse::<i64>().unwrap(),
            _ => panic!("expected exact primary key"),
        });
        assert_eq!(reread, batch.rows);
        let migrated = readback
            .movement_inspect(&DiagramObjectRef::new("main", "copied_schema"))
            .unwrap()
            .unwrap();
        assert_eq!(
            readback.movement_schema(&migrated).unwrap().indexes[0].name,
            "copied_note"
        );
    }

    #[test]
    fn duckdb_movement_reads_timestamptz_in_utc_whatever_the_host_zone() {
        let fixture = tempfile::tempdir().unwrap();
        let database = fixture.path().join("instants.duckdb");
        let engine = Engine::open_mode(Some(database.to_str().unwrap()), true).unwrap();
        engine
            .execute(
                "CREATE TABLE instants(id BIGINT PRIMARY KEY, instant TIMESTAMPTZ);
                 INSERT INTO instants VALUES (1, '1850-01-01 12:00:00.25Z'),
                   (2, '2024-07-01 12:00:00-05:00'), (3, 'infinity');",
            )
            .unwrap();
        drop(engine);
        // A historical offset of this zone is not a whole number of minutes.
        if !writer_process(
            "duckdb_movement_reads_timestamptz_in_utc_whatever_the_host_zone",
            &database,
            Some("America/Cancun"),
        ) {
            return;
        }
        let zone = Engine::open(None)
            .unwrap()
            .strings("SELECT current_setting('TimeZone')::VARCHAR", 1, 1, 128)
            .unwrap()
            .0;
        assert_eq!(zone, [[Some("America/Cancun".to_owned())]]);
        let source = Selection::capture(
            &database,
            &fixture.path().join("private"),
            SourceKind::Database,
        )
        .unwrap()
        .open()
        .unwrap();
        let relation = source
            .movement_inspect(&DiagramObjectRef::new("main", "instants"))
            .unwrap()
            .unwrap();
        let mut read = Vec::new();
        source
            .movement_stream(&relation, |row| {
                read.push(row[1].clone());
                Ok(())
            })
            .unwrap();
        let temporal = |text: &str| Value::Temporal(text.into());
        assert_eq!(
            read,
            [
                temporal("1850-01-01 12:00:00.25Z"),
                temporal("2024-07-01 17:00:00Z"),
                temporal("infinity"),
            ]
        );
        let observed = source
            .movement_observe(
                &relation,
                &["id".into(), "instant".into()],
                &[vec![Value::Int64("1".into())]],
            )
            .unwrap();
        assert_eq!(
            observed,
            [Some(vec![Value::Int64("1".into()), read[0].clone()])]
        );
    }

    #[test]
    fn temporal_text_compares_by_value() {
        for (left, right) in [
            ("2024-01-01T12:00:00.000000", "2024-01-01 12:00:00"),
            ("2024-01-01T12:00:00.250000Z", "2024-01-01 12:00:00.25+00"),
            ("2024-01-01T12:00:00+00:00", "2024-01-01 12:00:00Z"),
            ("12:00:00.000000", "12:00:00"),
            ("12:00:00+02:00", "12:00:00+02"),
            ("12:00:00+05:30", "12:00:00+05:30"),
            ("infinity", "infinity"),
        ] {
            assert!(
                equal(
                    &Value::Temporal(left.into()),
                    &Value::Temporal(right.into())
                ),
                "{left} {right}"
            );
        }
        for (left, right) in [
            ("2024-01-01T12:00:00.000001", "2024-01-01 12:00:00"),
            ("2024-01-01T12:00:00Z", "2024-01-01 12:00:00"),
            ("2024-01-01T12:00:00Z", "2024-01-01 07:00:00-05"),
            ("12:00:00+02", "12:00:00+05:30"),
            ("2024-01-01", "2024-01-02"),
        ] {
            assert!(
                !equal(
                    &Value::Temporal(left.into()),
                    &Value::Temporal(right.into())
                ),
                "{left} {right}"
            );
        }
        assert!(states_offset("2024-01-01T12:00:00Z"));
        assert!(states_offset("2024-01-01 12:00:00-05:00"));
        assert!(states_offset("infinity"));
        assert!(!states_offset("2024-01-01T12:00:00"));
        assert!(!states_offset("2024-01-01"));
    }

    #[test]
    fn duckdb_movement_writes_and_reads_postgres_temporal_text_in_utc() {
        let fixture = tempfile::tempdir().unwrap();
        let database = fixture.path().join("temporal.duckdb");
        let engine = Engine::open_mode(Some(database.to_str().unwrap()), true).unwrap();
        engine
            .execute(
                "CREATE TABLE moments(id BIGINT PRIMARY KEY, local_at TIMESTAMP, instant TIMESTAMPTZ, clock TIME, day DATE)",
            )
            .unwrap();
        drop(engine);
        // A historical offset of this zone is not a whole number of minutes.
        if !writer_process(
            "duckdb_movement_writes_and_reads_postgres_temporal_text_in_utc",
            &database,
            Some("America/Cancun"),
        ) {
            return;
        }
        let zone = Engine::open(None)
            .unwrap()
            .strings("SELECT current_setting('TimeZone')::VARCHAR", 1, 1, 128)
            .unwrap()
            .0;
        assert_eq!(zone, [[Some("America/Cancun".to_owned())]]);
        let selected = Selection::capture(
            &database,
            &fixture.path().join("private"),
            SourceKind::Database,
        )
        .unwrap();
        let reader = selected.open().unwrap();
        let relation = reader
            .movement_inspect(&DiagramObjectRef::new("main", "moments"))
            .unwrap()
            .unwrap();
        reader.close();
        let temporal = |text: &str| Value::Temporal(text.into());
        // PostgreSQL's transfer text for timestamp, timestamptz, time and date.
        let row = |id: &str, at: &str, instant: &str, clock: &str, day: &str| {
            vec![
                Value::Int64(id.into()),
                temporal(at),
                temporal(instant),
                temporal(clock),
                temporal(day),
            ]
        };
        let mut batch = Batch {
            relation,
            columns: ["id", "local_at", "instant", "clock", "day"]
                .map(String::from)
                .to_vec(),
            rows: vec![
                row(
                    "1",
                    "2024-01-01T12:00:00.000000",
                    "2024-01-01T12:00:00.000000Z",
                    "12:00:00.000000",
                    "2024-01-01",
                ),
                row(
                    "2",
                    "1850-01-01T12:00:00.250000",
                    "1850-01-01T12:00:00.250000Z",
                    "23:59:59.999999",
                    "1850-01-01",
                ),
            ],
        };
        let writer = selected.open_writer().unwrap();
        assert!(matches!(
            writer.movement_append(&batch).unwrap(),
            Outcome::Committed
        ));
        // An instant without an offset would take the host's time zone.
        let rows = std::mem::replace(
            &mut batch.rows,
            vec![row(
                "3",
                "2024-01-02T00:00:00",
                "2024-01-02T00:00:00",
                "00:00:00",
                "2024-01-02",
            )],
        );
        assert_eq!(
            writer.movement_append(&batch).err().unwrap().kind,
            Kind::Invalid
        );
        batch.rows = rows;
        writer.close();
        let verifier = selected.open_verifier().unwrap();
        assert_eq!(verifier.movement_verify(&batch).unwrap(), 2);
        let mut read = Vec::new();
        verifier
            .movement_stream(&batch.relation, |row| {
                read.push(row);
                Ok(())
            })
            .unwrap();
        assert_eq!(read[0][2], temporal("2024-01-01 12:00:00Z"));
        assert_eq!(read[1][2], temporal("1850-01-01 12:00:00.25Z"));
        assert_eq!(read[1][1], temporal("1850-01-01 12:00:00.25"));
        let observed = verifier
            .movement_observe(
                &batch.relation,
                &batch.columns,
                &[vec![Value::Int64("2".into())]],
            )
            .unwrap();
        assert_eq!(observed, [Some(read[1].clone())]);
    }
}
