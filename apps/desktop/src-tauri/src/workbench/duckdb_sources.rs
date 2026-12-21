//! Session-scoped, read-only access to native picker selections.
mod data;
use super::duckdb_writer::Writer;
use super::{State, Workbench, sqlite_files::display_name};
use crate::{MongoBrowser, activity::journal, export_picker, profiles::Profiles};
pub(crate) use data::{
    __cmd__duckdb_source_data, __tauri_command_name_duckdb_source_data, duckdb_source_data,
};
use datastratum_activity::Action;
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    DuckdbDataRelation, DuckdbSourceChoice, DuckdbSourceError as Error,
    DuckdbSourceErrorKind as Kind, DuckdbSourceKind as SourceKind, DuckdbSourcePreview,
    DuckdbSourceReceipt as Receipt, DuckdbSourceTable, OperationState, WorkbenchContext,
};
use datastratum_duckdb as driver;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Error>;

fn error(kind: Kind, message: &str) -> Error {
    Error {
        kind,
        message: message.into(),
        native_type: None,
    }
}

fn stale() -> Error {
    error(
        Kind::Stale,
        "This selection or session has ended. Choose the file again.",
    )
}

fn busy() -> Error {
    error(
        Kind::Busy,
        "Disconnect the active database before opening this source.",
    )
}

fn worker() -> Error {
    error(
        Kind::Unavailable,
        "The native DuckDB worker could not complete this request.",
    )
}

fn journal_error() -> Error {
    error(
        Kind::Unavailable,
        "The local DuckDB activity journal is unavailable.",
    )
}

/// The most spill space one DuckDB source may use for a large sort or read.
pub(crate) const SOURCE_SPILL_BUDGET_BYTES: u64 = 8 << 30;
/// Memory one DuckDB source may use: a sixteenth of the machine, within these bounds.
const SOURCE_MEMORY_FLOOR_BYTES: u64 = 256 << 20;
const SOURCE_MEMORY_CEILING_BYTES: u64 = 2 << 30;
/// The most disk one analytics workspace may use for its copies, log and spill files.
/// Copies also stop before free disk falls under the reserve the driver keeps.
pub(crate) const ANALYTICS_DISK_BUDGET_BYTES: u64 = 64 << 30;
/// Memory an analytics workspace may use: an eighth of the machine, within these bounds.
const ANALYTICS_MEMORY_FLOOR_BYTES: u64 = 512 << 20;
const ANALYTICS_MEMORY_CEILING_BYTES: u64 = 4 << 30;

/// Sets the resources for DuckDB sources and analytics workspaces, and removes the spill
/// and workspace folders an earlier run left behind. Both live in the private state
/// folder, never next to a source.
pub(crate) fn configure_resources(state: &std::path::Path) {
    use driver::resources;
    let root = state.join("duckdb-spill");
    resources::remove_leftover_spill(&root);
    let analytics = state.join("analytics-workspaces");
    resources::remove_leftover_spill(&analytics);
    resources::configure_analytics(resources::Analytics {
        root: analytics,
        memory_bytes: resources::machine_memory_bytes().map_or(1 << 30, |total| {
            (total / 8).clamp(ANALYTICS_MEMORY_FLOOR_BYTES, ANALYTICS_MEMORY_CEILING_BYTES)
        }),
        threads: std::thread::available_parallelism()
            .map_or(1, |n| (n.get() / 2).clamp(1, 8) as u32),
        disk_budget_bytes: ANALYTICS_DISK_BUDGET_BYTES,
    });
    let memory_bytes = resources::machine_memory_bytes().map_or(512 << 20, |total| {
        (total / 16).clamp(SOURCE_MEMORY_FLOOR_BYTES, SOURCE_MEMORY_CEILING_BYTES)
    });
    let threads =
        std::thread::available_parallelism().map_or(1, |n| (n.get() / 4).clamp(1, 4) as u32);
    // Each source reads the free disk space again when it opens and keeps to a quarter.
    resources::configure_browsing(resources::Resources {
        memory_bytes,
        threads,
        spill: Some(resources::Spill {
            root,
            budget_bytes: SOURCE_SPILL_BUDGET_BYTES,
        }),
    });
}

pub(super) fn native(e: driver::Error) -> Error {
    let message = e.to_string();
    let kind = match e.kind {
        driver::Kind::Missing => Kind::Missing,
        driver::Kind::Changed => Kind::Replaced,
        driver::Kind::Protected => Kind::Protected,
        driver::Kind::Permission => Kind::Permission,
        driver::Kind::Locked => Kind::Busy,
        driver::Kind::Invalid => Kind::Invalid,
        driver::Kind::Limit => Kind::Limit,
        driver::Kind::Unavailable => Kind::Unavailable,
        driver::Kind::Stale => Kind::Stale,
    };
    Error {
        kind,
        message,
        native_type: e.native_type,
    }
}

