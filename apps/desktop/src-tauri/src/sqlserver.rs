//! SQL Server editor sessions opened from a saved catalog or the environment launcher.
pub(crate) mod grid;
#[cfg(test)]
mod live_fixture;
pub(crate) mod movement;
#[cfg(test)]
mod profile_fixture;

use crate::query_export::{QueryOrigin, ResultCapture, RunCapture, UNCONFIRMED_OUTCOME};
use crate::workbench::sqlserver::SavedSqlServer;
use datastratum_core::{
    EditorPage, ExportTransaction, QueryExportChunk, QueryExportSink, QueryResultSource,
    QueryRunSource,
};
use datastratum_sqlserver::{
    CatalogColumn, Connect, DEFAULT_PAGE_SIZE, Error, Execution, ExportItem, Identity, Kind,
    Objects, RetainedBatch, Session, SqlServerOpened,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::{Manager, State, WebviewWindow};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore, watch};
use uuid::Uuid;

const GONE: &str = "This SQL Server tab has closed. Open a new tab.";
const BUSY: &str = "The tab has a request in progress.";
const RESULT_GONE: &str = "This SQL Server result is no longer available.";
const DUPLICATE: &str =
    "This SQL Server run was already submitted. Verify its outcome from a fresh query.";
static PAGE_READS: Semaphore = Semaphore::const_new(8);

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum Failure {
    Local(&'static str),
    Source(String),
    Native(Error),
}
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self::Native(e)
    }
}
impl Failure {
    fn message(self) -> String {
        match self {
            Self::Local(message) => message.into(),
            Self::Source(message) => message,
            Self::Native(error) if error.kind == Kind::Busy => BUSY.into(),
            Self::Native(error) => {
                let mut message = error.to_string();
                if error.may_have_effects {
                    message.push_str(". Earlier database effects are possible. Verify the outcome before retrying.");
                }
                message
            }
        }
    }
    fn export_message(self) -> String {
        let unconfirmed = matches!(&self, Self::Native(error)
        if error.kind == Kind::OutcomeUnknown
            || error.connection_retired && error.may_have_effects
                && matches!(error.kind,
                    Kind::Connection | Kind::Limit | Kind::UnsupportedType | Kind::MoneyProjectionRequired
                ));
        let message = self.message();
        if unconfirmed {
            format!("{UNCONFIRMED_OUTCOME}{message}")
        } else {
            message
        }
    }
}
type Result<T> = std::result::Result<T, Failure>;

enum Latest {
    Complete(Uuid, Arc<RetainedBatch>),
    Failed(Error),
}

struct Editor {
    owner: String,
    saved: Option<SavedSqlServer>,
    identity: Identity,
    latest: Option<Latest>,
    connection: Arc<AsyncMutex<Session>>,
    executing: Option<(Uuid, watch::Sender<bool>)>,
    last_sequence: u32,
    /// Set when a page release keeps this editor for its running export: it then
    /// refuses new runs and exports, and is removed once the export ends.
    kept_for_export: bool,
    _permit: OwnedSemaphorePermit,
}
#[derive(Clone)]
pub(crate) struct SqlServer {
    enabled: bool,
    directory: Arc<PathBuf>,
    opens: Arc<Semaphore>,
    movement_connections: Arc<Semaphore>,
    editors: Arc<Mutex<HashMap<Uuid, Editor>>>,
    /// How many times each window's page was replaced. An open reads its window's
    /// count when it starts and keeps its editor only while it is unchanged; locked
    /// before `editors` wherever both are held.
    pages: Arc<Mutex<HashMap<String, u64>>>,
    grids: grid::Grids,
}

/// The error of an open whose page was replaced before its editor was kept.
const PAGE_REPLACED: &str =
    "The window was reloaded while this SQL Server tab was opening, so its session was closed.";
/// Close the SQL Server editors and Data tabs of a replaced page; see
/// `workbench_windows::page_loaded` and `SqlServer::release_page`.
pub(crate) fn release_page_editors<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    owner: &str,
) -> crate::workbench_windows::Release {
    let exporting = crate::query_export::exporting_editors(app);
    match app.try_state::<SqlServer>() {
        Some(server) => crate::workbench_windows::release(server.release_page(owner, &exporting)),
        None => crate::workbench_windows::release(std::future::ready(())),
    }
}

impl SqlServer {
    #[cfg(test)]
    pub(crate) fn new(enabled: bool) -> Self {
        Self::with_result_directory(enabled, std::env::temp_dir())
    }

