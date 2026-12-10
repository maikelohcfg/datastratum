use super::{Error, Session, check_schema_size, column, live_diagram, object};
use crate::{
    Access,
    editor::{rebuild_body, schema_has_clause},
    platform::Id,
};
use datastratum_core::{
    DiagramChange, DiagramEngine, DiagramPage, DiagramReferentialAction, DiagramSchemaError,
    DiagramSchemaOutcome, DiagramSchemaOutcomeKind as Outcome, DiagramSchemaPlan,
    DiagramSchemaState, compile_diagram_change, validate_diagram_change,
};
use rusqlite::{Connection, ffi, types::ValueRef};
use sha2::{Digest, Sha256};
use std::{
    fmt,
    time::{Duration, Instant},
};

const WORK_TIME: Duration = Duration::from_secs(8);
const WORK_STEPS: usize = 20_000;
const MAX_HASH_ROWS: u64 = 250_000;
const MAX_HASH_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug)]
pub enum DiagramRebuildError {
    Catalog(Error),
    Unsupported(&'static str),
}

impl fmt::Display for DiagramRebuildError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Catalog(error) => error.fmt(formatter),
            Self::Unsupported(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for DiagramRebuildError {}
impl From<Error> for DiagramRebuildError {
    fn from(error: Error) -> Self {
        Self::Catalog(error)
    }
}
impl From<rusqlite::Error> for DiagramRebuildError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Catalog(error.into())
    }
}

fn digest_field(hash: &mut Sha256, field: &[u8]) {
    hash.update(field.len().to_le_bytes());
    hash.update(field);
}

fn inspect(db: &Connection, id: Id, change: &DiagramChange) -> Result<DiagramSchemaState, Error> {
    check_schema_size(db)?;
    let schema_version: i32 = db.query_row("PRAGMA main.schema_version", [], |row| row.get(0))?;
    let mut hash = Sha256::new();
    hash.update(id.bytes());
    hash.update(schema_version.to_le_bytes());
    let mut query = db.prepare(
        "SELECT type,name,tbl_name,rootpage,sql FROM main.sqlite_schema
        ORDER BY type COLLATE BINARY,name COLLATE BINARY",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        for i in [0, 1, 2, 4] {
            match row.get_ref(i)? {
                ValueRef::Text(text) => {
                    hash.update([1]);
                    digest_field(&mut hash, text);
                }
                ValueRef::Null if i == 4 => hash.update([0]),
                _ => return Err(Error::Unavailable(None)),
            }
        }
        hash.update(row.get::<_, i64>(3)?.to_le_bytes());
    }
    let mut objects = Vec::new();
    let mut relationships = Vec::new();
    for table in change.tables() {
        let ordinary = db.prepare("SELECT 1 FROM temp.pragma_table_list
            WHERE schema='main' AND type='table' AND name=?1 COLLATE BINARY AND lower(name) NOT GLOB 'sqlite_*'")?
            .exists([&table.name])?;
        if table.schema != "main" || !ordinary {
            continue;
        }
        let page = DiagramPage {
            exact: Some(table.clone()),
            ..Default::default()
        };
        let diagram = live_diagram::read(db, String::from("main"), &page)?;
        objects.extend(
            diagram
                .objects
                .into_iter()
                .filter(|object| object.schema == table.schema && object.name == table.name),
        );
        relationships.extend(
            diagram
                .relationships
                .into_iter()
                .filter(|relationship| relationship.source == *table),
        );
    }
    if let DiagramChange::AddForeignKey {
        table,
        name,
        target,
        pairs,
        on_update,
        on_delete,
    } = change
        && objects
            .iter()
            .any(|object| object.schema == table.schema && object.name == table.name)
        && named_foreign_key(db, change)?
        && let Some(edge) = relationships.iter_mut().find(|edge| {
            edge.source == *table
                && edge.target.as_ref() == Some(target)
                && edge.on_update.as_deref() == Some(action(*on_update))
                && edge.on_delete.as_deref() == Some(action(*on_delete))
                && edge.pairs.len() == pairs.len()
                && edge.pairs.iter().zip(pairs).all(|(native, supplied)| {
                    native.source.as_ref() == Some(&supplied.source)
                        && native.target.as_ref() == Some(&supplied.target)
                })
        })
    {
        // SQLite's PRAGMA returns a numeric key id. Recover this review's
        // native name from the bounded, tokenized table definition.
        edge.name.clone_from(name);
    }
    Ok(DiagramSchemaState {
        fingerprint: format!("{:x}", hash.finalize()),
        objects,
        relationships,
    })
}

