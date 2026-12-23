//! Native source selection, mapping tickets, durable import receipts and recovery.
use crate::{
    export_picker,
    import_file::FileGrant,
    workbench::{TableExportSource, Workbench},
};
use datastratum_core::{
    ExportFormat, ImportJob as Job, ImportObservation, ImportObserved, ImportPhase,
    ImportProblem as Problem, ImportReview, ImportSelection, ImportSourceField, ImportTargetColumn,
};
use datastratum_import::Problem as DecodeProblem;
use datastratum_postgres::table::{TableError, import::Target};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::State;
use uuid::Uuid;

mod source;
mod store;
#[cfg(test)]
mod tests;
mod worker;

use store::{Ledger, Record};
type Result<T> = std::result::Result<T, String>;
type Owner = (Uuid, Uuid);
const STALE: &str =
    "The import file or review changed. Choose the file and review the mapping again.";

fn id(s: &str) -> Result<Uuid> {
    Uuid::parse_str(s).map_err(|_| "The import request identifier is invalid.".into())
}
fn owner(session: &str, tab: &str) -> Result<Owner> {
    Ok((id(session)?, id(tab)?))
}
fn problem(message: &str) -> Problem {
    Problem {
        message: message.into(),
        row: None,
        field: None,
        sqlstate: None,
    }
}
fn decode_problem(p: DecodeProblem) -> Problem {
    Problem {
        row: p.row.map(|r| r as u32),
        field: p.field,
        message: p.message,
        sqlstate: p.sqlstate,
    }
}
fn target_problem(e: TableError) -> Problem {
    // Native error detail can contain row contents. The SQLSTATE remains actionable.
    let mut issue = if datastratum_postgres::table::import::lock_refused(&e) {
        problem(datastratum_postgres::table::import::LOCKED)
    } else if matches!(e, TableError::Native(_)) {
        problem("PostgreSQL could not inspect the reviewed target.")
    } else {
        problem(&e.to_string())
    };
    issue.sqlstate = e.sqlstate().map(str::to_owned);
    issue
}
fn scope(s: &TableExportSource) -> Result<String> {
    serde_json::to_string(&(
        s.connection.to_string(),
        s.revision,
        s.table.database_name(),
        &s.table.role,
        &s.table.schema,
        &s.table.name,
    ))
    .map_err(|_| "The import target could not be identified.".into())
}
async fn capture(w: &Workbench, owner: Owner) -> Result<TableExportSource> {
    let source = w.capture_table_export(owner.0, owner.1).await?;
    source.check_revision().await?;
    Ok(source)
}

/// A cheap check that the selected file keeps its identity, size and
/// modification time. Every full read also proves its bytes.
async fn check_file(file: Arc<FileGrant>) -> Result<()> {
    tokio::task::spawn_blocking(move || file.unchanged())
        .await
        .map_err(|_| "The import source reader stopped.")?
}

