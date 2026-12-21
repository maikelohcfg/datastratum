pub(crate) mod discovery;
pub(crate) mod editing;
pub(crate) mod grid;
pub(crate) mod hash;
mod movement;
use crate::workspaces::held::{Held, Ledger};
use crate::{activity::journal, profiles::Profiles, workbench::Workbench};
use datastratum_activity::Action;
use datastratum_application::{connection::ConnectionMode, read_activity::ReadActivity};
use datastratum_core::{
    KeyBrowserError, KeyErrorKind, KeyGridQuery, KeyInspection, KeyObservation, KeyScanEnd,
    KeyScanPage, KeyStringPreview, OperationState, ProfileEnvironment, ProfileFields,
    WorkbenchContext, WorkbenchTarget,
};
use datastratum_keyvalue::{Error, KeyConnection, KeyEngine, KeyScan, ScanBatch, Transport};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::Mutex;
use uuid::Uuid;

fn fault(kind: KeyErrorKind, message: impl Into<String>) -> KeyBrowserError {
    KeyBrowserError {
        kind,
        code: None,
        message: message.into(),
    }
}
fn stale() -> KeyBrowserError {
    fault(KeyErrorKind::Stale, "This key batch is no longer current.")
}
fn ended() -> KeyBrowserError {
    fault(
        KeyErrorKind::SessionEnded,
        "The key session ended. Open a new session.",
    )
}
fn audit_fault(_: datastratum_application::Error) -> KeyBrowserError {
    fault(
        KeyErrorKind::Read,
        "The local activity journal is unavailable.",
    )
}

struct Page {
    receipt: KeyScanPage,
    /// Replaying Next for this source returns its already observed destination.
    from: Option<String>,
}

#[derive(Clone)]
struct Source {
    directory: PathBuf,
    owner: (Uuid, u32),
    profiles: Option<Profiles>,
    name: Option<String>,
    environment: String,
}

impl Source {
    async fn begin(&self, audit: &mut ReadActivity, action: Action) -> Result<(), KeyBrowserError> {
        audit.begin(action).await.map_err(audit_fault)?;
        if let Err(fault) = self.verify().await {
            audit
                .finish(OperationState::Failed)
                .await
                .map_err(audit_fault)?;
            return Err(fault);
        }
        Ok(())
    }

    async fn verify(&self) -> Result<(), KeyBrowserError> {
        let Some(profiles) = &self.profiles else {
            return Ok(());
        };
        let owner = self.owner;
        if profiles
            .run(move |r| r.current_revision(owner))
            .await
            .map_err(|s| fault(KeyErrorKind::Read, s))?
        {
            Ok(())
        } else {
            Err(fault(
                KeyErrorKind::SessionEnded,
                "This saved profile changed. Reopen it to reconnect.",
            ))
        }
    }
}

struct Session {
    source: Source,
    target: WorkbenchTarget,
    client: KeyConnection,
    audit: ReadActivity,
    generation: u32,
    query: KeyGridQuery,
    scan: Option<KeyScan>,
    page: Option<Page>,
    ended: bool,
    edits: editing::InspectionState,
    hash: hash::HashBrowser,
}

impl Session {
    fn retire_scan(&mut self) {
        self.scan = None;
        self.page = None;
        self.hash.clear_capture();
        self.edits.clear_capture();
    }

    fn retire(&mut self) {
        self.ended = true;
        self.retire_scan();
        self.hash.retire();
    }

    fn native_error(&mut self, error: Error) -> KeyBrowserError {
        let kind = if error.session_lost() {
            self.retire();
            KeyErrorKind::SessionEnded
        } else if matches!(&error, Error::Server{code,..} if code=="NOPERM") {
            KeyErrorKind::Denied
        } else {
            KeyErrorKind::Read
        };
        let message = error.to_string();
        let code = match error {
            Error::Server { code, .. } => Some(code),
            _ => None,
        };
        KeyBrowserError {
            kind,
            code,
            message,
        }
    }