fn state_error(error: DiagramSchemaError) -> Error {
    match error {
        DiagramSchemaError::Drifted => Error::SchemaChanged,
        DiagramSchemaError::Invalid | DiagramSchemaError::Unsupported => Error::Unavailable(None),
    }
}

fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn action(kind: DiagramReferentialAction) -> &'static str {
    use DiagramReferentialAction::*;
    match kind {
        NoAction => "NO ACTION",
        Restrict => "RESTRICT",
        Cascade => "CASCADE",
        SetNull => "SET NULL",
        SetDefault => "SET DEFAULT",
    }
}

fn foreign_key_clause(change: &DiagramChange) -> Option<String> {
    let DiagramChange::AddForeignKey {
        name,
        target,
        pairs,
        on_update,
        on_delete,
        ..
    } = change
    else {
        return None;
    };
    if name.len() > 256
        || target.name.len() > 4096
        || pairs.len() > 16
        || pairs
            .iter()
            .any(|pair| pair.source.len() > 4096 || pair.target.len() > 4096)
    {
        return None;
    }
    let source_columns = pairs
        .iter()
        .map(|pair| quote(&pair.source))
        .collect::<Vec<_>>()
        .join(", ");
    let target_columns = pairs
        .iter()
        .map(|pair| quote(&pair.target))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "CONSTRAINT {} FOREIGN KEY ({source_columns}) REFERENCES {} ({target_columns}) ON UPDATE {} ON DELETE {}",
        quote(name),
        quote(&target.name),
        action(*on_update),
        action(*on_delete)
    ))
}

fn named_foreign_key(db: &Connection, change: &DiagramChange) -> Result<bool, Error> {
    let Some(clause) = foreign_key_clause(change) else {
        return Ok(false);
    };
    let definition: String = db.query_row(
        "SELECT sql FROM main.sqlite_schema WHERE type='table' AND name=?1 COLLATE BINARY",
        [&change.table().name],
        |row| row.get(0),
    )?;
    Ok(schema_has_clause(&definition, &clause))
}

struct Rebuild {
    sql: Vec<String>,
    source: String,
    stage: String,
    columns: String,
    order: String,
    source_name: String,
    dependents: [u8; 32],
}

fn surrounding_schema(db: &Connection, source: &str) -> Result<[u8; 32], Error> {
    check_schema_size(db)?;
    let mut statement = db.prepare(
        "SELECT type,name,tbl_name,sql FROM main.sqlite_schema
        WHERE NOT(type='table' AND name=?1 COLLATE BINARY) AND sql IS NOT NULL
        ORDER BY type COLLATE BINARY,name COLLATE BINARY",
    )?;
    let mut rows = statement.query([source])?;
    let mut hash = Sha256::new();
    while let Some(row) = rows.next()? {
        for column in 0..4 {
            let ValueRef::Text(bytes) = row.get_ref(column)? else {
                return Err(Error::Unavailable(None));
            };
            digest_field(&mut hash, bytes);
        }
    }
    Ok(hash.finalize().into())
}