#[derive(Clone)]
struct Selection {
    owner: Owner,
    format: ExportFormat,
    file: Arc<FileGrant>,
    target: String,
    rows: u32,
    stamp: Uuid,
    ticket: Option<Ticket>,
    created: Instant,
}
#[derive(Clone)]
struct Ticket {
    id: Uuid,
    generation: i64,
    mapping: Vec<Option<i16>>,
}
#[derive(Default)]
struct Registry {
    selected: HashMap<Uuid, Selection>,
    recovery: VecDeque<(Uuid, Arc<FileGrant>)>,
}
impl Registry {
    fn current(&self, token: Uuid, owner: Owner) -> Result<&Selection> {
        self.selected
            .get(&token)
            .filter(|s| s.owner == owner && s.created.elapsed() < Duration::from_secs(3600))
            .ok_or_else(|| STALE.into())
    }
    fn reviewed(&self, owner: Owner, review: Uuid) -> Result<(Selection, Ticket)> {
        self.selected
            .values()
            .find_map(|s| {
                let ticket = s.ticket.as_ref()?;
                (s.owner == owner
                    && s.created.elapsed() < Duration::from_secs(3600)
                    && ticket.id == review)
                    .then(|| (s.clone(), ticket.clone()))
            })
            .ok_or_else(|| STALE.into())
    }
    fn retain_file(&mut self, id: Uuid, file: Arc<FileGrant>) {
        self.recovery.retain(|(k, _)| *k != id);
        self.recovery.push_front((id, file));
        self.recovery.truncate(16);
    }
    fn remembered(&self, id: Uuid) -> Option<Arc<FileGrant>> {
        self.recovery
            .iter()
            .find(|(k, _)| *k == id)
            .map(|(_, f)| Arc::clone(f))
    }
}
/// A file read or a verification that the person can stop from the import view
/// of its tab. These have no time limit: a file has no size limit, and a
/// verification compares every reviewed row.
#[derive(Default)]
struct Stop {
    stopped: AtomicBool,
    notify: tokio::sync::Notify,
}
impl Stop {
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
    async fn wait(&self) {
        loop {
            // A Notified future sees notify_waiters from its creation on.
            let notified = self.notify.notified();
            if self.stopped() {
                return;
            }
            notified.await;
        }
    }
}
/// What a person can stop from a tab's import view, each with its own button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reading {
    /// Choosing a file and reviewing it.
    File,
    /// Verifying an import after a lost acknowledgement.
    Verification,
}
/// The running reads of each tab, forgotten once they end.
type Stops = Arc<Mutex<Vec<(Owner, Reading, Weak<Stop>)>>>;
#[derive(Clone)]
pub struct Imports {
    store: Result<Ledger>,
    directory: PathBuf,
    registry: Arc<Mutex<Registry>>,
    reads: Arc<tokio::sync::Semaphore>,
    picker: Arc<tokio::sync::Semaphore>,
    stops: Stops,
    /// Appends this process is running: the window that started each, and its scope.
    running: Arc<Mutex<HashMap<Uuid, (String, String)>>>,
    /// Set by the exit's `stop_for_exit` while it holds `running`'s lock, and read only
    /// under that lock: an append is either listed before the exit's snapshot, or refused
    /// before it is recorded.
    closed: Arc<std::sync::atomic::AtomicBool>,
}

/// An append admitted before the exit began but reaching its admission after the exit's
/// snapshot: it was not recorded and nothing was sent to the target.
const NOT_STARTED: &str =
    "DataStratum is quitting. The import was not started and nothing was sent to the target.";

/// Record admitted append `id` as never started, because the exit began during its
/// admission: cancelled, with the refusal as its problem, so that it reads differently
/// from a person's Cancel import, which records no problem.
fn not_started(ledger: &Ledger, id: Uuid) -> String {
    let _ = ledger.finish(id, ImportPhase::Cancelled, Some(problem(NOT_STARTED)));
    NOT_STARTED.into()
}

/// How long the exit waits for running imports to record their outcome: a cancel before
/// COMMIT rolls back within `ROLLBACK_WAIT` twice, and a COMMIT that has been sent is
/// given the rest. What has not ended by then is left to recovery at the next start: an
/// import whose COMMIT was authorized is recorded as commit unknown, to be verified, and
/// any other as stopped before its COMMIT.
pub(crate) const EXIT_WAIT: Duration = Duration::from_secs(10);

/// Keeps an append in `Imports::running` until its worker has recorded its outcome.
/// Holds no id when the append was already listed by the admission that started it.
struct Running(Arc<Mutex<HashMap<Uuid, (String, String)>>>, Option<Uuid>);
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(id) = self.1
            && let Ok(mut running) = self.0.lock()
        {
            running.remove(&id);
        }
    }
}
/// Stop the import file reads and verifications of one workspace of a replaced
/// page, as their Stop buttons would; see `workbench_windows::page_loaded`. The
/// stops are signalled before this returns. An append keeps going, and its
/// Cancel import is still reached by table.
pub(crate) fn release_page<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    workspace: &crate::workspaces::Workspace,
) -> crate::workbench_windows::Release {
    use tauri::Manager;
    if let Some(imports) = app.try_state::<Imports>() {
        // A Data tab that is closing is still listed until its close settles.
        imports
            .stop_owned(|(catalog, tab)| workspace.workbench.attached_table(catalog, tab).is_ok());
    }
    crate::workbench_windows::release(std::future::ready(()))
}