    pub(crate) fn with_result_directory(enabled: bool, directory: PathBuf) -> Self {
        Self {
            enabled,
            directory: Arc::new(directory),
            opens: Arc::new(Semaphore::new(8)),
            movement_connections: Arc::new(Semaphore::new(8)),
            editors: Arc::new(Mutex::new(HashMap::new())),
            pages: Arc::default(),
            grids: Arc::default(),
        }
    }
    pub(crate) fn release_window(&self, owner: &str) {
        // The window is gone: forget how often its page was replaced. An open it
        // started after a reload no longer matches its page, and is refused.
        self.pages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(owner);
        if let Ok(mut editors) = self.editors() {
            editors.retain(|_, tab| {
                if tab.owner != owner {
                    return true;
                }
                if let Some((_, cancel)) = &tab.executing {
                    cancel.send_replace(true);
                }
                false
            });
        }
        if let Ok(mut grids) = self.grids.lock() {
            grids.retain(|_, tab| {
                if tab.owner != owner {
                    return true;
                }
                tab.cancel_count();
                false
            });
        }
    }
    /// A window's page was replaced and its editor and Data tab ids went with it. Close
    /// the window's editors as their Close does: the running statement is cancelled now
    /// and the session ends, which rolls back an open transaction. An editor running
    /// a query export stays until that export ends, since the export list can still
    /// cancel it; meanwhile it refuses new runs, which only the replaced page could
    /// send. The window's Data tabs are retired too: a running read or count is told
    /// to stop now, and each tab's session ends once its request has.
    pub(crate) fn release_page(
        &self,
        owner: &str,
        exporting: &crate::query_export::ExportingEditors,
    ) -> impl std::future::Future<Output = ()> + Send + use<> {
        let grids = self.release_page_grids(owner);
        let mut kept = Vec::new();
        let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        *pages.entry(owner.to_owned()).or_default() += 1;
        if let Ok(mut editors) = self.editors() {
            editors.retain(|id, tab| {
                if tab.owner != owner {
                    return true;
                }
                if exporting.contains(*id) {
                    tab.kept_for_export = exporting.stops_new_runs(*id);
                    kept.push(*id);
                    return true;
                }
                if let Some((_, cancel)) = &tab.executing {
                    cancel.send_replace(true);
                }
                false
            });
        }
        let editors = self.editors.clone();
        let exporting = exporting.clone();
        let exports = async move {
            for id in kept {
                exporting.ended(id).await;
                if let Ok(mut editors) = editors.lock() {
                    editors.remove(&id);
                }
            }
        };
        async move {
            tokio::join!(grids, exports);
        }
    }

    /// The page of window `owner` that is current now.
    fn page(&self, owner: &str) -> u64 {
        let pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        pages.get(owner).copied().unwrap_or_default()
    }

