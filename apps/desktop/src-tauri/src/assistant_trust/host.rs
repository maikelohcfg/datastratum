//! The assistant endpoint in the desktop (ADR 0027): off by default, switched only by
//! the operator, with sign-in approved by the code the operator types.
//!
//! While the endpoint has never been enabled, nothing is created: no listener, no
//! directory and no file. The first enable picks the installation's port and keeps it.
//! Turning it off closes the listener and ends every session; stored trust stays listed
//! and revocable.
use super::store::TrustStore;
use crate::private_state::{private_dir, private_file};
use datastratum_assistant_endpoint::{
    self as endpoint, Answer, ApproveError, Broker, Ended, Endpoint, Event, FamilyRecord,
    FamilyView, Options, Refusal, SessionInfo, StartError, Store, Trust,
};
use datastratum_core::{
    McpAssistantApproveResult, McpAssistantEndReason, McpAssistantEnded, McpAssistantEndpoint,
    McpAssistantEndpointStatus as Status, McpAssistantLogin, McpAssistantSessionView,
    McpAssistantTrust, McpAssistantTrustView, McpAssistantsState,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

const DIRECTORY: &str = "assistant-trust";
const SETTINGS: &str = "endpoint.json";
const MAX_ENDED: usize = 16;
/// Random ports tried on the first enable, before any client is configured for one.
const FIRST_PORTS: usize = 8;
const FAILED: &str = "Assistant sign-in could not start. Pairing with a code still works.";
const IMPOSTOR: &str = "An assistant set up for this port may be talking to another program. Stop assistants that use DataStratum.";
const NOT_DURABLE: &str = "Revoked for now, but DataStratum could not save the revocation. Keep DataStratum open until it is removed, or it may return after a restart.";
const OFF_NOT_SAVED: &str = "Assistant sign-in is off, but DataStratum could not save that. It may turn on again when DataStratum next starts unless it can be saved. Turn it off again to retry.";
const SETTINGS_UNREADABLE: &str = "DataStratum could not read the saved assistant port. Turning sign-in on chooses a new port, and assistants that signed in before must be set up again.";
const NEW_PORT: &str = "The saved port could not be read, so DataStratum chose a new one. Assistants that signed in before are no longer trusted: set each one up again.";
const STORE_UNREADABLE: &str = "DataStratum could not read the saved assistant sign-ins, so none is trusted. Pairing with a code still works.";
/// Refusal while the desktop has not connected trusted sessions to its database broker.
const NOT_CONNECTED: &str = "broker_unavailable";

/// Opens the desktop link for one trusted family: the same broker, grants, reviews,
/// limits, pause and audit as a paired STDIO session.
pub(crate) type Links = Arc<
    dyn Fn(&datastratum_mcp_bridge::Trusted) -> std::io::Result<datastratum_mcp_bridge::Link>
        + Send
        + Sync,
>;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Settings {
    enabled: bool,
    port: u16,
}

fn now() -> u32 {
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    u32::try_from(s).unwrap_or(u32::MAX)
}
fn seconds(s: u64) -> u32 {
    u32::try_from(s).unwrap_or(u32::MAX)
}

/// Session and trust outcomes for the operator, newest first.
#[derive(Default)]
struct Outcomes {
    ended: Mutex<VecDeque<McpAssistantEnded>>,
    /// Unverified client names of families seen, for outcomes reported by ID.
    names: Mutex<HashMap<String, String>>,
    /// The operator turned the endpoint off, so a shutdown is reported.
    switching_off: AtomicBool,
}
impl Outcomes {
    fn name(&self, family: &str) -> String {
        self.names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(family)
            .cloned()
            .unwrap_or_else(|| "Assistant".into())
    }
    fn remember(&self, family: &str, name: &str) {
        self.names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(family.into(), name.into());
    }
    fn push(&self, trust_id: &str, session_id: Option<&str>, reason: McpAssistantEndReason) {
        let mut ended = self.ended.lock().unwrap_or_else(|e| e.into_inner());
        ended.push_front(McpAssistantEnded {
            trust_id: trust_id.into(),
            session_id: session_id.map(Into::into),
            client_name: self.name(trust_id),
            reason,
            at: now(),
        });
        ended.truncate(MAX_ENDED);
    }
    fn list(&self) -> Vec<McpAssistantEnded> {
        self.ended
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }
    fn shutdown(&self) -> Option<McpAssistantEndReason> {
        self.switching_off
            .load(Ordering::SeqCst)
            .then_some(McpAssistantEndReason::EndpointOff)
    }
}

/// The desktop side of each verified session: the bridge's MCP server, run in process
/// for that session and reaching the database broker only through its family's link.
/// Trust alone opens no database: the broker admits the session with no grant.
struct TrustBroker {
    outcomes: Arc<Outcomes>,
    links: Option<Links>,
    sessions: Mutex<Sessions>,
}
/// Closed sessions remembered, to refuse one that closed while it was opening.
const MAX_CLOSED: usize = 256;
#[derive(Default)]
struct Sessions {
    open: HashMap<String, Arc<datastratum_mcp_bridge::server::Session>>,
    closed: VecDeque<String>,
}
impl TrustBroker {
    fn new(outcomes: Arc<Outcomes>, links: Option<Links>) -> Self {
        Self {
            outcomes,
            links,
            sessions: Mutex::default(),
        }
    }
    fn session(&self, id: &str) -> Option<Arc<datastratum_mcp_bridge::server::Session>> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .open
            .get(id)
            .cloned()
    }
}
#[async_trait::async_trait]
impl Broker for TrustBroker {
    async fn open(&self, session: &SessionInfo, initialize: &str) -> Result<String, Refusal> {
        self.outcomes
            .remember(&session.family, &session.client_name);
        let links = self.links.as_ref().ok_or(Refusal::new(NOT_CONNECTED))?;
        // The family and the name the operator approved, both verified by the endpoint.
        let trusted = datastratum_mcp_bridge::Trusted {
            family: session.family.clone(),
            session: session.id.clone(),
            name: session.client_name.clone(),
        };
        let link = links(&trusted).map_err(|_| Refusal::new(NOT_CONNECTED))?;
        let mcp = Arc::new(datastratum_mcp_bridge::server::Session::start(link));
        let reply = mcp
            .handle(initialize)
            .await
            .ok_or(Refusal::new(NOT_CONNECTED))?;
        // An initialize result carries no receipt; the endpoint sends it with the
        // session ID or ends the session.
        let _ = reply.delivered.send(true);
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        // Its trust or session may have ended while it was opening.
        if sessions.closed.contains(&session.id) {
            return Err(Refusal::new("session_ended"));
        }
        sessions.open.insert(session.id.clone(), mcp);
        Ok(reply.body)
    }
    async fn handle(&self, session: &SessionInfo, message: &str) -> Option<Answer> {
        let mcp = self.session(&session.id)?;
        let reply = mcp.handle(message).await?;
        Some(Answer {
            body: reply.body,
            delivered: Some(reply.delivered),
            // Its desktop link closed, so no later call could reach a database.
            last: mcp.finished(),
        })
    }
    fn closed(&self, session: &SessionInfo, reason: Ended) {
        // Ends the in-process server and its desktop link: the broker retires the
        // session's grants and running work, as when a STDIO client exits.
        {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            sessions.open.remove(&session.id);
            sessions.closed.push_back(session.id.clone());
            if sessions.closed.len() > MAX_CLOSED {
                sessions.closed.pop_front();
            }
        }
        self.outcomes
            .remember(&session.family, &session.client_name);
        let reason = match reason {
            Ended::Client => McpAssistantEndReason::Client,
            Ended::Revoked => McpAssistantEndReason::Operator,
            Ended::Idle => McpAssistantEndReason::Idle,
            Ended::Disconnected => McpAssistantEndReason::Disconnected,
            Ended::Shutdown => match self.outcomes.shutdown() {
                Some(r) => r,
                None => return,
            },
            // The trust's own outcome says why.
            Ended::TrustEnded => return,
        };
        self.outcomes
            .push(&session.family, Some(&session.id), reason);
    }
    fn notify(&self, event: Event) {
        let Event::FamilyEnded { family, reason } = event else {
            return;
        };
        let reason = match reason {
            "operator" => McpAssistantEndReason::Operator,
            "expired" => McpAssistantEndReason::Expired,
            "idle" => McpAssistantEndReason::Idle,
            "session_ended" => McpAssistantEndReason::SessionEnded,
            "refresh_reuse" => McpAssistantEndReason::TokenReuse,
            "shutdown" => match self.outcomes.shutdown() {
                Some(r) => r,
                None => return,
            },
            _ => McpAssistantEndReason::Operator,
        };
        self.outcomes.push(&family, None, reason);
    }
}

