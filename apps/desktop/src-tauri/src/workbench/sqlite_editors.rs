//! SQL editors are children of an admitted native file session. Each tab owns one SQLite connection.
mod export;
mod runner;
use super::page_editors::OvertakenClose;
use super::{
    State, Workbench,
    sqlite_files::{self, LocalSession},
};
use crate::{
    activity::journal,
    editor_commands::{byte_offset, local_text},
    profiles::{Profiles, id},
};
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    EditorCloseError, EditorPage, EditorRange, EditorScope, EditorStartError, EditorTransaction,
    SqliteEditorSnapshot,
};
use datastratum_sql_text::MAX_SQL_BYTES;
use datastratum_sqlite::editor;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

const TAB_GONE: &str = "This SQLite editor is no longer available.";
const SOURCE_GONE: &str = "This SQLite file session has ended. Return to the connection receipt.";

#[derive(Default)]
pub(super) struct Editors {
    open: HashMap<Uuid, Arc<Tab>>,
    /// Tabs whose open a reload overtook, while they close outside the workspace
    /// state lock: they keep their place among the eight, and `close_all` waits for
    /// them.
    closing: HashMap<Uuid, Arc<Tab>>,
    closed: VecDeque<CloseReceipt>,
}
struct CloseReceipt {
    editor: Uuid,
    opening: Uuid,
    result: Result<(), String>,
}
struct Runtime {
    editor: Arc<Mutex<editor::Editor>>,
    audit: ReadActivity,
}
struct Tab {
    directory: std::path::PathBuf,
    opening: Uuid,
    retiring: AtomicBool,
    /// Set when a page release keeps this tab for its running export: it then
    /// refuses new runs and exports, and closes once the export ends.
    kept_for_export: AtomicBool,
    interrupt: Arc<editor::InterruptHandle>,
    runtime: AsyncMutex<Option<Runtime>>,
    view: Mutex<runner::View>,
    closed: AsyncMutex<Option<Result<(), String>>>,
    #[cfg(test)]
    lose_next_reply: AtomicBool,
    #[cfg(test)]
    pause_receipt: Mutex<Option<ReceiptGate>>,
}

/// Holds a run after a statement has returned, before the runner moves on.
#[cfg(test)]
struct ReceiptGate {
    observed: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
}

impl Tab {
    /// Whether this tab's close has ended.
    fn is_closed(&self) -> bool {
        self.closed
            .try_lock()
            .is_ok_and(|receipt| receipt.is_some())
    }

    fn view(&self) -> MutexGuard<'_, runner::View> {
        self.view
            .lock()
            .expect("SQLite editor state mutex poisoned")
    }
}
impl Editors {
    pub(super) fn forget(&mut self, released: &[Uuid]) {
        self.open.retain(|id, _| !released.contains(id));
    }

    pub(super) async fn close_all(self) -> Result<(), String> {
        for tab in self.open.values() {
            tab.retire();
        }
        let mut result = Ok(());
        // A closing tab's close is already running: this waits for it to end.
        for tab in self.open.into_values().chain(self.closing.into_values()) {
            if let Err(error) = tab.close().await {
                result = Err(error);
            }
        }
        result
    }
}

async fn source<'a>(state: &'a mut State, session: &str) -> Result<&'a mut LocalSession, String> {
    if matches!(&*state, State::Sqlite(s) if s.receipt.session_id == session) {
        sqlite_files::context(state).await;
        if let State::Sqlite(s) = state {
            return Ok(s);
        }
    }
    Err(SOURCE_GONE.into())
}

impl Workbench {
    async fn sqlite_tab(&self, session: &str, editor: &str) -> Result<Arc<Tab>, String> {
        let key = id(editor)?;
        let mut state = self.state.lock().await;
        source(&mut state, session)
            .await?
            .editors
            .open
            .get(&key)
            .cloned()
            .ok_or_else(|| TAB_GONE.into())
    }