    /// Hold the page counts while an open keeps its editor, if `page` of window `owner`
    /// is still current; `None` when the page was replaced since the open started.
    fn current_page(
        &self,
        owner: &str,
        page: u64,
    ) -> Option<std::sync::MutexGuard<'_, HashMap<String, u64>>> {
        let pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        (pages.get(owner).copied().unwrap_or_default() == page).then_some(pages)
    }

    fn editors(&self) -> Result<std::sync::MutexGuard<'_, HashMap<Uuid, Editor>>> {
        self.editors.lock().map_err(|_| Failure::Local(GONE))
    }

    pub(crate) async fn release_catalog(&self, catalog: Uuid) -> std::result::Result<(), String> {
        let tabs = {
            let mut editors = self.editors().map_err(Failure::message)?;
            editors
                .extract_if(|_, tab| {
                    tab.saved
                        .as_ref()
                        .is_some_and(|source| source.catalog == catalog)
                })
                .map(|(_, tab)| tab)
                .collect::<Vec<_>>()
        };
        for tab in &tabs {
            if let Some((_, cancel)) = &tab.executing {
                cancel.send_replace(true);
            }
        }
        let grids = self.release_saved_grids(catalog).await;
        let mut unconfirmed = false;
        for tab in tabs {
            unconfirmed |= tab.connection.lock().await.shutdown().await.is_err();
        }
        if unconfirmed {
            Err("A SQL Server tab did not confirm closure.".into())
        } else {
            grids.map_err(Failure::message)
        }
    }

    pub(crate) fn saved_source(&self, id: Uuid, owner: &str) -> Result<Option<SavedSqlServer>> {
        let editors = self.editors()?;
        Ok(tab(&editors, id, owner)?.saved.clone())
    }

    pub(crate) async fn open_fresh(&self, id: Uuid, owner: &str) -> Result<Session> {
        match self.saved_source(id, owner)? {
            Some(source) => source.open().await.map_err(Failure::Source),
            None => Ok(Session::connect(Connect::from_environment()?).await?),
        }
    }
    /// The editor's session, for the catalog and diagram commands. An editor a
    /// release kept for its export refuses them, the diagram's schema change included:
    /// only the replaced page knew its id.
    fn session(&self, id: Uuid, owner: &str) -> Result<OwnedMutexGuard<Session>> {
        let editors = self.editors()?;
        let tab = tab(&editors, id, owner)?;
        if tab.kept_for_export {
            return Err(Failure::Local(crate::query_export::KEPT_FOR_EXPORT));
        }
        tab.connection
            .clone()
            .try_lock_owned()
            .map_err(|_| Failure::Local(BUSY))
    }
    fn claim(
        &self,
        id: Uuid,
        owner: &str,
        run: Uuid,
        sequence: u32,
        previous_run: Option<Uuid>,
        cancel: watch::Sender<bool>,
    ) -> Result<OwnedMutexGuard<Session>> {
        let mut editors = self.editors()?;
        let tab = tab_mut(&mut editors, id, owner)?;
        check_run(tab, sequence, previous_run)?;
        let session = tab
            .connection
            .clone()
            .try_lock_owned()
            .map_err(|_| Error::busy())?;
        if !session.is_open() {
            return Err(Failure::Local(GONE));
        }
        // A duplicate dispatch may represent a lost acknowledgement after writes.
        tab.last_sequence = sequence;
        tab.executing = Some((run, cancel));
        tab.latest = None;
        Ok(session)
    }

    fn finish(
        &self,
        id: Uuid,
        owner: &str,
        sequence: u32,
        run: Uuid,
        result: std::result::Result<RetainedBatch, Error>,
    ) -> Result<Arc<RetainedBatch>> {
        let mut editors = self.editors()?;
        let result = result.map(Arc::new);
        let tab = tab_mut(&mut editors, id, owner)?;
        if tab.last_sequence != sequence || tab.executing.is_none() {
            return Err(Failure::Local(GONE));
        }
        tab.executing = None;
        tab.latest = Some(match &result {
            Ok(batch) => Latest::Complete(run, batch.clone()),
            Err(error) => Latest::Failed(error.clone()),
        });
        result.map_err(Failure::from)
    }

    fn result(&self, id: Uuid, owner: &str, run: Uuid) -> Result<Arc<RetainedBatch>> {
        let editors = self.editors()?;
        match &tab(&editors, id, owner)?.latest {
            Some(Latest::Complete(actual, batch)) if *actual == run => Ok(batch.clone()),
            _ => Err(Failure::Local(RESULT_GONE)),
        }
    }

    pub(crate) async fn execute_editor(
        &self,
        id: Uuid,
        owner: &str,
        request_id: Uuid,
        sequence: u32,
        sql: &str,
        time_limit: Option<std::time::Duration>,
    ) -> Result<Execution> {
        let (cancel, token) = watch::channel(false);
        let mut session = self.claim(id, owner, request_id, sequence, None, cancel)?;
        let run = Uuid::new_v4();
        session.set_time_limit(time_limit);
        let result = session
            .execute_retained_in(sql, token, &self.directory)
            .await;
        let batch = self.finish(id, owner, sequence, run, result)?;
        Ok(batch.execution(run.to_string()))
    }

    #[cfg(test)]
    pub(crate) fn fixture_editor(&self, owner: &str, session: Session) -> Uuid {
        let id = Uuid::new_v4();
        self.editors.lock().unwrap().insert(
            id,
            Editor {
                owner: owner.into(),
                saved: None,
                identity: session.identity().clone(),
                latest: None,
                connection: Arc::new(AsyncMutex::new(session)),
                executing: None,
                last_sequence: 0,
                kept_for_export: false,
                _permit: self.opens.clone().try_acquire_owned().unwrap(),
            },
        );
        id
    }

    pub(crate) async fn check_export_workspace(
        &self,
        workbench: &crate::workbench::Workbench,
        window: &str,
        editor: &str,
    ) -> std::result::Result<(), String> {
        if let Some(source) = self
            .saved_source(parse_id(editor)?, window)
            .map_err(Failure::message)?
        {
            workbench.sqlserver_source(source.catalog, self).await?;
        }
        Ok(())
    }

    pub(crate) async fn capture_result(
        &self,
        source: &QueryResultSource,
        window: &str,
    ) -> std::result::Result<ResultCapture, String> {
        let id = export_tab(&source.session_id, &source.editor_id)?;
        let run = parse_id(&source.run_id)?;
        let batch = self.result(id, window, run).map_err(Failure::message)?;
        let index = source.result as usize;
        let set = batch
            .sets
            .get(index)
            .filter(|set| u32::from(set.batch_index()) == source.statement)
            .ok_or(RESULT_GONE)?;
        let origin = {
            let editors = self.editors().map_err(Failure::message)?;
            let tab = tab(&editors, id, window).map_err(Failure::message)?;
            if tab.kept_for_export {
                return Err(crate::query_export::KEPT_FOR_EXPORT.into());
            }
            origin(tab, id)
        };
        let state = self.clone();
        let owner = window.to_owned();
        let reader_state = self.clone();
        let reader_owner = owner.clone();
        let guard = Arc::new(move || {
            let state = state.clone();
            let owner = owner.clone();
            Box::pin(async move {
                state
                    .result(id, &owner, run)
                    .map(|_| ())
                    .map_err(Failure::message)
            }) as crate::query_export::ExportFuture<()>
        });
        Ok(ResultCapture {
            origin,
            columns: set.columns().to_vec(),
            rows: set.len() as u64,
            text_unavailable: None,
            entire_unavailable: set
                .limited()
                .then(|| "The original result was only partially captured.".into()),
            read: Arc::new(move |request| {
                let state = reader_state.clone();
                let owner = reader_owner.clone();
                Box::pin(async move {
                    let batch = state.result(id, &owner, run).map_err(Failure::message)?;
                    let page = read_page(batch, index, request.index, request.size)
                        .await
                        .map_err(Failure::message)?;
                    state.result(id, &owner, run).map_err(Failure::message)?;
                    Ok(page)
                })
            }),
            guard,
        })
    }

    pub(crate) async fn capture_run(
        &self,
        source: &QueryRunSource,
        window: &str,
    ) -> std::result::Result<RunCapture, String> {
        let id = export_tab(&source.session_id, &source.editor_id)?;
        let previous_run = source
            .previous_run_id
            .as_deref()
            .map(parse_id)
            .transpose()?;
        let sequence = source
            .sequence
            .ok_or("This SQL Server export run has no execution sequence.")?;
        if !source.bindings.is_empty() {
            return Err("SQL Server export does not take external bindings.".into());
        }
        let selected = export_scope(&source.sql, source.start, source.end)
            .map_err(Failure::message)?
            .to_owned();
        let origin = {
            let editors = self.editors().map_err(Failure::message)?;
            let tab = tab(&editors, id, window).map_err(Failure::message)?;
            check_run(tab, sequence, previous_run).map_err(Failure::message)?;
            origin(tab, id)
        };
        let captured_run = Arc::new(Mutex::new(None));
        let dispatched = captured_run.clone();
        let state = self.clone();
        let owner = window.to_owned();
        let review_sql = selected.clone();
        let execute = Box::new(move |sink: QueryExportSink| {
            Box::pin(async move {
                let run = parse_id(sink.run_id())?;
                *dispatched.lock().map_err(|_| GONE)? = Some(run);
                state
                    .run_export(id, &owner, run, sequence, previous_run, &selected, sink)
                    .await
                    .map_err(Failure::export_message)
            }) as crate::query_export::ExportFuture<()>
        });
        let state = self.clone();
        let owner = window.to_owned();
        Ok(RunCapture {
            origin,
            execute,
            review_sql,
            guard: Arc::new(move || {
                let state = state.clone();
                let owner = owner.clone();
                let captured_run = captured_run.clone();
                Box::pin(async move {
                    let run = *captured_run.lock().map_err(|_| GONE)?;
                    if let Some(run) = run {
                        return state
                            .result(id, &owner, run)
                            .map(|_| ())
                            .map_err(Failure::message);
                    }
                    let editors = state.editors().map_err(Failure::message)?;
                    let tab = tab(&editors, id, &owner).map_err(Failure::message)?;
                    check_run(tab, sequence, previous_run).map_err(Failure::message)
                })
            }),
        })
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The export captures one exact editor dispatch."
    )]
    async fn run_export(
        &self,
        id: Uuid,
        owner: &str,
        run: Uuid,
        sequence: u32,
        previous_run: Option<Uuid>,
        sql: &str,
        sink: QueryExportSink,
    ) -> Result<()> {
        let (signal, cancel) = watch::channel(sink.is_cancelled());
        let mut session = self.claim(id, owner, run, sequence, previous_run, signal.clone())?;
        sink.dispatching(before_batch(session.transaction()));
        let result = {
            let output = sink.clone();
            let execute = session.execute_export_in(sql, cancel, &self.directory, move |item| {
                let output = output.clone();
                async move {
                    if !output.is_closed() {
                        let chunk = match item {
                            ExportItem::Columns(columns) => QueryExportChunk::Columns(columns),
                            ExportItem::Row(row) => QueryExportChunk::Rows(vec![row]),
                        };
                        let _ = output.send(chunk).await;
                    }
                }
            });
            tokio::pin!(execute);
            tokio::select! {
                result = &mut execute => result,
                () = sink.cancelled() => {
                    signal.send_replace(true);
                    execute.await
                }
            }
        };
        sink.after_statement(export_transaction(session.transaction()));
        self.finish(id, owner, sequence, run, result)?;
        Ok(())
    }
}