fn prepare_rebuild(
    db: &Connection,
    change: &DiagramChange,
    state: &DiagramSchemaState,
) -> Result<Rebuild, DiagramRebuildError> {
    let DiagramChange::AddForeignKey { table, name, .. } = change else {
        return Err(DiagramRebuildError::Unsupported(
            "Only SQLite foreign key additions use a table rebuild.",
        ));
    };
    validate_diagram_change(DiagramEngine::Sqlite, change, state).map_err(state_error)?;
    let info = db.query_row(
        "SELECT name,type,ncol,wr,strict FROM temp.pragma_table_list
        WHERE schema='main' AND type='table' AND name=?1 COLLATE BINARY",
        [&table.name],
        |row| {
            let mut bytes = 4096;
            object(row, &mut bytes).map_err(|_| rusqlite::Error::InvalidQuery)
        },
    )?;
    let definition: String = db.query_row(
        "SELECT sql FROM main.sqlite_schema
        WHERE type='table' AND name=?1 COLLATE BINARY",
        [&table.name],
        |row| row.get(0),
    )?;
    let (body, suffix) =
        rebuild_body(&definition, name).map_err(DiagramRebuildError::Unsupported)?;
    let mut column_query = db.prepare(
        "SELECT cid,name,type,\"notnull\",pk,hidden
        FROM temp.pragma_table_xinfo(?1,'main') ORDER BY cid",
    )?;
    let mut rows = column_query.query([&table.name])?;
    let mut fields = Vec::new();
    let mut text = 64 * 1024;
    while let Some(row) = rows.next()? {
        let field = column(row, &mut text)?;
        if field.kind != super::ColumnKind::Ordinary {
            return Err(DiagramRebuildError::Unsupported(
                "Rebuilding this table cannot preserve hidden or generated column values.",
            ));
        }
        if fields.len() >= 128 {
            return Err(Error::Limit.into());
        }
        fields.push(field);
    }
    if fields.is_empty() || fields.len() as u32 != info.column_count {
        return Err(Error::SchemaChanged.into());
    }
    let mut pk: Vec<_> = fields
        .iter()
        .filter(|field| field.pk_position > 0)
        .collect();
    pk.sort_by_key(|field| field.pk_position);
    let mut projection = fields
        .iter()
        .map(|field| quote(&field.name))
        .collect::<Vec<_>>();
    let order = if info.without_rowid {
        if pk.is_empty() {
            return Err(Error::SchemaChanged.into());
        }
        pk.iter()
            .map(|field| quote(&field.name))
            .collect::<Vec<_>>()
            .join(", ")
    } else if let [field] = pk.as_slice()
        && field.declared_type.eq_ignore_ascii_case("INTEGER")
        && !db
            .prepare("SELECT 1 FROM temp.pragma_index_list(?1,'main') WHERE origin='pk' LIMIT 1")?
            .exists([&table.name])?
    {
        quote(&field.name)
    } else {
        let alias = ["rowid", "_rowid_", "oid"]
            .into_iter()
            .find(|name| {
                !fields
                    .iter()
                    .any(|field| field.name.eq_ignore_ascii_case(name))
            })
            .ok_or(DiagramRebuildError::Unsupported("All SQLite rowid aliases are shadowed by columns. Existing row identifiers cannot be copied."))?;
        let alias = quote(alias);
        projection.insert(0, alias.clone());
        alias
    };
    let shadow = format!("__datastratum_rebuild_{}", &state.fingerprint[..16]);
    if db
        .prepare("SELECT 1 FROM main.sqlite_schema WHERE name=?1 COLLATE NOCASE")?
        .exists([&shadow])?
    {
        return Err(Error::SchemaChanged.into());
    }
    let source = format!("main.{}", quote(&table.name));
    let stage = format!("main.{}", quote(&shadow));
    let columns = projection.join(", ");
    let clause = foreign_key_clause(change).ok_or(DiagramRebuildError::Unsupported(
        "The SQLite foreign key definition is too large.",
    ))?;
    let mut sql = vec![
        format!("CREATE TABLE {stage} {body}\n, {clause}\n{suffix}"),
        format!("INSERT INTO {stage} ({columns}) SELECT {columns} FROM {source}"),
        format!("DROP TABLE {source}"),
        format!("ALTER TABLE {stage} RENAME TO {}", quote(&table.name)),
    ];
    let dependents = db
        .prepare(
            "SELECT sql FROM main.sqlite_schema WHERE type IN ('index','trigger') AND tbl_name=?1 COLLATE BINARY
        AND sql IS NOT NULL ORDER BY type COLLATE BINARY,name COLLATE BINARY",
        )?
        .query_map([&table.name], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if dependents.len() > 32 || dependents.iter().map(String::len).sum::<usize>() > 256 * 1024 {
        return Err(Error::Limit.into());
    }
    sql.extend(dependents);
    sql.push(format!(
        "PRAGMA main.foreign_key_check({})",
        quote(&table.name)
    ));
    Ok(Rebuild {
        sql,
        source,
        stage,
        columns,
        order,
        source_name: table.name.clone(),
        dependents: surrounding_schema(db, &table.name)?,
    })
}

fn fingerprint_rows(
    db: &Connection,
    table: &str,
    columns: &str,
    order: &str,
) -> Result<[u8; 32], Error> {
    let mut query = db.prepare(&format!("SELECT {columns} FROM {table} ORDER BY {order}"))?;
    let columns = query.column_count();
    let mut rows = query.query([])?;
    let mut budget = MAX_HASH_BYTES;
    let mut count = 0;
    let mut hash = Sha256::new();
    while let Some(row) = rows.next()? {
        count += 1;
        if count > MAX_HASH_ROWS {
            return Err(Error::Limit);
        }
        for column in 0..columns {
            match row.get_ref(column)? {
                ValueRef::Null => hash.update([0]),
                ValueRef::Integer(n) => {
                    hash.update([1]);
                    hash.update(n.to_le_bytes());
                }
                ValueRef::Real(n) => {
                    hash.update([2]);
                    hash.update(n.to_bits().to_le_bytes());
                }
                ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
                    budget = budget.checked_sub(bytes.len()).ok_or(Error::Limit)?;
                    hash.update([if matches!(row.get_ref(column)?, ValueRef::Text(_)) {
                        3
                    } else {
                        4
                    }]);
                    digest_field(&mut hash, bytes);
                }
            }
        }
    }
    hash.update(count.to_le_bytes());
    Ok(hash.finalize().into())
}

