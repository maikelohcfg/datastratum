//! The workbench owns one temporary analytics workspace and its explicit local file grants.
mod definitions;
#[cfg(test)]
mod ipc_tests;
mod jobs;
pub(crate) mod sources;

use super::{State, Workbench};
use crate::{MongoBrowser, activity::journal, profiles::Profiles};
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    AnalyticsConfig, AnalyticsDefinition, AnalyticsInput, AnalyticsJobState, AnalyticsSnapshot,
    AnalyticsStorage, DuckdbSourceError as Error, DuckdbSourceErrorKind as ErrorKind,
};
use datastratum_duckdb::analytics::Workspace;
use std::{collections::HashMap, sync::Arc};
use tokio::sync::Mutex;
use uuid::Uuid;

type Result<T> = std::result::Result<T, Error>;

fn error(kind: ErrorKind, message: &str) -> Error {
    Error {
        kind,
        message: message.into(),
        native_type: None,
    }
}
fn stale() -> Error {
    error(
        ErrorKind::Stale,
        "This analytics workspace, selection or receipt has ended.",
    )
}
fn busy() -> Error {
    error(
        ErrorKind::Busy,
        "Finish the current operation before continuing.",
    )
}
fn unavailable() -> Error {
    error(
        ErrorKind::Unavailable,
        "The local analytics worker is unavailable.",
    )
}
fn storage_error() -> Error {
    error(
        ErrorKind::Unavailable,
        "The local analytics definitions could not be read or saved.",
    )
}
fn uuid(s: &str) -> Result<Uuid> {
    let id = Uuid::parse_str(s).map_err(|_| stale())?;
    if id.to_string() != s {
        return Err(stale());
    }
    Ok(id)
}

pub(super) struct Local {
    open_id: Uuid,
    restored: Option<String>,
    snapshot: AnalyticsSnapshot,
    native: Option<Workspace>,
    picked: Option<sources::Picked>,
    picker_generation: Uuid,
    worker: Option<jobs::Worker>,
    requests: HashMap<Uuid, [u8; 32]>,
    saves: HashMap<Uuid, (String, String)>,
    audit: Arc<Mutex<ReadActivity>>,
    closing: bool,
    /// Rows appended by the running copy, readable while the worker holds the workspace.
    copied: Arc<std::sync::atomic::AtomicU64>,
    /// The folder of an on-disk workspace and its disk budget.
    folder: Option<(std::path::PathBuf, u64)>,
    #[cfg(test)]
    receipt_gate: Option<jobs::Gate>,
}

impl Local {
    pub(super) fn id(&self) -> &str {
        &self.snapshot.workspace_id
    }
    fn changed(&mut self) {
        self.snapshot.revision += 1;
    }
    /// Refreshes the running copy's row count and the disk the workspace uses. Neither
    /// changes the revision: they are measurements, not new state.
    fn observe(&mut self) {
        if let Some(job) = self.snapshot.job.as_mut()
            && self.worker.is_some()
            && job.operation == datastratum_core::AnalyticsOperation::Copy
        {
            job.copied_rows = Some(
                self.copied
                    .load(std::sync::atomic::Ordering::Acquire)
                    .to_string(),
            );
        }
        self.snapshot.storage = self.folder.as_ref().map(|(dir, budget)| AnalyticsStorage {
            used_bytes: datastratum_duckdb::resources::folder_bytes(dir).to_string(),
            budget_bytes: budget.to_string(),
        });
    }
    fn ready(&self) -> Result<()> {
        if self.closing || self.native.is_none() && self.worker.is_none() {
            return Err(stale());
        }
        if self.worker.is_some() {
            return Err(busy());
        }
        Ok(())
    }
    fn bump_picker(&mut self) -> Uuid {
        self.picker_generation = Uuid::new_v4();
        self.picker_generation
    }
    pub(super) async fn close(&mut self) -> Result<()> {
        self.closing = true;
        self.picked = None;
        self.bump_picker();
        self.request_cancel();
        self.settle(true).await;
        self.native = None;
        self.snapshot.output = None;
        self.audit
            .lock()
            .await
            .close()
            .await
            .map_err(|_| unavailable())
    }
}

fn local<'a>(state: &'a mut State, id: &str) -> Result<&'a mut Local> {
    match state {
        State::Analytics(a) if a.id() == id && !a.closing => Ok(a),
        _ => Err(stale()),
    }
}