struct Inner {
    store: Option<Arc<TrustStore>>,
    store_error: Option<String>,
    settings: Option<Settings>,
    endpoint: Option<Endpoint>,
    status: Status,
    message: Option<String>,
    warning: Option<String>,
    /// Revoked trust whose revocation could not be saved. Retried at every read while
    /// the endpoint is off; the endpoint does not start until each is saved.
    unsaved: BTreeSet<String>,
    /// The operator turned the endpoint off but the setting could not be saved, so it
    /// would start again at the next launch. Retried at every read while off.
    off_unsaved: bool,
    /// The settings file exists but could not be read, so the port that assistants were
    /// set up for is unknown.
    settings_unreadable: bool,
}

pub(crate) struct AssistantTrust {
    private: PathBuf,
    links: std::sync::OnceLock<Links>,
    inner: tokio::sync::Mutex<Inner>,
    outcomes: Arc<Outcomes>,
}

fn trust_view(trust: Trust) -> McpAssistantTrust {
    match trust {
        Trust::SessionOnly => McpAssistantTrust::SessionOnly,
        Trust::Day => McpAssistantTrust::Day,
        Trust::UntilRevoked => McpAssistantTrust::UntilRevoked,
    }
}
fn trust_choice(trust: McpAssistantTrust) -> Trust {
    match trust {
        McpAssistantTrust::SessionOnly => Trust::SessionOnly,
        McpAssistantTrust::Day => Trust::Day,
        McpAssistantTrust::UntilRevoked => Trust::UntilRevoked,
    }
}

