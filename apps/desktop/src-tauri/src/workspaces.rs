//! Independently open connection workspaces in one desktop window.
//!
//! Each workspace owns one instance of the existing per-connection state machines: the
//! relational, file and analytical [`Workbench`] (with its key-value browser) and the
//! [`MongoBrowser`]. A command that acts on a connection names its workspace explicitly
//! through the [`HEADER`] invoke header and receives it through [`Scoped`]. A request
//! without the header, or with a workspace that is no longer open, is refused before the
//! command body runs. Background work that outlives its command (external MCP clients,
//! AI reviews, schedules, workers) resolves the workspace from the native session it
//! was bound to, and fails closed when that session is no longer open.
//!
//! Desktop-wide limits stay global: three background job slots and 20 PostgreSQL editor
//! sessions are shared by every open workspace.
use crate::background_jobs::Jobs;
use crate::mongo_browser::MongoBrowser;
use crate::workbench::Workbench;
use datastratum_application::connection::ConnectionMode;
use datastratum_core::WorkspaceList;
use held::Held;
use std::{
    collections::HashMap,
    marker::PhantomData,
    ops::Deref,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{
    Manager, Runtime,
    ipc::{CommandArg, CommandItem, InvokeError},
};
use tokio::sync::{Semaphore, watch};
use uuid::Uuid;

/// The invoke header that carries the target workspace key.
pub(crate) const HEADER: &str = "datastratum-workspace";
/// Live PostgreSQL editor sessions across every open workspace.
pub(crate) const EDITOR_SLOTS: usize = 20;
/// Open connection workspaces in one window.
///
/// Not a measured ceiling: memory, lookups and shutdown stay small well beyond it. The
/// bound limits how many mounted panes, status polls and held server sessions one window
/// carries: at 32, one catalog session per PostgreSQL workspace plus the 20 shared editor
/// sessions stays near half of a default server's `max_connections`. Above 20 PostgreSQL
/// connections some cannot open a SQL or Data tab, and the pool refusal says the pool is
/// shared. 32 was chosen once a stalled connection could no longer delay the others and
/// hidden panes stopped polling (ADR-022, "Why 32 open connections").
pub(crate) const MAX_WORKSPACES: usize = 32;
/// How long `workspace_close` waits for a workspace's sessions to end before it reports
/// the close as unconfirmed. The close keeps running after that.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

const UNNAMED: &str = "This request does not identify an open connection.";
const CLOSED: &str = "That connection workspace is no longer open.";
const CLOSING: &str = "This connection is closing. Wait until its close is confirmed.";
fn empty(shared: &Shared) -> Arc<Workspace> {
    Arc::new(Workspace::new(
        Workbench::with_shared(None, shared),
        MongoBrowser::new(None),
    ))
}

/// How a close that finished without every session confirming its end is reported.
fn unconfirmed(error: String) -> String {
    format!(
        "The connection closed here, but not every session confirmed that it ended. {error} Nothing more is sent on such a session, so a transaction that was open and idle will not be committed: it stays open on the server, holding its locks, until the server notices the disconnect. A statement that was already sent, COMMIT included, may have completed; its own record says outcome unknown. Verify outstanding work before retrying it."
    )
}

/// The refusal of a workspace beyond [`MAX_WORKSPACES`].
pub(crate) fn full() -> String {
    format!(
        "{MAX_WORKSPACES} connections are open, the most one window holds. Close a connection before opening another."
    )
}
/// The renderer recognises a close that is still running by this text's first sentence
/// (`connection-shell.tsx`), so keep it unchanged.
const STILL_CLOSING: &str = "The connection did not confirm that it closed within 2 seconds. It stays listed as closing, and its profile stays reserved, until the close finishes; it then leaves on its own and reports how it ended. Any open transaction stays open on the server until then.";

/// Limits shared by every connection workspace.
#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) jobs: Jobs,
    pub(crate) editor_slots: Arc<Semaphore>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            jobs: Jobs::default(),
            editor_slots: Arc::new(Semaphore::new(EDITOR_SLOTS)),
        }
    }
}

