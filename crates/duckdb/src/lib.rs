//! Explicitly selected, read-only DuckDB database and single-file Parquet sources.
pub mod analytics;
pub mod data;
mod diagram_schema;
pub mod editor;
mod import;
mod lease;
pub use import::read_import_parquet;
mod engine;
mod error;
mod ffi;
mod live_diagram;
pub mod movement;
mod preview;
pub mod resources;
mod source;

pub use datastratum_core::{Column, DuckdbSourceKind as SourceKind, Value};
use engine::Engine;
use error::Result;
pub use error::{Error, Kind};
pub use lease::FileLease;
pub use source::{Contents, ReadOnlyFile};
use source::{EnginePath, Pinned};
use std::{path::Path, sync::Arc};

#[derive(Clone)]
pub struct Selection {
    file: Arc<Pinned>,
    kind: SourceKind,
}
impl Selection {
    pub fn capture(path: &Path, private_state: &Path, kind: SourceKind) -> Result<Self> {
        Ok(Self {
            file: Arc::new(Pinned::capture(path, private_state)?),
            kind,
        })
    }
    pub fn path(&self) -> &Path {
        &self.file.path
    }
    pub fn kind(&self) -> SourceKind {
        self.kind
    }
    pub fn matches_bytes(&self, expected: &[u8]) -> Result<bool> {
        self.file.matches_bytes(expected)
    }
    pub fn identity(&self) -> (u64, u128) {
        self.file.id()
    }
    pub fn status(&self) -> Result<()> {
        self.file.ready(self.kind)
    }
    pub fn verify_grant(&self) -> Result<()> {
        self.file.verify()
    }
    pub fn reserve_worker_write(&self) -> Result<FileLease> {
        if self.kind != SourceKind::Database {
            return Err(Kind::Permission.into());
        }
        FileLease::reserve(self.identity(), true)
    }
    pub fn open(&self) -> Result<Session> {
        self.open_mode(false, false)
    }
    /// Opens the named database and its adjacent WAL in the owning helper process.
    pub fn open_writer(&self) -> Result<Session> {
        self.open_mode(true, true)
    }
    /// The locked adjacent WAL is visible to a fresh read-only native session.
    pub fn open_verifier(&self) -> Result<Session> {
        self.open_mode(false, true)
    }
    fn open_mode(&self, writable: bool, sidecar_scoped: bool) -> Result<Session> {
        let lease = if self.kind == SourceKind::Database {
            Some(Arc::new(FileLease::reserve(self.identity(), writable)?))
        } else {
            None
        };
        let native_path = if sidecar_scoped {
            if self.kind != SourceKind::Database {
                return Err(Kind::Permission.into());
            }
            self.file.writer_path()?
        } else {
            self.file.engine_path(self.kind)?
        };
        let path = native_path.path.to_str().ok_or(Kind::Invalid)?;
        let data_source = match self.kind {
            SourceKind::Database => Some(path),
            SourceKind::Parquet => {
                self.file.check_parquet()?;
                None
            }
        };
        let engine = Engine::open_source(data_source, writable || data_source.is_none())?
            .with_file_lease(lease);
        let context = engine.timed(|| {
            if self.kind == SourceKind::Parquet {
                engine.restrict_to_parquet(path)?;
            }
            engine.execute("SET lock_configuration=true")?;
            let (names, _) =
                engine.strings("SELECT system.main.current_database()::VARCHAR", 1, 1, 4096)?;
            let name = names
                .into_iter()
                .flatten()
                .flatten()
                .next()
                .ok_or(Kind::Invalid)?;
            let owner = Arc::new(());
            let (tables, limited, data_tables, data_tables_limited) =
                if self.kind == SourceKind::Database {
                    let (tables, limited) = catalog(&engine, &owner, true)?;
                    let (data_tables, data_tables_limited) = catalog(&engine, &owner, false)?;
                    (tables, limited, data_tables, data_tables_limited)
                } else {
                    // Bind and inspect the selected file's real footer at admission; do not fetch rows.
                    preview::parquet_columns(&engine, path)?;
                    (Vec::new(), false, Vec::new(), false)
                };
            Ok((
                name,
                owner,
                tables,
                limited,
                data_tables,
                data_tables_limited,
            ))
        });
        if sidecar_scoped {
            self.file.verify_writer()?;
            #[cfg(target_os = "macos")]
            native_path.verify_held_directory()?;
            if !self.file.engine_entry_matches(&native_path) {
                return Err(Kind::Changed.into());
            }
        } else {
            self.status()?;
        }
        let (database, owner, tables, limited, data_tables, data_tables_limited) = context?;
        Ok(Session {
            engine,
            native_path: Arc::new(native_path),
            selection: self.clone(),
            database,
            owner,
            tables,
            data_tables,
            data_tables_limited,
            limited,
            writable,
            sidecar_scoped,
        })
    }
}
fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}
fn identifier(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
const TABLE_LIMIT: usize = 256;
#[derive(Clone, Debug)]
pub struct Table {
    pub name: String,
    pub schema: String,
    id: u64,
    schema_id: u64,
    database_id: u64,
    owner: Arc<()>,
}
fn catalog(engine: &Engine, owner: &Arc<()>, main_only: bool) -> Result<(Vec<Table>, bool)> {
    let schema = if main_only {
        " AND schema_name='main'"
    } else {
        ""
    };
    let sql=format!("SELECT CASE WHEN system.main.strlen(table_name)<=4096 THEN table_name END,
        CASE WHEN system.main.strlen(schema_name)<=4096 THEN schema_name END,table_oid::VARCHAR,schema_oid::VARCHAR,database_oid::VARCHAR
        FROM system.main.duckdb_tables()
        WHERE database_name=system.main.current_database() AND NOT internal AND NOT temporary{schema}
        ORDER BY schema_name,table_name LIMIT 257");
    let (rows, limited) = engine.strings(&sql, 5, TABLE_LIMIT, 64 * 1024)?;
    let mut tables = Vec::with_capacity(rows.len());
    for row in rows {
        let mut fields = row.into_iter();
        let name = fields.next().flatten().ok_or(Kind::Limit)?;
        let schema = fields.next().flatten().ok_or(Kind::Limit)?;
        let mut id = || {
            fields
                .next()
                .flatten()
                .ok_or(Kind::Stale)?
                .parse::<u64>()
                .map_err(|_| Kind::Stale)
        };
        tables.push(Table {
            name,
            schema,
            id: id()?,
            schema_id: id()?,
            database_id: id()?,
            owner: owner.clone(),
        });
    }
    Ok((tables, limited))
}

#[derive(Debug, Clone)]
pub struct Preview {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Value>>,
    pub limited: bool,
    /// The rows stop before a value or row larger than the display limits.
    pub oversized: bool,
}

struct ResolvedRelation<'a> {
    table: Option<&'a Table>,
    from: String,
    columns: Vec<Column>,
    limited: bool,
}

pub struct Session {
    // Close DuckDB before dropping its path alias or selected descriptor.
    engine: Engine,
    native_path: Arc<EnginePath>,
    selection: Selection,
    database: String,
    tables: Vec<Table>,
    data_tables: Vec<Table>,
    data_tables_limited: bool,
    owner: Arc<()>,
    limited: bool,
    writable: bool,
    sidecar_scoped: bool,
}
impl Session {
    pub fn path(&self) -> &Path {
        self.selection.path()
    }
    pub fn kind(&self) -> SourceKind {
        self.selection.kind
    }
    pub fn database(&self) -> &str {
        &self.database
    }
    pub fn version(&self) -> &str {
        Engine::version()
    }
    pub fn tables(&self) -> &[Table] {
        &self.tables
    }
    pub fn tables_limited(&self) -> bool {
        self.limited
    }
    pub fn data_tables(&self) -> &[Table] {
        &self.data_tables
    }
    pub fn data_tables_limited(&self) -> bool {
        self.data_tables_limited
    }
    pub fn status(&self) -> Result<()> {
        if self.sidecar_scoped {
            self.selection.file.verify_writer()?;
            #[cfg(target_os = "macos")]
            self.native_path.verify_held_directory()?;
            if !self.selection.file.engine_entry_matches(&self.native_path) {
                return Err(Kind::Changed.into());
            }
            return Ok(());
        }
        self.selection.status()
    }
    fn resolve_relation(
        &self,
        engine: &Engine,
        table: Option<&Table>,
    ) -> Result<ResolvedRelation<'_>> {
        self.resolve_relation_bounded(engine, table, preview::COLUMNS)
    }
    fn resolve_relation_bounded(
        &self,
        engine: &Engine,
        table: Option<&Table>,
        width: usize,
    ) -> Result<ResolvedRelation<'_>> {
        let (table, from, (columns, limited)) = match (self.kind(), table) {
            (SourceKind::Database, Some(token)) if Arc::ptr_eq(&self.owner, &token.owner) => {
                // A public display name carried on a token cannot substitute another table.
                let issued = self
                    .tables
                    .iter()
                    .chain(&self.data_tables)
                    .find(|t| t.id == token.id && t.schema == token.schema && t.name == token.name)
                    .ok_or(Kind::Stale)?;
                (
                    Some(issued),
                    format!(
                        "{}.{}.{}",
                        identifier(&self.database),
                        identifier(&issued.schema),
                        identifier(&issued.name)
                    ),
                    preview::table_columns_bounded(engine, &self.database, issued, width)?,
                )
            }
            (SourceKind::Parquet, None) => {
                self.selection.file.check_parquet()?;
                let path = self.native_path.path.to_str().ok_or(Kind::Invalid)?;
                (
                    None,
                    preview::parquet(path),
                    preview::parquet_columns_bounded(engine, path, width)?,
                )
            }
            _ => return Err(Kind::Stale.into()),
        };
        Ok(ResolvedRelation {
            table,
            from,
            columns,
            limited,
        })
    }
    pub fn preview(&mut self, table: Option<&Table>) -> Result<Preview> {
        self.status()?;
        let read = self.engine.read(|| {
            let relation = self.resolve_relation(&self.engine, table)?;
            preview::sample(
                &self.engine,
                &relation.from,
                relation.columns,
                relation.limited,
            )
        });
        // Withdraw even a successful result if a file moved during native execution.
        self.status()?;
        read
    }
    pub fn close(self) {
        drop(self)
    }
}
#[cfg(test)]
mod tests;