#[tauri::command]
pub(crate) async fn analytics_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    mongo: crate::workspaces::Scoped<MongoBrowser>,
    request_id: String,
    definition_id: Option<String>,
) -> Result<AnalyticsSnapshot> {
    let request = uuid(&request_id)?;
    let _action = profiles.actions.lock().await;
    let _route = mongo.route.lock().await;
    if mongo.has_active(None).await || workbench.keys.has_active(None).await {
        return Err(busy());
    }
    let mut state = workbench.state.lock().await;
    // The workspace's final close seals it under this lock: an analytics workspace opened
    // after it would hold a DuckDB file that no close covers.
    if workbench.sealed.load(std::sync::atomic::Ordering::Acquire) {
        return Err(stale());
    }
    match &mut *state {
        State::Analytics(a)
            if !a.closing && a.open_id == request && a.restored == definition_id =>
        {
            a.settle(false).await;
            return Ok(a.snapshot.clone());
        }
        State::Disconnected
        | State::ProfileClosed { .. }
        | State::DuckdbClosed(..)
        | State::SqliteClosed(..)
        | State::Failed(_) => {}
        _ => return Err(busy()),
    }
    // A delayed opener cannot resurrect a workspace whose native resources have closed.
    let mut openings = workbench.analytics_opens.lock().await;
    if openings.contains(&request) {
        return Err(stale());
    }
    if openings.len() >= 65_536 {
        return Err(error(
            ErrorKind::Limit,
            "Restart the desktop to begin a new series of analytics workspaces.",
        ));
    }
    let dir = profiles.directory();
    let definition = match definition_id.as_deref() {
        Some(id) => Some(definitions::read(dir.clone(), uuid(id)?).await?),
        None => None,
    };
    // Old unconsumed native file pins must be released before any new read lock starts.
    workbench.duck_choices.lock().await.reset();
    workbench.file_choices.lock().await.release_pins();
    let native = tokio::task::spawn_blocking(Workspace::new)
        .await
        .map_err(|_| unavailable())?
        .map_err(super::duckdb_sources::native)?;
    let audit = ReadActivity::open(journal(dir).await.map_err(|_| unavailable())?, request, 1)
        .await
        .map_err(|_| unavailable())?;
    let copied = native.copied_rows();
    let folder = native
        .folder()
        .map(|dir| dir.to_path_buf())
        .zip(native.space().map(|space| space.budget));
    let snapshot = AnalyticsSnapshot {
        workspace_id: audit.session_id().to_string(),
        revision: 1,
        duckdb_version: native.version().to_owned(),
        datasets: vec![],
        definition,
        job: None,
        output: None,
        storage: folder.as_ref().map(|(_, budget)| AnalyticsStorage {
            used_bytes: native.space().map_or(0, |space| space.used).to_string(),
            budget_bytes: budget.to_string(),
        }),
    };
    mongo.selected_other().await;
    workbench.keys.selected_other().await;
    openings.insert(request);
    crate::usage_statistics::connected(
        datastratum_core::UsageEngine::Duckdb,
        Some(&snapshot.duckdb_version),
    );
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::Analytics,
        datastratum_core::UsageEngine::Duckdb,
    );
    *state = State::Analytics(Box::new(Local {
        open_id: request,
        restored: definition_id,
        snapshot: snapshot.clone(),
        native: Some(native),
        picked: None,
        picker_generation: Uuid::new_v4(),
        worker: None,
        requests: HashMap::new(),
        saves: HashMap::new(),
        audit: Arc::new(Mutex::new(audit)),
        closing: false,
        copied,
        folder,
        #[cfg(test)]
        receipt_gate: None,
    }));
    Ok(snapshot)
}

#[tauri::command]
pub(crate) async fn analytics_status(
    workbench: crate::workspaces::Scoped<Workbench>,
    workspace_id: String,
) -> Result<AnalyticsSnapshot> {
    let mut state = workbench.state.lock().await;
    let active = local(&mut state, &workspace_id)?;
    active.settle(false).await;
    active.observe();
    Ok(active.snapshot.clone())
}

