//! Explicitly selected, read-only DuckDB database and single-file Parquet sources.
pub mod editor;
mod engine;
mod error;
mod ffi;
mod preview;
mod source;

pub use datastratum_core::{Column, DuckdbSourceKind as SourceKind, Value};
use engine::Engine;
use error::Result;
pub use error::{Error, Kind};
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
    pub fn open(&self) -> Result<Session> {
        let native_path = self.file.engine_path(self.kind)?;
        let path = native_path.path.to_str().ok_or(Kind::Invalid)?;
        let data_source = match self.kind {
            SourceKind::Database => Some(path),
            SourceKind::Parquet => {
                self.file.check_parquet()?;
                None
            }
        };
        let engine = Engine::open(data_source)?;
        let context = engine.timed(|| {
            if self.kind == SourceKind::Parquet {
                // Only the statically bundled Parquet extension can be activated. No renderer SQL runs here.
                engine.execute("LOAD parquet")?;
                engine.execute(&format!("SET allowed_paths=[{}]", literal(path)))?;
                engine.execute("SET enable_external_access=false")?;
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
            let (tables, limited) = if self.kind == SourceKind::Database {
                catalog(&engine, &owner)?
            } else {
                // Bind and inspect the selected file's real footer at admission; do not fetch rows.
                preview::parquet_columns(&engine, path)?;
                (Vec::new(), false)
            };
            Ok((name, owner, tables, limited))
        });
        self.file.ready(self.kind)?;
        let (database, owner, tables, limited) = context?;
        Ok(Session {
            engine,
            native_path: Arc::new(native_path),
            selection: self.clone(),
            database,
            owner,
            tables,
            limited,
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
    id: u64,
    schema_id: u64,
    database_id: u64,
    owner: Arc<()>,
}
fn catalog(engine: &Engine, owner: &Arc<()>) -> Result<(Vec<Table>, bool)> {
    let sql="SELECT CASE WHEN system.main.strlen(table_name)<=4096 THEN table_name END,table_oid::VARCHAR,schema_oid::VARCHAR,database_oid::VARCHAR
        FROM system.main.duckdb_tables()
        WHERE database_name=system.main.current_database() AND schema_name='main' AND NOT internal AND NOT temporary
        ORDER BY table_name LIMIT 257";
    let (rows, limited) = engine.strings(sql, 4, TABLE_LIMIT, 64 * 1024)?;
    let mut tables = Vec::with_capacity(rows.len());
    for row in rows {
        let mut fields = row.into_iter();
        let name = fields.next().flatten().ok_or(Kind::Limit)?;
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
}

pub struct Session {
    // Close DuckDB before dropping its path alias or selected descriptor.
    engine: Engine,
    native_path: Arc<EnginePath>,
    selection: Selection,
    database: String,
    tables: Vec<Table>,
    owner: Arc<()>,
    limited: bool,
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
    pub fn status(&self) -> Result<()> {
        self.selection.file.ready(self.kind())
    }
    pub fn preview(&mut self, table: Option<&Table>) -> Result<Preview> {
        self.status()?;
        let read = self.engine.read(|| {
            let (from, columns, clipped) = match (self.kind(), table) {
                (SourceKind::Database, Some(t)) if Arc::ptr_eq(&self.owner, &t.owner) => {
                    // Callers cannot substitute another public display name on a previously issued table token.
                    let issued = self
                        .tables
                        .iter()
                        .find(|issued| issued.id == t.id && issued.name == t.name)
                        .ok_or(Kind::Stale)?;
                    let (columns, limited) =
                        preview::table_columns(&self.engine, &self.database, issued)?;
                    (
                        format!(
                            "{}.main.{}",
                            identifier(&self.database),
                            identifier(&issued.name)
                        ),
                        columns,
                        limited,
                    )
                }
                (SourceKind::Parquet, None) => {
                    self.selection.file.check_parquet()?;
                    let path = self.native_path.path.to_str().ok_or(Kind::Invalid)?;
                    let (cols, limited) = preview::parquet_columns(&self.engine, path)?;
                    (preview::parquet(path), cols, limited)
                }
                _ => return Err(Kind::Stale.into()),
            };
            preview::sample(&self.engine, &from, columns, clipped)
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
