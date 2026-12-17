//! Pinned SQLite reads and atomic, independently observable transfer writes.
mod blobs;

use super::{Access, Location, Session, catalog, platform::Id, table::Error as TableError};
use datastratum_core::{
    DiagramObjectRef, DiagramReferentialAction, MovementObjects, MovementRowDisposition,
    MovementWriteMode, Row, Value,
};
use rusqlite::{
    Connection,
    config::DbConfig,
    limits::Limit,
    params_from_iter,
    types::{Value as Binding, ValueRef},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

const LIMIT: usize = 256;
const NAME_BYTES: usize = 4096;
const METADATA_BYTES: usize = 512 * 1024;
const ROW_BYTES: usize = 1024 * 1024;

type Result<T> = std::result::Result<T, String>;

#[derive(Debug)]
pub enum StreamError {
    Native(String),
    Cell { column: String, bytes: usize },
    RowBytes(usize),
}

impl From<String> for StreamError {
    fn from(reason: String) -> Self {
        Self::Native(reason)
    }
}

impl From<StreamError> for String {
    fn from(error: StreamError) -> Self {
        match error {
            StreamError::Native(reason) => reason,
            StreamError::Cell { column, bytes } => {
                format!("SQLite column {column:?} exceeds the {bytes}-byte transfer value limit.")
            }
            StreamError::RowBytes(bytes) => format!(
                "A SQLite row exceeds the {bytes}-byte decoded transfer row limit. Prepare a narrower table or use smaller values."
            ),
        }
    }
}

#[derive(Clone)]
pub struct Movement {
    loc: Arc<Location>,
    id: Id,
    access: Access,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub generated: bool,
    pub default: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relation {
    pub object: DiagramObjectRef,
    pub physical_identity: String,
    pub revision: String,
    pub setup_revision: String,
    pub columns: Vec<Column>,
    pub primary_key: Vec<String>,
    pub unique_keys: Vec<Vec<String>>,
    pub write_blocker: Option<String>,
    /// Foreign keys whose ON UPDATE action rewrites the referencing rows.
    pub update_references: Vec<UpdateReference>,
    pub definition: String,
    primary_collations: Vec<String>,
    unique_collations: BTreeMap<Vec<String>, Vec<String>>,
}

/// A foreign key with ON UPDATE CASCADE, SET NULL or SET DEFAULT in `table`
/// that references `columns` of the inspected table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateReference {
    pub table: String,
    pub id: i64,
    pub action: String,
    pub columns: Vec<String>,
}

const UPDATE_REFERENCE_ROWS: usize = 1024;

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
    pub on_update: DiagramReferentialAction,
    pub on_delete: DiagramReferentialAction,
}

pub struct Schema {
    pub indexes: Vec<Index>,
    pub foreign_keys: Vec<ForeignKey>,
    pub issues: Vec<String>,
}

pub enum Outcome {
    Committed,
    Unknown {
        message: String,
        observed_before_commit: bool,
    },
}

impl Relation {
    /// Upsert and Update-only assign every column outside the match key. Refuse
    /// an assignment that a foreign-key update action would carry into another table.
    pub fn update_blocker(
        &self,
        mode: MovementWriteMode,
        match_columns: &[String],
        columns: &[String],
    ) -> Option<String> {
        if !matches!(
            mode,
            MovementWriteMode::Upsert | MovementWriteMode::UpdateOnly
        ) {
            return None;
        }
        // A referenced generated column, or one this relation does not list,
        // can change when any assigned column changes.
        let derived = |name: &String| {
            self.columns
                .iter()
                .find(|column| &column.name == name)
                .is_none_or(|column| column.generated)
        };
        columns
            .iter()
            .filter(|name| !match_columns.contains(name))
            .find_map(|name| {
                self.update_references.iter().find_map(|reference| {
                    if reference.columns.contains(name) {
                        Some(format!(
                            "Updating SQLite column {name:?} would change rows in table {:?} through its foreign key (ON UPDATE {}).",
                            reference.table, reference.action
                        ))
                    } else {
                        reference.columns.iter().find(|column| derived(column)).map(|generated| format!(
                            "Updating SQLite column {name:?} could change the generated column {generated:?} and through it rows in table {:?} (ON UPDATE {}).",
                            reference.table, reference.action
                        ))
                    }
                })
            })
    }
}

impl Session {
    pub fn movement(&self) -> Result<Movement> {
        self.status().map_err(|error| error.to_string())?;
        Ok(Movement {
            loc: self.loc.clone(),
            id: self.id,
            access: self.access,
        })
    }
}

fn error(error: rusqlite::Error) -> String {
    TableError::from(error).to_string()
}

