//! Each analytical tab has a separate connection to its source's admitted DuckDB instance.
mod export;
mod runner;

use super::page_editors::OvertakenClose;
use super::{
    State, Workbench,
    duckdb_sources::{self, LocalSource},
};
use crate::{
    activity::journal,
    editor_commands::{byte_offset, local_text},
    profiles::{Profiles, id},
};
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    DuckdbEditorSnapshot, EditorCloseError, EditorPage, EditorRange, EditorScope, EditorStartError,
};
use datastratum_duckdb::editor::{Editor, Failure, QueryError, Unit};
use datastratum_sql_text::MAX_SQL_BYTES;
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

const TAB_GONE: &str = "This DuckDB query tab is no longer available.";
const SOURCE_GONE: &str = "The DuckDB source session has ended. Open the connection receipt.";
const BUSY: &str = "The query tab has an active operation. Check its current status.";

#[derive(Default)]
pub(super) struct Editors {
    open: HashMap<Uuid, Arc<Tab>>,
    /// Tabs whose open a reload overtook, while they close outside the workspace
    /// state lock: they keep their place among the eight, and `close_all` waits for
    /// them.
    closing: HashMap<Uuid, Arc<Tab>>,
    closed: VecDeque<(Uuid, Uuid, Result<(), String>)>,
}

struct Tab {
    directory: std::path::PathBuf,
    opening: Uuid,
    retiring: AtomicBool,
    /// Set when a page release keeps this tab for its running export: it then
    /// refuses new runs and exports, and closes once the export ends.
    kept_for_export: AtomicBool,
    revoked: Arc<AtomicBool>,
    owner: super::state_cell::WeakStateCell,
    native: Arc<Mutex<Option<Editor>>>,
    parsing: Arc<AsyncMutex<()>>,
    audit: AsyncMutex<ReadActivity>,
    view: Mutex<runner::View>,
    closed: AsyncMutex<Option<Result<(), String>>>,
    #[cfg(test)]
    pause_receipt: Mutex<Option<ReceiptGate>>,
}

#[cfg(test)]
struct ReceiptGate {
    observed: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
}

fn checked<T>(result: Result<T, QueryError>, revoked: &AtomicBool) -> Result<T, String> {
    result.map_err(|error| {
        if matches!(error.kind, Failure::Source) {
            revoked.store(true, Ordering::Release);
        }
        error.message
    })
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
            .expect("DuckDB editor state mutex poisoned")
    }

    async fn parse<T: Send + 'static>(
        &self,
        parse: impl FnOnce(&Editor, &AtomicBool) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let parsing = self.parsing.clone().lock_owned().await;
        if self.retiring.load(Ordering::Acquire) {
            return Err(TAB_GONE.into());
        }
        // Parsing uses the tab's DuckDB connection: a tab a release kept for its
        // export lends it to no preview or format, which only the replaced page sends.
        if self.kept_for_export.load(Ordering::Acquire) {
            return Err(crate::query_export::KEPT_FOR_EXPORT.into());
        }
        if self
            .view()
            .snapshot
            .batch
            .as_ref()
            .is_some_and(|b| b.active)
        {
            return Err(BUSY.into());
        }
        let native = self.native.clone();
        let revoked = self.revoked.clone();
        let result = local_text(move || {
            let _parsing = parsing;
            let editor = native.try_lock().map_err(|_| BUSY)?;
            let editor = editor.as_ref().ok_or(TAB_GONE)?;
            let expired = |_| {
                revoked.store(true, Ordering::Release);
                SOURCE_GONE
            };
            editor.status().map_err(expired)?;
            let result = parse(editor, &revoked);
            editor.status().map_err(expired)?;
            result
        })
        .await;
        if self.revoked.load(Ordering::Acquire) {
            self.retire_owner().await;
            return Err(SOURCE_GONE.into());
        }
        if self.retiring.load(Ordering::Acquire) {
            return Err(TAB_GONE.into());
        }
        result
    }

    async fn retire_owner(&self) {
        if let Some(owner) = self.owner.upgrade() {
            let session = self.view().snapshot.session_id.clone();
            let mut state = owner.lock().await;
            if matches!(&*state, State::Duckdb(s) if s.receipt.session_id == session) {
                duckdb_sources::context(&mut state).await;
            }
        }
    }

    async fn plan(
        &self,
        sql: String,
        scope: EditorScope,
        start: u32,
        end: u32,
    ) -> Result<Vec<Unit>, String> {
        if sql.len() > MAX_SQL_BYTES {
            return Err("The SQL draft exceeds its size limit.".into());
        }
        self.parse(move |editor, revoked| checked(editor.plan(&sql, scope, start, end), revoked))
            .await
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
        let mut closed = Ok(());
        // A closing tab's close is already running: this waits for it to end.
        for tab in self.open.into_values().chain(self.closing.into_values()) {
            if let Err(e) = tab.close().await {
                closed = Err(e);
            }
        }
        closed
    }
}