impl Rebuild {
    fn run(&self, db: &Connection) -> Result<(), Error> {
        let before = fingerprint_rows(db, &self.source, &self.columns, &self.order)?;
        db.execute(&self.sql[0], [])?;
        db.execute(&self.sql[1], [])?;
        let copied = fingerprint_rows(db, &self.stage, &self.columns, &self.order)?;
        if before != copied {
            return Err(Error::Unavailable(None));
        }
        let (check, statements) = self.sql[2..].split_last().ok_or(Error::Unavailable(None))?;
        for sql in statements {
            db.execute(sql, [])?;
        }
        if surrounding_schema(db, &self.source_name)? != self.dependents {
            return Err(Error::SchemaChanged);
        }
        if db.prepare(check)?.exists([])? {
            return Err(Error::Unavailable(Some(ffi::SQLITE_CONSTRAINT_FOREIGNKEY)));
        }
        let committed_shape = fingerprint_rows(db, &self.source, &self.columns, &self.order)?;
        if before != committed_shape {
            return Err(Error::Unavailable(None));
        }
        Ok(())
    }
}

impl Session {
    pub fn read_diagram_schema(
        &mut self,
        change: &DiagramChange,
    ) -> Result<DiagramSchemaState, Error> {
        let id = self.id;
        self.catalog_read(None, |db, _| inspect(db, id, change))
    }

    pub fn prepare_diagram_rebuild(
        &mut self,
        change: &DiagramChange,
        expected_fingerprint: &str,
    ) -> Result<Vec<String>, DiagramRebuildError> {
        let id = self.id;
        self.catalog_read(None, |db, _| {
            let state = inspect(db, id, change)?;
            if state.fingerprint != expected_fingerprint {
                return Err(Error::SchemaChanged);
            }
            Ok(prepare_rebuild(db, change, &state).map(|plan| plan.sql))
        })?
    }

