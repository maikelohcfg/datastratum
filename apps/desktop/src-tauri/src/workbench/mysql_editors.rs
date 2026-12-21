//! Native SQL tabs attached to a verified MySQL-family catalog.
mod export;
mod results;
mod runner;

use super::page_editors::OvertakenClose;
use super::{State, Workbench, catalog::source_matches, mysql::MysqlSession};
use crate::{
    activity::journal,
    editor_commands::{byte_offset, editor_range, local_text, text_scope},
    profiles::{Profiles, id},
};
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    EditorCloseError, EditorRange, EditorScope, EditorStartError, EditorTransaction,
    MysqlCatalogSource, MysqlEditorOutline, MysqlEditorPage, MysqlEditorSnapshot,
};
use datastratum_mysql::{EditorCancel, MysqlEditor};
use datastratum_sql_text::{MAX_SQL_BYTES, Statement, mysql};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

const MAX_EDITORS: usize = 8;
const SOURCE_GONE: &str = "This SQL tab’s saved database session is no longer current.";
const TAB_GONE: &str = "This SQL editor is no longer available.";
const MODE_GONE: &str = "The editor could not confirm its SQL mode.";

#[derive(Default)]
pub(super) struct MysqlEditors {
    open: HashMap<Uuid, Arc<Tab>>,
    closed: VecDeque<CloseReceipt>,
}

struct CloseReceipt {
    editor: Uuid,
    opening: Uuid,
    result: Result<(), String>,
}

struct Runtime {
    editor: MysqlEditor,
    audit: ReadActivity,
}

struct Tab {
    request: Uuid,
    owner: (Uuid, u32),
    profiles: Profiles,
    retiring: AtomicBool,
    /// Set when a page release keeps this tab for its running export: it then
    /// refuses new runs and exports, and closes once the export ends.
    kept_for_export: AtomicBool,
    /// Counted in `orphans` from a close that gave up waiting, or from an open that a
    /// reload overtook, until the session is released or the tab dropped.
    orphaned: AtomicBool,
    orphans: Arc<AtomicUsize>,
    cancel: EditorCancel,
    runtime: AsyncMutex<Option<Runtime>>,
    view: Mutex<runner::View>,
    closed: AsyncMutex<Option<Result<(), String>>>,
}