/// How long the outcome of a close that finished on its own is kept for a later
/// `workspace_close` to report.
const KEPT_OUTCOME: Duration = Duration::from_secs(600);
/// The most such outcomes kept at once.
const KEPT_OUTCOMES: usize = MAX_WORKSPACES;

/// The outcome of a workspace's close, once it has finished.
type Outcome = Option<Result<(), String>>;

/// One connection workspace: its own relational/key-value and document state machines.
pub(crate) struct Workspace {
    key: Uuid,
    pub(crate) workbench: Workbench,
    pub(crate) mongo: MongoBrowser,
    /// Set once a close starts. Commands are refused from then on; the workspace keeps
    /// its sessions and profile until the close has finished.
    closing: Mutex<Option<watch::Receiver<Outcome>>>,
}

impl Workspace {
    fn new(workbench: Workbench, mongo: MongoBrowser) -> Self {
        Self {
            key: Uuid::new_v4(),
            workbench,
            mongo,
            closing: Mutex::default(),
        }
    }

    pub(crate) fn key(&self) -> Uuid {
        self.key
    }

    /// What each state machine held when its state lock was last released.
    fn held(&self) -> [Held; 3] {
        [
            self.workbench.held(),
            self.workbench.keys.held(),
            self.mongo.held(),
        ]
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.closing.lock().expect("workspace close").is_some()
    }

    /// Report whether a native session identifier belongs to this workspace's relational,
    /// file, analytical, key-value or document connection. Never waits on their I/O.
    pub(crate) fn owns_session(&self, session: &str) -> bool {
        self.held().iter().any(|held| held.owns(session))
    }

    /// Whether a connection (with `None`) or this saved profile is held here.
    fn holds_active(&self, profile: Option<Uuid>) -> bool {
        self.held().iter().any(|held| held.has_active(profile))
    }

    /// Start closing this workspace once, and return the receiver of its outcome. When the
    /// close finishes, `retire` runs before the outcome is published, so the workspace
    /// leaves the registry whether or not anyone is still waiting for it.
    fn begin_close(
        self: &Arc<Self>,
        retire: impl FnOnce(&Result<(), String>) + Send + 'static,
    ) -> watch::Receiver<Outcome> {
        let mut closing = self.closing.lock().expect("workspace close");
        if let Some(outcome) = &*closing {
            return outcome.clone();
        }
        let (sender, receiver) = watch::channel(None);
        let workspace = self.clone();
        tokio::spawn(async move {
            let outcome = workspace.shutdown().await;
            retire(&outcome);
            let _ = sender.send(Some(outcome));
        });
        *closing = Some(receiver.clone());
        receiver
    }

    /// Close every connection this workspace holds. An error names what did not confirm
    /// that it closed.
    async fn shutdown(&self) -> Result<(), String> {
        let mut unconfirmed = Vec::new();
        let keys = &self.workbench.keys;
        if keys.shutdown().await.is_err() {
            // Keep the observed outcome and lease for a second attempt if another
            // process briefly owns SQLite.
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Err(error) = keys.shutdown().await {
                unconfirmed.push(format!(
                    "The key browser could not record its local activity: {}",
                    error.message
                ));
            }
        }
        if let Err(error) = self.workbench.close_final().await {
            unconfirmed.push(error);
        }
        if let Err(error) = self.mongo.shutdown().await {
            unconfirmed.push(error);
        }
        if unconfirmed.is_empty() {
            Ok(())
        } else {
            Err(unconfirmed.join(" "))
        }
    }
}

impl Deref for Workspace {
    type Target = Workbench;
    fn deref(&self) -> &Workbench {
        &self.workbench
    }
}

/// Close outcomes by workspace key, with when each close finished.
type KeptOutcomes = HashMap<Uuid, (Instant, Result<(), String>)>;