async fn source<'a>(state: &'a mut State, session_id: &str) -> Result<&'a mut LocalSource, String> {
    if matches!(&*state, State::Duckdb(s) if s.receipt.session_id == session_id) {
        duckdb_sources::context(state).await;
        if let State::Duckdb(s) = state {
            return Ok(s);
        }
    }
    Err(SOURCE_GONE.into())
}

impl Workbench {
    async fn duck_tab(&self, session: &str, editor: &str) -> Result<Arc<Tab>, String> {
        let key = id(editor)?;
        let mut state = self.state.lock().await;
        source(&mut state, session)
            .await?
            .editors
            .open
            .get(&key)
            .filter(|tab| !tab.retiring.load(Ordering::Acquire))
            .cloned()
            .ok_or_else(|| TAB_GONE.into())
    }

    #[cfg(test)]
    pub(crate) async fn pause_duckdb_receipt(
        &self,
        session: &str,
        editor: &str,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let tab = self.duck_tab(session, editor).await.unwrap();
        let (observed, ready) = tokio::sync::oneshot::channel();
        let (resume, release) = tokio::sync::oneshot::channel();
        *tab.pause_receipt.lock().unwrap() = Some(ReceiptGate { observed, release });
        (ready, resume)
    }
}

#[tauri::command]
pub(crate) async fn duckdb_editor_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    session_id: String,
    request_id: String,
    table_id: Option<String>,
) -> Result<DuckdbEditorSnapshot, String> {
    let pages = workbench.page_editors.clone();
    let page = pages.page();
    let opening = id(&request_id)?;
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::SqlEditor,
        datastratum_core::UsageEngine::Duckdb,
    );
    // Admission outlives a dropped IPC response. Retrying the request therefore
    // observes the same tab even if the native open or journal admission was in flight.
    let owner = workbench.state.clone();
    let directory = profiles.directory();
    tokio::spawn(open_tab(
        owner, pages, page, directory, session_id, request_id, opening, table_id,
    ))
    .await
    .map_err(|_| "The query tab admission did not return its receipt.")?
}

#[allow(clippy::too_many_arguments)]
async fn open_tab(
    owner: super::state_cell::StateCell,
    pages: super::page_editors::PageEditors,
    page: u64,
    directory: std::path::PathBuf,
    session_id: String,
    request_id: String,
    opening: Uuid,
    table_id: Option<String>,
) -> Result<DuckdbEditorSnapshot, String> {
    let mut state = owner.lock().await;
    let session = source(&mut state, &session_id).await?;
    if let Some(tab) = session
        .editors
        .open
        .values()
        .find(|tab| tab.opening == opening)
    {
        let view = tab.view();
        if tab.retiring.load(Ordering::Acquire) || view.snapshot.table_id != table_id {
            return Err(TAB_GONE.into());
        }
        return Ok(view.snapshot.clone());
    }
    if session
        .editors
        .closed
        .iter()
        .any(|(_, prior, _)| *prior == opening)
    {
        return Err(TAB_GONE.into());
    }
    if session.editors.open.len() + session.editors.closing.len() >= 8 {
        return Err("Close an existing query tab before opening another.".into());
    }
    let editor = session
        .open_editor(table_id.as_deref())
        .await
        .map_err(|e| e.message)?;
    let audit = ReadActivity::open(
        journal(directory.clone()).await?,
        id(&session.receipt.selection_id)?,
        1,
    )
    .await
    .map_err(|_| "Could not register the DuckDB query tab.")?;
    let key = audit.session_id();
    let snapshot = DuckdbEditorSnapshot {
        session_id: session_id.clone(),
        request_id,
        editor_id: key.to_string(),
        kind: session.receipt.kind,
        table_id,
        relation: editor.relation().to_owned(),
        relation_name: editor.relation_name().to_owned(),
        columns: editor.columns().to_vec(),
        starter_sql: editor.starter(),
        available: true,
        batch: None,
    };
    let tab = Arc::new(Tab {
        directory,
        opening,
        retiring: Default::default(),
        kept_for_export: Default::default(),
        revoked: session.revoked.clone(),
        owner: owner.downgrade(),
        native: Arc::new(Mutex::new(Some(editor))),
        parsing: Default::default(),
        audit: AsyncMutex::new(audit),
        view: Mutex::new(runner::View::new(snapshot.clone())),
        closed: Default::default(),
        #[cfg(test)]
        pause_receipt: Default::default(),
    });
    pages.opened(key).await;
    let how;
    match source(&mut state, &session_id).await {
        Ok(source) => {
            let listed = Arc::downgrade(&tab);
            let listed: std::sync::Weak<dyn super::page_editors::PageEditor> = listed;
            if pages.register(page, key, listed) {
                source.editors.open.insert(key, tab);
                return Ok(snapshot);
            }
            // Listed nowhere, the tab keeps its place among the eight while it
            // closes, and the workspace is not held for its close.
            how = pages.overtaken_close();
            if how == OvertakenClose::Released {
                source.editors.closing.insert(key, Arc::clone(&tab));
            }
        }
        Err(e) => {
            // The workspace no longer has this source: close the tab as before.
            let _ = tab.close().await;
            return Err(e);
        }
    }
    if how != OvertakenClose::UnderLock {
        drop(state);
    }
    let probe = Arc::clone(&tab);
    pages.closing(key, move || probe.is_closed()).await;
    let _ = tab.close().await;
    if how == OvertakenClose::Released {
        let mut state = owner.lock().await;
        if let State::Duckdb(source) = &mut *state
            && source.receipt.session_id == session_id
        {
            source.editors.closing.remove(&key);
        }
    }
    Err(super::page_editors::PAGE_REPLACED.into())
}