impl Drop for Tab {
    /// The last owner of an orphaned tab is gone, whatever ended it: its place is free.
    fn drop(&mut self) {
        if self.orphaned.swap(false, Ordering::AcqRel) {
            self.orphans.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Tab {
    /// Whether this tab's close has ended.
    fn is_closed(&self) -> bool {
        self.closed
            .try_lock()
            .is_ok_and(|receipt| receipt.is_some())
    }

    /// Keep this tab's place among its profile's eight until its session is released:
    /// its close, or its drop, gives the place back.
    fn count_as_orphan(&self) {
        if !self.orphaned.swap(true, Ordering::AcqRel) {
            self.orphans.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn view(&self) -> MutexGuard<'_, runner::View> {
        self.view.lock().expect("SQL editor state mutex poisoned")
    }

    fn mode(&self) -> Result<String, String> {
        self.view()
            .snapshot
            .sql_mode
            .clone()
            .ok_or_else(|| MODE_GONE.into())
    }

    async fn current_revision(&self) -> Result<(), String> {
        let owner = self.owner;
        self.profiles
            .run(move |registry| registry.check_revision(owner))
            .await
    }
}

/// Tests: make the next MySQL or MariaDB SQL tab run that records an outcome panic.
#[cfg(test)]
pub(crate) fn unwind_next_run_after_record() {
    runner::UNWIND_AFTER_RECORD.store(true, Ordering::Release);
}

impl MysqlEditors {
    pub(super) fn forget(&mut self, released: &[Uuid]) {
        self.open.retain(|id, _| !released.contains(id));
    }

    pub(super) async fn close_all(self) -> Result<(), String> {
        let mut closing = tokio::task::JoinSet::new();
        for tab in self.open.into_values() {
            tab.retire();
            closing.spawn(async move { tab.close().await });
        }
        let mut error = None;
        while let Some(done) = closing.join_next().await {
            if let Err(cause) =
                done.unwrap_or_else(|_| Err("An editor shutdown could not be confirmed.".into()))
            {
                error = Some(cause);
            }
        }
        error.map_or(Ok(()), Err)
    }
}

impl Workbench {
    async fn mysql_source<'a>(
        &self,
        state: &'a mut State,
        source: &MysqlCatalogSource,
    ) -> Result<&'a mut MysqlSession, String> {
        self.check_saved_source(state).await?;
        match state {
            State::Mysql(session) if source_matches(source, &session.target) => Ok(session),
            _ => Err(SOURCE_GONE.into()),
        }
    }

    async fn mysql_tab(
        &self,
        source: &MysqlCatalogSource,
        editor: &str,
    ) -> Result<Arc<Tab>, String> {
        let editor = id(editor)?;
        let mut state = self.state.lock().await;
        self.mysql_source(&mut state, source)
            .await?
            .editors
            .open
            .get(&editor)
            .cloned()
            .ok_or_else(|| TAB_GONE.into())
    }

    async fn open_mysql_tab(
        &self,
        source: MysqlCatalogSource,
        request: Uuid,
    ) -> Result<MysqlEditorSnapshot, String> {
        let page = self.page_editors.page();
        let mut state = self.state.lock().await;
        let session = self.mysql_source(&mut state, &source).await?;
        if let Some(tab) = session.editors.open.values().find(|t| t.request == request) {
            return Ok(tab.view().snapshot.clone());
        }
        if session
            .editors
            .closed
            .iter()
            .any(|receipt| receipt.opening == request)
        {
            return Err("This open request belongs to a closed SQL tab.".into());
        }
        // A statement still running after its tab closed keeps the tab's place, in
        // this session and in a later one of the same profile.
        let orphans = self.page_editors.mysql_orphans(session.owner.0);
        let running = orphans.load(Ordering::Acquire);
        if session.editors.open.len() + running >= MAX_EDITORS {
            return Err(if running == 0 {
                "A database workspace supports eight concurrent SQL tabs. Close a tab to open another.".into()
            } else {
                "A database workspace supports eight concurrent SQL tabs, including closed tabs whose statement or session is still ending on the server. Close a tab, or wait for those statements to end, to open another.".into()
            });
        }
        let owner = session.owner;
        let profiles = session.profiles.clone();
        let database = session.target.database.clone();
        let material = profiles
            .run(move |registry| {
                if database.is_empty() {
                    registry.saved_material(owner)
                } else {
                    registry.saved_material_for_database(owner, &database)
                }
            })
            .await?;
        let connection = material.connect_mysql_query().await.map_err(|check| {
            match (check.server_code, check.sqlstate) {
                (Some(code), Some(state)) => {
                    format!("{} ({code} · SQLSTATE {state})", check.message)
                }
                _ => check.message,
            }
        })?;
        let editor = connection.into_editor().await.map_err(|error| {
            match (&error.code, &error.sqlstate) {
                (Some(code), Some(state)) => format!("{error} ({code} · SQLSTATE {state})"),
                _ => error.to_string(),
            }
        })?;
        let audit = async {
            let activity = journal(profiles.directory()).await?;
            ReadActivity::open(activity, owner.0, owner.1)
                .await
                .map_err(|_| String::from("Could not register the SQL session on this device."))
        }
        .await;
        let audit = match audit {
            Ok(audit) => audit,
            Err(cause) => {
                let _ = editor.close().await;
                return Err(cause);
            }
        };
        let editor_id = audit.session_id();
        let snapshot = MysqlEditorSnapshot {
            source: source.clone(),
            editor_id: editor_id.to_string(),
            available: true,
            sql_mode: mysql::validate_mode(&editor.state().sql_mode)
                .is_ok()
                .then(|| editor.state().sql_mode.clone()),
            autocommit: Some(editor.state().autocommit),
            transaction: if editor.state().in_transaction {
                EditorTransaction::Active
            } else {
                EditorTransaction::Idle
            },
            batch: None,
        };
        let tab = Arc::new(Tab {
            request,
            owner,
            profiles,
            retiring: AtomicBool::new(false),
            kept_for_export: AtomicBool::new(false),
            orphaned: AtomicBool::new(false),
            orphans,
            cancel: editor.cancel_handle(),
            runtime: AsyncMutex::new(Some(Runtime { editor, audit })),
            view: Mutex::new(runner::View::new(snapshot.clone())),
            closed: Default::default(),
        });
        self.page_editors.opened(editor_id).await;
        let refused = match self.mysql_source(&mut state, &source).await {
            Ok(session) => {
                let listed = Arc::downgrade(&tab);
                let listed: std::sync::Weak<dyn super::page_editors::PageEditor> = listed;
                if self.page_editors.register(page, editor_id, listed) {
                    session.editors.open.insert(editor_id, tab);
                    return Ok(snapshot);
                }
                super::page_editors::PAGE_REPLACED.to_owned()
            }
            Err(error) => error,
        };
        // The tab is listed nowhere, so nothing else can reach it. It keeps its place
        // among the profile's eight tabs as an orphan until its session is released,
        // and the workspace is not held while the server disconnects it.
        let how = self.page_editors.overtaken_close();
        if how != OvertakenClose::Uncounted {
            tab.count_as_orphan();
        }
        if how != OvertakenClose::UnderLock {
            drop(state);
        }
        let probe = Arc::clone(&tab);
        self.page_editors
            .closing(editor_id, move || probe.is_closed())
            .await;
        let _ = tab.close().await;
        Err(refused)
    }
}

#[tauri::command]
pub(crate) async fn mysql_editor_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    request_id: String,
) -> Result<MysqlEditorSnapshot, String> {
    let opened = workbench.open_mysql_tab(source, id(&request_id)?).await;
    if opened.is_ok() && crate::usage_statistics::enabled() {
        crate::usage_statistics::feature(
            datastratum_core::UsageFeature::SqlEditor,
            workbench.mysql_usage_engine().await,
        );
    }
    opened
}

async fn plan(
    sql: String,
    start: u32,
    end: u32,
    scope: EditorScope,
    mode: String,
) -> Result<Vec<Statement>, String> {
    if sql.len() > MAX_SQL_BYTES {
        return Err("This SQL draft exceeds 512 KiB.".into());
    }
    local_text(move || {
        mysql::plan(&sql, start, end, text_scope(scope), &mode).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub(crate) async fn mysql_editor_outline(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    editor_id: String,
    sql: String,
) -> Result<MysqlEditorOutline, String> {
    if sql.len() > MAX_SQL_BYTES {
        return Err("The SQL draft exceeds the editor size limit.".into());
    }
    let tab = workbench.mysql_tab(&source, &editor_id).await?;
    let mode = tab.mode()?;
    let outline =
        local_text(move || mysql::outline(&sql, &mode).map_err(|e| e.to_string())).await?;
    tab.current_revision().await?;
    Ok(outline)
}

#[tauri::command]
pub(crate) async fn mysql_editor_preview(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    editor_id: String,
    sql: String,
    start: u32,
    end: u32,
    scope: EditorScope,
) -> Result<Vec<EditorRange>, String> {
    let tab = workbench.mysql_tab(&source, &editor_id).await?;
    let mode = tab.mode()?;
    let statements = plan(sql, start, end, scope, mode).await?;
    tab.current_revision().await?;
    Ok(statements.iter().map(editor_range).collect())
}

#[tauri::command]
pub(crate) async fn mysql_editor_validate_format(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    editor_id: String,
    sql: String,
    start: u32,
    end: u32,
    formatted: String,
) -> Result<(), String> {
    let mode = workbench.mysql_tab(&source, &editor_id).await?.mode()?;
    if sql.len() > MAX_SQL_BYTES || formatted.len() > MAX_SQL_BYTES || start > end {
        return Err("The format request exceeds its source bounds.".into());
    }
    local_text(move || {
        let from = byte_offset(&sql, start).ok_or("Invalid format range.")?;
        let to = byte_offset(&sql, end).ok_or("Invalid format range.")?;
        let mut candidate = sql.clone();
        if start != end {
            mysql::plan(
                &sql,
                start,
                end,
                datastratum_sql_text::Scope::Selection,
                &mode,
            )
            .map_err(|e| e.to_string())?;
            candidate.replace_range(from..to, &formatted);
        } else {
            candidate = formatted;
        }
        mysql::validate_format(&sql, &candidate, &mode).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn mysql_editor_run(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    editor_id: String,
    sql: String,
    start: u32,
    end: u32,
    scope: EditorScope,
    previous_run_id: Option<String>,
    time_limit_seconds: Option<u32>,
) -> Result<MysqlEditorSnapshot, EditorStartError> {
    let rejected = |message: String| EditorStartError::Rejected { message };
    let time_limit = datastratum_core::editor_time_limit(
        time_limit_seconds,
        workbench.production_target().await,
    )
    .map_err(|error| rejected(error.to_string()))?;
    let tab = workbench
        .mysql_tab(&source, &editor_id)
        .await
        .map_err(rejected)?;
    let mode = tab.mode().map_err(rejected)?;
    let statements = plan(sql, start, end, scope, mode.clone())
        .await
        .map_err(rejected)?;
    tab.current_revision().await.map_err(rejected)?;
    tab.start(
        statements,
        scope,
        mode,
        previous_run_id.as_deref(),
        time_limit,
    )
    .map_err(rejected)
}

#[tauri::command]
pub(crate) async fn mysql_editor_status(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    editor_id: String,
) -> Result<MysqlEditorSnapshot, String> {
    Ok(workbench
        .mysql_tab(&source, &editor_id)
        .await?
        .view()
        .snapshot
        .clone())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn mysql_editor_page(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    editor_id: String,
    run_id: String,
    statement: usize,
    result: usize,
    page: usize,
    page_size: Option<usize>,
) -> Result<MysqlEditorPage, String> {
    let tab = workbench.mysql_tab(&source, &editor_id).await?;
    let set = {
        let view = tab.view();
        if view.snapshot.batch.as_ref().is_none_or(|b| b.id != run_id) {
            return Err("The result belongs to a previous run.".into());
        }
        view.results
            .get(statement)
            .and_then(|sets| sets.get(result))
            .cloned()
            .ok_or("This result page is unavailable.")?
    };
    let result = results::page(set, page, page_size).await?;
    let tab = workbench.mysql_tab(&source, &editor_id).await?;
    if tab
        .view()
        .snapshot
        .batch
        .as_ref()
        .is_none_or(|b| b.id != run_id)
    {
        return Err("The result belongs to a previous run.".into());
    }
    Ok(result)
}

#[tauri::command]
pub(crate) async fn mysql_editor_cancel(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    editor_id: String,
    run_id: String,
) -> Result<MysqlEditorSnapshot, String> {
    let tab = workbench.mysql_tab(&source, &editor_id).await?;
    tab.request_cancel(&run_id).await?;
    Ok(tab.view().snapshot.clone())
}

#[tauri::command]
pub(crate) async fn mysql_editor_close(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    editor_id: String,
) -> Result<(), EditorCloseError> {
    let unconfirmed = |message| EditorCloseError::Unconfirmed { message };
    let released = |message| EditorCloseError::Released { message };
    let editor_id = id(&editor_id).map_err(unconfirmed)?;
    let tab = {
        let mut state = workbench.state.lock().await;
        let registry = &workbench
            .mysql_source(&mut state, &source)
            .await
            .map_err(unconfirmed)?
            .editors;
        if let Some(receipt) = registry.closed.iter().find(|r| r.editor == editor_id) {
            return receipt.result.clone().map_err(released);
        }
        let tab = registry
            .open
            .get(&editor_id)
            .cloned()
            .ok_or_else(|| unconfirmed(TAB_GONE.into()))?;
        tab.retire();
        tab
    };
    let result = tab.close().await;
    let mut state = workbench.state.lock().await;
    if let State::Mysql(session) = &mut *state
        && source_matches(&source, &session.target)
        && session.editors.open.remove(&editor_id).is_some()
    {
        if session.editors.closed.len() == 512 {
            session.editors.closed.pop_front();
        }
        session.editors.closed.push_back(CloseReceipt {
            editor: editor_id,
            opening: tab.request,
            result: result.clone(),
        });
    }
    result.map_err(released)
}
