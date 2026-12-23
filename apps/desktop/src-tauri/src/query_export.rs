//! Native query-result exports. The renderer supplies references and an explicit
//! scope; only the owning engine supplies columns and rows.
#[cfg(test)]
mod sqlserver_fixture;
mod worker;

use crate::{
    export_commands::Exports, export_picker, sqlserver::SqlServer, workbench::Workbench,
    workspaces::Scoped,
};
use datastratum_core::{
    Column, EditorPage, ExportCapability, ExportDestination, ExportFormat, ExportJob, ExportPhase,
    ExportTransaction, QueryExportEngine, QueryExportOptions, QueryExportRequest, QueryExportScope,
    QueryExportSink, QueryResultPage,
};
use datastratum_export::validate_query_schema;
use datastratum_export_jobs::Run;
use datastratum_export_jobs::{Admission, Destination, now_ms};
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::{State, WebviewWindow};
use uuid::Uuid;

pub(crate) type ExportFuture<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send>>;
pub(crate) type PageReader = Arc<dyn Fn(QueryResultPage) -> ExportFuture<EditorPage> + Send + Sync>;
pub(crate) type PublishGuard = Arc<dyn Fn() -> ExportFuture<()> + Send + Sync>;

pub(crate) const UNCONFIRMED_OUTCOME: &str = "Unconfirmed query outcome: ";
pub(crate) const OUTPUT_CLOSED: &str = "The file writer stopped receiving rows.";

fn record_failure(run: &Run, error: String) -> Result<(), String> {
    if let Some(reason) = error.strip_prefix(UNCONFIRMED_OUTCOME) {
        run.interrupt_unconfirmed_read(reason.to_owned())
    } else {
        run.abort(error)
    }
}

pub(crate) struct QueryOrigin {
    pub connection_id: String,
    pub connection_revision: u32,
    pub database: String,
    pub role: String,
    pub editor_id: String,
}

pub(crate) struct ResultCapture {
    pub origin: QueryOrigin,
    pub columns: Vec<Column>,
    pub rows: u64,
    pub entire_unavailable: Option<String>,
    /// Refuses every format when known columns cannot be written as text.
    pub text_unavailable: Option<String>,
    pub read: PageReader,
    pub guard: PublishGuard,
}

pub(crate) struct RunCapture {
    pub origin: QueryOrigin,
    pub review_sql: String,
    pub execute: Box<dyn FnOnce(QueryExportSink) -> ExportFuture<()> + Send>,
    pub guard: PublishGuard,
}

enum Capture {
    Result(ResultCapture),
    Run(RunCapture),
}

impl Capture {
    fn origin(&self) -> &QueryOrigin {
        match self {
            Self::Result(value) => &value.origin,
            Self::Run(value) => &value.origin,
        }
    }

    fn guard(&self) -> &PublishGuard {
        match self {
            Self::Result(value) => &value.guard,
            Self::Run(value) => &value.guard,
        }
    }

    fn format(&self, format: ExportFormat) -> Result<(), String> {
        let validated = match self {
            Self::Result(value) => {
                if let Some(reason) = &value.text_unavailable {
                    return Err(reason.clone());
                }
                validate_query_schema(format, &value.columns)
            }
            Self::Run(_) if format == ExportFormat::Parquet => {
                Err(datastratum_export::ExportError::ResultParquet)
            }
            Self::Run(_) => Ok(()),
        };
        validated.map_err(|error| error.to_string())
    }
}