/// The registry of open connection workspaces, in the order they were opened.
pub struct Workspaces {
    shared: Shared,
    entries: Arc<Mutex<Vec<Arc<Workspace>>>>,
    /// Outcomes of closes that finished after their `workspace_close` stopped waiting,
    /// kept until a later `workspace_close` for the same key reports them, for at most
    /// [`KEPT_OUTCOME`] and never more than [`KEPT_OUTCOMES`] at once.
    finished: Arc<Mutex<KeptOutcomes>>,
    /// Resolution target for background work whose session is no longer open. It never
    /// connects, so every binding check against it fails closed.
    detached: Arc<Workspace>,
}

impl Workspaces {
    /// Start with one workspace. A launcher connection (`--fixture`, `--connect-env`)
    /// belongs to that first workspace.
    pub(crate) fn new(shared: Shared, first: (Workbench, MongoBrowser)) -> Self {
        let registry = Self {
            detached: Arc::new(Workspace {
                key: Uuid::nil(),
                ..Workspace::new(
                    Workbench::with_shared(None, &shared),
                    MongoBrowser::new(None),
                )
            }),
            shared,
            entries: Arc::default(),
            finished: Arc::default(),
        };
        registry.insert(first.0, first.1);
        registry
    }

    /// A registry holding one workspace built from an existing workbench. Native tests use
    /// this with [`Workspaces::sole`] and the test invoke helpers.
    #[cfg(test)]
    pub(crate) fn single(workbench: Workbench) -> Self {
        Self::single_with_mongo(workbench, MongoBrowser::new(None))
    }

    #[cfg(test)]
    pub(crate) fn single_with_mongo(workbench: Workbench, mongo: MongoBrowser) -> Self {
        // Workspaces opened later share the given workbench's job and editor limits.
        let shared = Shared {
            jobs: workbench.jobs.clone(),
            editor_slots: workbench.editor_slots.clone(),
        };
        Self::new(shared, (workbench, mongo))
    }

    /// The only open workspace of a single-workspace test registry.
    #[cfg(test)]
    pub(crate) fn sole(&self) -> Arc<Workspace> {
        let entries = self.entries.lock().expect("workspace registry");
        assert_eq!(entries.len(), 1, "the test registry holds one workspace");
        entries[0].clone()
    }

    pub(crate) fn jobs(&self) -> &Jobs {
        &self.shared.jobs
    }

    fn insert(&self, workbench: Workbench, mongo: MongoBrowser) -> Arc<Workspace> {
        let workspace = Arc::new(Workspace::new(workbench, mongo));
        self.entries
            .lock()
            .expect("workspace registry")
            .push(workspace.clone());
        workspace
    }

    /// Open an empty workspace that can connect any saved profile or local file.
    pub(crate) fn open(&self) -> Result<Arc<Workspace>, String> {
        let mut entries = self.entries.lock().expect("workspace registry");
        if entries.len() >= MAX_WORKSPACES {
            return Err(full());
        }
        let workspace = self.empty();
        entries.push(workspace.clone());
        Ok(workspace)
    }

    pub(crate) fn get(&self, key: Uuid) -> Option<Arc<Workspace>> {
        self.entries
            .lock()
            .expect("workspace registry")
            .iter()
            .find(|w| w.key == key)
            .cloned()
    }

    pub(crate) fn keys(&self) -> Vec<Uuid> {
        self.entries
            .lock()
            .expect("workspace registry")
            .iter()
            .map(|w| w.key)
            .collect()
    }

    fn all(&self) -> Vec<Arc<Workspace>> {
        self.entries.lock().expect("workspace registry").clone()
    }

    fn empty(&self) -> Arc<Workspace> {
        empty(&self.shared)
    }