fn read_settings(directory: &Path) -> Result<Option<Settings>, String> {
    match fs::read(directory.join(SETTINGS)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| SETTINGS_UNREADABLE.to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(SETTINGS_UNREADABLE.into()),
    }
}
/// Save the switch and port on a blocking thread, never on the async runtime.
async fn save_settings(directory: PathBuf, settings: Settings) -> std::io::Result<()> {
    blocking(move || write_settings(&directory, settings))
        .await
        .unwrap_or_else(|| Err(std::io::Error::other(FAILED)))
}
fn write_settings(directory: &Path, settings: Settings) -> std::io::Result<()> {
    private_dir(directory)?;
    let temporary = directory.join("endpoint.json.tmp");
    private_file(&temporary)?;
    let mut file = fs::File::options()
        .write(true)
        .truncate(true)
        .open(&temporary)?;
    file.write_all(&serde_json::to_vec(&settings).map_err(std::io::Error::other)?)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, directory.join(SETTINGS))?;
    #[cfg(unix)]
    fs::File::open(directory)?.sync_all()?;
    Ok(())
}

/// A random port in the dynamic range.
fn random_port() -> Result<u16, String> {
    let n = getrandom::u32().map_err(|_| FAILED.to_owned())?;
    Ok(49152 + (n % (65536 - 49152)) as u16)
}