async fn capture(
    workbench: &Workbench,
    server: &SqlServer,
    window: &str,
    request: &QueryExportRequest,
) -> Result<Capture, String> {
    use QueryExportEngine::*;
    match request {
        QueryExportRequest::Retained { source } => {
            if source
                .page
                .size
                .is_some_and(|size| !matches!(size, 25 | 50 | 100 | 250 | 500 | 1000))
            {
                return Err("Choose a supported number of rows per page.".into());
            }
            Ok(Capture::Result(match source.engine {
                Postgres => workbench.capture_pg_result(source).await?,
                Mysql => workbench.capture_mysql_result(source).await?,
                Sqlite => workbench.capture_sqlite_result(source).await?,
                Duckdb => workbench.capture_duckdb_result(source).await?,
                Sqlserver => {
                    server
                        .check_export_workspace(workbench, window, &source.editor_id)
                        .await?;
                    server.capture_result(source, window).await?
                }
            }))
        }
        QueryExportRequest::Run { source } => {
            if source.sql.len() > datastratum_sql_text::MAX_SQL_BYTES
                || source.sql.is_empty()
                || source.end < source.start
            {
                return Err("The SQL draft or selection exceeds the editor limits.".into());
            }
            Ok(Capture::Run(match source.engine {
                Postgres => workbench.capture_pg_run(source).await?,
                Mysql => workbench.capture_mysql_run(source).await?,
                Sqlite => workbench.capture_sqlite_run(source).await?,
                Duckdb => workbench.capture_duckdb_run(source).await?,
                Sqlserver => {
                    server
                        .check_export_workspace(workbench, window, &source.editor_id)
                        .await?;
                    server.capture_run(source, window).await?
                }
            }))
        }
    }
}

pub(crate) struct Grant {
    owner: Uuid,
    window: String,
    signature: [u8; 32],
    destination: Destination,
    created: Instant,
}

/// Close the SQL editors one workspace of a replaced page opened; see
/// `workbench_windows::page_loaded`. Every stop is signalled before this
/// returns; an editor running a query export is closed once that export ends.
pub(crate) fn release_page_editors<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    workspace: &crate::workspaces::Workspace,
) -> crate::workbench_windows::Release {
    crate::workbench_windows::release(workspace.workbench.release_editors(&exporting_editors(app)))
}

/// The app's editors with a query export in flight; none before exports start.
pub(crate) fn exporting_editors<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> ExportingEditors {
    use tauri::Manager;
    app.try_state::<crate::export_commands::Exports>()
        .map(|exports| exports.editors.clone())
        .unwrap_or_default()
}

/// The error of a run or export on an editor that a page release kept for its
/// running export.
pub(crate) const KEPT_FOR_EXPORT: &str = "The window was reloaded, so this SQL tab no longer runs statements. It closes once its export ends.";

/// The editors with a query export in flight, by editor id. A replaced page
/// leaves such an editor to its export, which the export list can still cancel.
#[derive(Clone)]
pub(crate) struct ExportingEditors(Arc<tokio::sync::watch::Sender<Vec<Uuid>>>);

impl Default for ExportingEditors {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::watch::Sender::new(Vec::new())))
    }
}

impl ExportingEditors {
    pub(crate) fn hold(&self, editor: Uuid) -> ExportHold {
        self.0.send_modify(|editors| editors.push(editor));
        ExportHold(self.clone(), editor)
    }

    pub(crate) fn contains(&self, editor: Uuid) -> bool {
        self.0.borrow().contains(&editor)
    }

    /// Wait until no export holds the editor.
    pub(crate) async fn ended(&self, editor: Uuid) {
        let _ = self
            .0
            .subscribe()
            .wait_for(|editors| !editors.contains(&editor))
            .await;
    }

    /// Whether a release that keeps `editor` for its export also refuses its new
    /// runs. Always, outside tests: no page can address the editor any more, so a
    /// later run on it would come from the replaced page.
    pub(crate) fn stops_new_runs(&self, editor: Uuid) -> bool {
        #[cfg(test)]
        if test_hooks().keep_runs.contains(&editor) {
            return false;
        }
        let _ = editor;
        true
    }

    /// Tests: the next export of `editor` sees the exit begin right after its admission.
    #[cfg(test)]
    pub(crate) fn exit_after_admission_for_test(editor: Uuid) {
        test_hooks().exit_after_admission.push(editor);
    }
    /// Let the release keep `editor`'s new runs, as before this check existed: the
    /// negative control of the tests that show the refusal.
    #[cfg(test)]
    pub(crate) fn keep_runs_for_test(editor: Uuid) {
        test_hooks().keep_runs.push(editor);
    }