/// Read every table's foreign keys that reference `table` with an update action
/// other than NO ACTION or RESTRICT. A missing parent column names the primary key.
fn update_references(
    db: &Connection,
    table: &str,
    columns: &[Column],
    primary_key: &[(usize, usize)],
) -> Result<Vec<UpdateReference>> {
    let mut query = db
        .prepare(
            "SELECT s.name,f.id,f.on_update,f.seq,f.\"to\" FROM main.sqlite_schema AS s
             JOIN temp.pragma_foreign_key_list(s.name,'main') AS f
             WHERE s.type='table' AND f.\"table\"=?1 COLLATE NOCASE
               AND upper(f.on_update) NOT IN ('NO ACTION','RESTRICT')
             ORDER BY s.name,f.id,f.seq LIMIT ?2",
        )
        .map_err(error)?;
    let mut rows = query
        .query(rusqlite::params![table, UPDATE_REFERENCE_ROWS as i64 + 1])
        .map_err(error)?;
    let mut references: Vec<UpdateReference> = Vec::new();
    let mut count = 0;
    while let Some(row) = rows.next().map_err(error)? {
        count += 1;
        if count > UPDATE_REFERENCE_ROWS {
            return Err(table_metadata_limit());
        }
        let child: String = row.get(0).map_err(error)?;
        let id: i64 = row.get(1).map_err(error)?;
        let action: String = row.get(2).map_err(error)?;
        let seq = row.get::<_, u32>(3).map_err(error)? as usize;
        let to: Option<String> = row.get(4).map_err(error)?;
        // Without a resolvable parent column, treat every column as referenced.
        let referenced = match to {
            Some(to) => vec![
                columns
                    .iter()
                    .find(|column| column.name.eq_ignore_ascii_case(&to))
                    .map_or(to, |column| column.name.clone()),
            ],
            None => match primary_key.get(seq) {
                Some(&(_, index)) => vec![columns[index].name.clone()],
                None => columns.iter().map(|column| column.name.clone()).collect(),
            },
        };
        match references.last_mut() {
            Some(last) if last.table == child && last.id == id => last.columns.extend(referenced),
            _ => references.push(UpdateReference {
                table: child,
                id,
                action: action.to_ascii_uppercase(),
                columns: referenced,
            }),
        }
    }
    Ok(references)
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn names(columns: &[String]) -> String {
    columns
        .iter()
        .map(|name| quote(name))
        .collect::<Vec<_>>()
        .join(", ")
}

fn valid(object: &DiagramObjectRef) -> bool {
    object.schema == "main"
        && !object.name.is_empty()
        && object.name.len() <= NAME_BYTES
        && !object.name.contains('\0')
}

const CHANGED: &str = "The selected SQLite table definition changed before the operation.";
const TOO_WIDE: &str = "The SQLite table exceeds the data movement metadata budget.";

impl Movement {
    pub fn file_identity(&self) -> [u8; 24] {
        self.id.bytes()
    }

    pub fn check(&self) -> Result<()> {
        self.loc
            .verify(crate::Intent::Open)
            .map_err(|error| error.to_string())?;
        if super::platform::at_path(&self.loc.target)
            .map_err(|error| error.to_string())?
            .id
            != self.id
        {
            return Err("The selected SQLite file has changed.".into());
        }
        Ok(())
    }

    fn open(&self, write: bool) -> Result<Session> {
        self.check()?;
        if write && self.access != Access::ReadWrite {
            return Err("The SQLite file was opened read-only.".into());
        }
        let access = if write {
            Access::ReadWrite
        } else {
            Access::ReadOnly
        };
        let mut session =
            Session::admit(self.loc.clone(), self.id, access).map_err(|error| error.to_string())?;
        let db = &mut session.db;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
            .map_err(error)?;
        db.busy_timeout(Duration::from_millis(150)).map_err(error)?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY")
            .map_err(error)?;
        for (limit, value) in [
            (Limit::SQLITE_LIMIT_LENGTH, 8 * 1024 * 1024),
            (Limit::SQLITE_LIMIT_SQL_LENGTH, 512 * 1024),
            (Limit::SQLITE_LIMIT_VDBE_OP, 200_000),
            (Limit::SQLITE_LIMIT_SCHEMA, 2049),
        ] {
            db.set_limit(limit, value).map_err(error)?;
        }
        let started = Instant::now();
        db.progress_handler(
            1000,
            Some(move || started.elapsed() >= Duration::from_secs(600)),
        )
        .map_err(error)?;
        let encoding: String = db
            .query_row("PRAGMA main.encoding", [], |row| row.get(0))
            .map_err(error)?;
        if encoding != "UTF-8" {
            return Err("SQLite data movement requires a UTF-8 database.".into());
        }
        Ok(session)
    }

    fn snapshot<T, E: From<String>>(
        &self,
        operation: impl FnOnce(&Connection) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let mut session = self.open(false)?;
        session.db.execute_batch("BEGIN").map_err(error)?;
        let result = operation(&session.db);
        session
            .db
            .progress_handler(0, None::<fn() -> bool>)
            .map_err(error)?;
        session.db.execute_batch("ROLLBACK").map_err(error)?;
        self.check()?;
        result
    }

    pub fn list(&self, after: Option<&DiagramObjectRef>) -> Result<MovementObjects> {
        if after.is_some_and(|object| !valid(object)) {
            return Err("Invalid SQLite table cursor.".into());
        }
        self.snapshot(|db| {
            catalog::check_schema_size(db).map_err(|error| error.to_string())?;
            let mut statement = db
                .prepare(
                    "SELECT name FROM temp.pragma_table_list
                 WHERE schema='main' AND type='table' AND name NOT GLOB 'sqlite_*'
                   AND name COLLATE BINARY > ?1 ORDER BY name COLLATE BINARY LIMIT 101",
                )
                .map_err(error)?;
            let mut rows = statement
                .query([after.map_or("", |object| object.name.as_str())])
                .map_err(error)?;
            let mut objects = Vec::new();
            let mut bytes = 0;
            while let Some(row) = rows.next().map_err(error)? {
                let object = DiagramObjectRef {
                    schema: "main".into(),
                    name: row.get(0).map_err(error)?,
                };
                if !valid(&object) {
                    return Err(TOO_WIDE.into());
                }
                bytes += object.name.len();
                if objects.len() == 100 || bytes > METADATA_BYTES {
                    return Ok(MovementObjects {
                        next_after: objects.last().cloned(),
                        objects,
                    });
                }
                objects.push(object);
            }
            Ok(MovementObjects {
                objects,
                next_after: None,
            })
        })
    }

    pub fn inspect(&self, object: &DiagramObjectRef) -> Result<Option<Relation>> {
        self.snapshot(|db| self.inspect_in(db, object))
    }

    fn inspect_in(&self, db: &Connection, object: &DiagramObjectRef) -> Result<Option<Relation>> {
        if !valid(object) {
            return Err("Select an ordinary table in the main SQLite database.".into());
        }
        catalog::check_schema_size(db).map_err(|error| error.to_string())?;
        let mut table = db.prepare(
            "SELECT t.ncol,t.wr,t.strict,s.rootpage,s.sql
             FROM temp.pragma_table_list AS t JOIN main.sqlite_schema AS s ON s.name=t.name COLLATE BINARY
             WHERE t.schema='main' AND t.type='table' AND t.name=?1 COLLATE BINARY
               AND t.name NOT GLOB 'sqlite_*' AND s.type='table'"
        ).map_err(error)?;
        let mut records = table.query([&object.name]).map_err(error)?;
        let Some(record) = records.next().map_err(error)? else {
            return Ok(None);
        };
        let width = record.get::<_, u32>(0).map_err(error)? as usize;
        let without_rowid: bool = record.get(1).map_err(error)?;
        let strict: bool = record.get(2).map_err(error)?;
        let root: i64 = record.get(3).map_err(error)?;
        let definition: String = record.get(4).map_err(error)?;
        if width > LIMIT {
            return Err(format!(
                "This SQLite table has {width} columns. Prepare a source table with at most {LIMIT} columns for transfer."
            ));
        }
        if width == 0 {
            return Err(CHANGED.into());
        }
        if definition.len() > METADATA_BYTES {
            return Err(table_metadata_limit());
        }
        let schema_version: i32 = db
            .query_row("PRAGMA main.schema_version", [], |row| row.get(0))
            .map_err(error)?;
        let mut columns = Vec::with_capacity(width);
        let mut keys = Vec::new();
        let mut query = db.prepare(
            "SELECT name,type,\"notnull\",pk,hidden,dflt_value FROM temp.pragma_table_xinfo(?1,'main') ORDER BY cid"
        ).map_err(error)?;
        let mut rows = query.query([&object.name]).map_err(error)?;
        let mut bytes = definition.len();
        while let Some(row) = rows.next().map_err(error)? {
            let name: String = row.get(0).map_err(error)?;
            let native_type: String = row.get(1).map_err(error)?;
            let non_null: bool = row.get(2).map_err(error)?;
            let pk = row.get::<_, u32>(3).map_err(error)? as usize;
            let generated: u32 = row.get(4).map_err(error)?;
            let default: Option<String> = row.get(5).map_err(error)?;
            bytes += name.len() + native_type.len() + default.as_ref().map_or(0, String::len);
            if bytes > METADATA_BYTES {
                return Err(table_metadata_limit());
            }
            if name.len() > NAME_BYTES {
                return Err(format!(
                    "A SQLite column name exceeds the {NAME_BYTES}-byte metadata limit. Prepare a table with shorter column names for transfer."
                ));
            }
            if columns.len() >= width || name.contains('\0') {
                return Err(CHANGED.into());
            }
            if pk > 0 {
                keys.push((pk, columns.len()));
            }
            columns.push(Column {
                name,
                native_type,
                nullable: !non_null,
                generated: generated != 0,
                default,
            });
        }
        if columns.len() != width {
            return Err(CHANGED.into());
        }
        let native_index = db
            .prepare("SELECT 1 FROM temp.pragma_index_list(?1,'main') WHERE origin='pk'")
            .map_err(error)?
            .exists([&object.name])
            .map_err(error)?;
        let rowid_alias = !without_rowid
            && !native_index
            && keys.len() == 1
            && columns[keys[0].1]
                .native_type
                .eq_ignore_ascii_case("INTEGER");
        if rowid_alias || without_rowid || strict {
            for &(_, index) in &keys {
                columns[index].nullable = false;
            }
        }
        keys.sort_unstable();
        let update_references = update_references(db, &object.name, &columns, &keys)?;
        let mut primary_key = if keys.len() <= 16
            && keys
                .iter()
                .enumerate()
                .all(|(ordinal, &(pk, index))| pk == ordinal + 1 && !columns[index].nullable)
        {
            keys.iter()
                .map(|&(_, index)| columns[index].name.clone())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut primary_collations = Vec::new();
        if rowid_alias {
            primary_collations.push("BINARY".into());
        } else if !primary_key.is_empty() {
            let mut index = db
                .prepare(
                    "SELECT x.name,x.coll FROM temp.pragma_index_list(?1,'main') AS i
                 JOIN temp.pragma_index_xinfo(i.name,'main') AS x ON x.key=1
                 WHERE i.origin='pk' ORDER BY x.seqno LIMIT 17",
                )
                .map_err(error)?;
            let mut entries = index.query([&object.name]).map_err(error)?;
            while let Some(row) = entries.next().map_err(error)? {
                let name: String = row.get(0).map_err(error)?;
                let collation: String = row.get(1).map_err(error)?;
                let collation = collation.to_ascii_uppercase();
                if primary_key.get(primary_collations.len()) != Some(&name)
                    || !matches!(collation.as_str(), "BINARY" | "NOCASE" | "RTRIM")
                {
                    primary_key.clear();
                    break;
                }
                primary_collations.push(collation);
            }
            if primary_key.len() != primary_collations.len() {
                primary_key.clear();
                primary_collations.clear();
            }
        }
        let triggers = db.prepare(
            "SELECT 1 FROM main.sqlite_schema WHERE type='trigger' AND tbl_name=?1 COLLATE NOCASE LIMIT 1"
        ).map_err(error)?.exists([&object.name]).map_err(error)?;
        let unique_collations = unique_keys(db, &object.name, &columns)?;
        let unique_keys = unique_collations.keys().cloned().collect();
        let blocker = if triggers {
            Some(
                "The destination SQLite table has triggers that can change the inserted rows or other tables.",
            )
        } else if crate::editor::schema_has_clause(
            &definition.to_ascii_uppercase(),
            "ON CONFLICT REPLACE",
        ) {
            Some("The destination SQLite table can replace existing rows on a conflict.")
        } else {
            None
        };
        let mut hash = Sha256::new();
        hash.update(self.id.bytes());
        hash.update(root.to_le_bytes());
        hash.update(object.name.as_bytes());
        let physical_identity = format!("sqlite:{:x}", hash.finalize_reset());
        hash.update(schema_version.to_le_bytes());
        hash.update(definition.as_bytes());
        // Tables without update actions keep the revision of earlier receipts.
        let references = if update_references.is_empty() {
            String::new()
        } else {
            format!(":{update_references:?}")
        };
        hash.update(&references);
        let revision = format!("{:x}", hash.finalize_reset());
        hash.update(definition.as_bytes());
        hash.update(format!(
            "{triggers}:{primary_collations:?}:{unique_collations:?}{references}"
        ));
        let setup_revision = format!("{:x}", hash.finalize());
        Ok(Some(Relation {
            object: object.clone(),
            physical_identity,
            revision,
            setup_revision,
            columns,
            primary_key,
            unique_keys,
            write_blocker: blocker.map(str::to_owned),
            update_references,
            definition,
            primary_collations,
            unique_collations,
        }))
    }

    fn require(&self, db: &Connection, relation: &Relation) -> Result<()> {
        if self.inspect_in(db, &relation.object)?.as_ref() == Some(relation) {
            Ok(())
        } else {
            Err(CHANGED.into())
        }
    }

    pub fn stream(&self, relation: &Relation, send: impl FnMut(Row) -> Result<()>) -> Result<()> {
        self.stream_with_limits(relation, send)
    }

    pub fn stream_with_limits<E: From<StreamError> + From<String>>(
        &self,
        relation: &Relation,
        mut send: impl FnMut(Row) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.source_rows(relation, false, |row| {
            send(decode(row, relation.columns.len())?)
        })
    }

    fn source_rows<E: From<String>>(
        &self,
        relation: &Relation,
        blobs: bool,
        mut send: impl FnMut(&rusqlite::Row<'_>) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.snapshot(|db| {
            self.require(db, relation)?;
            if blobs {
                blobs::set_native_limit(db)?;
            }
            let columns = relation
                .columns
                .iter()
                .map(|field| field.name.clone())
                .collect::<Vec<_>>();
            let mut sql = format!(
                "SELECT {} FROM main.{}",
                names(&columns),
                quote(&relation.object.name)
            );
            let keys = if relation.primary_key.is_empty() {
                relation.unique_keys.first().map_or(&[][..], Vec::as_slice)
            } else {
                relation.primary_key.as_slice()
            };
            if !keys.is_empty() {
                sql.push_str(" ORDER BY ");
                sql.push_str(&names(keys));
            }
            let mut statement = db.prepare(&sql).map_err(error)?;
            let mut rows = statement.query([]).map_err(error)?;
            while let Some(row) = rows.next().map_err(error)? {
                send(row)?;
            }
            Ok(())
        })
    }

    pub fn append(&self, relation: &Relation, columns: &[String], rows: &[Row]) -> Result<Outcome> {
        self.write_keyed(
            relation,
            &relation.primary_key,
            columns,
            rows,
            MovementWriteMode::Append,
        )
        .map(|(outcome, _)| outcome)
    }

    pub fn write_keyed(
        &self,
        relation: &Relation,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Result<(Outcome, Vec<MovementRowDisposition>)> {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{Append, InsertMissing, UpdateOnly, Upsert};
        let keys = mapped_keys(relation, match_columns, columns, rows)?;
        let destination = format!("main.{}", quote(&relation.object.name));
        let sql = format!(
            "INSERT OR ABORT INTO {destination} ({}) VALUES ({})",
            names(columns),
            vec!["?"; columns.len()].join(", ")
        );
        let predicate = predicate(relation, match_columns, columns, &keys);
        let lookup = format!("SELECT 1 FROM {destination} WHERE {predicate} LIMIT 1");
        let updates = (0..columns.len())
            .filter(|index| !keys.contains(index))
            .collect::<Vec<_>>();
        let assignments = updates
            .iter()
            .map(|&i| format!("{} = ?", quote(&columns[i])))
            .collect::<Vec<_>>()
            .join(", ");
        let mut dispositions = Vec::with_capacity(rows.len());
        let outcome = self.write(|db| {
            self.require(db, relation)?;
            if let Some(reason) = &relation.write_blocker {
                return Err(reason.clone());
            }
            if let Some(reason) = relation.update_blocker(mode, match_columns, columns) {
                return Err(reason);
            }
            let mut statement = db.prepare(&sql).map_err(error)?;
            let mut lookup = db.prepare(&lookup).map_err(error)?;
            let mut update = if matches!(mode, UpdateOnly | Upsert) && !updates.is_empty() {
                let sql =
                    format!("UPDATE OR ABORT {destination} SET {assignments} WHERE {predicate}");
                Some(db.prepare(&sql).map_err(error)?)
            } else {
                None
            };
            for row in rows {
                let key = bind_key(row, &keys)?;
                let exists =
                    mode != Append && lookup.exists(params_from_iter(&key)).map_err(error)?;
                let (changed, disposition) = match (mode, exists) {
                    (InsertMissing, true) | (UpdateOnly, false) => (1, Skipped),
                    (_, true) => match &mut update {
                        Some(update) => {
                            let mut values = updates
                                .iter()
                                .map(|&i| bind(&row[i]))
                                .collect::<Result<Vec<_>>>()?;
                            values.extend(key);
                            (
                                update.execute(params_from_iter(values)).map_err(error)?,
                                Updated,
                            )
                        }
                        None => (1, Skipped),
                    },
                    (_, false) => {
                        let values = row.iter().map(bind).collect::<Result<Vec<_>>>()?;
                        (
                            statement.execute(params_from_iter(values)).map_err(error)?,
                            Inserted,
                        )
                    }
                };
                if changed != 1 {
                    return Err("SQLite did not confirm the expected change to one row.".into());
                }
                dispositions.push(disposition);
            }
            let affected = rows
                .iter()
                .zip(&dispositions)
                .filter_map(|(row, disposition)| {
                    (*disposition != Skipped).then_some((row, *disposition == Updated))
                })
                .collect::<Vec<_>>();
            if observed(
                db,
                relation,
                columns,
                affected.iter().copied(),
                &keys,
                &predicate,
            )? != affected.len() as u64
            {
                return Err(
                    "SQLite changed at least one value during binding or insertion.".into(),
                );
            }
            Ok(())
        })?;
        Ok((outcome, dispositions))
    }

    pub fn verify(&self, relation: &Relation, columns: &[String], rows: &[Row]) -> Result<u64> {
        self.verify_rows(relation, &relation.primary_key, columns, rows, false)
    }

    pub fn verify_keyed(
        &self,
        relation: &Relation,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
    ) -> Result<u64> {
        self.verify_rows(relation, match_columns, columns, rows, true)
    }

    fn verify_rows(
        &self,
        relation: &Relation,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        equivalent_keys: bool,
    ) -> Result<u64> {
        let keys = mapped_keys(relation, match_columns, columns, rows)?;
        let predicate = predicate(relation, match_columns, columns, &keys);
        self.snapshot(|db| {
            self.require(db, relation)?;
            observed(
                db,
                relation,
                columns,
                rows.iter().map(|row| (row, equivalent_keys)),
                &keys,
                &predicate,
            )
        })
    }

    pub fn check_match_keys(
        &self,
        relation: &Relation,
        match_columns: &[String],
        mut next: impl FnMut() -> Option<Vec<Row>>,
    ) -> Result<()> {
        let collations = match_collations(relation, match_columns)
            .filter(|collations| !collations.is_empty())
            .ok_or(CHANGED)?;
        self.snapshot(|db| self.require(db, relation))?;
        // The same SQLite build supplies the destination index's built-in collations.
        let mut stage = Connection::open("").map_err(error)?;
        let fields = collations
            .iter()
            .enumerate()
            .map(|(i, collation)| format!("k{i} COLLATE {} NOT NULL", quote(collation)))
            .collect::<Vec<_>>()
            .join(", ");
        let keys = (0..collations.len())
            .map(|i| format!("k{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        stage
            .execute_batch(&format!(
                "CREATE TABLE seen ({fields}, PRIMARY KEY ({keys})) WITHOUT ROWID"
            ))
            .map_err(error)?;
        let tx = stage.transaction().map_err(error)?;
        let sql = format!(
            "INSERT INTO seen VALUES ({}) ON CONFLICT DO NOTHING",
            vec!["?"; collations.len()].join(", ")
        );
        let mut insert = tx.prepare(&sql).map_err(error)?;
        while let Some(page) = next() {
            if page.len() > LIMIT || page.iter().any(|row| row.len() != collations.len()) {
                return Err(CHANGED.into());
            }
            for row in page {
                let values = row.iter().map(bind).collect::<Result<Vec<_>>>()?;
                if insert.execute(params_from_iter(values)).map_err(error)? != 1 {
                    return Err("Two source rows have the same mapped match key under destination equality.".into());
                }
            }
        }
        self.snapshot(|db| self.require(db, relation))
    }

    pub fn observe_destination(
        &self,
        relation: &Relation,
        match_columns: &[String],
        columns: &[String],
        keys: &[Row],
        mut observe: impl FnMut(Option<Row>),
    ) -> Result<()> {
        self.observe_raw(relation, match_columns, columns, keys, false, |row| {
            observe(row.map(|row| decode(row, columns.len())).transpose()?);
            Ok(())
        })
    }

    fn observe_raw(
        &self,
        relation: &Relation,
        match_columns: &[String],
        columns: &[String],
        keys: &[Row],
        blobs: bool,
        mut observe: impl FnMut(Option<&rusqlite::Row<'_>>) -> Result<()>,
    ) -> Result<()> {
        let key_positions = mapped_keys(relation, match_columns, match_columns, keys)?;
        if columns.is_empty()
            || columns.iter().any(|name| {
                !relation
                    .columns
                    .iter()
                    .any(|column| column.name == *name && !column.generated)
            })
        {
            return Err("The approved SQLite column mapping is incomplete.".into());
        }
        self.snapshot(|db| {
            let started = Instant::now();
            let deadline = Duration::from_secs(8);
            self.require(db, relation)?;
            if blobs {
                blobs::set_native_limit(db)?;
            }
            let predicate = predicate(relation, match_columns, match_columns, &key_positions);
            let sql = format!(
                "SELECT {} FROM main.{} WHERE {predicate} LIMIT 2",
                names(columns),
                quote(&relation.object.name),
            );
            let mut statement = db.prepare(&sql).map_err(error)?;
            for key in keys {
                if started.elapsed() >= deadline {
                    return Err("The read-only SQLite destination check timed out.".into());
                }
                let mut rows = statement
                    .query(params_from_iter(bind_key(key, &key_positions)?))
                    .map_err(error)?;
                observe(rows.next().map_err(error)?)?;
                if rows.next().map_err(error)?.is_some() {
                    return Err("The approved SQLite match key returned multiple rows.".into());
                }
            }
            Ok(())
        })
    }

    pub fn verify_skipped(
        &self,
        relation: &Relation,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Result<u64> {
        let exists = match mode {
            MovementWriteMode::InsertMissing | MovementWriteMode::Upsert => true,
            MovementWriteMode::UpdateOnly => false,
            MovementWriteMode::Append => return Err("Append has no skipped rows.".into()),
        };
        let keys = mapped_keys(relation, match_columns, columns, rows)?;
        self.snapshot(|db| {
            self.require(db, relation)?;
            let sql = format!(
                "SELECT 1 FROM main.{} WHERE {} LIMIT 1",
                quote(&relation.object.name),
                predicate(relation, match_columns, columns, &keys)
            );
            let mut lookup = db.prepare(&sql).map_err(error)?;
            let mut verified = 0;
            for row in rows {
                let seen = lookup
                    .exists(params_from_iter(bind_key(row, &keys)?))
                    .map_err(error)?;
                verified += u64::from(seen == exists);
            }
            Ok(verified)
        })
    }

    pub fn schema(&self, relation: &Relation) -> Result<Schema> {
        self.snapshot(|db| {
            self.require(db, relation)?;
            let mut issues = Vec::new();
            let flags = [
                "AUTOINCREMENT", "CHECK", "COLLATE", "DEFERRABLE", "MATCH",
                "ON CONFLICT", "STRICT", "WITHOUT ROWID",
            ];
            let keywords = relation.definition.to_ascii_uppercase();
            if flags.iter().any(|flag| crate::editor::schema_has_clause(&keywords, flag)) {
                issues.push("The SQLite table contains a native constraint or storage option without an exact portable definition.".into());
            }
            if relation.columns.iter().any(|column| column.generated) {
                issues.push("The SQLite table contains generated columns.".into());
            }
            if relation.write_blocker.is_some() {
                issues.push("The SQLite table has triggered or replacing write behavior.".into());
            }
            if relation.primary_key.is_empty()
                && crate::editor::schema_has_clause(&keywords, "PRIMARY KEY")
            {
                issues.push("The SQLite primary key permits a NULL or exceeds the supported key size.".into());
            }

            let mut indexes = Vec::new();
            let mut index = db.prepare(
                "SELECT name,\"unique\",origin,partial FROM temp.pragma_index_list(?1,'main') LIMIT 129"
            ).map_err(error)?;
            let mut listed = index.query([&relation.object.name]).map_err(error)?;
            while let Some(row) = listed.next().map_err(error)? {
                let name: String = row.get(0).map_err(error)?;
                let unique: bool = row.get(1).map_err(error)?;
                let origin: String = row.get(2).map_err(error)?;
                let partial: bool = row.get(3).map_err(error)?;
                if indexes.len() >= 128 {
                    return Err(TOO_WIDE.into());
                }
                if origin == "pk" {
                    continue;
                }
                if origin != "c" || partial {
                    issues.push(format!("Index {name} uses an implicit constraint or a partial predicate."));
                    continue;
                }
                let mut fields = db.prepare(
                    "SELECT name,desc,coll FROM temp.pragma_index_xinfo(?1,'main') WHERE key=1 ORDER BY seqno LIMIT 129"
                ).map_err(error)?;
                let mut values = fields.query([&name]).map_err(error)?;
                let mut columns = Vec::new();
                let mut portable = true;
                while let Some(value) = values.next().map_err(error)? {
                    let field: Option<String> = value.get(0).map_err(error)?;
                    let descending: bool = value.get(1).map_err(error)?;
                    let collation: Option<String> = value.get(2).map_err(error)?;
                    if let Some(field) = field
                        && collation.as_deref().is_some_and(|name| name.eq_ignore_ascii_case("BINARY"))
                        && columns.len() < 128
                    {
                        columns.push((field, descending));
                    } else {
                        portable = false;
                    }
                }
                if portable {
                    indexes.push(Index {name, columns, unique});
                } else {
                    issues.push(format!("Index {name} uses an expression, collation, or width outside the portable limits."));
                }
            }

            let mut keys: BTreeMap<i32, ForeignKey> = BTreeMap::new();
            let mut query = db.prepare(
                "SELECT id,seq,\"table\",\"from\",\"to\",on_update,on_delete,\"match\"
                 FROM temp.pragma_foreign_key_list(?1,'main') ORDER BY id,seq LIMIT 257"
            ).map_err(error)?;
            let mut listed = query.query([&relation.object.name]).map_err(error)?;
            let mut count = 0;
            while let Some(row) = listed.next().map_err(error)? {
                count += 1;
                if count > LIMIT {
                    return Err(TOO_WIDE.into());
                }
                let id: i32 = row.get(0).map_err(error)?;
                let position = row.get::<_, u32>(1).map_err(error)? as usize;
                let parent: String = row.get(2).map_err(error)?;
                let column: String = row.get(3).map_err(error)?;
                let target_column: Option<String> = row.get(4).map_err(error)?;
                let update = action(&row.get::<_, String>(5).map_err(error)?)?;
                let delete = action(&row.get::<_, String>(6).map_err(error)?)?;
                let matching: String = row.get(7).map_err(error)?;
                if matching != "NONE" {
                    issues.push("A SQLite foreign key uses a native MATCH clause.".into());
                }
                let key = keys.entry(id).or_insert_with(|| ForeignKey {
                    name: format!("{}_fk_{id}", relation.object.name),
                    columns: Vec::new(),
                    target: DiagramObjectRef::new("main", &parent),
                    target_columns: Vec::new(),
                    on_update: update,
                    on_delete: delete,
                });
                key.columns.push(column);
                if let Some(target_column) = target_column {
                    key.target_columns.push(target_column);
                } else if let Some(target_column) = self.inspect_in(db, &key.target)?
                    .and_then(|parent| parent.primary_key.get(position).cloned())
                {
                    key.target_columns.push(target_column);
                } else {
                    issues.push("A SQLite foreign key does not resolve to an exact parent key.".into());
                }
            }
            Ok(Schema {indexes, foreign_keys:keys.into_values().collect(), issues})
        })
    }

    fn write(&self, operation: impl FnOnce(&Connection) -> Result<()>) -> Result<Outcome> {
        let mut session = self.open(true)?;
        let db = &mut session.db;
        db.execute_batch("BEGIN IMMEDIATE").map_err(error)?;
        let result = operation(db).and_then(|()| self.check());
        db.progress_handler(0, None::<fn() -> bool>)
            .map_err(error)?;
        if let Err(cause) = result {
            if db.is_autocommit() || db.execute_batch("ROLLBACK").is_ok() {
                return Err(cause);
            }
            return Ok(Outcome::Unknown {
                message: "SQLite did not confirm the transfer transaction rollback.".into(),
                observed_before_commit: false,
            });
        }
        match db.execute_batch("COMMIT") {
            Ok(()) if self.check().is_ok() => Ok(Outcome::Committed),
            Err(cause) if !db.is_autocommit() && db.execute_batch("ROLLBACK").is_ok() => {
                Err(error(cause))
            }
            _ => Ok(Outcome::Unknown {
                message: "SQLite did not confirm the transfer transaction outcome.".into(),
                observed_before_commit: true,
            }),
        }
    }

    pub fn apply_schema(&self, statements: &[String]) -> Result<Outcome> {
        if statements.is_empty()
            || statements.len() > 64
            || statements.iter().map(String::len).sum::<usize>() > METADATA_BYTES
        {
            return Err("The reviewed SQLite schema statements exceed the supported limit.".into());
        }
        self.write(|db| {
            for statement in statements {
                if !statement.starts_with("CREATE TABLE \"main\".")
                    && !statement.starts_with("CREATE INDEX \"main\".")
                    && !statement.starts_with("CREATE UNIQUE INDEX \"main\".")
                {
                    return Err(
                        "The reviewed SQLite statement is outside the supported schema operations."
                            .into(),
                    );
                }
                db.execute(statement, []).map_err(error)?;
            }
            Ok(())
        })
    }
}

fn action(text: &str) -> Result<DiagramReferentialAction> {
    use DiagramReferentialAction::*;
    match text {
        "NO ACTION" => Ok(NoAction),
        "RESTRICT" => Ok(Restrict),
        "CASCADE" => Ok(Cascade),
        "SET NULL" => Ok(SetNull),
        "SET DEFAULT" => Ok(SetDefault),
        _ => Err("A SQLite foreign key action is unsupported.".into()),
    }
}

fn unique_keys(
    db: &Connection,
    table: &str,
    columns: &[Column],
) -> Result<BTreeMap<Vec<String>, Vec<String>>> {
    let mut statement = db
        .prepare(
            "SELECT i.name,x.seqno,x.name,x.coll FROM temp.pragma_index_list(?1,'main') AS i
         JOIN temp.pragma_index_xinfo(i.name,'main') AS x ON x.key=1
         WHERE i.origin<>'pk' AND i.[unique]=1 AND i.partial=0 ORDER BY i.name,x.seqno LIMIT 2049",
        )
        .map_err(error)?;
    let mut rows = statement.query([table]).map_err(error)?;
    let mut indexes = BTreeMap::<String, Option<Vec<(String, String)>>>::new();
    let mut count = 0;
    while let Some(row) = rows.next().map_err(error)? {
        count += 1;
        if count > 2048 {
            return Ok(BTreeMap::new());
        }
        let name: String = row.get(0).map_err(error)?;
        let ordinal = row.get::<_, u32>(1).map_err(error)? as usize;
        let field: Option<String> = row.get(2).map_err(error)?;
        let collation = row
            .get::<_, Option<String>>(3)
            .map_err(error)?
            .map(|value| value.to_ascii_uppercase());
        let key = indexes.entry(name).or_insert_with(|| Some(Vec::new()));
        let Some(parts) = key else { continue };
        if let Some(field) = field
            && let Some(collation) = collation
            && ordinal == parts.len()
            && parts.len() < 16
            && !parts.iter().any(|(name, _)| name == &field)
            && matches!(collation.as_str(), "BINARY" | "NOCASE" | "RTRIM")
            && columns.iter().any(|column| {
                let ty = column.native_type.to_ascii_uppercase();
                column.name == field
                    && !column.nullable
                    && !column.generated
                    && ["INT", "CHAR", "CLOB", "TEXT"]
                        .iter()
                        .any(|token| ty.contains(token))
            })
        {
            parts.push((field, collation));
        } else {
            *key = None;
        }
    }
    let mut result = BTreeMap::<Vec<String>, Option<Vec<String>>>::new();
    for parts in indexes.into_values().flatten() {
        let (fields, collations) = parts.into_iter().unzip::<_, _, Vec<_>, Vec<_>>();
        result
            .entry(fields)
            .and_modify(|old| {
                if old.as_ref() != Some(&collations) {
                    *old = None;
                }
            })
            .or_insert(Some(collations));
    }
    Ok(result
        .into_iter()
        .filter_map(|(fields, collations)| Some((fields, collations?)))
        .collect())
}

fn match_collations<'a>(relation: &'a Relation, match_columns: &[String]) -> Option<&'a [String]> {
    if match_columns == relation.primary_key {
        Some(&relation.primary_collations)
    } else {
        relation
            .unique_collations
            .get(match_columns)
            .map(Vec::as_slice)
    }
}

fn mapped_keys(
    relation: &Relation,
    match_columns: &[String],
    columns: &[String],
    rows: &[Row],
) -> Result<Vec<usize>> {
    let unique = columns.iter().collect::<HashSet<_>>();
    if columns.is_empty()
        || columns.len() != unique.len()
        || rows.is_empty()
        || rows.len() > LIMIT
        || columns.iter().any(|name| {
            !relation
                .columns
                .iter()
                .any(|column| column.name == *name && !column.generated)
        })
        || rows.iter().any(|row| row.len() != columns.len())
        || match_columns.is_empty()
        || (match_columns != relation.primary_key
            && !relation.unique_keys.iter().any(|key| key == match_columns))
    {
        return Err("The approved SQLite row or column mapping is incomplete.".into());
    }
    match_columns
        .iter()
        .map(|key| {
            columns
                .iter()
                .position(|name| name == key)
                .ok_or_else(|| "Map every selected SQLite match column.".into())
        })
        .collect()
}

fn table_metadata_limit() -> String {
    format!(
        "The SQLite table definition and column metadata exceed the {} KiB transfer limit. Prepare a table with a simpler definition or fewer columns.",
        METADATA_BYTES / 1024
    )
}

fn decode(row: &rusqlite::Row<'_>, width: usize) -> std::result::Result<Row, StreamError> {
    let mut values = Vec::with_capacity(width);
    let mut bytes = 0;
    for index in 0..width {
        let raw = row.get_ref(index).map_err(error)?;
        bytes += 24
            + match raw {
                ValueRef::Blob(value) | ValueRef::Text(value) => value.len(),
                _ => 16,
            };
        if bytes > ROW_BYTES {
            return Err(StreamError::RowBytes(ROW_BYTES));
        }
        values.push(decode_value(raw));
    }
    Ok(values)
}

fn decode_value(raw: ValueRef<'_>) -> Value {
    match raw {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(value) => Value::Int64(value.to_string()),
        ValueRef::Real(value) => Value::Float(value.to_string()),
        ValueRef::Blob(value) => Value::Bytes(value.to_vec()),
        ValueRef::Text(value) => match std::str::from_utf8(value) {
            Ok(value) => Value::Text(value.into()),
            Err(_) => Value::NativeBinary(value.to_vec()),
        },
    }
}

fn bind(value: &Value) -> Result<Binding> {
    let invalid = || "A value does not have an exact SQLite storage representation.".to_owned();
    Ok(match value {
        Value::Null => Binding::Null,
        Value::Int64(value) => Binding::Integer(value.parse().map_err(|_| invalid())?),
        Value::Float(value) => Binding::Real(value.parse().map_err(|_| invalid())?),
        Value::Text(value) => Binding::Text(value.clone()),
        Value::Bytes(value) => Binding::Blob(value.clone()),
        _ => return Err(invalid()),
    })
}

fn predicate(
    relation: &Relation,
    match_columns: &[String],
    columns: &[String],
    keys: &[usize],
) -> String {
    keys.iter()
        .enumerate()
        .map(|(position, &index)| {
            let collation = &match_collations(relation, match_columns)
                .expect("key checked by mapped_keys")[position];
            format!(
                "{} COLLATE {} = ?",
                quote(&columns[index]),
                quote(collation)
            )
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn bind_key(row: &Row, keys: &[usize]) -> Result<Vec<Binding>> {
    keys.iter()
        .map(|&index| {
            if row[index] == Value::Null {
                return Err("A stable SQLite primary key cannot contain NULL.".into());
            }
            bind(&row[index])
        })
        .collect()
}

fn observed<'a>(
    db: &Connection,
    relation: &Relation,
    columns: &[String],
    expected: impl Iterator<Item = (&'a Row, bool)>,
    keys: &[usize],
    predicate: &str,
) -> Result<u64> {
    let sql = format!(
        "SELECT {} FROM main.{} WHERE {predicate} LIMIT 2",
        names(columns),
        quote(&relation.object.name),
    );
    let mut statement = db.prepare(&sql).map_err(error)?;
    let mut matched = 0;
    for (expected, equivalent_keys) in expected {
        let key = bind_key(expected, keys)?;
        let mut rows = statement.query(params_from_iter(key)).map_err(error)?;
        if let Some(row) = rows.next().map_err(error)?
            && decode(row, columns.len())?
                .iter()
                .zip(expected)
                .enumerate()
                .all(|(i, (left, right))| {
                    same_value(left, right)
                        || equivalent_keys
                            && keys.contains(&i)
                            && matches!((left, right), (Value::Text(_), Value::Text(_)))
                })
            && rows.next().map_err(error)?.is_none()
        {
            matched += 1;
        }
    }
    Ok(matched)
}

fn same_value(left: &Value, right: &Value) -> bool {
    if left == right {
        return true;
    }
    match (left, right) {
        (Value::Float(a), Value::Float(b)) => a
            .parse::<f64>()
            .ok()
            .zip(b.parse::<f64>().ok())
            .is_some_and(|(a, b)| a.to_bits() == b.to_bits()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Intent, Selection};

    #[test]
    fn sqlite_transfer_distinguishes_decoded_row_size_from_column_count() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("source.sqlite3");
        let database = Connection::open(&file).unwrap();
        database
            .execute_batch(
                "CREATE TABLE payload (id INTEGER PRIMARY KEY, first BLOB, second BLOB);
             INSERT INTO payload VALUES (1, zeroblob(530000), zeroblob(530000));",
            )
            .unwrap();
        let columns = (0..=LIMIT)
            .map(|i| format!("c{i} INT"))
            .collect::<Vec<_>>()
            .join(",");
        database
            .execute(&format!("CREATE TABLE wide ({columns})"), [])
            .unwrap();
        drop(database);
        let movement = Selection::capture(&file, &root.path().join("private"), Intent::Open)
            .unwrap()
            .open(Access::ReadOnly)
            .unwrap()
            .movement()
            .unwrap();
        let payload = movement
            .inspect(&DiagramObjectRef::new("main", "payload"))
            .unwrap()
            .unwrap();
        let read = movement.stream_with_limits(&payload, |_| Ok::<_, StreamError>(()));
        assert!(matches!(read, Err(StreamError::RowBytes(ROW_BYTES))));
        let metadata = movement
            .inspect(&DiagramObjectRef::new("main", "wide"))
            .unwrap_err();
        assert!(metadata.contains("has 257 columns"));
        assert!(metadata.contains("at most 256 columns"));
    }

    #[test]
    fn sqlite_movement_uses_a_verified_composite_unique_key_without_a_primary_key() {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{InsertMissing, UpdateOnly, Upsert};
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("alternate.db");
        Connection::open(&file)
            .unwrap()
            .execute_batch(
                "CREATE TABLE alternate (
                tenant INT NOT NULL, item INT NOT NULL, label TEXT NOT NULL UNIQUE, nullable INT,
                UNIQUE (tenant, item), UNIQUE (tenant, nullable)
            );
            CREATE UNIQUE INDEX partial_key ON alternate(item) WHERE tenant = 1;
            CREATE UNIQUE INDEX expression_key ON alternate(tenant, item + 2);
            INSERT INTO alternate VALUES (1, 1, 'original', NULL);",
            )
            .unwrap();
        let writer = Selection::capture(&file, &root.path().join("private"), Intent::Open)
            .unwrap()
            .open(Access::ReadWrite)
            .unwrap()
            .movement()
            .unwrap();
        let target = writer
            .inspect(&DiagramObjectRef::new("main", "alternate"))
            .unwrap()
            .unwrap();
        let key = vec!["tenant".to_string(), "item".to_string()];
        assert!(target.primary_key.is_empty());
        assert_eq!(target.unique_keys, [vec!["label".to_owned()], key.clone()]);
        let columns = vec![key[0].clone(), key[1].clone(), "label".to_owned()];
        let row = |item: u8, label: &str| {
            vec![
                Value::Int64("1".into()),
                Value::Int64(item.to_string()),
                Value::Text(label.into()),
            ]
        };
        let rows = [row(1, "updated"), row(2, "inserted")];
        let (outcome, effects) = writer
            .write_keyed(&target, &key, &columns, &rows, UpdateOnly)
            .unwrap();
        assert!(matches!(outcome, Outcome::Committed));
        assert_eq!(effects, [Updated, Skipped]);
        assert_eq!(
            writer
                .verify_skipped(&target, &key, &columns, &rows[1..], UpdateOnly)
                .unwrap(),
            1
        );
        let (_, effects) = writer
            .write_keyed(&target, &key, &columns, &rows, InsertMissing)
            .unwrap();
        assert_eq!(effects, [Skipped, Inserted]);
        let (_, effects) = writer
            .write_keyed(&target, &key, &columns, &rows, InsertMissing)
            .unwrap();
        assert_eq!(effects, [Skipped, Skipped]);
        let conflict = [row(1, "rolled back"), row(3, "inserted")];
        assert!(
            writer
                .write_keyed(&target, &key, &columns, &conflict, Upsert)
                .is_err()
        );
        assert_eq!(
            writer.verify_keyed(&target, &key, &columns, &rows).unwrap(),
            2
        );
    }

    #[test]
    fn sqlite_text_key_preflight_uses_the_selected_composite_index_collations() {
        use MovementRowDisposition::{Inserted, Skipped, Updated};
        use MovementWriteMode::{InsertMissing, UpdateOnly};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("codes.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE codes(
                tenant TEXT NOT NULL, code TEXT NOT NULL, payload TEXT,
                UNIQUE (tenant COLLATE RTRIM, code COLLATE NOCASE)
             );
             INSERT INTO codes VALUES ('Tenant', 'Alpha', 'existing edit');",
        )
        .unwrap();
        let writer = Selection::capture(&path, &root.path().join("private"), Intent::Open)
            .unwrap()
            .open(Access::ReadWrite)
            .unwrap()
            .movement()
            .unwrap();
        let target = writer
            .inspect(&DiagramObjectRef::new("main", "codes"))
            .unwrap()
            .unwrap();
        let key = vec!["tenant".into(), "code".into()];
        assert_eq!(target.unique_keys, vec![key.clone()]);
        let pair =
            |tenant: &str, code: &str| vec![Value::Text(tenant.into()), Value::Text(code.into())];
        let mut duplicate = [
            vec![pair("Tenant", "Alpha")],
            vec![pair("Tenant  ", "aLPHa")],
        ]
        .into_iter();
        assert!(
            writer
                .check_match_keys(&target, &key, || duplicate.next())
                .unwrap_err()
                .contains("same mapped match key")
        );
        let mut distinct = [vec![pair("Tenant", "ALPHA"), pair("tenant", "Alpha")]].into_iter();
        writer
            .check_match_keys(&target, &key, || distinct.next())
            .unwrap();

        let columns = vec![key[0].clone(), key[1].clone(), "payload".into()];
        let mapped = |tenant, code, payload: &str| {
            let mut row = pair(tenant, code);
            row.push(Value::Text(payload.into()));
            row
        };
        let rows = [
            mapped("Tenant ", "ALPHA", "source"),
            mapped("tenant", "Alpha", "new"),
        ];
        let (_, first) = writer
            .write_keyed(&target, &key, &columns, &rows, InsertMissing)
            .unwrap();
        assert_eq!(first, [Skipped, Inserted]);
        let (_, repeated) = writer
            .write_keyed(&target, &key, &columns, &rows, InsertMissing)
            .unwrap();
        assert_eq!(repeated, [Skipped, Skipped]);
        let original: (String, String) = db
            .query_row(
                "SELECT code, payload FROM codes WHERE tenant = 'Tenant'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(original, ("Alpha".into(), "existing edit".into()));
        let (_, changed) = writer
            .write_keyed(&target, &key, &columns, &rows[..1], UpdateOnly)
            .unwrap();
        assert_eq!(changed, [Updated]);
        assert_eq!(
            writer.verify_keyed(&target, &key, &columns, &rows).unwrap(),
            2
        );
        let spelling: String = db
            .query_row(
                "SELECT code FROM codes WHERE tenant = 'Tenant'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(spelling, "Alpha");
    }

    #[test]
    fn sqlite_movement_captures_native_columns_copies_and_reads_back_the_committed_image() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.db");
        let target = root.path().join("target.db");
        let private = root.path().join("private");
        let setup = |path, sql| Connection::open(path).unwrap().execute_batch(sql).unwrap();
        setup(&source, "CREATE TABLE source(id INTEGER PRIMARY KEY, name TEXT NOT NULL DEFAULT 'a''b', payload BLOB);
            CREATE INDEX source_name ON source(name);
            INSERT INTO source VALUES (9007199254740993,'λ',X'00FF'),(9007199254740994,'',NULL)");
        setup(
            &target,
            "CREATE TABLE target(id INTEGER PRIMARY KEY, name TEXT NOT NULL, payload BLOB)",
        );
        let selection =
            |path: &std::path::Path| Selection::capture(path, &private, Intent::Open).unwrap();
        let open = |path| {
            selection(path)
                .open(Access::ReadWrite)
                .unwrap()
                .movement()
                .unwrap()
        };
        let reader = open(&source);
        let writer = open(&target);
        let source = reader
            .inspect(&DiagramObjectRef::new("main", "source"))
            .unwrap()
            .unwrap();
        let schema = reader.schema(&source).unwrap();
        assert_eq!(schema.indexes[0].columns, [("name".to_owned(), false)]);
        assert!(schema.issues.is_empty(), "{:?}", schema.issues);
        let target = writer
            .inspect(&DiagramObjectRef::new("main", "target"))
            .unwrap()
            .unwrap();
        assert_ne!(source.physical_identity, target.physical_identity);
        assert_eq!(target.primary_key, ["id"]);
        let mut rows = Vec::new();
        reader
            .stream(&source, |row| {
                rows.push(row);
                Ok(())
            })
            .unwrap();
        assert_eq!(
            rows[0],
            [
                Value::Int64("9007199254740993".into()),
                Value::Text("λ".into()),
                Value::Bytes(vec![0, 255])
            ]
        );
        let columns = ["id".into(), "name".into(), "payload".into()];
        assert!(matches!(
            writer.append(&target, &columns, &rows).unwrap(),
            Outcome::Committed
        ));
        assert_eq!(writer.verify(&target, &columns, &rows).unwrap(), 2);
        let mut changed = rows.clone();
        changed[0][0] = Value::Int64("9007199254740995".into());
        assert!(writer.append(&target, &columns, &changed).is_err());
        assert_eq!(writer.verify(&target, &columns, &changed).unwrap(), 1);
        assert!(matches!(writer.apply_schema(&[
            "CREATE TABLE \"main\".\"migrated\" (\"id\" INTEGER PRIMARY KEY, \"note\" TEXT)".into(),
            "CREATE INDEX \"main\".\"migrated_note\" ON \"migrated\" (\"note\")".into(),
        ]).unwrap(),Outcome::Committed));
        let migrated = writer
            .inspect(&DiagramObjectRef::new("main", "migrated"))
            .unwrap()
            .unwrap();
        assert_eq!(
            writer.schema(&migrated).unwrap().indexes[0].name,
            "migrated_note"
        );
    }
}