impl AssistantTrust {
    /// Reads what an earlier enable left. Creates nothing.
    pub fn new(private: PathBuf) -> Self {
        Self {
            private,
            links: std::sync::OnceLock::new(),
            inner: tokio::sync::Mutex::new(Inner {
                store: None,
                store_error: None,
                settings: None,
                endpoint: None,
                status: Status::Off,
                message: None,
                warning: None,
                unsaved: BTreeSet::new(),
                off_unsaved: false,
                settings_unreadable: false,
            }),
            outcomes: Arc::default(),
        }
    }

    fn directory(&self) -> PathBuf {
        self.private.join(DIRECTORY)
    }

    /// At launch: open stored trust if the endpoint was ever enabled, and start the
    /// endpoint if the operator left it on.
    /// Connect trusted sessions to the database broker. Set once, before `launch`;
    /// without it every trusted session is refused with `broker_unavailable`.
    pub fn link(&self, links: Links) {
        let _ = self.links.set(links);
    }
    pub async fn launch(&self) {
        let mut inner = self.inner.lock().await;
        let directory = self.directory();
        let found = blocking(move || {
            if directory.exists() {
                read_settings(&directory).map(Some)
            } else {
                Ok(None)
            }
        })
        .await
        .unwrap_or_else(|| Err(FAILED.into()));
        match found {
            Ok(None) => return,
            Ok(Some(settings)) => inner.settings = settings,
            Err(message) => {
                inner.status = Status::Failed;
                inner.message = Some(message);
                inner.settings_unreadable = true;
                return;
            }
        }
        self.open_store(&mut inner).await;
        if inner.settings.is_some_and(|s| s.enabled) {
            self.start(&mut inner, false).await;
        }
    }

    async fn open_store(&self, inner: &mut Inner) -> Option<Arc<TrustStore>> {
        if let Some(store) = &inner.store {
            return Some(store.clone());
        }
        let private = self.private.clone();
        match blocking(move || TrustStore::open(&private))
            .await
            .unwrap_or_else(|| Err(FAILED.into()))
        {
            Ok(store) => {
                let store = Arc::new(store);
                inner.store = Some(store.clone());
                inner.store_error = None;
                Some(store)
            }
            Err(_) => {
                inner.store_error = Some(STORE_UNREADABLE.into());
                None
            }
        }
    }

    /// Start on the installation's port; on the first enable, choose one.
    async fn start(&self, inner: &mut Inner, first: bool) {
        inner.warning = None;
        inner.message = None;
        if let Some(reason) = endpoint::unavailable() {
            inner.status = Status::Unavailable;
            inner.message = Some(reason.into());
            return;
        }
        let Some(store) = self.open_store(inner).await else {
            inner.status = Status::Failed;
            inner.message = Some(STORE_UNREADABLE.into());
            return;
        };
        // No trust starts while a revocation is not saved.
        if !self.retry_unsaved(inner).await {
            inner.status = Status::Failed;
            inner.message = Some(NOT_DURABLE.into());
            return;
        }
        let attempts = if first { FIRST_PORTS } else { 1 };
        for _ in 0..attempts {
            let port = match inner.settings {
                Some(s) if !first => s.port,
                _ => match random_port() {
                    Ok(p) => p,
                    Err(message) => {
                        inner.status = Status::Failed;
                        inner.message = Some(message);
                        return;
                    }
                },
            };
            let broker = Arc::new(TrustBroker::new(
                self.outcomes.clone(),
                self.links.get().cloned(),
            ));
            let store: Arc<dyn Store> = store.clone();
            match endpoint::start(Options::new(port), broker, store).await {
                Ok(running) => {
                    let settings = Settings {
                        enabled: true,
                        port,
                    };
                    // The port is kept only once it is saved.
                    if inner.settings != Some(settings)
                        && save_settings(self.directory(), settings).await.is_err()
                    {
                        running.stop().await;
                        inner.status = Status::Failed;
                        inner.message = Some(FAILED.into());
                        return;
                    }
                    inner.settings = Some(settings);
                    inner.endpoint = Some(running);
                    inner.status = Status::On;
                    // Starting read the store.
                    inner.store_error = None;
                    if std::mem::take(&mut inner.settings_unreadable) {
                        inner.warning = Some(NEW_PORT.into());
                    }
                    self.outcomes.switching_off.store(false, Ordering::SeqCst);
                    return;
                }
                Err(StartError::PortInUse) if first => continue,
                Err(e @ StartError::PortInUse) => {
                    inner.status = Status::PortInUse;
                    inner.message = Some(e.to_string());
                    inner.warning = Some(IMPOSTOR.into());
                    return;
                }
                Err(StartError::Unavailable(u)) => {
                    inner.status = Status::Unavailable;
                    inner.message = Some(u.0.into());
                    return;
                }
                Err(StartError::Io(_)) => {
                    inner.status = Status::Failed;
                    inner.message = Some(FAILED.into());
                    return;
                }
            }
        }
        inner.status = Status::Failed;
        inner.message = Some(FAILED.into());
    }