    /// Hold `editor`'s next query export after its admission, before it writes: the
    /// export is listed as running and holds its editor. The receiver hears when it
    /// is held; the export goes on when the sender is used or dropped.
    #[cfg(test)]
    pub(crate) fn pause_export_for_test(
        editor: Uuid,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (held, seen) = tokio::sync::oneshot::channel();
        let (resume, resumed) = tokio::sync::oneshot::channel();
        test_hooks().gates.insert(editor, (held, resumed));
        (seen, resume)
    }
}

#[cfg(test)]
#[derive(Default)]
struct TestHooks {
    keep_runs: Vec<Uuid>,
    /// Editors whose next export sees the exit take its snapshot right after its
    /// admission, with the exit's cancels never run, as when they came before the record.
    exit_after_admission: Vec<Uuid>,
    gates: std::collections::HashMap<
        Uuid,
        (
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        ),
    >,
}

#[cfg(test)]
fn test_hooks() -> std::sync::MutexGuard<'static, TestHooks> {
    static HOOKS: std::sync::OnceLock<std::sync::Mutex<TestHooks>> = std::sync::OnceLock::new();
    HOOKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
async fn export_gate(editor: Option<Uuid>) {
    let gate = editor.and_then(|editor| test_hooks().gates.remove(&editor));
    if let Some((held, resume)) = gate {
        let _ = held.send(());
        let _ = resume.await;
    }
}

pub(crate) struct ExportHold(ExportingEditors, Uuid);

impl Drop for ExportHold {
    fn drop(&mut self) {
        let editor = self.1;
        self.0.0.send_modify(|editors| {
            if let Some(at) = editors.iter().position(|e| *e == editor) {
                editors.swap_remove(at);
            }
        });
    }
}

pub(crate) fn release_window(exports: &Exports, window: &str) {
    if let Ok(mut grants) = exports.query_grants.lock() {
        grants.retain(|_, grant| grant.window != window);
    }
}

fn signature<T: serde::Serialize>(value: &T) -> Result<[u8; 32], String> {
    Ok(
        Sha256::digest(serde_json::to_vec(value).map_err(|_| "Invalid query export request.")?)
            .into(),
    )
}

#[tauri::command]
pub(crate) async fn query_export_options(
    window: WebviewWindow,
    workbench: Scoped<Workbench>,
    server: State<'_, SqlServer>,
    request: QueryExportRequest,
) -> Result<QueryExportOptions, String> {
    let captured = capture(&workbench, &server, window.label(), &request).await?;
    let guard = Arc::clone(captured.guard());
    let mut options = QueryExportOptions {
        formats: ExportFormat::ALL
            .into_iter()
            .map(|format| ExportCapability {
                format,
                reason: captured.format(format).err(),
            })
            .collect(),
        entire_unavailable: None,
        page_unavailable: None,
        rows: None,
        page_rows: None,
        database: captured.origin().database.clone(),
        role: captured.origin().role.clone(),
        review_sql: None,
    };
    match (captured, request) {
        (Capture::Result(result), QueryExportRequest::Retained { source }) => {
            options.entire_unavailable = result.entire_unavailable;
            if options.entire_unavailable.is_none() {
                options.rows = Some(result.rows.to_string());
            }
            match (result.read)(source.page).await {
                Ok(page) => options.page_rows = Some(page.page.rows.len().to_string()),
                Err(error) => options.page_unavailable = Some(error),
            }
        }
        (Capture::Run(run), _) => options.review_sql = Some(run.review_sql),
        _ => unreachable!("request determines capture type"),
    }
    guard().await?;
    Ok(options)
}

fn chosen_rows(
    captured: &Capture,
    request: &QueryExportRequest,
    scope: QueryExportScope,
) -> Result<Option<ExportFuture<EditorPage>>, String> {
    match (captured, request, scope) {
        (Capture::Result(set), _, QueryExportScope::Entire) => {
            if let Some(restriction) = &set.entire_unavailable {
                return Err(restriction.clone());
            }
            Ok(None)
        }
        (Capture::Result(set), QueryExportRequest::Retained { source }, QueryExportScope::Page) => {
            Ok(Some((set.read)(source.page)))
        }
        (Capture::Run(_), _, QueryExportScope::Entire) => Ok(None),
        _ => Err("Choose Entire result for Run and export.".into()),
    }
}