impl Imports {
    pub fn open(directory: &Path) -> Self {
        Self {
            store: Ledger::open(directory),
            directory: directory.into(),
            registry: Default::default(),
            reads: Arc::new(tokio::sync::Semaphore::new(3)),
            picker: Arc::new(tokio::sync::Semaphore::new(1)),
            stops: Default::default(),
            running: Arc::default(),
            closed: Arc::default(),
        }
    }
    /// The id and starting window of each running append.
    pub(crate) fn running_jobs(&self) -> Vec<(Uuid, String)> {
        self.running
            .lock()
            .map(|running| {
                running
                    .iter()
                    .map(|(id, (owner, _))| (*id, owner.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
    /// Quitting: cancel every running append, as Cancel import does, and wait until their
    /// workers have recorded an outcome. Before its COMMIT an append stops and rolls back
    /// and is recorded as cancelled. An append whose COMMIT was authorized is not
    /// cancelled: the wait lets its COMMIT settle. The caller bounds the wait.
    pub(crate) fn stop_for_exit(&self) -> impl std::future::Future<Output = ()> + Send + use<> {
        let running = Arc::clone(&self.running);
        let ledger = self.store.as_ref().ok().cloned();
        let jobs: Vec<(Uuid, String)> = running
            .lock()
            .map(|running| {
                self.closed
                    .store(true, std::sync::atomic::Ordering::Release);
                running
                    .iter()
                    .map(|(id, (_, scope))| (*id, scope.clone()))
                    .collect()
            })
            .unwrap_or_default();
        async move {
            let Some(ledger) = ledger else { return };
            for (job, scope) in &jobs {
                let (job, scope) = (*job, scope.clone());
                // A refused cancel leaves the append to finish, or to recovery.
                let _ = ledger.call(move |s| s.cancel(&scope, job)).await;
            }
            while running
                .lock()
                .is_ok_and(|running| jobs.iter().any(|(job, _)| running.contains_key(job)))
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
    /// List append `id`, started in `window` on `scope`, before it is recorded, or refuse
    /// it once the exit has taken its snapshot of running appends. The lock is held only
    /// for the listing, so the exit never waits for an admission.
    fn list(&self, id: Uuid, window: &str, scope: &str) -> Result<Running> {
        let mut running = self.running.lock().map_err(|_| store::STORAGE)?;
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(NOT_STARTED.into());
        }
        let listed = (!running.contains_key(&id)).then(|| {
            running.insert(id, (window.to_owned(), scope.to_owned()));
            id
        });
        Ok(Running(Arc::clone(&self.running), listed))
    }
    /// After a new admission: whether the exit took its snapshot meanwhile. Its cancel
    /// may then have come before the record it cancels, so the append must not start.
    fn closed_meanwhile(&self) -> bool {
        self.running.lock().map_or(true, |_| {
            self.closed.load(std::sync::atomic::Ordering::Acquire)
        })
    }
    /// Tests elsewhere: an append is running for `owner` until the guard is dropped.
    #[cfg(test)]
    pub(crate) fn running_in(&self, owner: &str) -> impl Drop + use<> {
        let id = Uuid::new_v4();
        self.running
            .lock()
            .unwrap()
            .insert(id, (owner.to_owned(), String::new()));
        Running(Arc::clone(&self.running), Some(id))
    }
    /// Register a read of `kind` for `owner` that [`Self::stop_reads`] can stop.
    fn reading(&self, owner: Owner, kind: Reading) -> Result<Arc<Stop>> {
        let stop = Arc::new(Stop::default());
        let mut stops = self
            .stops
            .lock()
            .map_err(|_| "The import reads are unavailable.")?;
        stops.retain(|(_, _, s)| s.strong_count() > 0);
        stops.push((owner, kind, Arc::downgrade(&stop)));
        Ok(stop)
    }
    /// Stop the reads of `kind` running for `owner`.
    fn stop_reads(&self, owner: Owner, kind: Reading) -> Result<()> {
        let stops = self
            .stops
            .lock()
            .map_err(|_| "The import reads are unavailable.")?;
        for stop in stops
            .iter()
            .filter(|(o, k, _)| *o == owner && *k == kind)
            .filter_map(|(_, _, s)| s.upgrade())
        {
            stop.stop();
        }
        Ok(())
    }
    /// Stop every file read and verification of the Data tabs `owned` accepts, as
    /// their Stop buttons would. A replaced page has lost the tab ids it needs to
    /// press them. An append keeps going: its Cancel import is reached by table.
    pub(crate) fn stop_owned(&self, owned: impl Fn(Owner) -> bool) {
        let Ok(stops) = self.stops.lock() else {
            return;
        };
        for stop in stops
            .iter()
            .filter(|(owner, _, _)| owned(*owner))
            .filter_map(|(_, _, s)| s.upgrade())
        {
            stop.stop();
        }
    }
    fn registry(&self) -> Result<MutexGuard<'_, Registry>> {
        self.registry
            .lock()
            .map_err(|_| "The import selections are unavailable.".into())
    }
    fn ledger(&self) -> Result<&Ledger> {
        self.store.as_ref().map_err(Clone::clone)
    }
    fn decorate(&self, mut job: Job) -> Job {
        job.requires_source = store::unresolved(job.phase)
            && self
                .registry()
                .ok()
                .and_then(|r| r.remembered(id(&job.id).ok()?))
                .is_none();
        job
    }
    async fn scan(
        &self,
        file: Arc<FileGrant>,
        format: ExportFormat,
        stop: Arc<Stop>,
    ) -> std::result::Result<source::Scan, Problem> {
        let directory = self.directory.clone();
        tokio::task::spawn_blocking(move || {
            source::scan(&file, format, &directory, &|| stop.stopped())
        })
        .await
        .map_err(|_| problem("The import reader stopped."))?
        .map_err(decode_problem)
    }
    async fn inspect(source: &TableExportSource) -> std::result::Result<Target, Problem> {
        let mut live = source.connect().await.map_err(|e| problem(&e))?;
        Target::inspect(&mut live.session, &source.table)
            .await
            .map_err(target_problem)
    }
    async fn select(
        &self,
        w: &Workbench,
        owner: Owner,
        format: ExportFormat,
        path: PathBuf,
    ) -> Result<ImportSelection> {
        let _permit = self
            .reads
            .try_acquire()
            .map_err(|_| "Three import previews are active. Try again when one finishes.")?;
        let stop = self.reading(owner, Reading::File)?;
        let source = capture(w, owner).await?;
        let directory = self.directory.clone();
        let hashing = stop.clone();
        let file = tokio::task::spawn_blocking(move || {
            FileGrant::capture_until(&path, &directory, &|| hashing.stopped()).map(Arc::new)
        })
        .await
        .map_err(|_| "The import reader stopped.")??;
        let data = self
            .scan(file.clone(), format, stop)
            .await
            .map_err(|e| e.message)?;
        let target = Self::inspect(&source).await.map_err(|p| p.message)?;
        capture(w, owner).await?;
        let rows = data.rows;
        let fields: Vec<_> = data
            .fields
            .into_iter()
            .map(|f| ImportSourceField {
                name: f.name,
                native_type: f.native_type,
            })
            .collect();
        let mapping = fields
            .iter()
            .map(|f| {
                target
                    .columns
                    .iter()
                    .find(|c| c.can_map && c.name == f.name)
                    .map(|c| c.attnum)
            })
            .collect();
        let token = Uuid::new_v4();
        let selection = Selection {
            owner,
            format,
            file: file.clone(),
            rows,
            target: target.fingerprint().into(),
            stamp: Uuid::new_v4(),
            ticket: None,
            created: Instant::now(),
        };
        let targets = target
            .columns
            .into_iter()
            .map(|c| ImportTargetColumn {
                number: c.attnum,
                name: c.name,
                native_type: c.native_type,
                nullable: c.nullable,
                has_default: c.has_default,
                primary: c.primary,
                can_map: c.can_map,
            })
            .collect();
        let mut registry = self.registry()?;
        registry
            .selected
            .retain(|_, s| s.owner != owner && s.created.elapsed() < Duration::from_secs(3600));
        if registry.selected.len() >= 16 {
            return Err("Close another import file before choosing this source.".into());
        }
        registry.selected.insert(token, selection);
        Ok(ImportSelection {
            token: token.to_string(),
            file_name: file.name().into(),
            format,
            rows,
            fields,
            targets,
            mapping,
        })
    }
}

#[tauri::command]
pub async fn import_pick(
    window: tauri::WebviewWindow,
    workbench: crate::workspaces::Scoped<Workbench>,
    imports: State<'_, Imports>,
    session_id: String,
    tab_id: String,
    format: ExportFormat,
) -> Result<Option<ImportSelection>> {
    let owner = owner(&session_id, &tab_id)?;
    let _picker = imports
        .picker
        .try_acquire()
        .map_err(|_| "An import file picker is already open.")?;
    capture(&workbench, owner).await?;
    let Some(path) = export_picker::choose_import(window, format).await? else {
        return Ok(None);
    };
    imports
        .select(&workbench, owner, format, path)
        .await
        .map(Some)
}
#[tauri::command]
pub fn import_release(
    imports: State<'_, Imports>,
    session_id: String,
    tab_id: String,
    token: String,
) -> Result<()> {
    let owner = owner(&session_id, &tab_id)?;
    let token = id(&token)?;
    let mut r = imports.registry()?;
    if let Some(s) = r.selected.get(&token)
        && s.owner != owner
    {
        return Err(STALE.into());
    }
    r.selected.remove(&token);
    Ok(())
}
fn invalid(rows: u32, issue: Problem) -> ImportReview {
    ImportReview {
        review_id: None,
        rows,
        columns: vec![],
        preview: vec![],
        key_preview: vec![],
        problem: Some(issue),
    }
}
#[tauri::command]
pub async fn import_review(
    imports: State<'_, Imports>,
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    token: String,
    mapping: Vec<Option<i16>>,
) -> Result<ImportReview> {
    let owner = owner(&session_id, &tab_id)?;
    let token = id(&token)?;
    let stop = imports.reading(owner, Reading::File)?;
    let stamp = Uuid::new_v4();
    let chosen = {
        let mut r = imports.registry()?;
        r.current(token, owner)?;
        let s = r.selected.get_mut(&token).ok_or(STALE)?;
        s.stamp = stamp;
        s.ticket = None;
        s.clone()
    };
    let _permit = imports
        .reads
        .try_acquire()
        .map_err(|_| "Three import previews are active. Try again when one finishes.")?;
    let source = capture(&workbench, owner).await?;
    let scope = scope(&source)?;
    let generation = imports
        .ledger()?
        .call(move |s| s.before_review(&scope))
        .await?;
    let target = match Imports::inspect(&source).await {
        Ok(t) if t.fingerprint() == chosen.target => t,
        Ok(_) => {
            return Ok(invalid(
                chosen.rows,
                problem("The target definition changed. Reopen it and choose the file again."),
            ));
        }
        Err(p) => return Ok(invalid(chosen.rows, p)),
    };
    let (file, format, directory) = (
        chosen.file.clone(),
        chosen.format,
        imports.directory.clone(),
    );
    let (map, reviewed) = tokio::task::spawn_blocking(move || {
        let stopped = || stop.stopped();
        let reviewed = source::review(&file, format, &directory, &target, &mapping, &stopped);
        (mapping, reviewed)
    })
    .await
    .map_err(|_| "The import preview stopped.")?;
    let reviewed = match reviewed {
        Ok(r) if r.row_count == chosen.rows as usize => r,
        Ok(_) => {
            return Ok(invalid(
                chosen.rows,
                problem("The source row count changed. Choose the file again."),
            ));
        }
        Err(e) => return Ok(invalid(chosen.rows, decode_problem(e))),
    };
    if let Some(first) = reviewed.rejected.first() {
        // The review keeps the first rejected rows and counts all of them. The
        // review contract carries one problem: the first, with the total.
        let mut issue = decode_problem(first.clone());
        if reviewed.rejected_rows > 1 {
            issue.message = format!(
                "{} {} rows in the file cannot be appended.",
                issue.message, reviewed.rejected_rows
            );
        }
        return Ok(invalid(chosen.rows, issue));
    }
    capture(&workbench, owner).await?;
    let mut r = imports.registry()?;
    let s = r
        .selected
        .get_mut(&token)
        .filter(|s| s.stamp == stamp && s.owner == owner)
        .ok_or(STALE)?;
    let review = Uuid::new_v4();
    s.ticket = Some(Ticket {
        id: review,
        generation,
        mapping: map,
    });
    Ok(ImportReview {
        review_id: Some(review.to_string()),
        rows: chosen.rows,
        columns: reviewed.plan.columns,
        preview: reviewed.preview,
        key_preview: reviewed.preview_keys,
        problem: None,
    })
}

#[derive(serde::Serialize)]
#[serde(untagged)]
pub enum StartError {
    Refused(Problem),
    Unconfirmed(String),
}
impl From<String> for StartError {
    fn from(message: String) -> Self {
        if message == store::STORAGE {
            Self::Unconfirmed(message)
        } else {
            Self::Refused(problem(&message))
        }
    }
}
#[tauri::command]
pub async fn import_start(
    imports: State<'_, Imports>,
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    review_id: String,
    job_id: String,
) -> std::result::Result<Job, StartError> {
    let owner = owner(&session_id, &tab_id)?;
    let (review, id) = (id(&review_id)?, id(&job_id)?);
    let source = capture(&workbench, owner).await?;
    let service = imports.inner().clone();
    let window = workbench.workspace().owner().to_owned();
    // The dispatch owner outlives the renderer's acknowledgment of this command.
    let job = tauri::async_runtime::spawn(start(
        service,
        workbench.jobs.clone(),
        source,
        (owner, window),
        review,
        id,
    ))
    .await
    .map_err(|_| {
        StartError::Unconfirmed("The import admission could not be acknowledged.".into())
    })??;
    Ok(job)
}
async fn start(
    service: Imports,
    jobs: crate::background_jobs::Jobs,
    source: TableExportSource,
    (owner, window): (Owner, String),
    review: Uuid,
    id: Uuid,
) -> Result<Job> {
    let scope = scope(&source)?;
    let registry = service.clone();
    let ledger = service.ledger()?.clone();
    let admission = ledger
        .call(move |l| {
            let mut r = registry.registry()?;
            if let Some(job) = l.replay(&scope, id, review)? {
                return Ok((store::Admission::Existing(job), None));
            }
            let (selected, ticket) = r.reviewed(owner, review)?;
            let permit = jobs.admit()?;
            let job = Job {
                id: id.to_string(),
                file_name: selected.file.name().into(),
                format: selected.format,
                schema: source.table.schema.clone(),
                table: source.table.name.clone(),
                connection_id: source.connection.to_string(),
                connection_revision: source.revision,
                rows: selected.rows,
                sent: 0,
                phase: ImportPhase::Queued,
                problem: None,
                requires_source: false,
                matched: 0,
                absent: 0,
                different: 0,
                observations: vec![],
            };
            let record = Record {
                job,
                review: review.to_string(),
                scope,
                file: selected.file.fingerprint().into(),
                target: selected.target,
                mapping: ticket.mapping,
                original: None,
            };
            // Listed before it is recorded: either the exit's snapshot lists this append
            // (asked about, cancelled and waited for), or it is refused here, unrecorded
            // and before its worker connects or sends its first batch, the last point at
            // which a refusal still means nothing was written. An exit that took its
            // snapshot during the admission is seen by the check after it: the append is
            // then recorded as cancelled, and its worker never starts.
            let running = registry.list(id, &window, &record.scope)?;
            let admission = l.admit(record.clone(), ticket.generation)?;
            if matches!(admission, store::Admission::New(..)) && registry.closed_meanwhile() {
                return Err(not_started(l, id));
            }
            r.retain_file(id, selected.file.clone());
            Ok((
                admission,
                Some((source, selected.file, record, permit, running)),
            ))
        })
        .await?;
    match admission {
        (store::Admission::Existing(job), _) => Ok(service.decorate(job)),
        (store::Admission::New(lease, job), Some((source, file, record, permit, running))) => {
            tauri::async_runtime::spawn(async move {
                let _permit = permit;
                let _running = running;
                worker::run(service, id, source, file, record, lease).await;
            });
            Ok(job)
        }
        _ => Err(STALE.into()),
    }
}
#[tauri::command]
pub async fn import_list(
    imports: State<'_, Imports>,
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
) -> Result<Vec<Job>> {
    let scope = scope(&capture(&workbench, owner(&session_id, &tab_id)?).await?)?;
    let jobs = imports.ledger()?.call(move |s| s.list(&scope)).await?;
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::Import,
        datastratum_core::UsageEngine::Postgresql,
    );
    Ok(jobs.into_iter().map(|j| imports.decorate(j)).collect())
}
#[tauri::command]
pub async fn import_status(
    imports: State<'_, Imports>,
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    job_id: String,
) -> Result<Job> {
    let scope = scope(&capture(&workbench, owner(&session_id, &tab_id)?).await?)?;
    let id = id(&job_id)?;
    let j = imports
        .ledger()?
        .call(move |s| Ok(s.record(&scope, id)?.job))
        .await?;
    Ok(imports.decorate(j))
}
#[tauri::command]
pub async fn import_cancel(
    imports: State<'_, Imports>,
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    job_id: String,
) -> Result<Job> {
    let scope = scope(&capture(&workbench, owner(&session_id, &tab_id)?).await?)?;
    let id = id(&job_id)?;
    let j = imports
        .ledger()?
        .call(move |s| s.cancel(&scope, id))
        .await?;
    Ok(imports.decorate(j))
}
#[tauri::command]
pub async fn import_verify(
    imports: State<'_, Imports>,
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    job_id: String,
    token: Option<String>,
) -> Result<Job> {
    let owner = owner(&session_id, &tab_id)?;
    let source = capture(&workbench, owner).await?;
    let chosen = token
        .map(|t| Ok::<_, String>(imports.registry()?.current(id(&t)?, owner)?.clone()))
        .transpose()?;
    worker::verify(&imports, owner, source, id(&job_id)?, chosen).await
}
/// Stop the file reads (choosing and reviewing a file) or the verification of
/// this tab's import view. An append has its own Cancel. Only a tab of the
/// calling window's workspace can be stopped, as for Cancel.
#[tauri::command]
pub fn import_stop(
    imports: State<'_, Imports>,
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    tab_id: String,
    kind: Reading,
) -> Result<()> {
    let owner = owner(&session_id, &tab_id)?;
    // The tab must be one of this window's workspace. The lookup takes no
    // workbench lock and opens no connection, so a stop never waits.
    workbench.attached_table(owner.0, owner.1)?;
    imports.stop_reads(owner, kind)
}
