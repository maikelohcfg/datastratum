//! Read-only, source-bound DuckDB query tabs.
mod admit;
mod syntax;
use crate::{
    Column, Engine, EnginePath, Error, Kind, Preview, Selection, Session, SourceKind, Table,
    identifier, preview,
};
use datastratum_core::{EditorRange, EditorScope};
use std::{
    fmt,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Scope,
    Invalid,
    Native,
    Interrupted,
    Limit,
    Source,
}
#[derive(Debug, Clone)]
pub struct QueryError {
    pub kind: Failure,
    pub message: String,
    pub native_type: Option<String>,
}
impl QueryError {
    fn new(kind: Failure, message: &str) -> Self {
        Self {
            kind,
            message: message.into(),
            native_type: None,
        }
    }
    fn scope() -> Self {
        Self::new(
            Failure::Scope,
            "This tab accepts analytical SELECT statements on its selected relation only.",
        )
    }
    fn limit() -> Self {
        Self::new(
            Failure::Limit,
            "The query exceeds the editor's size, type, time or resource limit.",
        )
    }
    fn interrupted() -> Self {
        Self::new(
            Failure::Interrupted,
            "The query was cancelled before dispatch.",
        )
    }
    fn source(e: Error) -> Self {
        Self {
            kind: Failure::Source,
            message: e.to_string(),
            native_type: e.native_type,
        }
    }
    fn native(e: Error) -> Self {
        let kind = match e.native_type.as_deref() {
            Some("DUCKDB_ERROR_INTERRUPT") => Failure::Interrupted,
            _ if e.kind == Kind::Limit => Failure::Limit,
            _ => Failure::Native,
        };
        let message = match (kind, e.native_type.as_deref()) {
            (Failure::Interrupted, _) => "DuckDB interrupted this statement.",
            (Failure::Limit, _) => "The statement reached a DuckDB execution or result limit.",
            (_, Some("DUCKDB_ERROR_BINDER")) => {
                "DuckDB could not bind the projected columns, aggregate or ordering to the selected relation."
            }
            (_, Some("DUCKDB_ERROR_CONVERSION")) => {
                "DuckDB could not convert a value to the requested type."
            }
            (_, Some("DUCKDB_ERROR_OUT_OF_RANGE")) => {
                "A value exceeds the range of its DuckDB result type."
            }
            _ => "DuckDB could not complete the statement on the selected source.",
        };
        Self {
            kind,
            message: message.into(),
            native_type: e.native_type,
        }
    }
}
impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for QueryError {}
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);
impl Cancel {
    pub fn request(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn requested(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
#[derive(Clone, Debug)]
pub struct Unit {
    pub range: EditorRange,
    text: Arc<str>,
    bytes: Range<usize>,
    owner: Arc<()>,
}
impl Unit {
    fn sql(&self) -> &str {
        &self.text[self.bytes.clone()]
    }
}

pub struct Editor {
    // Connections close before the held native alias and file descriptor.
    engine: Engine,
    _native_path: Arc<EnginePath>,
    selection: Selection,
    table: Option<Table>,
    database: String,
    relation: String,
    columns: Vec<Column>,
    partial: bool,
    owner: Arc<()>,
}
impl Session {
    pub fn open_editor(&self, table: Option<&Table>) -> Result<Editor, Error> {
        self.status()?;
        let engine = self.engine.sibling()?;
        let table = match (self.kind(), table) {
            (SourceKind::Database, Some(t)) => Some(
                self.tables
                    .iter()
                    .find(|issued| {
                        Arc::ptr_eq(&self.owner, &t.owner)
                            && t.id == issued.id
                            && t.name == issued.name
                    })
                    .ok_or(Kind::Stale)?
                    .clone(),
            ),
            (SourceKind::Parquet, None) => None,
            _ => return Err(Kind::Stale.into()),
        };
        let relation = table.as_ref().map_or_else(
            || "selected_file".into(),
            |t| format!("main.{}", identifier(&t.name)),
        );
        let (columns, partial) = engine.timed(|| {
            let (from, (columns, partial)) = if let Some(t) = &table {
                (
                    format!(
                        "{}.main.{}",
                        identifier(&self.database),
                        identifier(&t.name)
                    ),
                    preview::table_columns(&engine, &self.database, t)?,
                )
            } else {
                let path = self.native_path.path.to_str().ok_or(Kind::Invalid)?;
                self.selection.file.check_parquet()?;
                (
                    preview::parquet(path),
                    preview::parquet_columns(&engine, path)?,
                )
            };
            // The private projection excludes generated columns. Only this editor's
            // connection can resolve its temp schema and its file-scoped view.
            let fields = columns
                .iter()
                .map(|c| format!("src.{}", identifier(&c.name)))
                .collect::<Vec<_>>()
                .join(", ");
            let view = if table.is_some() {
                "ds_editor_source"
            } else {
                "selected_file"
            };
            engine.execute(&format!(
                "CREATE TEMP VIEW {view} AS SELECT {fields} FROM {from} AS src"
            ))?;
            Ok((columns, partial))
        })?;
        self.status()?;
        Ok(Editor {
            engine,
            _native_path: self.native_path.clone(),
            selection: self.selection.clone(),
            table,
            database: self.database.clone(),
            relation,
            columns,
            partial,
            owner: Arc::new(()),
        })
    }
}
impl Editor {
    fn view(&self) -> &str {
        if self.table.is_some() {
            "ds_editor_source"
        } else {
            "selected_file"
        }
    }
    pub fn relation(&self) -> &str {
        &self.relation
    }
    pub fn starter(&self) -> String {
        let fields = self
            .columns
            .iter()
            .map(|c| identifier(&c.name))
            .collect::<Vec<_>>()
            .join(", ");
        let order = self
            .columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case("id"))
            .map(|id| format!("\nORDER BY {}", identifier(&id.name)))
            .unwrap_or_default();
        format!("SELECT {fields}\nFROM {}{order}\nLIMIT 25;", self.relation)
    }
    pub fn status(&self) -> Result<(), Error> {
        self.selection.file.ready(self.selection.kind)
    }
    pub fn plan(
        &self,
        sql: &str,
        scope: EditorScope,
        from: u32,
        to: u32,
    ) -> Result<Vec<Unit>, QueryError> {
        self.status().map_err(QueryError::source)?;
        let plan = self
            .engine
            .timed(|| {
                Ok(syntax::plan(
                    &self.engine,
                    sql,
                    scope,
                    from,
                    to,
                    &self.owner,
                ))
            })
            .map_err(QueryError::native)?;
        self.status().map_err(QueryError::source)?;
        plan
    }
    pub fn format(&self, sql: &str) -> Result<String, QueryError> {
        self.status().map_err(QueryError::source)?;
        let formatted = self
            .engine
            .timed(|| Ok(self.format_checked(sql)))
            .map_err(QueryError::native)?;
        self.status().map_err(QueryError::source)?;
        formatted
    }
    fn format_checked(&self, sql: &str) -> Result<String, QueryError> {
        let before = syntax::plan(&self.engine, sql, EditorScope::All, 0, 0, &self.owner)?;
        let formatted = syntax::format(sql)?;
        let after = syntax::plan(
            &self.engine,
            &formatted,
            EditorScope::All,
            0,
            0,
            &self.owner,
        )?;
        if before.len() != after.len() {
            return Err(QueryError::scope());
        }
        for (a, b) in before.iter().zip(&after) {
            let mut left = admit::tree(&self.engine, a.sql())?;
            admit::translate(self, left.clone())?;
            let mut right = admit::tree(&self.engine, b.sql())?;
            admit::normalize_locations(&mut left);
            admit::normalize_locations(&mut right);
            if left != right {
                return Err(QueryError::new(
                    Failure::Invalid,
                    "Formatting would change the parsed statement.",
                ));
            }
        }
        Ok(formatted)
    }
    pub fn run(
        &mut self,
        unit: &Unit,
        cancel: &Cancel,
        on_dispatch: impl FnOnce(),
    ) -> Result<Preview, QueryError> {
        self.status().map_err(QueryError::source)?;
        if !Arc::ptr_eq(&self.owner, &unit.owner) {
            return Err(QueryError::scope());
        }
        if cancel.requested() {
            return Err(QueryError::interrupted());
        }
        let native = self.engine.read(|| {
            Ok(self.engine.interruptible(&cancel.0, || {
                self.execute_checked(unit, cancel, on_dispatch)
            }))
        });
        self.status().map_err(QueryError::source)?;
        native.map_err(QueryError::native)?
    }

    fn execute_checked(
        &self,
        unit: &Unit,
        cancel: &Cancel,
        on_dispatch: impl FnOnce(),
    ) -> Result<Preview, QueryError> {
        let ast = admit::tree(&self.engine, unit.sql())?;
        let checked = admit::translate(self, ast)?;
        if let Some(table) = &self.table {
            let (columns, partial) = preview::table_columns(&self.engine, &self.database, table)
                .map_err(|error| match error.kind {
                    Kind::Stale => QueryError::source(error),
                    _ => QueryError::native(error),
                })?;
            if columns != self.columns || partial != self.partial {
                return Err(QueryError::source(Kind::Stale.into()));
            }
        }
        self.status().map_err(QueryError::source)?;
        if cancel.requested() {
            return Err(QueryError::interrupted());
        }
        on_dispatch();
        preview::query_result(&self.engine, &checked.sql).map_err(|error| {
            let mut error = QueryError::native(error);
            // Only report a name already present in this user's statement. DuckDB
            // diagnostics can also contain private file aliases or generated SQL.
            if error.native_type.as_deref() == Some("DUCKDB_ERROR_BINDER")
                && let Some(column) = checked.missing.first()
            {
                let display: String = column.chars().filter(|c| !c.is_control()).take(128).collect();
                error.message = format!("Referenced column {display:?} could not be bound to this tab's selected relation.");
            }
            error
        })
    }
}