struct Picked {
    choice: DuckdbSourceChoice,
    selection: driver::Selection,
}

/// Cancel leaves the current selection intact. Completing a new choice or changing
/// the workbench session revokes the old token and invalidates late picker replies.
#[derive(Default)]
pub(super) struct Choices {
    generation: Uuid,
    file: Option<Picked>,
}

impl Choices {
    pub(super) fn reset(&mut self) {
        self.generation = Uuid::new_v4();
        self.file = None;
    }
}

pub(super) struct LocalSource {
    pub(super) receipt: Box<Receipt>,
    pub(super) editors: super::duckdb_editors::Editors,
    pub(super) revoked: Arc<AtomicBool>,
    client: Arc<Mutex<Option<driver::Session>>>,
    pub(super) writer: Option<Writer>,
    tables: HashMap<String, driver::Table>,
    data_tables: HashMap<String, driver::Table>,
    activity: ReadActivity,
    data: HashMap<Uuid, data::Tab>,
}

impl LocalSource {
    pub(super) async fn read_diagram_schema(
        &self,
        change: datastratum_core::DiagramChange,
    ) -> Result<datastratum_core::DiagramSchemaState> {
        if let Some(writer) = self.writer.clone() {
            return tokio::task::spawn_blocking(move || writer.read_schema(change))
                .await
                .map_err(|_| worker())?;
        }
        self.run(move |session| session.read_diagram_schema(&change))
            .await
    }

    pub(super) async fn apply_diagram_schema(
        &self,
        plan: datastratum_core::DiagramSchemaPlan,
    ) -> datastratum_core::DiagramSchemaOutcome {
        use datastratum_core::{DiagramSchemaOutcome, DiagramSchemaOutcomeKind};
        let Some(writer) = self.writer.clone() else {
            return DiagramSchemaOutcome {state:DiagramSchemaOutcomeKind::Failed,
                message:"Open the selected DuckDB file with read and write access to apply schema changes.".into()};
        };
        tokio::task::spawn_blocking(move || writer.apply_schema(plan))
            .await
            .unwrap_or_else(|_| DiagramSchemaOutcome {
                state: DiagramSchemaOutcomeKind::OutcomeUnknown,
                message: "The isolated worker did not confirm the schema transaction.".into(),
            })
    }

    pub(super) async fn live_diagram(
        &mut self,
        page: datastratum_core::DiagramPage,
    ) -> Result<datastratum_core::LiveDiagram> {
        self.activity
            .begin(Action::Metadata)
            .await
            .map_err(|_| journal_error())?;
        let read = self.run(move |session| session.live_diagram(&page)).await;
        let end = if read.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let logged = self.activity.finish(end).await;
        let model = read?;
        logged.map_err(|_| journal_error())?;
        Ok(model)
    }