    /// What a finished close of `key` does to the registry: the workspace leaves it (the
    /// last one is replaced by an empty workspace) and the outcome is kept for a later
    /// `workspace_close` to report.
    fn retirement(&self, key: Uuid) -> impl FnOnce(&Result<(), String>) + Send + 'static {
        let (entries, finished, shared) = (
            self.entries.clone(),
            self.finished.clone(),
            self.shared.clone(),
        );
        move |outcome| {
            let mut entries = entries.lock().expect("workspace registry");
            let before = entries.len();
            entries.retain(|w| w.key != key);
            if entries.len() == before {
                return;
            }
            if entries.is_empty() {
                entries.push(empty(&shared));
            }
            let mut finished = finished.lock().expect("finished closes");
            // A renderer that follows a close asks within seconds. Outcomes nobody asked
            // for are dropped so the map stays bounded.
            finished.retain(|_, (at, _)| at.elapsed() < KEPT_OUTCOME);
            while finished.len() >= KEPT_OUTCOMES {
                let Some(oldest) = finished
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(k, _)| *k)
                else {
                    break;
                };
                finished.remove(&oldest);
            }
            finished.insert(key, (Instant::now(), outcome.clone()));
        }
    }

    /// Close one workspace's connections. It leaves the registry only once its close has
    /// finished, so its sessions and saved profile stay held while they may be alive.
    /// The last workspace is replaced by an empty one so the window always has a place
    /// to connect from.
    ///
    /// An error means the close was not confirmed: either it is still running and the
    /// workspace stays open, or it finished without every session confirming its end
    /// and the workspace has left the registry. The registry's key list tells them apart.
    pub(crate) async fn close(&self, key: Uuid) -> Result<Vec<Uuid>, String> {
        let Some(workspace) = self.get(key) else {
            // A close that finished on its own after an earlier call stopped waiting. An
            // outcome older than KEPT_OUTCOME is no longer reported, whether or not a later
            // close has pruned it yet.
            let outcome = self
                .finished
                .lock()
                .expect("finished closes")
                .remove(&key)
                .filter(|(at, _)| at.elapsed() < KEPT_OUTCOME)
                .map(|(_, outcome)| outcome)
                .ok_or(CLOSED)?;
            return outcome.map(|()| self.keys()).map_err(unconfirmed);
        };
        let mut outcome = workspace.begin_close(self.retirement(key));
        let finished = tokio::time::timeout(CLOSE_WAIT, outcome.wait_for(Option::is_some))
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|done| done.clone());
        let result = finished.ok_or(STILL_CLOSING)?;
        // The close task has already removed the workspace; this call reports it.
        self.finished.lock().expect("finished closes").remove(&key);
        result.map(|()| self.keys()).map_err(unconfirmed)
    }

    /// Close every workspace concurrently when the desktop exits, waiting a bounded time.
    pub(crate) async fn close_all(&self) {
        let all = std::mem::take(&mut *self.entries.lock().expect("workspace registry"));
        let mut closing = tokio::task::JoinSet::new();
        for workspace in all {
            let mut outcome = workspace.begin_close(|_| {});
            closing.spawn(async move {
                let _ = tokio::time::timeout(CLOSE_WAIT, outcome.wait_for(Option::is_some)).await;
            });
        }
        while closing.join_next().await.is_some() {}
    }

    /// Whether a saved profile (or, with `None`, any connection) is open in any workspace,
    /// including one that is still closing. Never waits on a connection's I/O.
    pub(crate) async fn has_active(&self, profile: Option<Uuid>) -> bool {
        self.all().iter().any(|w| w.holds_active(profile))
    }

    /// Whether a saved profile is open in a workspace other than `except`, including one
    /// that is still closing. Never waits on a connection's I/O.
    pub(crate) async fn open_elsewhere(&self, profile: Uuid, except: Uuid) -> bool {
        self.all()
            .iter()
            .any(|w| w.key != except && w.holds_active(Some(profile)))
    }

    /// The workspace whose current connection issued this native session. Work bound to
    /// a session that is no longer open, or whose workspace is closing, resolves to a
    /// detached workspace that never connects, so its binding checks fail rather than
    /// reach another connection. Never waits on a connection's I/O.
    pub(crate) async fn for_session(&self, session: &str) -> Arc<Workspace> {
        self.all()
            .into_iter()
            .find(|w| !w.is_closing() && w.owns_session(session))
            .unwrap_or_else(|| self.detached.clone())
    }

    /// The open workspace holding this saved relational profile at this revision, if any.
    /// Grants that name a saved connection rather than a session resolve through this.
    pub(crate) async fn holding_profile(
        &self,
        profile: Uuid,
        revision: u32,
    ) -> Option<Arc<Workspace>> {
        self.all()
            .into_iter()
            .find(|w| !w.is_closing() && w.workbench.held().holds(profile, revision))
    }

    /// The workspace and idle saved PostgreSQL target of one saved profile, if open.
    pub(crate) async fn saved_postgres_profile(
        &self,
        profile: &str,
    ) -> Option<(Arc<Workspace>, datastratum_core::WorkbenchTarget)> {
        // Only the workspace that holds this profile is asked, so another connection's
        // network I/O cannot delay the answer.
        let workspace = self.all().into_iter().find(|w| {
            !w.is_closing()
                && w.workbench.held().saved
                && w.workbench
                    .held()
                    .profile
                    .as_ref()
                    .is_some_and(|(id, _)| id == profile)
        })?;
        let target = workspace.workbench.saved_postgres_profile(profile).await?;
        Some((workspace, target))
    }

    /// Whether any workspace's current catalog confirms the smoke test's rendered object.
    pub(crate) async fn confirms_rendered_object(&self, session: &str, first: &str) -> bool {
        for workspace in self.all() {
            if workspace.workbench.keys.confirms_page(session, first).await
                || workspace
                    .mongo
                    .confirms_rendered_object(session, first)
                    .await
                || workspace
                    .workbench
                    .confirms_rendered_object(session, first)
                    .await
            {
                return true;
            }
        }
        false
    }
}