/// The export's transaction from the session's last observed `@@TRANCOUNT`: open
/// while it is above zero, unknown when the session has no observed state.
/// The batch is sent whole, so a transaction it begins itself is not visible before
/// it: only one already open is. The state after the batch settles the rest.
fn before_batch(observed: Option<datastratum_sqlserver::Transaction>) -> ExportTransaction {
    match export_transaction(observed) {
        ExportTransaction::Open => ExportTransaction::Open,
        _ => ExportTransaction::Unknown,
    }
}

fn export_transaction(observed: Option<datastratum_sqlserver::Transaction>) -> ExportTransaction {
    match observed {
        Some(transaction) if transaction.depth > 0 => ExportTransaction::Open,
        Some(_) => ExportTransaction::Idle,
        None => ExportTransaction::Unknown,
    }
}

fn tab<'a>(editors: &'a HashMap<Uuid, Editor>, id: Uuid, owner: &str) -> Result<&'a Editor> {
    let tab = editors
        .get(&id)
        .filter(|tab| tab.owner == owner)
        .ok_or(Failure::Local(GONE))?;
    if let Some(source) = &tab.saved {
        source.check().map_err(Failure::Source)?;
    }
    Ok(tab)
}

fn tab_mut<'a>(
    editors: &'a mut HashMap<Uuid, Editor>,
    id: Uuid,
    owner: &str,
) -> Result<&'a mut Editor> {
    let tab = editors
        .get_mut(&id)
        .filter(|tab| tab.owner == owner)
        .ok_or(Failure::Local(GONE))?;
    if let Some(source) = &tab.saved {
        source.check().map_err(Failure::Source)?;
    }
    Ok(tab)
}

fn check_run(tab: &Editor, sequence: u32, previous: Option<Uuid>) -> Result<()> {
    let latest = match &tab.latest {
        Some(Latest::Complete(id, _)) => Some(*id),
        _ => None,
    };
    admit_run(
        tab.kept_for_export,
        tab.executing.is_some(),
        tab.last_sequence,
        latest,
        sequence,
        previous,
    )
}

/// Whether an editor admits run `sequence` after run `previous`: `latest` is the
/// editor's last completed run.
fn admit_run(
    kept_for_export: bool,
    executing: bool,
    last_sequence: u32,
    latest: Option<Uuid>,
    sequence: u32,
    previous: Option<Uuid>,
) -> Result<()> {
    if kept_for_export {
        return Err(Failure::Local(crate::query_export::KEPT_FOR_EXPORT));
    }
    if sequence <= last_sequence {
        return Err(Failure::Local(DUPLICATE));
    }
    if executing {
        return Err(Error::busy().into());
    }
    if previous.is_some() && latest != previous {
        return Err(Failure::Local(RESULT_GONE));
    }
    Ok(())
}