    /// Close the listener and release the store, as at app exit.
    #[cfg(test)]
    pub async fn shutdown(&self) {
        let mut inner = self.inner.lock().await;
        if let Some(running) = inner.endpoint.take() {
            running.stop().await;
        }
        inner.store = None;
    }

    /// The operator's switch. Only an explicit operator action calls this.
    pub async fn set_enabled(&self, enabled: bool) -> McpAssistantEndpoint {
        let mut inner = self.inner.lock().await;
        if enabled {
            // A pending "off" must not be saved over this decision.
            inner.off_unsaved = false;
            if inner.endpoint.is_none() {
                // The read may have failed only for a while. Keep the port if so.
                self.reread_settings(&mut inner).await;
                let first = inner.settings.is_none();
                if !first
                    && let Some(s) = inner.settings
                    && !s.enabled
                {
                    let on = Settings { enabled: true, ..s };
                    if save_settings(self.directory(), on).await.is_err() {
                        inner.status = Status::Failed;
                        inner.message = Some(FAILED.into());
                        return Self::endpoint_view(&inner);
                    }
                    inner.settings = Some(on);
                }
                self.start(&mut inner, first).await;
            }
        } else {
            self.outcomes.switching_off.store(true, Ordering::SeqCst);
            if let Some(running) = inner.endpoint.take() {
                // The endpoint's own retries stop with it.
                inner.unsaved.extend(running.stop().await);
                self.retry_unsaved(&mut inner).await;
            }
            inner.off_unsaved = !self.save_off(&mut inner).await;
            inner.status = Status::Off;
            inner.message = None;
            inner.warning = inner.off_unsaved.then(|| OFF_NOT_SAVED.into());
        }
        Self::endpoint_view(&inner)
    }

    /// Read settings again after they could not be read at launch. False if they still
    /// cannot be read. If the file is gone by now, its port stays unknown.
    async fn reread_settings(&self, inner: &mut Inner) -> bool {
        if !inner.settings_unreadable {
            return true;
        }
        let directory = self.directory();
        match blocking(move || read_settings(&directory)).await {
            Some(Ok(settings)) => {
                inner.settings_unreadable = settings.is_none();
                inner.settings = settings;
                true
            }
            _ => false,
        }
    }

    /// Save that the endpoint stays off at the next launch. False if it may not.
    async fn save_off(&self, inner: &mut Inner) -> bool {
        let read = self.reread_settings(inner).await;
        let Some(s) = inner.settings else {
            // Without a file the endpoint does not start.
            return read;
        };
        let off = Settings {
            enabled: false,
            ..s
        };
        let saved = save_settings(self.directory(), off).await.is_ok();
        if saved {
            inner.settings = Some(off);
        }
        saved
    }