    async fn advance(
        &mut self,
        generation: u32,
        from: Option<String>,
        query: KeyGridQuery,
    ) -> Result<KeyScanPage, KeyBrowserError> {
        self.audit.flush().await.map_err(audit_fault)?;
        if generation == 0 || generation < self.generation {
            return Err(stale());
        }
        if generation == self.generation
            && let Some(page) = &self.page
            && page.from == from
        {
            return if from.is_some() || self.query == query {
                Ok(page.receipt.clone())
            } else {
                Err(stale())
            };
        }
        let batch = if let Some(source) = &from {
            let previous = self.page.as_ref().ok_or_else(stale)?;
            if generation != self.generation
                || *source != previous.receipt.page_id
                || previous.receipt.end != KeyScanEnd::More
                || self.scan.is_none()
            {
                return Err(stale());
            }
            previous.receipt.batch.checked_add(1).ok_or_else(stale)?
        } else {
            if generation <= self.generation {
                return Err(stale());
            }
            1
        };
        self.source.begin(&mut self.audit, Action::KeyScan).await?;
        self.edits.clear_capture();
        self.hash.clear_capture();
        if from.is_none() {
            self.retire_scan();
            self.generation = generation;
            self.query = query;
        }
        // A partial reply or a lost connection cannot leave a reusable cursor.
        let read = async {
            if let Some(exact) = &self.query.exact {
                let found = self.client.grid_exact(exact, None).await?;
                return Ok(ScanBatch {
                    keys: found.then(|| exact.clone()).into_iter().collect(),
                    end: KeyScanEnd::Complete,
                });
            }
            let mut scan = match self.scan.take() {
                Some(scan) => scan,
                None => self
                    .client
                    .scan()
                    .await?
                    .with_pattern(self.query.pattern.clone())?,
            };
            let data = scan.next().await?;
            if data.end == KeyScanEnd::More {
                self.scan = Some(scan);
            }
            Ok(data)
        }
        .await;
        match read {
            Ok(data) => {
                let receipt = KeyScanPage {
                    session_id: self.target.session_id.clone(),
                    generation,
                    page_id: Uuid::new_v4().to_string(),
                    batch,
                    keys: data.keys,
                    end: data.end,
                };
                let state = match receipt.end {
                    KeyScanEnd::Complete | KeyScanEnd::More => OperationState::Completed,
                    _ => OperationState::Failed,
                };
                self.page = Some(Page {
                    receipt: receipt.clone(),
                    from,
                });
                self.audit.finish(state).await.map_err(audit_fault)?;
                Ok(receipt)
            }
            Err(cause) => {
                self.retire_scan();
                let mut response = self.native_error(cause);
                if self.audit.finish(OperationState::Failed).await.is_err() {
                    response
                        .message
                        .push_str(" The activity journal could not record this outcome.");
                }
                Err(response)
            }
        }
    }