#[tauri::command]
pub(crate) async fn analytics_copy(
    workbench: crate::workspaces::Scoped<Workbench>,
    workspace_id: String,
    request_id: String,
    review_id: String,
    alias: String,
) -> Result<AnalyticsSnapshot> {
    let request = uuid(&request_id)?;
    uuid(&review_id)?;
    let mut state = workbench.state.lock().await;
    let active = local(&mut state, &workspace_id)?;
    active
        .start(
            &workbench.jobs,
            request,
            jobs::Intent::Copy { review_id, alias },
        )
        .await
}

#[tauri::command]
pub(crate) async fn analytics_join(
    workbench: crate::workspaces::Scoped<Workbench>,
    workspace_id: String,
    request_id: String,
    config: AnalyticsConfig,
) -> Result<AnalyticsSnapshot> {
    let mut state = workbench.state.lock().await;
    let active = local(&mut state, &workspace_id)?;
    active
        .start(
            &workbench.jobs,
            uuid(&request_id)?,
            jobs::Intent::Join(config),
        )
        .await
}

#[tauri::command]
pub(crate) async fn analytics_cancel(
    workbench: crate::workspaces::Scoped<Workbench>,
    workspace_id: String,
    job_id: String,
) -> Result<AnalyticsSnapshot> {
    let mut state = workbench.state.lock().await;
    let active = local(&mut state, &workspace_id)?;
    active.settle(false).await;
    if active.snapshot.job.as_ref().is_none_or(|j| j.id != job_id) {
        return Err(stale());
    }
    active.request_cancel();
    Ok(active.snapshot.clone())
}

#[tauri::command]
pub(crate) async fn analytics_close(
    workbench: crate::workspaces::Scoped<Workbench>,
    workspace_id: String,
) -> Result<()> {
    uuid(&workspace_id)?;
    let mut state = workbench.state.lock().await;
    if let State::Analytics(active) = &mut *state
        && active.id() == workspace_id
    {
        active.close().await?;
        *state = State::Disconnected;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn analytics_definitions(
    profiles: tauri::State<'_, Profiles>,
) -> Result<Vec<AnalyticsDefinition>> {
    definitions::list(profiles.directory()).await
}

#[tauri::command]
pub(crate) async fn analytics_save(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    workspace_id: String,
    request_id: String,
    name: String,
    job_id: String,
) -> Result<AnalyticsDefinition> {
    let request = uuid(&request_id)?;
    let mut state = workbench.state.lock().await;
    let active = local(&mut state, &workspace_id)?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 48 || name.chars().any(char::is_control) {
        return Err(error(
            ErrorKind::Invalid,
            "Use a definition name with 1–48 printable characters.",
        ));
    }
    if let Some((prior_job, prior_name)) = active.saves.get(&request) {
        if prior_job == &job_id
            && prior_name == name
            && active
                .snapshot
                .job
                .as_ref()
                .is_some_and(|job| job.id == job_id)
            && let Some(def) = active
                .snapshot
                .definition
                .as_ref()
                .filter(|def| def.name == name)
        {
            return Ok(def.clone());
        }
        return Err(stale());
    }
    if active.saves.len() >= 4096 {
        return Err(error(
            ErrorKind::Limit,
            "Open a new workspace to save more definitions.",
        ));
    }
    active.settle(false).await;
    active.ready()?;
    if active
        .snapshot
        .job
        .as_ref()
        .is_none_or(|j| j.id != job_id || j.state != AnalyticsJobState::Completed)
    {
        return Err(stale());
    }
    let output = active.snapshot.output.as_ref().ok_or_else(stale)?;
    let previous = active
        .snapshot
        .definition
        .as_ref()
        .filter(|d| d.name == name)
        .cloned();
    let def = AnalyticsDefinition {
        id: previous
            .as_ref()
            .map_or_else(|| request.to_string(), |d| d.id.clone()),
        name: name.into(),
        inputs: active
            .snapshot
            .datasets
            .iter()
            .map(|d| AnalyticsInput {
                kind: d.kind,
                alias: d.alias.clone(),
                columns: d.columns.clone(),
            })
            .collect(),
        config: output.config.clone(),
    };
    definitions::save(profiles.directory(), &def, previous, output).await?;
    active.snapshot.definition = Some(def.clone());
    active.saves.insert(request, (job_id, name.into()));
    active.changed();
    Ok(def)
}