    pub(super) async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut driver::Session) -> std::result::Result<T, driver::Error>
        + Send
        + 'static,
    ) -> Result<T> {
        let client = self.client.clone();
        let writer = self.writer.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(writer) = writer {
                let mut opened = writer.selection.open().map_err(native)?;
                return operation(&mut opened).map_err(native);
            }
            let mut held = client.lock().map_err(|_| worker())?;
            operation(held.as_mut().ok_or_else(stale)?).map_err(native)
        })
        .await
        .map_err(|_| worker())?
    }

    pub(super) async fn close(mut self) -> Result<()> {
        let editors = std::mem::take(&mut self.editors).close_all().await;
        for tab in std::mem::take(&mut self.data).into_values() {
            let _ = tab.close().await;
        }
        let closed = tokio::task::spawn_blocking(move || {
            // Even a poisoned worker still owns a native file handle.
            if let Some(session) = self.client.lock().unwrap_or_else(|p| p.into_inner()).take() {
                session.close();
            }
        })
        .await;
        self.activity.close().await.map_err(|_| journal_error())?;
        editors.map_err(|_| worker())?;
        closed.map_err(|_| worker())
    }

    fn table(&self, table_id: Option<&str>) -> Result<Option<driver::Table>> {
        match (self.receipt.kind, table_id) {
            (SourceKind::Database, Some(id)) => {
                self.tables.get(id).cloned().map(Some).ok_or_else(stale)
            }
            (SourceKind::Parquet, None) => Ok(None),
            _ => Err(stale()),
        }
    }
    fn data_table(&self, table_id: Option<&str>) -> Result<Option<driver::Table>> {
        match (self.receipt.kind, table_id) {
            (SourceKind::Database, Some(id)) => self
                .data_tables
                .get(id)
                .cloned()
                .map(Some)
                .ok_or_else(stale),
            (SourceKind::Parquet, None) => Ok(None),
            _ => Err(stale()),
        }
    }

    pub(super) async fn open_editor(
        &self,
        table_id: Option<&str>,
    ) -> Result<driver::editor::Editor> {
        if self.writer.is_some() {
            return Err(error(
                Kind::Permission,
                "Open the file read-only to use SQL editors. A retained SQL reader prevents the reviewed writer from acquiring its file lock.",
            ));
        }
        let table = self.table(table_id)?;
        self.run(move |session| session.open_editor(table.as_ref()))
            .await
    }

    async fn preview(&mut self, table_id: Option<String>) -> Result<DuckdbSourcePreview> {
        let table = self.table(table_id.as_deref())?.map(|table| table.name);
        self.activity
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let result = self
            .run(move |session| {
                let table = table
                    .as_ref()
                    .map(|name| {
                        session
                            .tables()
                            .iter()
                            .find(|t| t.name == *name)
                            .cloned()
                            .ok_or(driver::Kind::Stale)
                    })
                    .transpose()?;
                session.preview(table.as_ref())
            })
            .await;
        let outcome = if result.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let logged = self.activity.finish(outcome).await;
        let sample = result?;
        logged.map_err(|_| journal_error())?;
        Ok(DuckdbSourcePreview {
            session_id: self.receipt.session_id.clone(),
            table_id,
            columns: sample.columns,
            rows: sample.rows,
            limited: sample.limited,
        })
    }
}

async fn retire(state: &mut State, cause: Error) {
    if let State::Duckdb(source) = state {
        let ended = State::DuckdbClosed(source.receipt.clone(), cause);
        if let State::Duckdb(prior) = std::mem::replace(state, ended) {
            let _ = prior.close().await;
        }
    }
}

pub(super) async fn context(state: &mut State) -> Option<WorkbenchContext> {
    if let State::Duckdb(source) = state {
        let status = if let Some(writer) = &source.writer {
            let selection = writer.selection.clone();
            tokio::task::spawn_blocking(move || selection.verify_grant().map_err(native))
                .await
                .map_err(|_| worker())
                .and_then(|result| result)
        } else {
            source.run(|s| s.status()).await
        };
        match status {
            Ok(()) if !source.revoked.load(Ordering::Acquire) => {
                return Some(WorkbenchContext::Duckdb {
                    receipt: source.receipt.clone(),
                });
            }
            Ok(()) => retire(state, stale()).await,
            Err(cause) => retire(state, cause).await,
        }
    }
    if let State::DuckdbClosed(receipt, error) = state {
        return Some(WorkbenchContext::DuckdbClosed {
            receipt: receipt.clone(),
            error: error.clone(),
        });
    }
    None
}

fn receipt(state: &State) -> Option<&Receipt> {
    match state {
        State::Duckdb(s) => Some(&s.receipt),
        State::DuckdbClosed(r, _) => Some(r),
        _ => None,
    }
}

impl Workbench {
    pub(crate) async fn duck_picker_generation(&self) -> Uuid {
        self.duck_choices.lock().await.generation
    }

    // Paths originate only from a native system picker. The front end receives an opaque grant.
    pub(crate) async fn capture_duck_source(
        &self,
        path: PathBuf,
        private_dir: PathBuf,
        kind: SourceKind,
        generation: Uuid,
    ) -> Result<DuckdbSourceChoice> {
        // Validate routes and tokens before opening a descriptor. Hold the state
        // guard through the blocking work even if the caller loses the reply.
        let state = self.state.clone().lock_owned().await;
        if matches!(
            *state,
            State::Sqlite(_) | State::Duckdb(_) | State::Analytics(_)
        ) {
            return Err(busy());
        }
        let mut registry = self.duck_choices.lock().await;
        if registry.generation != generation {
            return Err(stale());
        }
        let (result, _state) = tokio::task::spawn_blocking(move || {
            let selected = std::path::absolute(private_dir)
                .map_err(|_| worker())
                .and_then(|private| {
                    driver::Selection::capture(&path, &private, kind).map_err(native)
                });
            (selected, state)
        })
        .await
        .map_err(|_| worker())?;
        let selection = result?;
        let path = selection.path();
        let choice = DuckdbSourceChoice {
            selection_id: Uuid::new_v4().to_string(),
            kind,
            name: display_name(path.file_name().ok_or_else(stale)?),
            path: display_name(path.as_os_str()),
            can_write: kind == SourceKind::Database,
        };
        registry.reset();
        registry.file = Some(Picked {
            choice: choice.clone(),
            selection,
        });
        Ok(choice)
    }