fn parse_id(value: &str) -> std::result::Result<Uuid, String> {
    Uuid::parse_str(value).map_err(|_| GONE.into())
}

fn export_tab(session: &str, editor: &str) -> std::result::Result<Uuid, String> {
    let id = parse_id(session)?;
    if id != parse_id(editor)? {
        return Err(GONE.into());
    }
    Ok(id)
}

fn origin(tab: &Editor, id: Uuid) -> QueryOrigin {
    let (connection_id, connection_revision) =
        tab.saved.as_ref().map_or((id, 0), |source| source.owner);
    QueryOrigin {
        connection_id: connection_id.to_string(),
        connection_revision,
        database: tab.identity.database.clone(),
        role: tab.identity.database_user.clone(),
        editor_id: id.to_string(),
    }
}

fn export_scope(source: &str, start: u32, end: u32) -> Result<&str> {
    let scope = if start == end { "batch" } else { "selection" };
    let selected = datastratum_sqlserver::scoped_sql(source, scope, start, end)?;
    match datastratum_sqlserver::batches(selected)?.as_slice() {
        [batch] => Ok(batch),
        _ => Err(Failure::Local(
            "Choose one SQL Server batch to export. GO repetition is unavailable for this action.",
        )),
    }
}

#[tauri::command]
pub(crate) fn sqlserver_format(sql: String) -> Result<String> {
    Ok(datastratum_sqlserver::format_sql(&sql)?)
}

#[tauri::command]
pub(crate) fn sqlserver_launcher(state: State<'_, SqlServer>) -> bool {
    state.enabled
}

#[tauri::command]
pub(crate) async fn sqlserver_live_diagram(
    window: WebviewWindow,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    page: datastratum_core::DiagramPage,
) -> Result<datastratum_core::LiveDiagram> {
    crate::workbench::live_diagram::check_page(&page).map_err(|_| {
        Failure::Local("The diagram search or page cursor exceeds its supported size.")
    })?;
    let origin = state.diagram_origin(session_id, window.label())?;
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::Diagram,
        datastratum_core::UsageEngine::Sqlserver,
    );
    let mut session = state.session(session_id, window.label())?;
    if !grid::same_target(&origin, session.identity()) {
        return Err(Failure::Local(
            "The database selected for this diagram changed.",
        ));
    }
    Ok(session.live_diagram(&page).await?)
}

type DiagramReviewResult<T> = std::result::Result<T, String>;
impl SqlServer {
    fn diagram_origin(&self, id: Uuid, owner: &str) -> Result<Identity> {
        let editors = self.editors()?;
        Ok(tab(&editors, id, owner)?.identity.clone())
    }
}
fn diagram_scope(
    window: &WebviewWindow,
    source: &datastratum_core::LiveDiagramTarget,
) -> DiagramReviewResult<(Uuid, crate::workbench::live_diagram::schema::Scope)> {
    use crate::workbench::live_diagram::schema::Scope;
    if source.engine != datastratum_core::DiagramEngine::Sqlserver {
        return Err("The schema request is not for SQL Server.".into());
    }
    let id = source.session_id.parse().map_err(|_| GONE)?;
    Ok((id, Scope::SqlServer(window.label().into(), id)))
}

#[tauri::command]
pub(crate) async fn sqlserver_diagram_schema_review(
    window: WebviewWindow,
    state: State<'_, SqlServer>,
    reviews: State<'_, crate::workbench::live_diagram::schema::Reviews>,
    source: datastratum_core::LiveDiagramTarget,
    change: datastratum_core::DiagramChange,
    expected: Vec<datastratum_core::DiagramObject>,
) -> DiagramReviewResult<datastratum_core::DiagramSchemaReview> {
    let (id, scope) = diagram_scope(&window, &source)?;
    let origin = state
        .diagram_origin(id, window.label())
        .map_err(Failure::message)?;
    let mut session = state
        .session(id, window.label())
        .map_err(Failure::message)?;
    if !grid::same_target(&origin, session.identity()) {
        return Err("The database selected for this diagram changed.".into());
    }
    let database = session.identity().database.clone();
    let current = session
        .read_diagram_schema(&change)
        .await
        .map_err(|error| error.to_string())?;
    let plan = crate::workbench::live_diagram::schema::approved_plan(
        source.engine,
        change,
        &expected,
        current,
        None,
    )?;
    reviews.remember(scope, source, database, plan, &expected)
}