    fn endpoint_view(inner: &Inner) -> McpAssistantEndpoint {
        McpAssistantEndpoint {
            status: inner.status,
            port: inner.settings.map(|s| s.port),
            url: inner.endpoint.as_ref().map(|e| e.resource().to_owned()),
            message: inner.message.clone(),
            warning: inner.warning.clone(),
        }
    }

    pub async fn state(&self) -> McpAssistantsState {
        let mut inner = self.inner.lock().await;
        if inner.off_unsaved && inner.endpoint.is_none() && self.save_off(&mut inner).await {
            inner.off_unsaved = false;
            inner.warning = None;
        }
        let mut logins = Vec::new();
        let trusts = if let Some(running) = &inner.endpoint {
            logins = running
                .pending()
                .into_iter()
                .map(|l| McpAssistantLogin {
                    id: l.id,
                    client_name: l.client_name,
                    redirect_port: l.redirect_port,
                    remaining_seconds: seconds(l.remaining_seconds),
                    attempts_left: l.attempts_left,
                })
                .collect();
            let sessions = running.sessions();
            running
                .families()
                .into_iter()
                .map(|f| {
                    self.outcomes.remember(&f.id, &f.client_name);
                    let mine = sessions
                        .iter()
                        .filter(|s| s.family == f.id)
                        .map(|s| McpAssistantSessionView {
                            id: s.id.clone(),
                            opened_at: seconds(s.opened),
                            busy: s.busy,
                        })
                        .collect();
                    family_view(&f, mine)
                })
                .collect()
        } else if let Some(store) = self.listing_store(&mut inner).await {
            self.retry_unsaved(&mut inner).await;
            let wall = u64::from(now());
            let loaded = blocking(move || store.load()).await;
            match loaded.unwrap_or_else(|| Err(std::io::Error::other(FAILED))) {
                Ok(records) => {
                    inner.store_error = None;
                    records
                        .iter()
                        .filter(|r| !r.revoked && !r.expired(wall))
                        .map(|r| {
                            self.outcomes.remember(&r.id, &r.client_name);
                            let mut view = record_view(r);
                            if inner.unsaved.contains(&r.id) {
                                view.disabled = true;
                                view.removal_pending = true;
                                view.restart_restores = true;
                            }
                            view
                        })
                        .collect()
                }
                Err(_) => {
                    inner.store_error = Some(STORE_UNREADABLE.into());
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        McpAssistantsState {
            endpoint: Self::endpoint_view(&inner),
            logins,
            trusts,
            ended: self.outcomes.list(),
            store_error: inner.store_error.clone(),
        }
    }

    /// The store, only if the endpoint was ever enabled. Listing creates nothing.
    async fn listing_store(&self, inner: &mut Inner) -> Option<Arc<TrustStore>> {
        if inner.store.is_none() {
            let directory = self.directory();
            if !blocking(move || directory.exists()).await.unwrap_or(false) {
                return None;
            }
        }
        self.open_store(inner).await
    }

    pub async fn approve(
        &self,
        login: &str,
        typed: &str,
        trust: McpAssistantTrust,
    ) -> McpAssistantApproveResult {
        let inner = self.inner.lock().await;
        let Some(running) = &inner.endpoint else {
            return McpAssistantApproveResult::Ended;
        };
        // Read before the approval removes the pending sign-in; only its family is counted.
        let name = running
            .pending()
            .into_iter()
            .find(|pending| pending.id == login)
            .map(|pending| pending.client_name);
        match running.approve(login, typed, trust_choice(trust)) {
            Ok(()) => {
                if let Some(name) = name {
                    crate::usage_statistics::assistant_paired(&name);
                }
                McpAssistantApproveResult::Approved
            }
            Err(ApproveError::WrongCode { attempts_left }) => {
                McpAssistantApproveResult::WrongCode { attempts_left }
            }
            Err(ApproveError::Cancelled) => {
                McpAssistantApproveResult::WrongCode { attempts_left: 0 }
            }
            Err(ApproveError::Ended) => McpAssistantApproveResult::Ended,
        }
    }

    pub async fn deny(&self, login: &str) {
        if let Some(running) = &self.inner.lock().await.endpoint {
            running.deny(login);
        }
    }

    /// End every session of a trust, including running work, and make the revocation
    /// durable. Works while the endpoint is off.
    pub async fn revoke_trust(&self, id: &str) -> Result<(), String> {
        let mut inner = self.inner.lock().await;
        if let Some(running) = &inner.endpoint {
            // Its sessions have ended here. Only the durable write is awaited, without
            // keeping the operator's other decisions waiting.
            let written = running.revoke_family(id);
            drop(inner);
            return written.await.map_err(|_| NOT_DURABLE.to_owned());
        }
        let Some(store) = self.listing_store(&mut inner).await else {
            if inner.store_error.is_none() {
                // Never enabled: there is no stored trust.
                return Ok(());
            }
            // Nothing could be written. No trust starts until this is.
            inner.unsaved.insert(id.to_owned());
            return Err(NOT_DURABLE.to_owned());
        };
        let result = revoke_blocking(store, id).await;
        match &result {
            Ok(()) => {
                inner.unsaved.remove(id);
                self.outcomes
                    .push(id, None, McpAssistantEndReason::Operator);
            }
            Err(_) => {
                inner.unsaved.insert(id.to_owned());
            }
        }
        result
    }

    /// Retry each unsaved revocation. True when none is left.
    async fn retry_unsaved(&self, inner: &mut Inner) -> bool {
        if inner.unsaved.is_empty() {
            return true;
        }
        let Some(store) = inner.store.clone() else {
            return false;
        };
        for id in inner.unsaved.clone() {
            if revoke_blocking(store.clone(), &id).await.is_ok() {
                inner.unsaved.remove(&id);
            }
        }
        inner.unsaved.is_empty()
    }

    /// End one session. Other sessions of the trust continue.
    pub async fn end_session(&self, id: &str) -> bool {
        self.inner
            .lock()
            .await
            .endpoint
            .as_ref()
            .is_some_and(|running| running.revoke_session(id))
    }
}

/// Run store and file work on a blocking thread, never on the async runtime or the
/// app's setup path. None if the work panicked.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tauri::async_runtime::spawn_blocking(work).await.ok()
}

async fn revoke_blocking(store: Arc<TrustStore>, id: &str) -> Result<(), String> {
    let id = id.to_owned();
    tauri::async_runtime::spawn_blocking(move || revoke_stored(&store, &id))
        .await
        .unwrap_or_else(|_| Err(NOT_DURABLE.into()))
}

/// Revoke a stored family while the endpoint is off. The journal entry alone makes
/// the revocation durable and reads nothing first, so an unreadable record cannot
/// block it. Then the removal; a failed one is applied from the journal at the next
/// read or start.
fn revoke_stored(store: &TrustStore, id: &str) -> Result<(), String> {
    if id.len() != 32 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        // No stored family has such an ID.
        return Ok(());
    }
    store.mark_revoked(id).map_err(|_| NOT_DURABLE.to_owned())?;
    let _ = store.remove(id);
    Ok(())
}

fn family_view(f: &FamilyView, sessions: Vec<McpAssistantSessionView>) -> McpAssistantTrustView {
    McpAssistantTrustView {
        id: f.id.clone(),
        client_name: f.client_name.clone(),
        trust: trust_view(f.trust),
        created_at: seconds(f.created),
        expires_at: f.expires.map(seconds),
        disabled: f.disabled,
        removal_pending: f.removal_pending,
        restart_restores: f.restart_restores,
        sessions,
    }
}
fn record_view(r: &FamilyRecord) -> McpAssistantTrustView {
    McpAssistantTrustView {
        id: r.id.clone(),
        client_name: r.client_name.clone(),
        trust: trust_view(r.trust),
        created_at: seconds(r.created),
        expires_at: r.expires.map(seconds),
        disabled: false,
        removal_pending: false,
        restart_restores: false,
        sessions: Vec::new(),
    }
}

#[cfg(test)]
mod broker_tests {
    use super::*;