    async fn open_duck_source(
        &self,
        profiles: &Profiles,
        selection_id: String,
        request_id: String,
        writable: bool,
    ) -> Result<WorkbenchContext> {
        Uuid::parse_str(&request_id).map_err(|_| stale())?;
        let selection_key = Uuid::parse_str(&selection_id).map_err(|_| stale())?;
        let mut state = self.state.clone().lock_owned().await;
        if let Some(receipt) = receipt(&state)
            && receipt.request_id == request_id
        {
            if receipt.selection_id != selection_id || receipt.writable != writable {
                return Err(stale());
            }
            return context(&mut state).await.ok_or_else(stale);
        }
        if matches!(
            *state,
            State::Pending
                | State::Connected(_)
                | State::Mysql(_)
                | State::SqlServer(_)
                | State::Sqlite(_)
                | State::Duckdb(_)
                | State::Analytics(_)
        ) {
            return Err(busy());
        }

        let mut registry = self.duck_choices.lock().await;
        if registry
            .file
            .as_ref()
            .is_none_or(|p| p.choice.selection_id != selection_id)
        {
            return Err(stale());
        }
        let picked = registry.file.take().ok_or_else(stale)?;
        let writer = if writable {
            if !picked.choice.can_write {
                return Err(error(
                    Kind::Permission,
                    "This source supports read-only access.",
                ));
            }
            Some(Writer::new(
                picked.selection.clone(),
                std::path::absolute(profiles.directory()).map_err(|_| worker())?,
            ))
        } else {
            None
        };
        // Revoke SQLite grants while no DuckDB read lock exists on this file.
        self.file_choices.lock().await.release_pins();
        let admitted = writer.clone();
        let (opened, picked, mut state) = tokio::task::spawn_blocking(move || {
            let result = admitted
                .as_ref()
                .map_or(Ok(()), Writer::probe)
                .and_then(|()| picked.selection.open().map_err(native));
            (result, picked, state)
        })
        .await
        .map_err(|_| worker())?;
        let client = match opened {
            Ok(s) => s,
            Err(e) => {
                if e.kind == Kind::Busy
                    || writable
                        && matches!(
                            e.kind,
                            Kind::Permission | Kind::Protected | Kind::Unavailable
                        )
                {
                    registry.file = Some(picked);
                }
                return Err(e);
            }
        };
        registry.reset();
        let journal = journal(profiles.directory())
            .await
            .map_err(|_| journal_error())?;
        let activity = ReadActivity::open(journal, selection_key, 1)
            .await
            .map_err(|_| journal_error())?;
        let mut tables = HashMap::new();
        let grants = client
            .tables()
            .iter()
            .map(|table| {
                let id = Uuid::new_v4().to_string();
                tables.insert(id.clone(), table.clone());
                DuckdbSourceTable {
                    table_id: id,
                    name: table.name.clone(),
                }
            })
            .collect::<Vec<_>>();
        let mut data_tables = tables.clone();
        let data_grants = client
            .data_tables()
            .iter()
            .map(|table| {
                let main_id = (table.schema == "main")
                    .then(|| {
                        grants
                            .iter()
                            .find(|g| g.name == table.name)
                            .map(|g| g.table_id.clone())
                    })
                    .flatten();
                let id = main_id.unwrap_or_else(|| Uuid::new_v4().to_string());
                data_tables.insert(id.clone(), table.clone());
                DuckdbDataRelation {
                    table_id: id,
                    schema: table.schema.clone(),
                    name: table.name.clone(),
                }
            })
            .collect();
        let receipt = Box::new(Receipt {
            session_id: activity.session_id().to_string(),
            request_id,
            selection_id,
            kind: picked.choice.kind,
            path: picked.choice.path,
            name: picked.choice.name,
            database_name: client.database().to_owned(),
            duckdb_version: client.version().to_owned(),
            tables: grants,
            tables_limited: client.tables_limited(),
            data_tables: data_grants,
            data_tables_limited: client.data_tables_limited(),
            writable,
        });
        *state = State::Duckdb(Box::new(LocalSource {
            receipt: receipt.clone(),
            editors: Default::default(),
            revoked: Default::default(),
            client: Arc::new(Mutex::new(if writable { None } else { Some(client) })),
            writer,
            tables,
            data_tables,
            activity,
            data: HashMap::new(),
        }));
        crate::usage_statistics::connected(
            datastratum_core::UsageEngine::Duckdb,
            Some(&receipt.duckdb_version),
        );
        Ok(WorkbenchContext::Duckdb { receipt })
    }
}