    pub fn apply_diagram_schema(&mut self, plan: &DiagramSchemaPlan) -> DiagramSchemaOutcome {
        if self.access != Access::ReadWrite {
            return DiagramSchemaOutcome::new(
                Outcome::Failed,
                "The SQLite file is open read-only.",
            );
        }
        if self.status().is_err() {
            return DiagramSchemaOutcome::new(
                Outcome::Drifted,
                "The selected SQLite file changed.",
            );
        }
        let mut writer = match Self::admit(self.loc.clone(), self.id, self.access) {
            Ok(writer) => writer,
            Err(_) => {
                return DiagramSchemaOutcome::new(
                    Outcome::Drifted,
                    "The selected SQLite file could not be revalidated.",
                );
            }
        };
        let outcome = run_apply(&mut writer, plan);
        if outcome.state != Outcome::Applied {
            return outcome;
        }
        let observed = Self::admit(self.loc.clone(), self.id, Access::ReadOnly)
            .map_err(Error::File)
            .and_then(|mut fresh| {
                fresh.catalog_read(None, |db, _| verify_effect(db, &plan.change))
            });
        let message = match observed {
            Ok(true) => "SQLite committed the change and a fresh session verified the schema.",
            Ok(false) => {
                "SQLite confirmed the commit. The fresh schema observation differs from the reviewed change."
            }
            Err(_) => "SQLite confirmed the commit. A fresh session could not verify the schema.",
        };
        DiagramSchemaOutcome::new(Outcome::Applied, message)
    }
}

