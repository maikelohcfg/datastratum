//! Session-scoped, read-only access to native picker selections.
use super::{State, Workbench, sqlite_files::display_name};
use crate::{MongoBrowser, activity::journal, export_picker, profiles::Profiles};
use datastratum_activity::Action;
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    DuckdbSourceChoice, DuckdbSourceError as Error, DuckdbSourceErrorKind as Kind,
    DuckdbSourceKind as SourceKind, DuckdbSourcePreview, DuckdbSourceReceipt as Receipt,
    DuckdbSourceTable, OperationState, WorkbenchContext,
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
    tables: HashMap<String, driver::Table>,
    activity: ReadActivity,
}

impl LocalSource {
    async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut driver::Session) -> std::result::Result<T, driver::Error>
        + Send
        + 'static,
    ) -> Result<T> {
        let client = self.client.clone();
        tokio::task::spawn_blocking(move || {
            let mut held = client.lock().map_err(|_| worker())?;
            operation(held.as_mut().ok_or_else(stale)?).map_err(native)
        })
        .await
        .map_err(|_| worker())?
    }

    pub(super) async fn close(mut self) -> Result<()> {
        let editors = std::mem::take(&mut self.editors).close_all().await;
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

    pub(super) async fn open_editor(
        &self,
        table_id: Option<&str>,
    ) -> Result<driver::editor::Editor> {
        let table = self.table(table_id)?;
        self.run(move |session| session.open_editor(table.as_ref()))
            .await
    }

    async fn preview(&mut self, table_id: Option<String>) -> Result<DuckdbSourcePreview> {
        let table = self.table(table_id.as_deref())?;
        self.activity
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let result = self
            .run(move |session| session.preview(table.as_ref()))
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
        match source.run(|s| s.status()).await {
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
    ) -> Result<WorkbenchContext> {
        Uuid::parse_str(&request_id).map_err(|_| stale())?;
        let selection_key = Uuid::parse_str(&selection_id).map_err(|_| stale())?;
        let mut state = self.state.clone().lock_owned().await;
        if let Some(receipt) = receipt(&state)
            && receipt.request_id == request_id
        {
            if receipt.selection_id != selection_id {
                return Err(stale());
            }
            return context(&mut state).await.ok_or_else(stale);
        }
        if matches!(
            *state,
            State::Pending
                | State::Connected(_)
                | State::Mysql(_)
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
        // Revoke SQLite grants while no DuckDB read lock exists on this file.
        self.file_choices.lock().await.release_pins();
        let (opened, picked, mut state) =
            tokio::task::spawn_blocking(move || (picked.selection.open(), picked, state))
                .await
                .map_err(|_| worker())?;
        let client = match opened {
            Ok(s) => s,
            Err(e) => {
                if e.kind == driver::Kind::Locked {
                    registry.file = Some(picked);
                }
                return Err(native(e));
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
        });
        *state = State::Duckdb(Box::new(LocalSource {
            receipt: receipt.clone(),
            editors: Default::default(),
            revoked: Default::default(),
            client: Arc::new(Mutex::new(Some(client))),
            tables,
            activity,
        }));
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
        .open_duck_source(&profiles, selection_id, request_id)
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