/// Build the first workspace for a launch configuration.
pub(crate) fn launch_pair(
    shared: &Shared,
    postgres: Option<(ConnectionMode, PathBuf)>,
    mongo: Option<(ConnectionMode, PathBuf)>,
) -> (Workbench, MongoBrowser) {
    (
        Workbench::with_shared(postgres, shared),
        MongoBrowser::new(mongo),
    )
}

/// Select which part of a workspace a command receives.
pub trait Part: Send + Sync + 'static {
    fn part(workspace: &Workspace) -> &Self;
}

impl Part for Workbench {
    fn part(workspace: &Workspace) -> &Self {
        &workspace.workbench
    }
}

impl Part for MongoBrowser {
    fn part(workspace: &Workspace) -> &Self {
        &workspace.mongo
    }
}

/// A command argument resolved from the workspace named by the invoke's [`HEADER`].
/// It dereferences to the selected part, like `tauri::State` does.
pub struct Scoped<T: Part> {
    workspace: Arc<Workspace>,
    part: PhantomData<fn() -> T>,
}

impl<T: Part> Scoped<T> {
    pub(crate) fn inner(&self) -> &T {
        T::part(&self.workspace)
    }

    pub(crate) fn workspace(&self) -> &Arc<Workspace> {
        &self.workspace
    }

    pub(crate) fn key(&self) -> Uuid {
        self.workspace.key
    }

    /// One workspace's part, for the macOS fixture test that calls a command function directly.
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    pub(crate) fn of(workspace: Arc<Workspace>) -> Self {
        Self {
            workspace,
            part: PhantomData,
        }
    }

    /// The only workspace of a single-workspace test registry, for tests that call a
    /// command function directly.
    #[cfg(test)]
    pub(crate) fn sole<R: Runtime>(app: &impl Manager<R>) -> Self {
        Self {
            workspace: app.state::<Workspaces>().sole(),
            part: PhantomData,
        }
    }
}

impl<T: Part> Deref for Scoped<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.inner()
    }
}

/// Parse a workspace key from an invoke header value.
pub(crate) fn header_key(value: Option<&[u8]>) -> Result<Uuid, &'static str> {
    let value = value.ok_or(UNNAMED)?;
    let text = std::str::from_utf8(value).map_err(|_| UNNAMED)?;
    // Accept only the canonical hyphenated form issued by this registry.
    if text.len() != 36 {
        return Err(UNNAMED);
    }
    Uuid::parse_str(text).map_err(|_| UNNAMED)
}