fn verify_effect(db: &Connection, change: &DiagramChange) -> Result<bool, Error> {
    let table = &change.table().name;
    match change {
        DiagramChange::RenameTable { name, .. } => {
            let mut statement = db.prepare("SELECT 1 FROM temp.pragma_table_list
                WHERE schema='main' AND type='table' AND name=?1 COLLATE BINARY")?;
            Ok(statement.exists([name])? && !statement.exists([table])?)
        }
        DiagramChange::RenameColumn { column, name, .. } => {
            let mut statement = db.prepare("SELECT 1 FROM temp.pragma_table_xinfo(?1,'main')
                WHERE name=?2 COLLATE BINARY")?;
            Ok(statement.exists([table, name])? && !statement.exists([table, column])?)
        }
        DiagramChange::AddColumn { column, nullable, .. } => Ok(db.prepare(
            "SELECT 1 FROM temp.pragma_table_xinfo(?1,'main') WHERE name=?2 COLLATE BINARY AND \"notnull\"=?3",
        )?.exists(rusqlite::params![table, column, !nullable])?),
        DiagramChange::AddForeignKey { target, pairs, on_update, on_delete, .. } => {
            if !named_foreign_key(db, change)? {
                return Ok(false);
            }
            let mut query = db.prepare("SELECT id,seq,\"from\",\"to\" FROM temp.pragma_foreign_key_list(?1,'main')
                WHERE \"table\"=?2 COLLATE NOCASE AND on_update=?3 AND on_delete=?4 ORDER BY id,seq")?;
            let mut rows = query.query(rusqlite::params![table, target.name, action(*on_update), action(*on_delete)])?;
            let mut current = None;
            let mut seen = 0;
            let mut matches = true;
            while let Some(row) = rows.next()? {
                let id: u32 = row.get(0)?;
                if current != Some(id) {
                    if matches && seen == pairs.len() { return Ok(true); }
                    matches = true;
                    seen = 0;
                    current = Some(id);
                }
                let sequence: u32 = row.get(1)?;
                let source: Option<String> = row.get(2)?;
                let target: Option<String> = row.get(3)?;
                matches &= pairs.get(sequence as usize).is_some_and(|pair|
                    source.as_deref() == Some(pair.source.as_str()) && target.as_deref() == Some(pair.target.as_str())
                );
                seen += 1;
            }
            Ok(matches && seen == pairs.len())
        }
        DiagramChange::DropForeignKey { .. } | DiagramChange::ReplaceForeignKey { .. } => Ok(false),
    }
}

fn run_apply(writer: &mut Session, plan: &DiagramSchemaPlan) -> DiagramSchemaOutcome {
    let db = &mut writer.db;
    let rebuild = matches!(plan.change, DiagramChange::AddForeignKey { .. });
    let begin = (|| -> Result<(), Error> {
        db.busy_timeout(Duration::from_millis(750))?;
        if rebuild {
            // Restore the original name without SQLite rewriting definitions
            // that refer to it while the original table is briefly absent.
            db.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA legacy_alter_table=ON")?;
        }
        let started = Instant::now();
        let mut calls = 0;
        db.progress_handler(
            1000,
            Some(move || {
                calls += 1;
                calls > WORK_STEPS || started.elapsed() >= WORK_TIME
            }),
        )?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        Ok(())
    })();
    if let Err(error) = begin {
        return DiagramSchemaOutcome::new(Outcome::Failed, error.to_string());
    }
    let db = &writer.db;
    let applied = (|| -> Result<(), Error> {
        writer.status().map_err(|_| Error::SchemaChanged)?;
        let state = inspect(db, writer.id, &plan.change)?;
        if state.fingerprint != plan.baseline {
            return Err(Error::SchemaChanged);
        }
        if rebuild {
            let actual =
                prepare_rebuild(db, &plan.change, &state).map_err(|error| match error {
                    DiagramRebuildError::Catalog(error) => error,
                    DiagramRebuildError::Unsupported(_) => Error::SchemaChanged,
                })?;
            if actual.sql != plan.sql {
                return Err(Error::SchemaChanged);
            }
            actual.run(db)?;
        } else {
            let actual = compile_diagram_change(DiagramEngine::Sqlite, &plan.change, &state)
                .map_err(state_error)?;
            if actual != plan.sql {
                return Err(Error::SchemaChanged);
            }
            for sql in actual {
                db.execute(&sql, [])?;
            }
        }
        if !verify_effect(db, &plan.change)? {
            return Err(Error::SchemaChanged);
        }
        writer.status().map_err(|_| Error::SchemaChanged)?;
        Ok(())
    })();
    let _ = writer.db.progress_handler(0, None::<fn() -> bool>);
    let db = &writer.db;
    if let Err(error) = applied {
        if !db.is_autocommit() && db.execute_batch("ROLLBACK").is_err() {
            return DiagramSchemaOutcome::new(
                Outcome::OutcomeUnknown,
                "SQLite could not confirm rollback of the schema change.",
            );
        }
        return DiagramSchemaOutcome::new(
            if error == Error::SchemaChanged {
                Outcome::Drifted
            } else {
                Outcome::Failed
            },
            if error == Error::Unavailable(Some(ffi::SQLITE_CONSTRAINT_FOREIGNKEY)) {
                String::from(
                    "A row violates the proposed foreign key. SQLite rolled back the rebuild.",
                )
            } else {
                error.to_string()
            },
        );
    }
    match db.execute_batch("COMMIT") {
        Ok(()) if writer.status().is_ok() => {
            DiagramSchemaOutcome::new(Outcome::Applied, "SQLite committed the schema change.")
        }
        Ok(()) => DiagramSchemaOutcome::new(
            Outcome::OutcomeUnknown,
            "SQLite committed, but the selected file changed. Verify the schema before retrying.",
        ),
        Err(error) => {
            let rollback = !db.is_autocommit() && db.execute_batch("ROLLBACK").is_ok();
            let code = error.sqlite_error().map(|error| error.extended_code & 255);
            if rollback
                && matches!(
                    code,
                    Some(ffi::SQLITE_BUSY | ffi::SQLITE_LOCKED | ffi::SQLITE_CONSTRAINT)
                )
            {
                DiagramSchemaOutcome::new(Outcome::Failed, Error::from(error).to_string())
            } else {
                DiagramSchemaOutcome::new(
                    Outcome::OutcomeUnknown,
                    "SQLite could not confirm the commit outcome. Verify the schema before retrying.",
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Intent, Selection};
    use datastratum_core::{DiagramColumnType, DiagramObjectRef, DiagramSchemaPair};
    use tempfile::tempdir;

    #[test]
    fn diagram_schema_rebuild_preserves_rows_constraints_indexes_and_file_identity() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("fixture.sqlite");
        let independent = Connection::open(&path).unwrap();
        independent.execute_batch(r#"
            CREATE TABLE parent(id INTEGER PRIMARY KEY);
            INSERT INTO parent VALUES (1);
            CREATE TABLE "child table" (
                child_key INTEGER UNIQUE NOT NULL,
                parent_id INTEGER,
                "tag) --" TEXT DEFAULT 'a,b' CHECK(length("tag) --") < 32),
                payload BLOB
            ) STRICT;
            CREATE INDEX child_label ON "child table"("tag) --");
            CREATE TABLE grandchild(reference INTEGER REFERENCES "child table"(child_key) ON DELETE CASCADE);
            CREATE VIEW child_view AS SELECT child_key,parent_id FROM "child table";
            CREATE TABLE child_events(child_key INTEGER);
            CREATE TRIGGER child_payload AFTER UPDATE OF payload ON "child table"
                BEGIN INSERT INTO child_events VALUES (NEW.child_key); END;
            CREATE TABLE sequence_child(id INTEGER PRIMARY KEY AUTOINCREMENT,parent_id INTEGER);
            INSERT INTO "child table" (rowid,child_key,parent_id,payload) VALUES (7,10,1,x'00FF'), (19,20,99,x'0102');
            INSERT INTO grandchild VALUES (20);
        "#).unwrap();
        let open = |access| {
            Selection::capture(&path, &temp.path().join("state"), Intent::Open)
                .unwrap()
                .open(access)
                .unwrap()
        };
        let mut session = open(Access::ReadWrite);
        let table = DiagramObjectRef::new("main", "child table");
        let change = DiagramChange::AddForeignKey {
            table: table.clone(),
            name: "child parent".into(),
            target: DiagramObjectRef::new("main", "parent"),
            pairs: vec![DiagramSchemaPair {
                source: "parent_id".into(),
                target: "id".into(),
            }],
            on_update: DiagramReferentialAction::Cascade,
            on_delete: DiagramReferentialAction::Restrict,
        };
        let state = session.read_diagram_schema(&change).unwrap();
        let auto = DiagramChange::AddForeignKey {
            table: DiagramObjectRef::new("main", "sequence_child"),
            name: "sequence parent".into(),
            target: DiagramObjectRef::new("main", "parent"),
            pairs: vec![DiagramSchemaPair {
                source: "parent_id".into(),
                target: "id".into(),
            }],
            on_update: DiagramReferentialAction::NoAction,
            on_delete: DiagramReferentialAction::NoAction,
        };
        let auto_state = session.read_diagram_schema(&auto).unwrap();
        assert!(
            session
                .prepare_diagram_rebuild(&auto, &auto_state.fingerprint)
                .unwrap_err()
                .to_string()
                .contains("sequence high-water mark")
        );
        let sql = session
            .prepare_diagram_rebuild(&change, &state.fingerprint)
            .unwrap();
        assert!(sql[0].contains("\"tag) --\" TEXT DEFAULT 'a,b'"));
        assert!(
            sql.iter()
                .any(|statement| statement.starts_with("CREATE INDEX child_label"))
        );
        let plan = DiagramSchemaPlan {
            change,
            sql,
            baseline: state.fingerprint,
        };
        let rejected = session.apply_diagram_schema(&plan);
        assert_eq!(rejected.state, Outcome::Failed, "{}", rejected.message);
        let count: u32 = independent
            .query_row(
                "SELECT count(*) FROM pragma_foreign_key_list('child table')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        independent
            .execute(
                r#"UPDATE "child table" SET parent_id=NULL WHERE rowid=19"#,
                [],
            )
            .unwrap();
        let mut changed_sql = plan.clone();
        changed_sql.sql[1].push_str(" LIMIT 1");
        assert_eq!(
            session.apply_diagram_schema(&changed_sql).state,
            Outcome::Drifted
        );
        let applied = session.apply_diagram_schema(&plan);
        assert_eq!(applied.state, Outcome::Applied, "{}", applied.message);
        let current = session.read_diagram_schema(&plan.change).unwrap();
        assert!(
            current
                .relationships
                .iter()
                .any(|key| key.name == "child parent")
        );
        assert_eq!(session.apply_diagram_schema(&plan).state, Outcome::Drifted);
        let evidence = open(Access::ReadOnly)
            .db
            .prepare(
                r#"
            SELECT rowid,parent_id,"tag) --",hex(payload) FROM main."child table" ORDER BY rowid
        "#,
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, Option<u32>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            evidence,
            [
                (7, Some(1), "a,b".into(), "00FF".into()),
                (19, None, "a,b".into(), "0102".into())
            ]
        );
        independent.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        assert!(
            independent
                .execute(
                    r#"INSERT INTO "child table" (child_key,parent_id) VALUES (30,99)"#,
                    []
                )
                .is_err()
        );
        assert!(
            independent
                .prepare("SELECT 1 FROM sqlite_schema WHERE name='child_label'")
                .unwrap()
                .exists([])
                .unwrap()
        );
        assert_eq!(
            independent
                .query_row("SELECT count(*) FROM child_events", [], |row| row
                    .get::<_, u32>(0))
                .unwrap(),
            0
        );
        independent
            .execute(
                r#"UPDATE "child table" SET payload=x'05' WHERE child_key=10"#,
                [],
            )
            .unwrap();
        assert_eq!(
            independent
                .query_row("SELECT child_key FROM child_events", [], |row| row
                    .get::<_, u32>(0))
                .unwrap(),
            10
        );
        independent
            .execute("UPDATE parent SET id=2 WHERE id=1", [])
            .unwrap();
        assert_eq!(
            independent
                .query_row(
                    "SELECT parent_id FROM child_view WHERE child_key=10",
                    [],
                    |row| row.get::<_, u32>(0)
                )
                .unwrap(),
            2
        );
        independent
            .execute(r#"DELETE FROM "child table" WHERE child_key=20"#, [])
            .unwrap();
        assert_eq!(
            independent
                .query_row("SELECT count(*) FROM grandchild", [], |row| row
                    .get::<_, u32>(0))
                .unwrap(),
            0
        );

        let add = DiagramChange::AddColumn {
            table: table.clone(),
            column: "notes".into(),
            native_type: DiagramColumnType::Text,
            nullable: true,
        };
        let state = session.read_diagram_schema(&add).unwrap();
        let sql = compile_diagram_change(DiagramEngine::Sqlite, &add, &state).unwrap();
        let add = DiagramSchemaPlan {
            change: add,
            sql,
            baseline: state.fingerprint,
        };
        assert_eq!(
            open(Access::ReadOnly).apply_diagram_schema(&add).state,
            Outcome::Failed
        );
        assert_eq!(session.apply_diagram_schema(&add).state, Outcome::Applied);
        let rename = DiagramChange::RenameTable {
            table,
            name: "linked child".into(),
        };
        let state = session.read_diagram_schema(&rename).unwrap();
        let sql = compile_diagram_change(DiagramEngine::Sqlite, &rename, &state).unwrap();
        let plan = DiagramSchemaPlan {
            change: rename,
            sql,
            baseline: state.fingerprint,
        };
        independent
            .execute_batch("CREATE TABLE unrelated(value)")
            .unwrap();
        assert_eq!(session.apply_diagram_schema(&plan).state, Outcome::Drifted);
    }
}