#[tauri::command]
pub(crate) async fn query_export_pick_destination(
    window: WebviewWindow,
    workbench: Scoped<Workbench>,
    server: State<'_, SqlServer>,
    exports: State<'_, Exports>,
    request: QueryExportRequest,
    scope: QueryExportScope,
    format: ExportFormat,
) -> Result<Option<ExportDestination>, String> {
    exports.store()?;
    let captured = capture(&workbench, &server, window.label(), &request).await?;
    captured.format(format)?;
    if let Some(read) = chosen_rows(&captured, &request, scope)? {
        read.await?;
    }
    let label = window.label().to_owned();
    let name = export_picker::filename(None, "query-result", format);
    let Some(path) = export_picker::choose_query(window, name, format).await? else {
        return Ok(None);
    };
    let destination = Destination::capture(&path, format)?;
    (captured.guard())().await?;
    let token = Uuid::new_v4();
    let result = ExportDestination {
        token: token.to_string(),
        display_path: destination.path().display().to_string(),
    };
    let mut grants = exports
        .query_grants
        .lock()
        .map_err(|_| "Destination choices are unavailable.")?;
    grants.retain(|_, grant| grant.created.elapsed() < Duration::from_secs(3600));
    if grants.len() >= 128 {
        return Err("Close an unused export setup before choosing another destination.".into());
    }
    let digest = signature(&(&request, scope, format))?;
    grants.insert(
        token,
        Grant {
            owner: workbench.key(),
            window: label,
            signature: digest,
            destination,
            created: Instant::now(),
        },
    );
    Ok(Some(result))
}

#[tauri::command]
pub(crate) fn query_export_release_destination(
    window: WebviewWindow,
    workbench: Scoped<Workbench>,
    exports: State<'_, Exports>,
    token: Uuid,
) -> Result<(), String> {
    let mut grants = exports
        .query_grants
        .lock()
        .map_err(|_| "Destination choices are unavailable.")?;
    if grants
        .get(&token)
        .is_some_and(|grant| grant.owner == workbench.key() && grant.window == window.label())
    {
        grants.remove(&token);
    }
    Ok(())
}

