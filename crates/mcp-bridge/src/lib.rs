//! Account-authenticated, process-scoped IPC between the desktop and its STDIO companion.
mod assistant;
mod client;
mod crypto;
mod delivery;
mod link;
mod local;
pub mod server;
pub mod window;
mod wire;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{io, sync::Arc, time::Duration};
use tokio::{sync::Semaphore, task::JoinSet, time::timeout};
use wire::*;

pub use assistant::*;
pub use client::{Challenge, Client};
pub use crypto::{deceptive, strong_key};
pub use link::Link;
pub use local::Endpoint;

/// What the loopback endpoint verified about a trusted session (ADR 0027): its trust
/// family, the endpoint's internal ID of the session (never the header value the client
/// presents) and the client name the operator approved at sign-in. The desktop labels the
/// session with this name, never with the name the assistant sends in `initialize`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trusted {
    pub family: String,
    pub session: String,
    pub name: String,
}

#[derive(Clone)]
pub struct Peer {
    pub session: String,
    /// Untrusted presentation text supplied by the external process.
    pub label: String,
    pub bridge_key: String,
    pub client_key: Option<String>,
}

/// The desktop's answer to an authenticated bridge. Neither answer creates a
/// pairing request or a window: an unpaired session asks with `Request::Pair`.
#[derive(Serialize, Deserialize)]
pub enum Pairing {
    /// A verified registered client resumed its access without pairing.
    Resumed,
    /// The desktop knows this session, which has no authorization yet.
    Unpaired,
}