pub(crate) fn resolve(
    registry: &Workspaces,
    value: Option<&[u8]>,
) -> Result<Arc<Workspace>, &'static str> {
    let key = header_key(value)?;
    registry.get(key).ok_or(CLOSED)
}

/// Commands that may still reach a workspace whose close has started: retrying the close
/// and reading its status.
const WHILE_CLOSING: [&str; 1] = ["workbench_context"];

impl<'de, R: Runtime, T: Part> CommandArg<'de, R> for Scoped<T> {
    fn from_command(command: CommandItem<'de, R>) -> Result<Self, InvokeError> {
        let registry = command
            .message
            .webview_ref()
            .try_state::<Workspaces>()
            .ok_or_else(|| InvokeError::from(CLOSED))?;
        let header = command
            .message
            .headers()
            .get(HEADER)
            .map(|value| value.as_bytes());
        let workspace = resolve(&registry, header).map_err(InvokeError::from)?;
        if workspace.is_closing() && !WHILE_CLOSING.contains(&command.name) {
            return Err(InvokeError::from(CLOSING));
        }
        Ok(Self {
            workspace,
            part: PhantomData,
        })
    }
}

/// List the open workspaces, in the order they were opened, and how many may be open.
#[tauri::command]
pub(crate) fn workspaces_list(workspaces: tauri::State<'_, Workspaces>) -> WorkspaceList {
    WorkspaceList {
        keys: workspaces.keys().iter().map(Uuid::to_string).collect(),
        limit: MAX_WORKSPACES as u16,
    }
}

/// Open an empty workspace for another connection.
#[tauri::command]
pub(crate) fn workspace_open(workspaces: tauri::State<'_, Workspaces>) -> Result<String, String> {
    Ok(workspaces.open()?.key.to_string())
}

/// The workspace key an invoke names, whether or not that workspace is still open.
pub struct Named(Uuid);

impl<'de, R: Runtime> CommandArg<'de, R> for Named {
    fn from_command(command: CommandItem<'de, R>) -> Result<Self, InvokeError> {
        let header = command
            .message
            .headers()
            .get(HEADER)
            .map(|value| value.as_bytes());
        header_key(header).map(Named).map_err(InvokeError::from)
    }
}

/// Close every connection a workspace holds. Returns the remaining keys once every
/// session confirmed that it ended; a PostgreSQL session that may hold a transaction
/// confirms only once the server acknowledged a ROLLBACK.
///
/// An error reports a close that was not confirmed. While the close is still running the
/// workspace stays listed and keeps its profile; once it finishes, it leaves the
/// registry on its own, and the next call for the same key reports how it finished.
#[tauri::command]
pub(crate) async fn workspace_close(
    workspaces: tauri::State<'_, Workspaces>,
    workspace: Named,
) -> Result<Vec<String>, String> {
    Ok(workspaces
        .close(workspace.0)
        .await?
        .iter()
        .map(Uuid::to_string)
        .collect())
}

/// Invoke headers naming the only workspace of a single-workspace test registry. Native
/// tests that build their app with [`Workspaces::single`] need no other change.
#[cfg(test)]
pub(crate) fn test_headers<R: Runtime>(window: &tauri::WebviewWindow<R>) -> tauri::http::HeaderMap {
    let mut headers = tauri::http::HeaderMap::new();
    if let Some(registry) = window.try_state::<Workspaces>()
        && let [key] = registry.keys().as_slice()
    {
        headers.insert(HEADER, key.to_string().parse().expect("workspace header"));
    }
    headers
}

/// Open another workspace with its own launcher connection, for live fixture proofs.
#[cfg(all(test, feature = "fixtures"))]
impl Workspaces {
    pub(crate) fn open_launch(&self, pending: (ConnectionMode, PathBuf)) -> Arc<Workspace> {
        let workbench = Workbench::with_shared(Some(pending), &self.shared);
        self.insert(workbench, MongoBrowser::new(None))
    }
}

pub(crate) mod held;
#[cfg(all(test, feature = "fixtures"))]
mod live_proof;
#[cfg(test)]
mod tests;
