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
use std::{
    marker::PhantomData,
    ops::Deref,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::{
    Manager, Runtime,
    ipc::{CommandArg, CommandItem, InvokeError},
};
use tokio::sync::Semaphore;
use uuid::Uuid;

/// The invoke header that carries the target workspace key.
pub(crate) const HEADER: &str = "datastratum-workspace";
/// Live PostgreSQL editor sessions across every open workspace.
pub(crate) const EDITOR_SLOTS: usize = 20;
/// Open connection workspaces in one window.
pub(crate) const MAX_WORKSPACES: usize = 16;

const UNNAMED: &str = "This request does not identify an open connection.";
const CLOSED: &str = "That connection workspace is no longer open.";
const FULL: &str =
    "Sixteen connections are open. Close a connection before opening another workspace.";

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

/// One connection workspace: its own relational/key-value and document state machines.
pub(crate) struct Workspace {
    key: Uuid,
    pub(crate) workbench: Workbench,
    pub(crate) mongo: MongoBrowser,
}

impl Workspace {
    pub(crate) fn key(&self) -> Uuid {
        self.key
    }

    /// Report whether a native session identifier belongs to this workspace.
    pub(crate) async fn owns_session(&self, session: &str) -> bool {
        !session.is_empty() && self.workbench.owns_session(session).await
    }

    async fn close(&self) {
        let keys = &self.workbench.keys;
        if keys.shutdown().await.is_err() {
            // Keep the observed outcome and lease for a second attempt if another
            // process briefly owns SQLite.
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            if keys.shutdown().await.is_err() {
                eprintln!("The key browser could not finish recording its local activity.");
            }
        }
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(2), self.workbench.close()).await;
        self.mongo.shutdown().await;
    }
}

impl Deref for Workspace {
    type Target = Workbench;
    fn deref(&self) -> &Workbench {
        &self.workbench
    }
}

/// The registry of open connection workspaces, in the order they were opened.
pub struct Workspaces {
    shared: Shared,
    entries: Mutex<Vec<Arc<Workspace>>>,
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
                workbench: Workbench::with_shared(None, &shared),
                mongo: MongoBrowser::new(None),
            }),
            shared,
            entries: Mutex::default(),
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
        let workspace = Arc::new(Workspace {
            key: Uuid::new_v4(),
            workbench,
            mongo,
        });
        self.entries
            .lock()
            .expect("workspace registry")
            .push(workspace.clone());
        workspace
    }

    /// Open an empty workspace that can connect any saved profile or local file.
    pub(crate) fn open(&self) -> Result<Arc<Workspace>, &'static str> {
        let mut entries = self.entries.lock().expect("workspace registry");
        if entries.len() >= MAX_WORKSPACES {
            return Err(FULL);
        }
        let workspace = Arc::new(Workspace {
            key: Uuid::new_v4(),
            workbench: Workbench::with_shared(None, &self.shared),
            mongo: MongoBrowser::new(None),
        });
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

    /// Close one workspace's connections and remove it. The last workspace is replaced
    /// by an empty one so the window always has a place to connect from.
    pub(crate) async fn close(&self, key: Uuid) -> Result<Vec<Uuid>, &'static str> {
        let removed = {
            let mut entries = self.entries.lock().expect("workspace registry");
            let index = entries.iter().position(|w| w.key == key).ok_or(CLOSED)?;
            entries.remove(index)
        };
        removed.close().await;
        let mut entries = self.entries.lock().expect("workspace registry");
        if entries.is_empty() {
            entries.push(Arc::new(Workspace {
                key: Uuid::new_v4(),
                workbench: Workbench::with_shared(None, &self.shared),
                mongo: MongoBrowser::new(None),
            }));
        }
        Ok(entries.iter().map(|w| w.key).collect())
    }

    /// Close every workspace concurrently when the desktop exits.
    pub(crate) async fn close_all(&self) {
        let all = std::mem::take(&mut *self.entries.lock().expect("workspace registry"));
        let mut closing = tokio::task::JoinSet::new();
        for workspace in all {
            closing.spawn(async move { workspace.close().await });
        }
        while closing.join_next().await.is_some() {}
    }

    /// Whether a saved profile (or, with `None`, any connection) is open in any workspace.
    pub(crate) async fn has_active(&self, profile: Option<Uuid>) -> bool {
        for workspace in self.all() {
            if workspace.workbench.has_active(profile).await
                || workspace.mongo.has_active(profile).await
            {
                return true;
            }
        }
        false
    }

    /// Whether a saved profile is open in a workspace other than `except`.
    pub(crate) async fn open_elsewhere(&self, profile: Uuid, except: Uuid) -> bool {
        for workspace in self.all() {
            if workspace.key != except
                && (workspace.workbench.has_active(Some(profile)).await
                    || workspace.mongo.has_active(Some(profile)).await)
            {
                return true;
            }
        }
        false
    }

    /// The workspace whose current connection issued this native session. Work bound to
    /// a session that is no longer open resolves to a detached workspace that never
    /// connects, so its binding checks fail rather than reach another connection.
    pub(crate) async fn for_session(&self, session: &str) -> Arc<Workspace> {
        for workspace in self.all() {
            if workspace.owns_session(session).await {
                return workspace;
            }
        }
        self.detached.clone()
    }

    /// The workspace holding this saved relational profile at this revision, if any.
    /// Grants that name a saved connection rather than a session resolve through this.
    pub(crate) async fn holding_profile(
        &self,
        profile: Uuid,
        revision: u32,
    ) -> Option<Arc<Workspace>> {
        for workspace in self.all() {
            if workspace.workbench.holds_profile(profile, revision).await {
                return Some(workspace);
            }
        }
        None
    }

    /// The workspace and idle saved PostgreSQL target of one saved profile, if open.
    pub(crate) async fn saved_postgres_profile(
        &self,
        profile: &str,
    ) -> Option<(Arc<Workspace>, datastratum_core::WorkbenchTarget)> {
        for workspace in self.all() {
            if let Some(target) = workspace.workbench.saved_postgres_profile(profile).await {
                return Some((workspace, target));
            }
        }
        None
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
        Ok(Self {
            workspace,
            part: PhantomData,
        })
    }
}

/// List the open workspaces, in the order they were opened.
#[tauri::command]
pub(crate) fn workspaces_list(workspaces: tauri::State<'_, Workspaces>) -> Vec<String> {
    workspaces.keys().iter().map(Uuid::to_string).collect()
}

/// Open an empty workspace for another connection.
#[tauri::command]
pub(crate) fn workspace_open(workspaces: tauri::State<'_, Workspaces>) -> Result<String, String> {
    Ok(workspaces.open()?.key.to_string())
}

/// Close every connection a workspace holds and remove it. Returns the remaining keys.
#[tauri::command]
pub(crate) async fn workspace_close(
    workspaces: tauri::State<'_, Workspaces>,
    workspace: Scoped<Workbench>,
) -> Result<Vec<String>, String> {
    let key = workspace.key();
    drop(workspace);
    Ok(workspaces
        .close(key)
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

#[cfg(all(test, feature = "fixtures"))]
mod live_proof;
#[cfg(test)]
mod tests;