#[tauri::command]
pub(crate) async fn duckdb_source_select(
    window: tauri::WebviewWindow,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    mongo: crate::workspaces::Scoped<MongoBrowser>,
    kind: SourceKind,
) -> Result<Option<DuckdbSourceChoice>> {
    let _action = workbench.profile_action(&profiles.actions).await;
    let generation = {
        let _route = mongo.route.lock().await;
        if workbench.has_active(None).await || mongo.has_active(None).await {
            return Err(busy());
        }
        workbench.duck_picker_generation().await
    };
    let path = export_picker::choose_duckdb(window, kind)
        .await
        .map_err(|s| error(Kind::Unavailable, &s))?;
    let _route = mongo.route.lock().await;
    if workbench.has_active(None).await || mongo.has_active(None).await {
        return Err(busy());
    }
    match path {
        None => Ok(None),
        Some(path) => workbench
            .capture_duck_source(path, profiles.directory(), kind, generation)
            .await
            .map(Some),
    }
}

#[tauri::command]
pub(crate) async fn duckdb_source_release(
    workbench: crate::workspaces::Scoped<Workbench>,
    selection_id: String,
) -> Result<()> {
    let mut choices = workbench.duck_choices.lock().await;
    if choices
        .file
        .as_ref()
        .is_some_and(|f| f.choice.selection_id == selection_id)
    {
        choices.reset();
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn duckdb_source_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    mongo: crate::workspaces::Scoped<MongoBrowser>,
    selection_id: String,
    request_id: String,
    writable: Option<bool>,
) -> Result<WorkbenchContext> {
    let _action = workbench.profile_action(&profiles.actions).await;
    if workbench.workspace().is_closing() {
        return Err(stale());
    }
    let _route = mongo.route.lock().await;
    if mongo.has_active(None).await || workbench.keys.has_active(None).await {
        return Err(busy());
    }
    let result = workbench
        .open_duck_source(
            &profiles,
            selection_id,
            request_id,
            writable.unwrap_or(false),
        )
        .await;
    if let Some(message) = workbench.closed_meanwhile().await {
        return Err(error(Kind::Stale, &message));
    }
    let result = result?;
    mongo.selected_other().await;
    workbench.keys.selected_other().await;
    Ok(result)
}

#[tauri::command]
pub(crate) async fn duckdb_source_status(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
) -> Result<WorkbenchContext> {
    let mut state = workbench.state.lock().await;
    if receipt(&state).is_none_or(|r| r.session_id != session_id) {
        return Err(stale());
    }
    context(&mut state).await.ok_or_else(stale)
}

#[tauri::command]
pub(crate) async fn duckdb_source_preview(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    table_id: Option<String>,
) -> Result<DuckdbSourcePreview> {
    let mut state = workbench.state.lock().await;
    let State::Duckdb(source) = &mut *state else {
        return Err(stale());
    };
    if source.receipt.session_id != session_id {
        return Err(stale());
    }
    if source.revoked.load(Ordering::Acquire) {
        context(&mut state).await;
        return Err(stale());
    }
    let result = source.preview(table_id).await;
    if let Err(e) = &result
        && matches!(e.kind, Kind::Missing | Kind::Replaced | Kind::Protected)
    {
        retire(&mut state, e.clone()).await;
    }
    result
}

#[tauri::command]
pub(crate) async fn workbench_disconnect(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    mongo: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
) -> Result<WorkbenchContext> {
    // A running Table Data read holds the source lock, which the profile action below
    // waits for: cancel this session's reads first so disconnect does not wait for them.
    data::cancel_reads(&workbench.duckdb_count, |read| read.session == session_id)?;
    let _action = workbench.profile_action(&profiles.actions).await;
    let _route = mongo.route.lock().await;
    let mut state = workbench.state.lock().await;
    if receipt(&state).is_none_or(|r| r.session_id != session_id) {
        return Err(stale());
    }
    if let State::Duckdb(source) = std::mem::replace(&mut *state, State::Disconnected) {
        source.close().await?;
    }
    Ok(WorkbenchContext::Disconnected)
}