#[tauri::command]
#[allow(
    clippy::too_many_arguments,
    reason = "Native job admission accepts an explicit source, scope, format and picker receipt."
)]
pub(crate) async fn query_export_start<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    workbench: Scoped<Workbench>,
    server: State<'_, SqlServer>,
    exports: State<'_, Exports>,
    request: QueryExportRequest,
    scope: QueryExportScope,
    format: ExportFormat,
    job_id: Uuid,
    destination_token: Uuid,
) -> Result<ExportJob, String> {
    // Takes no lock: the MySQL family was recorded when the connection was made.
    let engine = match match &request {
        QueryExportRequest::Retained { source } => source.engine,
        QueryExportRequest::Run { source } => source.engine,
    } {
        QueryExportEngine::Postgres => datastratum_core::UsageEngine::Postgresql,
        QueryExportEngine::Mysql => workbench.mysql_usage_engine(),
        QueryExportEngine::Sqlite => datastratum_core::UsageEngine::Sqlite,
        QueryExportEngine::Duckdb => datastratum_core::UsageEngine::Duckdb,
        QueryExportEngine::Sqlserver => datastratum_core::UsageEngine::Sqlserver,
    };
    let store = exports.store()?;
    let digest = signature(&(&request, scope, format))?;
    let signed = signature(&(
        "query",
        workbench.key(),
        window.label(),
        digest,
        destination_token,
    ))?;
    if let Some(prior) = store.replay(job_id, &signed)? {
        return Ok(prior);
    }
    let captured = capture(&workbench, &server, window.label(), &request).await?;
    captured.format(format)?;
    let page = match chosen_rows(&captured, &request, scope)? {
        Some(read) => Some(read.await?),
        None => None,
    };
    (captured.guard())().await?;
    let mut grants = exports
        .query_grants
        .lock()
        .map_err(|_| "Destination choices are unavailable.")?;
    if let Some(prior) = store.replay(job_id, &signed)? {
        return Ok(prior);
    }
    let grant = grants
        .get(&destination_token)
        .filter(|grant| {
            grant.owner == workbench.key()
                && grant.window == window.label()
                && grant.signature == digest
                && grant.created.elapsed() < Duration::from_secs(3600)
        })
        .ok_or("Choose the destination again for this query result and format.")?;
    let origin = captured.origin();
    let job = ExportJob {
        id: job_id.to_string(),
        format,
        phase: ExportPhase::Queued,
        connection_id: origin.connection_id.clone(),
        connection_revision: origin.connection_revision,
        database: origin.database.clone(),
        schema: String::new(),
        table: "Query result".into(),
        role: origin.role.clone(),
        source_tab_id: origin.editor_id.clone(),
        session_id: None,
        scope: match (&captured, scope) {
            (Capture::Run(_), _) => "Run and export first result set",
            (_, QueryExportScope::Entire) => "Entire result",
            (_, QueryExportScope::Page) => "Current page",
        }
        .into(),
        destination: grant.destination.path().display().to_string(),
        rows: "0".into(),
        bytes: None,
        started_at_ms: now_ms(),
        elapsed_ms: 0,
        message: None,
        statement_completed: false,
        // A Run and export's engine reports the state as it sends the statement.
        transaction: matches!(captured, Capture::Run(_)).then_some(ExportTransaction::Unknown),
    };
    let permit = workbench.jobs.admit()?;
    // Listed with the table exports, so closing and quitting ask about it and the exit
    // cancels it through its journal and waits for it, as Cancel export does. Listed
    // before it is recorded: either the exit's snapshot lists it, or it is refused here,
    // unrecorded, before its statement is sent or its destination is opened. An exit that
    // took its snapshot during the admission is seen by the check after it, which records
    // the job as never started.
    // A Run and export runs its own statement, which quitting cancels: the questions say
    // so. Listed first, so that a question that names the export also names its statement.
    let statement = matches!(captured, Capture::Run(_)).then(|| {
        exports
            .statements
            .list(job_id, workbench.workspace().owner())
    });
    let running = exports.list(job_id, workbench.workspace().owner())?;
    let action = store.admit(job_id, &signed, job.clone(), grant.destination.clone())?;
    grants.remove(&destination_token);
    #[cfg(test)]
    if let Ok(editor) = Uuid::parse_str(&job.source_tab_id) {
        let mut hooks = test_hooks();
        if let Some(at) = hooks.exit_after_admission.iter().position(|e| *e == editor) {
            hooks.exit_after_admission.swap_remove(at);
            drop(exports.stop_for_exit());
        }
    }
    if let Admission::New(run) = &action
        && exports.closed_meanwhile()
    {
        return Err(crate::export_commands::Exports::not_started(run));
    }
    match action {
        Admission::Existing(prior) => Ok(*prior),
        Admission::New(run) => {
            let held = Uuid::parse_str(&job.source_tab_id)
                .ok()
                .map(|editor| exports.editors.hold(editor));
            #[cfg(test)]
            let gated = Uuid::parse_str(&job.source_tab_id).ok();
            crate::usage_statistics::feature(datastratum_core::UsageFeature::Export, engine);
            tauri::async_runtime::spawn(async move {
                let _permit = permit;
                let _held = held;
                let _running = running;
                let _statement = statement;
                #[cfg(test)]
                export_gate(gated).await;
                let run = Arc::new(run);
                let started = std::time::Instant::now();
                let written = worker::write(&run, captured, page, format, job_id).await;
                use datastratum_core::UsageOutcome;
                let outcome = match &written {
                    Ok(_) => UsageOutcome::Completed,
                    Err(error) if error.starts_with(UNCONFIRMED_OUTCOME) => UsageOutcome::Unknown,
                    Err(_) if run.stop_requested().unwrap_or(false) => UsageOutcome::Cancelled,
                    Err(_) => UsageOutcome::Failed,
                };
                crate::usage_statistics::finished(
                    datastratum_core::UsageOperationKind::Export,
                    engine,
                    outcome,
                    run.last_written().map(|(rows, _)| rows),
                    started.elapsed(),
                );
                if let Err(error) = written {
                    let _ = tokio::task::spawn_blocking(move || record_failure(&run, error)).await;
                }
            });
            Ok(job)
        }
    }
}