/// Instructions the desktop sends to a bridge whose pairing request is pending.
/// No `Debug`: `Show` carries the six-digit code for the bridge's own window.
#[derive(Serialize, Deserialize)]
pub enum Notice {
    /// The operator chose Review request. Replace any shown window with this code.
    Show(String),
    /// The shown code expired or was replaced; close the window. The request stays.
    Hide,
    /// The operator confirmed the code. The session is paired.
    Approved,
    /// The request ended: `rejected`, `expired` or `attempts_exhausted`.
    Ended(String),
}
impl Notice {
    pub fn terminal(&self) -> bool {
        matches!(self, Self::Approved | Self::Ended(_))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Describe {
    pub object: String,
    pub columns: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Column {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
}

pub struct Pending {
    pub ticket: String,
    pub columns: Vec<Column>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum CatalogTool {
    Connections,
    Capabilities { connection: String },
    Objects { connection: String },
    Relationships { connection: String },
}
impl CatalogTool {
    pub fn valid(&self) -> bool {
        self.connection().is_none_or(valid_grant)
    }
    pub fn connection(&self) -> Option<&str> {
        match self {
            Self::Connections => None,
            Self::Capabilities { connection }
            | Self::Objects { connection }
            | Self::Relationships { connection } => Some(connection),
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            Self::Connections => "list_connections",
            Self::Capabilities { .. } => "get_connection_capabilities",
            Self::Objects { .. } => "list_objects",
            Self::Relationships { .. } => "get_relationships",
        }
    }
}

/// A session can discover its own grants, read one reviewed result, or request a desktop review.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ComparisonTool {
    Discover,
    Compare { grant: String },
    Propose { grant: String, comparison: String },
}

impl ComparisonTool {
    pub fn valid(&self) -> bool {
        let grant = match self {
            Self::Discover => return true,
            Self::Compare { grant } => grant,
            Self::Propose { grant, comparison } => {
                if comparison.len() != 64 || !comparison.bytes().all(lower_hex) {
                    return false;
                }
                grant
            }
        };
        valid_grant(grant)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum RowTool {
    Discover,
    Read { grant: String },
}
impl RowTool {
    pub fn valid(&self) -> bool {
        match self {
            Self::Discover => true,
            Self::Read { grant } => valid_grant(grant),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum QueryTool {
    Discover,
    Estimate { grant: String },
    Open { grant: String },
}
impl QueryTool {
    pub fn valid(&self) -> bool {
        match self {
            Self::Discover => true,
            Self::Estimate { grant } | Self::Open { grant } => valid_grant(grant),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ChangeTool {
    Discover,
    Propose {
        grant: String,
        replacement: Replacement,
    },
    Request {
        proposal: String,
    },
    Approval {
        approval: String,
    },
    Job {
        job: String,
    },
}
impl ChangeTool {
    pub fn valid(&self) -> bool {
        let id = match self {
            Self::Discover => return true,
            Self::Propose { grant, replacement } => {
                if replacement.kind != "text"
                    || replacement.value.len() > 256
                    || replacement.value.contains('\0')
                {
                    return false;
                }
                grant
            }
            Self::Request { proposal } => proposal,
            Self::Approval { approval } => approval,
            Self::Job { job } => job,
        };
        valid_grant(id)
    }
}
/// Client-submitted SQL under a desktop query grant. The desktop executes it
/// through the natively enforced restricted read service.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum SqlTool {
    Discover,
    DiscoverPage {
        after: Option<String>,
        limit: Option<u16>,
    },
    Execute {
        grant: String,
        sql: String,
    },
    Explain {
        grant: String,
        sql: String,
    },
    Result {
        result: String,
    },
}
/// Submitted SQL in UTF-8 bytes, as enforced again by the desktop service.
pub const MAX_SQL_TEXT: usize = 16 * 1024;
impl SqlTool {
    pub fn valid(&self) -> bool {
        match self {
            Self::Discover => true,
            Self::DiscoverPage { after, limit } => {
                after.as_deref().is_none_or(valid_grant)
                    && limit.is_none_or(|n| (1..=MAX_PAGE).contains(&n))
            }
            Self::Execute { grant, sql } | Self::Explain { grant, sql } => {
                valid_grant(grant)
                    && !sql.trim().is_empty()
                    && sql.len() <= MAX_SQL_TEXT
                    && !sql.contains('\0')
            }
            Self::Result { result } => valid_grant(result),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub enum FlushReceipt {
    Row(String),
    Estimate(String),
    Editor(String),
    Sql(String),
}
impl FlushReceipt {
    fn valid(&self) -> bool {
        match self {
            Self::Row(id) | Self::Estimate(id) | Self::Editor(id) | Self::Sql(id) => {
                valid_grant(id)
            }
        }
    }
}
fn valid_grant(grant: &str) -> bool {
    grant.len() == 36
        && grant.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                lower_hex(b)
            }
        })
}
fn lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

pub struct Denial(&'static str);
impl Denial {
    pub fn new(code: &'static str) -> Self {
        if code.len() <= 64
            && !code.is_empty()
            && code.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
        {
            Self(code)
        } else {
            Self("permission_denied")
        }
    }
}

#[async_trait]
pub trait Broker: Send + Sync + 'static {
    fn opened(&self, peer: &Peer) -> Result<Pairing, Denial>;
    /// Admit a session of an assistant trusted through the loopback endpoint (ADR 0027)
    /// as `trusted`. Only the desktop's in-process link calls this; no message on the
    /// private socket can. `peer.label` is what the assistant sent and must not be
    /// shown as its identity. It never creates a pairing request.
    fn opened_trusted(&self, _peer: &Peer, _trusted: &Trusted) -> Result<Pairing, Denial> {
        Err(Denial::new("permission_denied"))
    }
    fn closed(&self, session: &str);
    /// Keep pending pairings and connected, live grants; reject retired sessions.
    fn check_session(&self, session: &str) -> Result<(), Denial>;
    fn denied(&self, _session: &str) {}
    /// Create, or keep, the single pending pairing request of an unpaired session.
    /// It must not create a code or show anything outside the desktop.
    fn request_pairing(&self, _session: &str) -> Result<(), Denial> {
        Err(Denial::new("permission_denied"))
    }
    /// Changes whenever any pairing request changes, to wake idle pending sessions.
    fn pairing_signal(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        None
    }
    /// The next undelivered notice for this session's pending request, if any.
    fn pairing_notice(&self, _session: &str) -> Option<Notice> {
        None
    }
    async fn describe(&self, session: &str, request: Describe) -> Result<Pending, Denial>;
    /// Revalidate the grant and publish the exact reviewed JSON while its authority is held.
    async fn comparison(
        &self,
        _session: &str,
        _request: ComparisonTool,
        _send: &mut (dyn for<'json> FnMut(&'json str) -> bool + Send),
    ) -> Result<(), Denial> {
        Err(Denial::new("permission_denied"))
    }
    /// Deliver a reviewed one-use row page under desktop authority. A complete
    /// companion write is confirmed separately after the STDIO response is flushed.
    async fn row(
        &self,
        _session: &str,
        _request: RowTool,
        _send: &mut (dyn for<'json> FnMut(&'json str) -> bool + Send),
    ) -> Result<(), Denial> {
        Err(Denial::new("permission_denied"))
    }
    /// The desktop validates permission immediately before the bounded handoff.
    async fn assistant(
        &self,
        _session: &str,
        _request: AssistantTool,
        _send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> Result<(), Denial> {
        Err(Denial::new("permission_denied"))
    }
    async fn catalog(
        &self,
        _session: &str,
        _request: CatalogTool,
        _send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> Result<(), Denial> {
        Err(Denial::new("permission_denied"))
    }
    async fn change(
        &self,
        _session: &str,
        _request: ChangeTool,
        _send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> Result<(), Denial> {
        Err(Denial::new("permission_denied"))
    }
    async fn query(
        &self,
        _session: &str,
        _request: QueryTool,
        _send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> Result<(), Denial> {
        Err(Denial::new("permission_denied"))
    }
    fn query_flushed(&self, _session: &str, _grant: &str, _editor: bool) -> Result<(), Denial> {
        Err(Denial::new("permission_denied"))
    }
    fn row_flushed(&self, _session: &str, _grant: &str) -> Result<(), Denial> {
        Err(Denial::new("permission_denied"))
    }
    /// Authorize and, where released, commit one SQL result for delivery. The
    /// returned JSON object is written in full after the desktop has marked the
    /// result dispatched; revocation can no longer recall it from that point.
    async fn sql(&self, _session: &str, _request: SqlTool) -> Result<String, Denial> {
        Err(Denial::new("permission_denied"))
    }
    fn sql_flushed(&self, _session: &str, _result: &str) -> Result<(), Denial> {
        Err(Denial::new("permission_denied"))
    }
    /// Commit disclosure while holding the authority which serializes grant invalidation.
    async fn deliver(
        &self,
        session: &str,
        pending: Pending,
        send: &mut (dyn for<'col> FnMut(&'col [Column]) -> bool + Send),
    ) -> Result<(), Denial>;
}

/// Back off after a failed accept: 10 ms, doubling up to one second.
fn accept_delay(previous: Duration) -> Duration {
    (previous * 2).clamp(Duration::from_millis(10), Duration::from_secs(1))
}

/// Cancelling this future tears down its listener, active sessions and pending work.
pub async fn serve(endpoint: Endpoint, broker: Arc<impl Broker>) -> io::Result<()> {
    let mut listener = local::Listener::bind(&endpoint)?;
    let key = Arc::new(crypto::key()?);
    let slots = Arc::new(Semaphore::new(32));
    let mut sessions = JoinSet::new();
    let mut delay = Duration::ZERO;
    loop {
        tokio::select! {
            Some(_) = sessions.join_next() => {},
            next = listener.accept() => {
                let socket = match next {
                    Ok(socket) => {
                        delay = Duration::ZERO;
                        socket
                    }
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => continue,
                    Err(e) => {
                        // One failed connection (for example, out of file
                        // descriptors) must not end the endpoint for good.
                        delay = accept_delay(delay);
                        eprintln!("datastratum-mcp: accepting a connection failed ({:?}); retrying in {} ms", e.kind(), delay.as_millis());
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                };
                if let Ok(slot) = slots.clone().try_acquire_owned() {
                    let broker = broker.clone();
                    let key = key.clone();
                    sessions.spawn(async move { let _slot = slot; let _ = handle(socket, broker.as_ref(), &key, None).await; });
                }
            }
        }
    }
}

struct Session<'a, B: Broker>(&'a B, String);
impl<B: Broker> Drop for Session<'_, B> {
    fn drop(&mut self) {
        self.0.closed(&self.1);
    }
}

/// One authenticated connection. `trusted` is set only by the desktop's in-process link.
pub(crate) async fn handle(
    socket: local::ServerSocket,
    broker: &impl Broker,
    host_key: &crypto::Key,
    trusted: Option<&Trusted>,
) -> io::Result<()> {
    let hello: Hello = timeout(Duration::from_secs(5), recv(&socket)).await??;
    let (offer, peer) = crypto::offer(hello, host_key)?;
    write(&socket, &offer).await?;
    let proof: Proof = timeout(Duration::from_secs(90), recv(&socket)).await??;
    crypto::verify_peer(&offer, &peer, proof)?;
    let session = Session(broker, peer.session.clone());
    let opened = match trusted {
        Some(trusted) => broker.opened_trusted(&peer, trusted),
        None => broker.opened(&peer),
    };
    let response = match opened {
        Ok(pairing) => Reply::Opened(pairing),
        Err(err) => {
            write(&socket, &Reply::Denied(err.0.into())).await?;
            return Ok(());
        }
    };
    write(&socket, &response).await?;
    let period = Duration::from_secs(2);
    let mut sweep = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut signal = broker.pairing_signal();
    // While a pairing request is pending the bridge only reads. The desktop may
    // then write notices between requests, never inside a reply.
    let mut pending = false;
    loop {
        // Retain the same frame decoder across liveness checks, including a tick between
        // individual header bytes. Only a terminal decision discards the pending frame.
        let frame = recv_within::<Request>(&socket, MAX_SESSION_FRAME);
        tokio::pin!(frame);
        let request = loop {
            let changed = async {
                match signal.as_mut() {
                    Some(rx) if pending => rx.changed().await.is_ok(),
                    _ => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                _ = sweep.tick() => {
                    if let Err(denial) = broker.check_session(&session.1) {
                        write(&socket, &Reply::Retired(denial.0.into())).await?;
                        return Ok(());
                    }
                    if pending {
                        pending = notify(&socket, broker, &session.1).await?;
                    }
                }
                live = changed => {
                    if !live {
                        signal = None;
                    }
                    pending = notify(&socket, broker, &session.1).await?;
                }
                result = &mut frame => break result?,
            }
        };
        if matches!(request, Request::Pair) {
            if pending {
                // The bridge sends nothing while its request is pending.
                return Err(invalid());
            }
            let reply = match broker.request_pairing(&session.1) {
                Ok(()) => {
                    pending = true;
                    Reply::PairingPending
                }
                Err(denial) => Reply::Denied(denial.0.into()),
            };
            write(&socket, &reply).await?;
            continue;
        }
        if pending {
            return Err(invalid());
        }
        let operation = delivery::publish(&socket, broker, &session.1, request);
        let denial = tokio::select! {
            biased;
            // This serial connection admits one operation at a time. EOF or concurrent
            // input retires its grant and drops any in-progress database future.
            _ = next_byte(&socket) => return Ok(()),
            result = operation => match result? {
                None => continue,
                Some(denial) => denial,
            }
        };
        write(&socket, &Reply::Denied(denial.0.into())).await?;
    }
}

/// Deliver every undelivered notice. Returns whether the request is still pending.
async fn notify(
    socket: &local::ServerSocket,
    broker: &impl Broker,
    session: &str,
) -> io::Result<bool> {
    while let Some(notice) = broker.pairing_notice(session) {
        let terminal = notice.terminal();
        write(socket, &Reply::Notice(notice)).await?;
        if terminal {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Describe {
    fn valid(&self) -> bool {
        !self.object.is_empty()
            && self.object.len() <= 259
            && !self.object.contains('\0')
            && (1..=3).contains(&self.columns.len())
            && self.columns.iter().enumerate().all(|(i, c)| {
                !c.is_empty()
                    && c.len() <= 63
                    && !c.contains('\0')
                    && !self.columns[..i].contains(c)
            })
    }
}

pub(crate) fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid_protocol")
}
fn private() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "unverified_peer")
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn state_digest(path: &std::path::Path) -> io::Result<String> {
    if !path.is_absolute() {
        return Err(invalid());
    }
    Ok(crypto::hex(
        &ring::digest::digest(&ring::digest::SHA256, path.as_os_str().as_encoded_bytes()).as_ref()
            [..16],
    ))
}

#[cfg(test)]
mod accept_tests {
    use super::*;

    #[test]
    fn failed_accepts_back_off_and_recover() {
        let mut delay = Duration::ZERO;
        let mut seen = Vec::new();
        for _ in 0..10 {
            delay = accept_delay(delay);
            seen.push(delay.as_millis());
        }
        assert_eq!(seen, [10, 20, 40, 80, 160, 320, 640, 1000, 1000, 1000]);
    }
}