#[tauri::command]
pub(crate) async fn sqlserver_diagram_schema_apply(
    window: WebviewWindow,
    state: State<'_, SqlServer>,
    reviews: State<'_, crate::workbench::live_diagram::schema::Reviews>,
    source: datastratum_core::LiveDiagramTarget,
    review_id: Uuid,
) -> DiagramReviewResult<datastratum_core::DiagramSchemaOutcome> {
    let (id, scope) = diagram_scope(&window, &source)?;
    let origin = state
        .diagram_origin(id, window.label())
        .map_err(Failure::message)?;
    reviews
        .apply(scope, source, review_id, async |plan| {
            use datastratum_application::read_activity::ReadActivity;
            use datastratum_core::{DiagramSchemaOutcome, DiagramSchemaOutcomeKind};
            let journal = "The local activity journal could not record the schema change.";
            let mut session = match state.session(id, window.label()) {
                Ok(session) if grid::same_target(&origin, session.identity()) => session,
                Ok(_) => {
                    return DiagramSchemaOutcome::new(
                        DiagramSchemaOutcomeKind::Failed,
                        "The database selected for this diagram changed.",
                    );
                }
                Err(error) => {
                    return DiagramSchemaOutcome::new(
                        DiagramSchemaOutcomeKind::Failed,
                        error.message(),
                    );
                }
            };
            let opened = async {
                let saved = state
                    .saved_source(id, window.label())
                    .map_err(|_| journal)?;
                let (connection, revision, directory) = if let Some(saved) = saved {
                    (saved.owner.0, saved.owner.1, saved.profiles.directory())
                } else {
                    let directory = std::env::var_os("DATASTRATUM_STATE_DIR")
                        .map(std::path::PathBuf::from)
                        .map_or_else(|| window.app_handle().path().app_local_data_dir(), Ok)
                        .map_err(|_| journal)?;
                    (id, 0, directory)
                };
                let activity = crate::activity::journal(directory)
                    .await
                    .map_err(|_| journal)?;
                ReadActivity::open(activity, connection, revision)
                    .await
                    .map_err(|_| journal)
            }
            .await;
            let mut audit = match opened {
                Ok(audit) => audit,
                Err(problem) => {
                    return DiagramSchemaOutcome::new(DiagramSchemaOutcomeKind::Failed, problem);
                }
            };
            if audit.begin_sql(review_id).await.is_err() {
                let _ = audit.close().await;
                return DiagramSchemaOutcome::new(DiagramSchemaOutcomeKind::Failed, journal);
            }
            let mut result = session.apply_diagram_schema(&plan).await;
            if audit
                .finish(crate::workbench::live_diagram::schema::audit_state(&result))
                .await
                .is_err()
            {
                result
                    .message
                    .push_str(" The local activity journal could not record the result.");
            }
            let _ = audit.close().await;
            result
        })
        .await
}

#[tauri::command]
pub(crate) async fn sqlserver_diagram_schema_verify(
    window: WebviewWindow,
    state: State<'_, SqlServer>,
    reviews: State<'_, crate::workbench::live_diagram::schema::Reviews>,
    source: datastratum_core::LiveDiagramTarget,
    review_id: Uuid,
) -> DiagramReviewResult<datastratum_core::DiagramSchemaOutcome> {
    let (id, scope) = diagram_scope(&window, &source)?;
    let origin = state
        .diagram_origin(id, window.label())
        .map_err(Failure::message)?;
    reviews
        .verify(scope, &source, review_id, async |mut change| {
            let _permit = state.opens.clone().try_acquire_owned().map_err(
                |_| "Close another SQL Server tab before opening a verification session.",
            )?;
            let mut session = state
                .open_fresh(id, window.label())
                .await
                .map_err(Failure::message)?;
            if !grid::same_target(&origin, session.identity())
                || state
                    .diagram_origin(id, window.label())
                    .map_err(Failure::message)?
                    != origin
            {
                return Err("The database selected for this diagram changed.".into());
            }
            if matches!(change, datastratum_core::DiagramChange::RenameTable { .. }) {
                let original = session
                    .live_diagram(&datastratum_core::DiagramPage {
                        exact: Some(change.table().clone()),
                        ..Default::default()
                    })
                    .await
                    .map_err(|error| error.to_string())?;
                if original.objects.is_empty() {
                    change = crate::workbench::live_diagram::schema::renamed_evidence(change);
                }
            }
            let read = session
                .read_diagram_schema(&change)
                .await
                .map_err(|error| error.to_string());
            if state
                .diagram_origin(id, window.label())
                .map_err(Failure::message)?
                != origin
            {
                return Err(GONE.into());
            }
            read
        })
        .await
}

#[tauri::command]
pub(crate) fn sqlserver_diagram_schema_pending(
    window: WebviewWindow,
    reviews: State<'_, crate::workbench::live_diagram::schema::Reviews>,
    source: datastratum_core::LiveDiagramTarget,
) -> DiagramReviewResult<Option<datastratum_core::DiagramSchemaPending>> {
    let (_, scope) = diagram_scope(&window, &source)?;
    reviews.pending(&scope, &source)
}

