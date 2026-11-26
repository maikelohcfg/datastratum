use crate::{activity::journal, workbench::Workbench};
use datastratum_activity::Action;
use datastratum_application::{connection::ConnectionMode, read_activity::ReadActivity};
use datastratum_core::{
    KeyBrowserError, KeyErrorKind, KeyInspection, KeyObservation, KeyScanEnd, KeyScanPage,
    KeyStringPreview, OperationState, WorkbenchContext, WorkbenchTarget,
};
use datastratum_keyvalue::{Error, KeyConnection, KeyEngine, KeyScan, Transport};
use std::path::PathBuf;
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

struct Session {
    target: WorkbenchTarget,
    client: KeyConnection,
    audit: ReadActivity,
    generation: u32,
    scan: Option<KeyScan>,
    page: Option<Page>,
    ended: bool,
}

impl Session {
    fn retire_scan(&mut self) {
        self.scan = None;
        self.page = None;
    }

    fn native_error(&mut self, error: Error) -> KeyBrowserError {
        let kind = if error.session_lost() {
            self.ended = true;
            self.retire_scan();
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
    ) -> Result<KeyScanPage, KeyBrowserError> {
        self.audit.flush().await.map_err(audit_fault)?;
        if generation == 0 || generation < self.generation {
            return Err(stale());
        }
        if generation == self.generation
            && let Some(page) = &self.page
            && page.from == from
        {
            return Ok(page.receipt.clone());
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
        self.audit
            .begin(Action::KeyScan)
            .await
            .map_err(audit_fault)?;
        if from.is_none() {
            self.retire_scan();
            self.generation = generation;
        }
        // A partial reply or a lost connection cannot leave a reusable cursor.
        let read = async {
            let mut scan = match self.scan.take() {
                Some(scan) => scan,
                None => self.client.scan().await?,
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
        self.audit
            .begin(Action::KeyInspect)
            .await
            .map_err(audit_fault)?;
        let observed = self.client.inspect(key).await;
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
                Ok(KeyInspection {
                    session_id: self.target.session_id.clone(),
                    generation,
                    page_id,
                    index,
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

#[derive(Default)]
struct State {
    session: Option<Session>,
    replaced: Option<String>,
    failure: Option<String>,
    closed: bool,
}

pub(crate) struct KeyBrowser {
    engine: KeyEngine,
    mode: ConnectionMode,
    directory: PathBuf,
    connection_id: Uuid,
    state: Mutex<State>,
}

impl KeyBrowser {
    pub(crate) fn new(engine: KeyEngine, mode: ConnectionMode, directory: PathBuf) -> Self {
        Self {
            engine,
            mode,
            directory,
            connection_id: Uuid::new_v4(),
            state: Mutex::default(),
        }
    }
    pub(crate) fn engine_name(&self) -> &'static str {
        match self.engine {
            KeyEngine::Redis => "redis",
            KeyEngine::Valkey => "valkey",
        }
    }

    async fn session(&self, client: KeyConnection) -> Result<Session, String> {
        let activity = journal(self.directory.clone()).await?;
        let revision = 1;
        let audit = ReadActivity::open(activity, self.connection_id, revision)
            .await
            .map_err(|e| e.to_string())?;
        let name = std::env::var("DATASTRATUM_CONNECTION_NAME")
            .ok()
            .filter(|name| {
                !name.trim().is_empty() && name.len() <= 96 && !name.chars().any(char::is_control)
            });
        let environment = std::env::var("DATASTRATUM_ENVIRONMENT")
            .ok()
            .filter(|e| matches!(e.as_str(), "Development" | "Staging" | "Production"));
        let engine = match client.version() {
            Some(version) => format!("{} {version}", client.engine().label()),
            None => format!("{} (configured)", self.engine.label()),
        };
        let target = WorkbenchTarget {
            connection_id: self.connection_id.to_string(),
            connection_revision: revision,
            environment_launched: true,
            session_id: audit.session_id().to_string(),
            connection_name: name.unwrap_or_else(|| client.host().to_owned()),
            environment: environment.unwrap_or_else(|| "Unclassified".into()),
            database: "0".into(),
            schema: String::new(),
            host: client.host().to_owned(),
            port: client.port(),
            engine,
            transaction: "Idle".into(),
        };
        Ok(Session {
            target,
            client,
            audit,
            generation: 0,
            scan: None,
            page: None,
            ended: false,
        })
    }

    async fn open(&self) -> Result<Session, String> {
        let transport = match self.mode {
            ConnectionMode::VerifiedTls => Transport::VerifiedTls,
            #[cfg(feature = "fixtures")]
            ConnectionMode::LoopbackFixture => Transport::LoopbackFixture,
        };
        let client = KeyConnection::from_environment(self.engine, transport)
            .await
            .map_err(|e| e.to_string())?;
        self.session(client).await
    }

    pub(crate) async fn context(&self, retry: bool) -> Result<WorkbenchContext, String> {
        let mut state = self.state.lock().await;
        if state.closed {
            return Ok(WorkbenchContext::Disconnected);
        }
        if state.session.is_none() {
            if !retry && let Some(error) = &state.failure {
                return Err(error.clone());
            }
            match self.open().await {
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
        Ok(WorkbenchContext::Connected {
            target: Box::new(state.session.as_ref().unwrap().target.clone()),
        })
    }

    async fn current(
        &self,
        id: &str,
    ) -> Result<tokio::sync::MappedMutexGuard<'_, Session>, KeyBrowserError> {
        let guard = self.state.lock().await;
        let mut session = tokio::sync::MutexGuard::try_map(guard, |state| {
            state.session.as_mut().filter(|s| s.target.session_id == id)
        })
        .map_err(|_| ended())?;
        if session.ended || session.client.is_ended() {
            session.ended = true;
            session.retire_scan();
            return Err(ended());
        }
        Ok(session)
    }

    async fn reopen(&self, id: String) -> Result<WorkbenchTarget, KeyBrowserError> {
        let mut state = self.state.lock().await;
        if state.closed {
            return Err(ended());
        }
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
        old.ended = true;
        old.retire_scan();
        old.audit.flush().await.map_err(audit_fault)?;
        let client = old.client.reopen().await.map_err(|e| old.native_error(e))?;
        old.audit.close().await.map_err(audit_fault)?;
        let next = self
            .session(client)
            .await
            .map_err(|message| fault(KeyErrorKind::Read, message))?;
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
        let mut state = self.state.lock().await;
        state.closed = true;
        if let Some(session) = state.session.as_mut() {
            session.ended = true;
            session.retire_scan();
            session.audit.close().await.map_err(audit_fault)?;
        }
        state.session = None;
        Ok(())
    }
}

fn browser(host: &Workbench) -> Result<&KeyBrowser, KeyBrowserError> {
    host.keys.as_ref().ok_or_else(ended)
}

#[tauri::command]
pub async fn key_scan_start(
    workbench: tauri::State<'_, Workbench>,
    session_id: String,
    generation: u32,
) -> Result<KeyScanPage, KeyBrowserError> {
    browser(&workbench)?
        .current(&session_id)
        .await?
        .advance(generation, None)
        .await
}
#[tauri::command]
pub async fn key_scan_next(
    workbench: tauri::State<'_, Workbench>,
    session_id: String,
    generation: u32,
    page_id: String,
) -> Result<KeyScanPage, KeyBrowserError> {
    browser(&workbench)?
        .current(&session_id)
        .await?
        .advance(generation, Some(page_id))
        .await
}
#[tauri::command]
pub async fn key_inspect(
    workbench: tauri::State<'_, Workbench>,
    session_id: String,
    generation: u32,
    page_id: String,
    index: u16,
) -> Result<KeyInspection, KeyBrowserError> {
    browser(&workbench)?
        .current(&session_id)
        .await?
        .inspect(generation, page_id, index)
        .await
}
#[tauri::command]
pub async fn key_reopen(
    workbench: tauri::State<'_, Workbench>,
    session_id: String,
) -> Result<WorkbenchTarget, KeyBrowserError> {
    browser(&workbench)?.reopen(session_id).await
}