/// A destination chosen for `request`, as the picker grants one.
#[cfg(test)]
pub(crate) fn grant_for_test(
    exports: &Exports,
    owner: Uuid,
    window: &str,
    request: &QueryExportRequest,
    scope: QueryExportScope,
    format: ExportFormat,
    path: &std::path::Path,
) -> Uuid {
    let token = Uuid::new_v4();
    exports.query_grants.lock().unwrap().insert(
        token,
        Grant {
            owner,
            window: window.into(),
            signature: signature(&(request, scope, format)).unwrap(),
            destination: Destination::capture(path, format).unwrap(),
            created: Instant::now(),
        },
    );
    token
}

/// Start a CSV export of `request`'s entire result through `query_export_start`,
/// as the page sends it, to `path`. Returns the job's id.
#[cfg(test)]
pub(crate) fn start_for_test(
    window: &tauri::WebviewWindow<tauri::test::MockRuntime>,
    request: &QueryExportRequest,
    path: &std::path::Path,
) -> Result<String, serde_json::Value> {
    use tauri::Manager;
    let owner = window.state::<crate::workspaces::Workspaces>().keys()[0];
    let token = grant_for_test(
        &window.state::<Exports>(),
        owner,
        window.label(),
        request,
        QueryExportScope::Entire,
        ExportFormat::Csv,
        path,
    );
    let job = Uuid::new_v4().to_string();
    crate::editor_commands::test_invoke(
        window,
        "query_export_start",
        serde_json::json!({"request": request, "scope": "entire", "format": "csv",
            "jobId": job, "destinationToken": token.to_string()}),
    )?;
    Ok(job)
}

/// Job `job`'s phase once it has settled, as `export_list` shows it.
#[cfg(test)]
pub(crate) fn settled_for_test(
    window: &tauri::WebviewWindow<tauri::test::MockRuntime>,
    job: &str,
) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let jobs =
            crate::editor_commands::test_invoke(window, "export_list", serde_json::json!({}))
                .unwrap();
        let phase = jobs
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == job)
            .expect("the export is listed")["phase"]
            .clone();
        if !["queued", "streaming", "cancelling", "publishing"].contains(&phase.as_str().unwrap()) {
            return phase;
        }
        assert!(
            Instant::now() < deadline,
            "the export did not settle: {phase}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
fn fixture_destination(
    store: &datastratum_export_jobs::Store,
    path: &std::path::Path,
    id: Uuid,
    origin: &QueryOrigin,
) -> Arc<datastratum_export_jobs::Run> {
    let format = ExportFormat::Csv;
    let destination = Destination::capture(path, format).unwrap();
    let job = ExportJob {
        id: id.to_string(),
        format,
        phase: ExportPhase::Queued,
        connection_id: origin.connection_id.clone(),
        connection_revision: origin.connection_revision,
        database: origin.database.clone(),
        schema: String::new(),
        table: "Query result".into(),
        role: origin.role.clone(),
        source_tab_id: origin.editor_id.clone(),
        session_id: None,
        scope: "Fixture".into(),
        destination: destination.path().display().to_string(),
        rows: "0".into(),
        bytes: None,
        started_at_ms: now_ms(),
        elapsed_ms: 0,
        message: None,
        statement_completed: false,
        transaction: None,
    };
    let Admission::New(run) = store.admit(id, &[0; 32], job, destination).unwrap() else {
        panic!("new job expected");
    };
    Arc::new(run)
}

#[cfg(test)]
pub(crate) async fn export_fixture_result(
    result: ResultCapture,
    page: Option<EditorPage>,
    path: &std::path::Path,
) -> ExportJob {
    let store = datastratum_export_jobs::Store::open(path.parent().unwrap()).unwrap();
    let id = Uuid::new_v4();
    let run = fixture_destination(&store, path, id, &result.origin);
    worker::write(&run, Capture::Result(result), page, ExportFormat::Csv, id)
        .await
        .unwrap();
    store.get(id).unwrap().unwrap()
}