    async fn inspect(
        &mut self,
        generation: u32,
        page_id: String,
        index: u16,
    ) -> Result<KeyInspection, KeyBrowserError> {
        let page = self.page.as_ref().ok_or_else(stale)?;
        if generation != self.generation || page.receipt.page_id != page_id {
            return Err(stale());
        }
        let key = page
            .receipt
            .keys
            .get(usize::from(index))
            .ok_or_else(stale)?;
        self.edits.clear_capture();
        self.hash.clear_capture();
        self.source
            .begin(&mut self.audit, Action::KeyInspect)
            .await?;
        let mut capture_error = None;
        let observed = match self.client.inspect(key).await {
            // A missing key and a present empty string both return zero GETRANGE
            // bytes. Only a coherent observation can authorize replacing the latter.
            Ok(data) if matches!(&data.value, KeyStringPreview::Bytes { bytes, more: false } if bytes.is_empty()) => {
                match self.client.inspect_for_edit(key).await {
                    Err(e @ Error::Server { .. })
                        if !e.session_lost() && !self.client.is_ended() =>
                    {
                        capture_error =
                            Some(format!("Could not confirm an existing empty string. {e}"));
                        Ok(data)
                    }
                    result => result,
                }
            }
            result => result,
        };
        match observed {
            Ok(data) => {
                let partial = matches!(data.key_type, KeyObservation::Error { .. })
                    || matches!(data.ttl, KeyObservation::Error { .. })
                    || matches!(data.value, KeyStringPreview::Error { .. });
                self.audit
                    .finish(if partial {
                        OperationState::Failed
                    } else {
                        OperationState::Completed
                    })
                    .await
                    .map_err(audit_fault)?;
                let (capture_id, edit_denied) = if capture_error.is_some() {
                    (None, false)
                } else {
                    self.edits.capture(key, &data)
                };
                Ok(KeyInspection {
                    session_id: self.target.session_id.clone(),
                    generation,
                    page_id,
                    index,
                    capture_id,
                    hash_capture_id: self.hash.capture(key, &data.key_type),
                    edit_denied,
                    edit_capture_error: capture_error,
                    key_type: data.key_type,
                    ttl: data.ttl,
                    value: data.value,
                })
            }
            Err(cause) => {
                let mut response = self.native_error(cause);
                if self.audit.finish(OperationState::Failed).await.is_err() {
                    response
                        .message
                        .push_str(" The activity journal could not record this outcome.");
                }
                Err(response)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Retirement {
    Disconnected,
    Changed,
    Shutdown,
}

#[derive(Default)]
struct State {
    edits: editing::Reviews,
    session: Option<Session>,
    grid: grid::Reviews,
    replaced: Option<String>,
    failure: Option<String>,
    retirement: Option<Retirement>,
}

impl State {
    async fn finish_retirement(&mut self) -> Result<(), KeyBrowserError> {
        if self.retirement.is_some() {
            if let Some(session) = &mut self.session {
                session.retire();
                session.audit.close().await.map_err(audit_fault)?;
            }
            self.session = None;
            self.replaced = None;
        }
        Ok(())
    }

    async fn validate(&mut self) -> Result<(), KeyBrowserError> {
        if self.retirement.is_none()
            && let Some(source) = self.session.as_ref().map(|s| &s.source)
            && let Some(profiles) = &source.profiles
        {
            let owner = source.owner;
            if !profiles
                .run(move |r| r.current_revision(owner))
                .await
                .map_err(|msg| fault(KeyErrorKind::Read, msg))?
            {
                self.retirement = Some(Retirement::Changed);
            }
        }
        self.finish_retirement().await
    }
}

struct Launcher {
    engine: KeyEngine,
    mode: ConnectionMode,
    directory: PathBuf,
    id: Uuid,
}

#[derive(Default)]
pub(crate) struct KeyBrowser {
    launch: Option<Launcher>,
    state: Arc<Mutex<State>>,
    /// What the browser held when its state lock was last released.
    held: Arc<Ledger>,
}

/// The key browser's state lock. Releasing it publishes what the browser holds.
struct KeyGuard<'a> {
    guard: Option<tokio::sync::MutexGuard<'a, State>>,
    browser: &'a KeyBrowser,
}

impl<'a> KeyGuard<'a> {
    fn into_inner(mut self) -> tokio::sync::MutexGuard<'a, State> {
        let guard = self.guard.take().expect("key browser state");
        self.browser.publish(&guard);
        guard
    }
}

impl Drop for KeyGuard<'_> {
    fn drop(&mut self) {
        if let Some(guard) = &self.guard {
            self.browser.publish(guard);
        }
    }
}

impl std::ops::Deref for KeyGuard<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        self.guard.as_ref().expect("key browser state")
    }
}

impl std::ops::DerefMut for KeyGuard<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.guard.as_mut().expect("key browser state")
    }
}

impl KeyBrowser {
    pub(crate) fn new(engine: KeyEngine, mode: ConnectionMode, directory: PathBuf) -> Self {
        let held = Ledger::default();
        held.set(Held::launching());
        Self {
            launch: Some(Launcher {
                engine,
                mode,
                directory,
                id: Uuid::new_v4(),
            }),
            state: Arc::default(),
            held: Arc::new(held),
        }
    }