#[tauri::command]
pub(crate) async fn sqlserver_open<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    workspace_key: Option<Uuid>,
    catalog_session: Option<Uuid>,
) -> Result<SqlServerOpened> {
    // The page this open belongs to, read before any wait: a reload while the saved
    // source waits for its workspace lock must count against this open.
    let page = state.page(window.label());
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::SqlEditor,
        datastratum_core::UsageEngine::Sqlserver,
    );
    let saved = match (workspace_key, catalog_session) {
        (Some(key), Some(catalog)) => {
            let workspace = saved_workspace(&window, key)?;
            Some(
                workspace
                    .workbench
                    .sqlserver_source(catalog, &state)
                    .await
                    .map_err(Failure::Source)?,
            )
        }
        (None, None) if state.enabled => None,
        (None, None) => return Err(Failure::Local("Open a saved SQL Server connection first.")),
        _ => return Err(Failure::Local(GONE)),
    };
    let permit = state
        .opens
        .clone()
        .try_acquire_owned()
        .map_err(|_| Failure::Local("Close a SQL Server tab before opening another."))?;
    let session = match &saved {
        Some(source) => source.open().await.map_err(Failure::Source)?,
        None => Session::connect(Connect::from_environment()?).await?,
    };
    let id = Uuid::new_v4();
    let identity = session.identity().clone();
    crate::usage_statistics::connected(
        datastratum_core::UsageEngine::Sqlserver,
        Some(&identity.version),
    );
    let Some(_pages) = state.current_page(window.label(), page) else {
        let _ = session.close().await;
        return Err(Failure::Local(PAGE_REPLACED));
    };
    let mut editors = state.editors()?;
    if window
        .app_handle()
        .get_webview_window(window.label())
        .is_none()
    {
        return Err(Failure::Local(GONE));
    }
    if let Some(source) = &saved {
        source.check().map_err(Failure::Source)?;
    }
    editors.insert(
        id,
        Editor {
            owner: window.label().into(),
            saved,
            identity: identity.clone(),
            latest: None,
            connection: Arc::new(AsyncMutex::new(session)),
            executing: None,
            last_sequence: 0,
            kept_for_export: false,
            _permit: permit,
        },
    );
    Ok(SqlServerOpened {
        session_id: id.to_string(),
        identity,
    })
}

fn saved_workspace<R: tauri::Runtime>(
    window: &WebviewWindow<R>,
    key: Uuid,
) -> Result<Arc<crate::workspaces::Workspace>> {
    window
        .try_state::<crate::workspaces::Workspaces>()
        .and_then(|registry| registry.get_for(window.label(), key))
        .filter(|workspace| !workspace.is_closing())
        .ok_or(Failure::Local(GONE))
}

#[tauri::command]
#[allow(
    clippy::too_many_arguments,
    reason = "Tauri supplies the window and state separately from the existing catalog request fields."
)]
pub(crate) async fn sqlserver_objects<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    after_id: i32,
    limit: u16,
    search: Option<String>,
    schema: Option<String>,
    exact: Option<bool>,
    workspace_key: Option<Uuid>,
) -> Result<Objects> {
    if let Some(key) = workspace_key {
        let workspace = saved_workspace(&window, key)?;
        return workspace
            .workbench
            .sqlserver_catalog(session_id, async |session| {
                session
                    .objects_matching(
                        after_id,
                        limit,
                        search.as_deref().unwrap_or_default(),
                        schema.as_deref(),
                        exact.unwrap_or(false),
                    )
                    .await
            })
            .await
            .map_err(Failure::Source);
    }
    let mut session = state.session(session_id, window.label())?;
    if search.is_none() && schema.is_none() {
        return Ok(session.objects(after_id, limit).await?);
    }
    Ok(session
        .objects_matching(
            after_id,
            limit,
            search.as_deref().unwrap_or_default(),
            schema.as_deref(),
            exact.unwrap_or(false),
        )
        .await?)
}

#[tauri::command]
pub(crate) async fn sqlserver_columns(
    window: WebviewWindow,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    object_id: i32,
) -> Result<Vec<CatalogColumn>> {
    Ok(state
        .session(session_id, window.label())?
        .columns(object_id)
        .await?)
}

#[tauri::command]
#[allow(
    clippy::too_many_arguments,
    reason = "The command accepts the existing editor range and a per-tab execution sequence."
)]
pub(crate) async fn sqlserver_execute<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    request_id: Uuid,
    sequence: u32,
    sql: String,
    scope: String,
    start: u32,
    end: u32,
    time_limit_seconds: Option<u32>,
) -> Result<Execution> {
    let selected = datastratum_sqlserver::scoped_sql(&sql, &scope, start, end)?;
    // The editor screen sends the operator's choice for this saved connection,
    // if any. Without one, a saved Production connection gets the Production
    // default and any other session runs until it ends or is cancelled.
    let production = state
        .saved_source(session_id, window.label())?
        .is_some_and(|saved| saved.production);
    let time_limit =
        datastratum_core::editor_time_limit(time_limit_seconds, production).map_err(|_| {
            Failure::Local(
                "The statement time limit must be between 1 second and 7 days, or no limit.",
            )
        })?;
    state
        .execute_editor(
            session_id,
            window.label(),
            request_id,
            sequence,
            selected,
            time_limit,
        )
        .await
}

#[tauri::command]
pub(crate) async fn sqlserver_page<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    run_id: Uuid,
    result: u32,
    index: u32,
    size: Option<u32>,
) -> Result<EditorPage> {
    let batch = state.result(session_id, window.label(), run_id)?;
    let page = read_page(batch, result as usize, index, size).await?;
    state.result(session_id, window.label(), run_id)?;
    Ok(page)
}

async fn read_page(
    batch: Arc<RetainedBatch>,
    set: usize,
    index: u32,
    size: Option<u32>,
) -> Result<EditorPage> {
    let permit = PAGE_READS
        .try_acquire()
        .map_err(|_| Failure::Local("Result pages are busy. Try again."))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        batch
            .sets
            .get(set)
            .and_then(|set| set.page(index, size.unwrap_or(DEFAULT_PAGE_SIZE)))
            .ok_or(Failure::Local(RESULT_GONE))
    })
    .await
    .map_err(|_| Failure::Local("The result page worker stopped."))?
}