#[tauri::command]
pub(crate) async fn duckdb_editor_status(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
) -> Result<DuckdbEditorSnapshot, String> {
    Ok(workbench
        .duck_tab(&session_id, &editor_id)
        .await?
        .view()
        .snapshot
        .clone())
}

#[tauri::command]
pub(crate) async fn duckdb_editor_preview(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    sql: String,
    start: u32,
    end: u32,
    scope: EditorScope,
) -> Result<Vec<EditorRange>, String> {
    let tab = workbench.duck_tab(&session_id, &editor_id).await?;
    Ok(tab
        .plan(sql, scope, start, end)
        .await?
        .into_iter()
        .map(|u| u.range)
        .collect())
}

#[tauri::command]
pub(crate) async fn duckdb_editor_format(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    sql: String,
    start: u32,
    end: u32,
) -> Result<String, String> {
    let tab = workbench.duck_tab(&session_id, &editor_id).await?;
    if sql.len() > MAX_SQL_BYTES || start > end {
        return Err("The format request exceeds its source bounds.".into());
    }
    tab.parse(move |editor, revoked| {
        let from = byte_offset(&sql, start).ok_or("Invalid format range.")?;
        let to = byte_offset(&sql, end).ok_or("Invalid format range.")?;
        let region = if start == end {
            0..sql.len()
        } else {
            checked(
                editor.plan(&sql, EditorScope::Selection, start, end),
                revoked,
            )?;
            from..to
        };
        checked(editor.format(&sql[region]), revoked)
    })
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn duckdb_editor_run(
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
) -> Result<DuckdbEditorSnapshot, EditorStartError> {
    let rejected = |message| EditorStartError::Rejected { message };
    if sql.len() > MAX_SQL_BYTES {
        return Err(rejected("The SQL draft exceeds its size limit.".into()));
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
        .duck_tab(&session_id, &editor_id)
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
    if let Some(snapshot) = tab
        .view()
        .admit(request, previous, digest)
        .map_err(rejected)?
    {
        return Ok(snapshot);
    }
    let units = match tab.plan(sql, scope, start, end).await {
        Ok(units) => units,
        Err(e) => {
            return tab
                .view()
                .admit(request, previous, digest)
                .map_err(rejected)?
                .ok_or_else(|| rejected(e));
        }
    };
    tab.start(units, scope, request, previous, digest, time_limit)
        .map_err(rejected)
}

#[tauri::command]
pub(crate) async fn duckdb_editor_cancel(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    run_id: String,
) -> Result<DuckdbEditorSnapshot, String> {
    workbench
        .duck_tab(&session_id, &editor_id)
        .await?
        .cancel(&run_id)
}

#[tauri::command]
pub(crate) async fn duckdb_editor_page(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
    run_id: String,
    statement: usize,
    page: usize,
    page_size: Option<usize>,
) -> Result<EditorPage, String> {
    let tab = workbench.duck_tab(&session_id, &editor_id).await?;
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
pub(crate) async fn duckdb_editor_close(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    editor_id: String,
) -> Result<(), EditorCloseError> {
    let uncertain = |message| EditorCloseError::Unconfirmed { message };
    let released = |message| EditorCloseError::Released { message };
    let key = id(&editor_id).map_err(uncertain)?;
    let mut state = workbench.state.lock().await;
    let session = source(&mut state, &session_id).await.map_err(uncertain)?;
    if let Some((_, _, result)) = session
        .editors
        .closed
        .iter()
        .find(|(editor, _, _)| *editor == key)
    {
        return result.clone().map_err(released);
    }
    let tab = session
        .editors
        .open
        .get(&key)
        .ok_or_else(|| uncertain(TAB_GONE.into()))?;
    let opening = tab.opening;
    let result = tab.close().await;
    session.editors.open.remove(&key);
    if session.editors.closed.len() == 512 {
        session.editors.closed.pop_front();
    }
    session
        .editors
        .closed
        .push_back((key, opening, result.clone()));
    result.map_err(released)
}