    async fn open_sqlite_tab(
        &self,
        profiles: &Profiles,
        session_id: String,
        opening: Uuid,
    ) -> Result<SqliteEditorSnapshot, String> {
        let page = self.page_editors.page();
        let mut state = self.state.lock().await;
        let session = source(&mut state, &session_id).await?;
        if let Some(tab) = session.editors.open.values().find(|t| t.opening == opening) {
            if tab.retiring.load(Ordering::Acquire) {
                return Err(TAB_GONE.into());
            }
            return Ok(tab.view().snapshot.clone());
        }
        if session.editors.closed.iter().any(|r| r.opening == opening) {
            return Err(TAB_GONE.into());
        }
        if session.editors.open.len() + session.editors.closing.len() >= 8 {
            return Err("Close an existing query tab before opening a ninth tab.".into());
        }
        let file = session.file.clone();
        let editor = tokio::task::spawn_blocking(move || {
            file.lock()
                .map_err(|_| TAB_GONE.to_owned())?
                .open_editor()
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|_| TAB_GONE)??;
        let activity = journal(profiles.directory()).await?;
        let audit = ReadActivity::open(activity, id(&session.receipt.selection_id)?, 1)
            .await
            .map_err(|_| "Could not register the local SQL editor session.")?;
        let editor_id = audit.session_id();
        let snapshot = SqliteEditorSnapshot {
            session_id: session_id.clone(),
            request_id: opening.to_string(),
            editor_id: editor_id.to_string(),
            access: session.receipt.access,
            available: true,
            autocommit: Some(editor.autocommit()),
            transaction: EditorTransaction::Idle,
            batch: None,
        };
        let tab = Arc::new(Tab {
            directory: profiles.directory(),
            opening,
            retiring: Default::default(),
            kept_for_export: Default::default(),
            interrupt: editor.interrupt_handle(),
            runtime: AsyncMutex::new(Some(Runtime {
                editor: Arc::new(Mutex::new(editor)),
                audit,
            })),
            view: Mutex::new(runner::View::new(snapshot.clone())),
            closed: Default::default(),
            #[cfg(test)]
            lose_next_reply: Default::default(),
            #[cfg(test)]
            pause_receipt: Default::default(),
        });
        self.page_editors.opened(editor_id).await;
        let how;
        match source(&mut state, &session_id).await {
            Ok(current) => {
                let listed = Arc::downgrade(&tab);
                let listed: std::sync::Weak<dyn super::page_editors::PageEditor> = listed;
                if self.page_editors.register(page, editor_id, listed) {
                    current.editors.open.insert(editor_id, tab);
                    return Ok(snapshot);
                }
                // Listed nowhere, the tab keeps its place among the eight while it
                // closes, and the workspace is not held for its close.
                how = self.page_editors.overtaken_close();
                if how == OvertakenClose::Released {
                    current.editors.closing.insert(editor_id, Arc::clone(&tab));
                }
            }
            Err(error) => {
                // The workspace no longer has this source: close the tab as before.
                let _ = tab.close().await;
                return Err(error);
            }
        }
        if how != OvertakenClose::UnderLock {
            drop(state);
        }
        let probe = Arc::clone(&tab);
        self.page_editors
            .closing(editor_id, move || probe.is_closed())
            .await;
        let _ = tab.close().await;
        if how == OvertakenClose::Released {
            let mut state = self.state.lock().await;
            if let State::Sqlite(session) = &mut *state
                && session.receipt.session_id == session_id
            {
                session.editors.closing.remove(&editor_id);
            }
        }
        Err(super::page_editors::PAGE_REPLACED.into())
    }
}

fn range(unit: &editor::Unit) -> EditorRange {
    EditorRange {
        from: unit.from,
        to: unit.to,
        start_line: unit.start_line,
        end_line: unit.end_line,
    }
}
async fn plan(
    sql: String,
    start: u32,
    end: u32,
    scope: EditorScope,
) -> Result<Vec<editor::Unit>, String> {
    let scope = match scope {
        EditorScope::All => editor::Scope::All,
        EditorScope::Selection => editor::Scope::Selection,
        EditorScope::Statement => editor::Scope::Statement,
    };
    local_text(move || editor::plan(&sql, start, end, scope).map_err(|e| e.to_string())).await
}

#[tauri::command]
pub(crate) async fn sqlite_editor_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    session_id: String,
    request_id: String,
) -> Result<SqliteEditorSnapshot, String> {
    crate::usage_statistics::opened(
        workbench
            .open_sqlite_tab(&profiles, session_id, id(&request_id)?)
            .await,
        datastratum_core::UsageFeature::SqlEditor,
        datastratum_core::UsageEngine::Sqlite,
    )
}
#[tauri::command]
pub(crate) async fn sqlite_editor_status(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
) -> Result<SqliteEditorSnapshot, String> {
    Ok(workbench
        .sqlite_tab(&session_id, &editor_id)
        .await?
        .view()
        .snapshot
        .clone())
}
#[tauri::command]
pub(crate) async fn sqlite_editor_preview(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    sql: String,
    start: u32,
    end: u32,
    scope: EditorScope,
) -> Result<Vec<EditorRange>, String> {
    workbench.sqlite_tab(&session_id, &editor_id).await?;
    Ok(plan(sql, start, end, scope)
        .await?
        .iter()
        .map(range)
        .collect())
}
#[tauri::command]
pub(crate) async fn sqlite_editor_format(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    sql: String,
    start: u32,
    end: u32,
) -> Result<String, String> {
    workbench.sqlite_tab(&session_id, &editor_id).await?;
    if sql.len() > MAX_SQL_BYTES || start > end {
        return Err("The format request exceeds its source bounds.".into());
    }
    local_text(move || {
        let from = byte_offset(&sql, start).ok_or("Invalid format range.")?;
        let to = byte_offset(&sql, end).ok_or("Invalid format range.")?;
        let region = if start == end {
            0..sql.len()
        } else {
            editor::plan(&sql, start, end, editor::Scope::Selection).map_err(|e| e.to_string())?;
            from..to
        };
        let replacement = editor::format_sql(&sql[region.clone()]).map_err(|e| e.to_string())?;
        let mut candidate = sql.clone();
        candidate.replace_range(region, &replacement);
        editor::validate_format(&sql, &candidate).map_err(|e| e.to_string())?;
        Ok(replacement)
    })
    .await
}
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn sqlite_editor_run(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    sql: String,
    start: u32,
    end: u32,
    scope: EditorScope,
    request_id: String,
    previous_run_id: Option<String>,
    time_limit_seconds: Option<u32>,
) -> Result<SqliteEditorSnapshot, EditorStartError> {
    let rejected = |message: String| EditorStartError::Rejected { message };
    if sql.len() > MAX_SQL_BYTES {
        return Err(rejected("This SQL draft exceeds 512 KiB.".into()));
    }
    // A local file is never classified Production: no default limit.
    let time_limit = datastratum_core::editor_time_limit(time_limit_seconds, false)
        .map_err(|error| rejected(error.to_string()))?;
    let request = id(&request_id).map_err(rejected)?;
    let previous = previous_run_id
        .as_deref()
        .map(id)
        .transpose()
        .map_err(rejected)?;
    let tab = workbench
        .sqlite_tab(&session_id, &editor_id)
        .await
        .map_err(rejected)?;
    let digest = Sha256::new()
        .chain_update([scope as u8])
        .chain_update(start.to_le_bytes())
        .chain_update(end.to_le_bytes())
        .chain_update([u8::from(previous.is_some())])
        .chain_update(previous.unwrap_or(Uuid::nil()).as_bytes())
        .chain_update(sql.as_bytes())
        .finalize()
        .into();
    let statements = plan(sql, start, end, scope).await.map_err(rejected)?;
    tab.start(statements, scope, request, previous, digest, time_limit)
        .map_err(rejected)
}
#[tauri::command]
pub(crate) async fn sqlite_editor_cancel(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    run_id: String,
) -> Result<SqliteEditorSnapshot, String> {
    let tab = workbench.sqlite_tab(&session_id, &editor_id).await?;
    tab.cancel(&run_id)
}
#[tauri::command]
pub(crate) async fn sqlite_editor_page(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    run_id: String,
    statement: usize,
    page: usize,
    page_size: Option<usize>,
) -> Result<EditorPage, String> {
    let tab = workbench.sqlite_tab(&session_id, &editor_id).await?;
    let set = {
        let view = tab.view();
        if !view.snapshot.available || view.snapshot.batch.as_ref().is_none_or(|b| b.id != run_id) {
            return Err("The result no longer belongs to the active run.".into());
        }
        view.results
            .get(statement)
            .and_then(Option::as_ref)
            .cloned()
            .ok_or("This result page is unavailable.")?
    };
    let result = set.page(page, page_size).await?;
    let view = tab.view();
    if !view.snapshot.available || view.snapshot.batch.as_ref().is_none_or(|b| b.id != run_id) {
        return Err("The result no longer belongs to the active run.".into());
    }
    Ok(result)
}
#[tauri::command]
pub(crate) async fn sqlite_editor_close(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
) -> Result<(), EditorCloseError> {
    let uncertain = |message| EditorCloseError::Unconfirmed { message };
    let released = |message| EditorCloseError::Released { message };
    let key = id(&editor_id).map_err(uncertain)?;
    let tab = {
        let mut state = workbench.state.lock().await;
        let editors = &source(&mut state, &session_id)
            .await
            .map_err(uncertain)?
            .editors;
        if let Some(receipt) = editors.closed.iter().find(|r| r.editor == key) {
            return receipt.result.clone().map_err(released);
        }
        let tab = editors
            .open
            .get(&key)
            .cloned()
            .ok_or_else(|| uncertain(TAB_GONE.into()))?;
        tab.retire();
        tab
    };
    let result = tab.close().await;
    let mut state = workbench.state.lock().await;
    if let State::Sqlite(session) = &mut *state
        && session.receipt.session_id == session_id
        && session.editors.open.remove(&key).is_some()
    {
        if session.editors.closed.len() == 512 {
            session.editors.closed.pop_front();
        }
        session.editors.closed.push_back(CloseReceipt {
            editor: key,
            opening: tab.opening,
            result: result.clone(),
        });
    }
    result.map_err(released)
}

#[cfg(test)]
impl Workbench {
    pub(crate) async fn lose_sqlite_reply(&self, session: &str, editor: &str) {
        self.sqlite_tab(session, editor)
            .await
            .unwrap()
            .lose_next_reply
            .store(true, Ordering::Release);
    }

    /// Hold the tab's next statement after it returns: `observed` fires then, and
    /// the run goes on once the returned sender is used or dropped.
    pub(crate) async fn pause_sqlite_receipt(
        &self,
        session: &str,
        editor: &str,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let tab = self.sqlite_tab(session, editor).await.unwrap();
        let (observed, ready) = tokio::sync::oneshot::channel();
        let (resume, release) = tokio::sync::oneshot::channel();
        *tab.pause_receipt.lock().unwrap() = Some(ReceiptGate { observed, release });
        (ready, resume)
    }
}