    #[tokio::test]
    async fn a_trusted_session_opens_nothing_until_the_broker_is_connected() {
        let broker = TrustBroker::new(Arc::default(), None);
        let session = SessionInfo {
            id: "s".into(),
            family: "f".into(),
            client_name: "Codex".into(),
            trust: Trust::UntilRevoked,
        };
        let refused = broker.open(&session, "{}").await.unwrap_err();
        assert_eq!(refused.code(), NOT_CONNECTED);
        assert!(broker.handle(&session, "{}").await.is_none());
        broker.closed(&session, Ended::Revoked);
        let ended = broker.outcomes.list();
        assert_eq!(ended[0].reason, McpAssistantEndReason::Operator);
        assert_eq!(ended[0].client_name, "Codex");
        // A shutdown at app exit is not reported; one from the switch is.
        broker.closed(&session, Ended::Shutdown);
        assert_eq!(broker.outcomes.list().len(), 1);
        broker.outcomes.switching_off.store(true, Ordering::SeqCst);
        broker.notify(Event::FamilyEnded {
            family: "f".into(),
            reason: "shutdown",
        });
        assert_eq!(
            broker.outcomes.list()[0].reason,
            McpAssistantEndReason::EndpointOff
        );
    }

    /// Trust can end while a session is still opening. The session must not stay behind
    /// as a connected client that nothing lists or ends.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_session_that_closed_while_opening_is_not_kept() {
        struct Desk;
        #[async_trait::async_trait]
        impl datastratum_mcp_bridge::Broker for Desk {
            fn opened(
                &self,
                _: &datastratum_mcp_bridge::Peer,
            ) -> Result<datastratum_mcp_bridge::Pairing, datastratum_mcp_bridge::Denial>
            {
                Err(datastratum_mcp_bridge::Denial::new("permission_denied"))
            }
            fn closed(&self, _: &str) {}
            fn check_session(&self, _: &str) -> Result<(), datastratum_mcp_bridge::Denial> {
                Ok(())
            }
            async fn describe(
                &self,
                _: &str,
                _: datastratum_mcp_bridge::Describe,
            ) -> Result<datastratum_mcp_bridge::Pending, datastratum_mcp_bridge::Denial>
            {
                Err(datastratum_mcp_bridge::Denial::new("permission_denied"))
            }
            async fn deliver(
                &self,
                _: &str,
                _: datastratum_mcp_bridge::Pending,
                _: &mut (
                         dyn for<'col> FnMut(&'col [datastratum_mcp_bridge::Column]) -> bool + Send
                     ),
            ) -> Result<(), datastratum_mcp_bridge::Denial> {
                Err(datastratum_mcp_bridge::Denial::new("permission_denied"))
            }
        }
        let links: Links = Arc::new(|trusted| {
            datastratum_mcp_bridge::Link::trusted(Arc::new(Desk), trusted.clone())
        });
        let broker = TrustBroker::new(Arc::default(), Some(links));
        let session = |id: &str| SessionInfo {
            id: id.into(),
            family: "f".into(),
            client_name: "Codex".into(),
            trust: Trust::UntilRevoked,
        };
        let initialize = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
        broker.open(&session("kept"), initialize).await.unwrap();
        assert!(broker.session("kept").is_some());
        broker.closed(&session("ended"), Ended::TrustEnded);
        let refused = broker.open(&session("ended"), initialize).await;
        assert_eq!(refused.unwrap_err().code(), "session_ended");
        assert!(broker.session("ended").is_none());
    }
}