#[tauri::command]
pub(crate) fn sqlserver_execution<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    sequence: u32,
) -> Result<Option<Execution>> {
    let editors = state.editors()?;
    let tab = tab(&editors, session_id, window.label())?;
    if tab.last_sequence != sequence {
        return Ok(None);
    }
    match &tab.latest {
        Some(Latest::Complete(run, batch)) => Ok(Some(batch.execution(run.to_string()))),
        Some(Latest::Failed(error)) => Err(error.clone().into()),
        None => Ok(None),
    }
}

#[tauri::command]
pub(crate) fn sqlserver_cancel<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    request_id: Uuid,
) -> Result<()> {
    let editors = state.editors()?;
    let tab = tab(&editors, session_id, window.label())?;
    if let Some((actual, cancel)) = &tab.executing
        && *actual == request_id
    {
        cancel.send_replace(true);
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn sqlserver_close<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    discard: Option<bool>,
) -> Result<()> {
    let mut editors = state.editors()?;
    if editors.contains_key(&session_id) {
        let tab = tab(&editors, session_id, window.label())?;
        let session = tab
            .connection
            .try_lock()
            .map_err(|_| Failure::Local(BUSY))?;
        if session.transaction().is_some_and(|t| t.depth > 0) && !discard.unwrap_or_default() {
            return Err(Failure::Local(
                "This tab has an open transaction. Confirm rollback and close or return to the tab.",
            ));
        }
    }
    editors.remove(&session_id);
    Ok(())
}

#[cfg(test)]
mod page_tests {
    use super::SqlServer;

    /// An open started before its window's page was replaced keeps no editor; one
    /// started after, or in another window, does.
    #[test]
    fn an_open_keeps_its_editor_only_while_its_page_is_current() {
        let server = SqlServer::new(true);
        let started = server.page("main");
        drop(server.release_page("main", &Default::default()));
        assert!(server.current_page("main", started).is_none());
        let next = server.page("main");
        assert_eq!(next, started + 1);
        assert!(server.current_page("main", next).is_some());
        assert!(server.current_page("other", server.page("other")).is_some());
    }

    /// A destroyed window's page count is forgotten; another window's stays.
    #[test]
    fn a_destroyed_windows_page_count_is_forgotten() {
        let server = SqlServer::new(true);
        drop(server.release_page("closed", &Default::default()));
        drop(server.release_page("open", &Default::default()));
        let started = server.page("closed");
        assert_eq!(started, 1);
        server.release_window("closed");
        assert!(!server.pages.lock().unwrap().contains_key("closed"));
        assert!(server.current_page("closed", started).is_none());
        assert_eq!(server.page("open"), 1);
    }

    /// An editor a release kept for its running export refuses the next run that
    /// it would otherwise admit; the others keep their own reasons.
    #[test]
    fn an_editor_kept_for_its_export_admits_no_run() {
        use super::{Failure, admit_run};
        let previous = Some(uuid::Uuid::new_v4());
        assert!(admit_run(false, false, 3, previous, 4, previous).is_ok());
        let kept = admit_run(true, false, 3, previous, 4, previous);
        assert!(matches!(
            kept,
            Err(Failure::Local(message)) if message == crate::query_export::KEPT_FOR_EXPORT
        ));
        assert!(admit_run(false, false, 3, previous, 3, previous).is_err());
        assert!(admit_run(false, true, 3, previous, 4, previous).is_err());
        assert!(admit_run(false, false, 3, None, 4, previous).is_err());
        assert!(admit_run(false, false, 3, previous, 4, None).is_ok());
    }
}

#[cfg(test)]
mod export_transaction_tests {
    use super::{ExportTransaction, before_batch, export_transaction};
    use datastratum_core::{QueryExportChunk, QueryExportSink};
    use datastratum_sqlserver::Transaction;
    use std::sync::{Arc, Mutex};

    fn sink(seen: Arc<Mutex<Vec<ExportTransaction>>>) -> QueryExportSink {
        QueryExportSink::new(
            "run".into(),
            |_| Box::pin(async { Ok(()) }),
            |_| Ok(()),
            || false,
            || false,
            || Box::pin(std::future::pending()),
        )
        .on_transaction(move |state| seen.lock().unwrap().push(state))
    }

    /// The state reported around one SQL Server batch, as `run_export` reports it.
    fn reported(before: Option<Transaction>, after: Option<Transaction>) -> ExportTransaction {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = sink(Arc::clone(&seen));
        sink.dispatching(before_batch(before));
        tauri::async_runtime::block_on(sink.send(QueryExportChunk::Columns(Vec::new()))).unwrap();
        sink.after_statement(export_transaction(after));
        *seen.lock().unwrap().last().unwrap()
    }

    #[test]
    fn an_export_batch_records_the_trancount_around_it() {
        let depth = |depth| Some(Transaction { depth, state: 1 });
        // Open before the batch: open, whatever the batch did.
        assert_eq!(reported(depth(1), depth(0)), ExportTransaction::Open);
        // A transaction the batch began and left open.
        assert_eq!(reported(depth(0), depth(1)), ExportTransaction::Open);
        // None open before or after.
        assert_eq!(reported(depth(0), depth(0)), ExportTransaction::Idle);
        // The session lost its observed state.
        assert_eq!(reported(depth(0), None), ExportTransaction::Unknown);
        assert_eq!(reported(None, None), ExportTransaction::Unknown);
    }
}