    async fn lock(&self) -> KeyGuard<'_> {
        KeyGuard {
            guard: Some(self.state.lock().await),
            browser: self,
        }
    }

    fn publish(&self, state: &State) {
        self.held.set(match &state.session {
            Some(session) => Held::connection(
                session.source.owner.0.to_string(),
                session.source.owner.1,
                session.target.session_id.clone(),
                session.source.profiles.is_some(),
            ),
            None if self.launch.is_some() && state.retirement.is_none() => Held::launching(),
            None => Held::default(),
        });
    }

    /// What this browser held when its state lock was last released. Reading it never
    /// waits on the key-value server.
    pub(crate) fn held(&self) -> Held {
        self.held.get()
    }

    /// Publish a record as if a connection had committed it, for registry tests.
    #[cfg(test)]
    pub(crate) fn publish_for_test(&self, held: Held) {
        self.held.set(held);
    }

    pub(crate) fn launch_engine(&self) -> Option<&'static str> {
        self.launch.as_ref().map(|l| match l.engine {
            KeyEngine::Redis => "redis",
            KeyEngine::Valkey => "valkey",
        })
    }

    async fn session(client: KeyConnection, source: Source) -> Result<Session, String> {
        let activity = journal(source.directory.clone()).await?;
        let (id, revision) = source.owner;
        let mut audit = ReadActivity::open(activity, id, revision)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(profiles) = &source.profiles
            && let Err(error) = profiles
                .run(move |r| r.check_revision((id, revision)))
                .await
        {
            audit.close().await.map_err(|e| e.to_string())?;
            return Err(error);
        }
        crate::usage_statistics::connected(
            match client.engine() {
                datastratum_keyvalue::KeyEngine::Redis => datastratum_core::UsageEngine::Redis,
                datastratum_keyvalue::KeyEngine::Valkey => datastratum_core::UsageEngine::Valkey,
            },
            client.version(),
        );
        let engine = match client.version() {
            Some(version) => format!("{} {version}", client.engine().label()),
            None => format!("{} (configured)", client.engine().label()),
        };
        let target = WorkbenchTarget {
            connection_id: id.to_string(),
            connection_revision: revision,
            environment_launched: source.profiles.is_none(),
            mysql_identity: None,
            mysql_username: None,
            key_username: Some(client.username().into()),
            session_id: audit.session_id().to_string(),
            connection_name: source
                .name
                .clone()
                .unwrap_or_else(|| client.host().to_owned()),
            environment: source.environment.clone(),
            database: client.database().to_string(),
            schema: String::new(),
            host: client.host().to_owned(),
            port: client.port(),
            engine,
            transaction: "Idle".into(),
        };
        Ok(Session {
            target,
            client,
            source,
            audit,
            generation: 0,
            query: KeyGridQuery::default(),
            scan: None,
            page: None,
            ended: false,
            edits: editing::InspectionState::default(),
            hash: hash::HashBrowser::default(),
        })
    }

    async fn open(launch: &Launcher) -> Result<Session, String> {
        let transport = match launch.mode {
            ConnectionMode::VerifiedTls => Transport::VerifiedTls,
            #[cfg(feature = "fixtures")]
            ConnectionMode::LoopbackFixture => Transport::LoopbackFixture,
        };
        let client = KeyConnection::from_environment(launch.engine, transport)
            .await
            .map_err(|e| e.to_string())?;
        let name = std::env::var("DATASTRATUM_CONNECTION_NAME")
            .ok()
            .filter(|s| !s.trim().is_empty() && s.len() <= 96 && !s.chars().any(char::is_control));
        let environment = std::env::var("DATASTRATUM_ENVIRONMENT")
            .ok()
            .filter(|s| matches!(s.as_str(), "Development" | "Staging" | "Production"))
            .unwrap_or_else(|| "Unclassified".into());
        Self::session(
            client,
            Source {
                directory: launch.directory.clone(),
                owner: (launch.id, 1),
                profiles: None,
                name,
                environment,
            },
        )
        .await
    }

    pub(crate) async fn context(&self, retry: bool) -> Result<Option<WorkbenchContext>, String> {
        let mut state = self.lock().await;
        state.validate().await.map_err(|e| e.message)?;
        if let Some(reason) = state.retirement {
            return Ok((reason == Retirement::Changed)
                .then_some(WorkbenchContext::ProfileClosed { changed: true }));
        }
        if state.session.is_none() {
            let Some(launch) = &self.launch else {
                return Ok(None);
            };
            if !retry && let Some(error) = &state.failure {
                return Err(error.clone());
            }
            match Self::open(launch).await {
                Ok(session) => {
                    state.failure = None;
                    state.session = Some(session);
                }
                Err(error) => {
                    state.failure = Some(error.clone());
                    return Err(error);
                }
            }
        }
        Ok(Some(WorkbenchContext::Connected {
            target: Box::new(state.session.as_ref().unwrap().target.clone()),
        }))
    }

    /// Whether a connection (with `None`) or this saved profile is open, as of the last
    /// committed state. It never waits on the key-value server.
    pub(crate) async fn has_active(&self, profile: Option<Uuid>) -> bool {
        self.held().has_active(profile)
    }

    /// Capture a locally held, verified keyspace without opening a socket or resolving a secret.
    pub(crate) async fn ai_keyspace_binding(
        &self,
        session_id: &str,
    ) -> Option<(
        WorkbenchTarget,
        Profiles,
        datastratum_keyvalue::CatalogKeyspace,
    )> {
        let state = self.lock().await;
        let session = state.session.as_ref()?;
        if session.ended || state.retirement.is_some() || session.target.session_id != session_id {
            return None;
        }
        Some((
            session.target.clone(),
            session.source.profiles.as_ref()?.clone(),
            session.client.catalog_keyspace().ok()?,
        ))
    }

    pub(crate) async fn lock_ai_keyspace<'a>(
        &'a self,
        target: &WorkbenchTarget,
    ) -> Result<impl Send + 'a + use<'a>, String> {
        let state = self.lock().await;
        if state.retirement.is_some()
            || !state.session.as_ref().is_some_and(|session| {
                !session.ended && !session.client.is_ended() && session.target == *target
            })
        {
            return Err(ended().message);
        }
        Ok(state)
    }

    pub(crate) async fn connect_saved(
        &self,
        client: KeyConnection,
        owner: (Uuid, u32),
        fields: ProfileFields,
        profiles: Profiles,
    ) -> Result<WorkbenchContext, String> {
        let mut state = self.lock().await;
        state.validate().await.map_err(|e| e.message)?;
        if state.session.is_some()
            || state.retirement == Some(Retirement::Shutdown)
            || (self.launch.is_some() && state.retirement.is_none())
        {
            return Err("Disconnect the active database session first.".into());
        }
        let environment = match fields.environment {
            ProfileEnvironment::Development => "Development",
            ProfileEnvironment::Staging => "Staging",
            ProfileEnvironment::Production => "Production",
        };
        let session = Self::session(
            client,
            Source {
                directory: profiles.directory(),
                owner,
                profiles: Some(profiles),
                name: Some(fields.name),
                environment: environment.into(),
            },
        )
        .await?;
        let target = Box::new(session.target.clone());
        let mut edits = std::mem::take(&mut state.edits);
        edits.prune_revisions(owner);
        let mut grid = std::mem::take(&mut state.grid);
        grid.reopen(owner);
        *state = State {
            edits,
            grid,
            session: Some(session),
            ..State::default()
        };
        Ok(WorkbenchContext::Connected { target })
    }

    pub(crate) async fn disconnect(&self, profile: Uuid, id: Uuid) -> Result<(), String> {
        let mut state = self.lock().await;
        if !state.session.as_ref().is_some_and(|s| {
            s.source.profiles.is_some() && s.source.owner.0 == profile && s.audit.session_id() == id
        }) {
            return Err("This session is no longer active.".into());
        }
        state.retirement = Some(Retirement::Disconnected);
        state.finish_retirement().await.map_err(|e| e.message)
    }

    pub(crate) async fn selected_other(&self) {
        let mut state = self.lock().await;
        if state.session.is_none() && state.retirement != Some(Retirement::Shutdown) {
            state.retirement = Some(Retirement::Disconnected);
        }
    }

    async fn current(
        &self,
        id: &str,
    ) -> Result<tokio::sync::MappedMutexGuard<'_, Session>, KeyBrowserError> {
        let mut guard = self.lock().await;
        guard.validate().await?;
        let mut session = tokio::sync::MutexGuard::try_map(guard.into_inner(), |state| {
            state.session.as_mut().filter(|s| s.target.session_id == id)
        })
        .map_err(|_| ended())?;
        if session.ended || session.client.is_ended() {
            session.retire();
            return Err(ended());
        }
        Ok(session)
    }

    async fn reopen(&self, id: String) -> Result<WorkbenchTarget, KeyBrowserError> {
        let mut state = self.lock().await;
        if state.retirement.is_some() {
            return Err(ended());
        }
        state.validate().await?;
        if state.replaced.as_deref() == Some(&id)
            && let Some(session) = &state.session
            && !session.ended
            && !session.client.is_ended()
        {
            return Ok(session.target.clone());
        }
        let old = state
            .session
            .as_mut()
            .filter(|s| s.target.session_id == id)
            .ok_or_else(ended)?;
        old.retire();
        old.audit.flush().await.map_err(audit_fault)?;
        let source = old.source.clone();
        let client = if let Some(profiles) = &source.profiles {
            let owner = source.owner;
            let database = old.target.database.clone();
            let result = profiles
                .run(move |r| r.saved_material_for_database(owner, &database))
                .await
                .map_err(|msg| fault(KeyErrorKind::Read, msg))?
                .connect_key()
                .await
                .map_err(|cause| {
                    let code = cause.code();
                    let kind = if code.as_deref() == Some("NOPERM") {
                        KeyErrorKind::Denied
                    } else {
                        KeyErrorKind::Read
                    };
                    KeyBrowserError {
                        kind,
                        code,
                        message: cause.diagnostic().message,
                    }
                });
            source.verify().await?;
            result?
        } else {
            old.client.reopen().await.map_err(|e| old.native_error(e))?
        };
        old.audit.close().await.map_err(audit_fault)?;
        let mut next = Self::session(client, source)
            .await
            .map_err(|message| fault(KeyErrorKind::Read, message))?;
        next.hash.inherit(&old.hash);
        let target = next.target.clone();
        state.replaced = Some(id);
        state.session = Some(next);
        Ok(target)
    }

    pub(crate) async fn confirms_page(&self, id: &str, token: &str) -> bool {
        self.current(id).await.is_ok_and(|s| {
            (token == "ready-to-scan" && s.generation == 0)
                || s.page.as_ref().is_some_and(|p| p.receipt.page_id == token)
        })
    }

    pub(crate) async fn shutdown(&self) -> Result<(), KeyBrowserError> {
        let mut state = self.lock().await;
        state.retirement = Some(Retirement::Shutdown);
        state.finish_retirement().await
    }
}

#[tauri::command]
pub async fn key_scan_start(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    generation: u32,
    query: Option<KeyGridQuery>,
) -> Result<KeyScanPage, KeyBrowserError> {
    let mut session = workbench.keys.current(&session_id).await?;
    let result = session.advance(generation, None, grid::query(query)?).await;
    session.source.verify().await?;
    result
}
#[tauri::command]
pub async fn key_scan_next(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    generation: u32,
    page_id: String,
) -> Result<KeyScanPage, KeyBrowserError> {
    let mut session = workbench.keys.current(&session_id).await?;
    let result = session
        .advance(generation, Some(page_id), KeyGridQuery::default())
        .await;
    session.source.verify().await?;
    result
}
#[tauri::command]
pub async fn key_inspect(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    generation: u32,
    page_id: String,
    index: u16,
) -> Result<KeyInspection, KeyBrowserError> {
    let mut session = workbench.keys.current(&session_id).await?;
    let result = session.inspect(generation, page_id, index).await;
    session.source.verify().await?;
    result
}
#[tauri::command]
pub async fn key_reopen(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
) -> Result<WorkbenchTarget, KeyBrowserError> {
    workbench.keys.reopen(session_id).await
}
