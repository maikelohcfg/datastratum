//! Loopback MCP endpoint with an OAuth 2.1 authorization server for trusted assistants.
//!
//! See ADR-027. The endpoint authenticates a standard MCP client by a token family that
//! the operator approved inside DataStratum. Trust identifies the assistant only. Every
//! database decision stays with the [`Broker`]. Each MCP session is routed to its own
//! broker session, and a response is only ever written to the request that asked for it.
mod body;
mod http;
mod mcp;
mod oauth;
mod peer;
mod state;
mod text;
mod writes;

pub use peer::{PeerCheck, Unavailable};
pub use state::{
    AccessRecord, ApproveError, Clock, FamilyRecord, FamilyView, MemoryStore, PendingLogin,
    SessionView, Store, SystemClock, Trust,
};
pub use text::deceptive;

use async_trait::async_trait;
use std::{io, net::SocketAddr, sync::Arc, time::Duration};

/// Bounds from ADR-027. Tests may shorten the timers.
#[derive(Clone, Debug)]
pub struct Limits {
    pub header_bytes: usize,
    pub body_bytes: usize,
    pub response_bytes: usize,
    pub connections: usize,
    /// Time to receive a request head, including the wait for the next request on a
    /// kept-alive connection.
    pub header_timeout: Duration,
    pub registrations: usize,
    pub registration_ttl: Duration,
    pub pending_logins: usize,
    pub login_ttl: Duration,
    pub code_attempts: u8,
    pub code_ttl: Duration,
    pub access_ttl: Duration,
    pub refresh_grace: Duration,
    pub day: Duration,
    pub sessions_per_family: usize,
    /// A session ends after this long without an MCP request and with none running.
    /// Session-only trust ends the same way.
    pub idle: Duration,
    /// Bound on one durable write. A write that fails or exceeds it issues nothing.
    pub store_timeout: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            header_bytes: 8 * 1024,
            body_bytes: 256 * 1024,
            response_bytes: 512 * 1024,
            connections: 32,
            header_timeout: Duration::from_secs(5),
            registrations: 64,
            registration_ttl: Duration::from_secs(10 * 60),
            pending_logins: 4,
            login_ttl: Duration::from_secs(5 * 60),
            code_attempts: 3,
            code_ttl: Duration::from_secs(60),
            access_ttl: Duration::from_secs(15 * 60),
            refresh_grace: Duration::from_secs(30),
            day: Duration::from_secs(24 * 60 * 60),
            sessions_per_family: 16,
            idle: Duration::from_secs(30 * 60),
            store_timeout: Duration::from_secs(2),
        }
    }
}

pub struct Options {
    /// The installation's fixed port. Zero picks a free port, for tests.
    pub port: u16,
    pub limits: Limits,
    pub clock: Arc<dyn Clock>,
}
impl Options {
    pub fn new(port: u16) -> Self {
        Self {
            port,
            limits: Limits::default(),
            clock: Arc::new(SystemClock::new()),
        }
    }
}

/// One MCP session as the broker sees it. The `id` is internal: it is not the
/// `Mcp-Session-Id` value the client presents.
#[derive(Clone, Debug)]
pub struct SessionInfo {
    pub id: String,
    pub family: String,
    /// Unverified text chosen by the client at registration.
    pub client_name: String,
    pub trust: Trust,
}

/// Why a session stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// The client sent DELETE.
    Client,
    /// The operator revoked this session only.
    Revoked,
    /// Trust ended: revoked, expired, refresh reuse or a session-only family closed.
    TrustEnded,
    /// The endpoint stopped.
    Shutdown,
    /// No request for `Limits::idle` and none running.
    Idle,
    /// The broker reported that the session can do no more work (`Answer::last`).
    Disconnected,
}

/// A bounded reason code returned to the client, like the companion's denials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal(&'static str);
impl Refusal {
    pub fn new(code: &'static str) -> Self {
        if !code.is_empty()
            && code.len() <= 64
            && code.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
        {
            Self(code)
        } else {
            Self("permission_denied")
        }
    }
    pub fn code(&self) -> &'static str {
        self.0
    }
}

/// Audit events without secrets or client-supplied text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    LoginRequested {
        login: String,
    },
    LoginApproved {
        login: String,
    },
    LoginEnded {
        login: String,
        reason: &'static str,
    },
    FamilyCreated {
        family: String,
        trust: Trust,
    },
    FamilyEnded {
        family: String,
        reason: &'static str,
    },
    /// `rotated`, `replayed`, `reuse` or `unknown`. No token or digest is included.
    TokenRefresh {
        family: Option<String>,
        outcome: &'static str,
    },
    SessionOpened {
        session: String,
        family: String,
    },
    SessionEnded {
        session: String,
        reason: Ended,
    },
    StoreFailed {
        family: String,
    },
    /// Neither the removal nor the revoked marker of a revoked family could be written:
    /// the family would come back after a restart until the removal is retried.
    RevocationNotDurable {
        family: String,
    },
}

/// A response to one request. When `delivered` is set, it receives true once the whole
/// response was handed to the client's connection, and false if it was not: the session
/// or trust ended first, the response was too large, or the connection failed.
pub struct Answer {
    pub body: String,
    pub delivered: Option<tokio::sync::oneshot::Sender<bool>>,
    /// The session can do no more work. The endpoint ends it after this answer, so the
    /// client opens a new one instead of repeating requests that can only fail.
    pub last: bool,
}
impl From<String> for Answer {
    fn from(body: String) -> Self {
        Self {
            body,
            delivered: None,
            last: false,
        }
    }
}

/// The desktop side of the endpoint. Each method is called for one verified session.
#[async_trait]
pub trait Broker: Send + Sync + 'static {
    /// Open a broker session for a verified `initialize` request and return the complete
    /// JSON-RPC response. A refusal ends the session.
    async fn open(&self, session: &SessionInfo, initialize: &str) -> Result<String, Refusal>;
    /// Handle one JSON-RPC message. Return the complete response for a request and `None`
    /// for a notification or response. The endpoint drops this future when the session or
    /// its trust ends, which cancels the work.
    async fn handle(&self, session: &SessionInfo, message: &str) -> Option<Answer>;
    /// The session ended. Release its handles, grants and results.
    fn closed(&self, session: &SessionInfo, reason: Ended);
    /// Operator-visible state changed or an audit event occurred.
    fn notify(&self, _event: Event) {}
}

#[derive(Debug)]
pub enum StartError {
    Unavailable(Unavailable),
    PortInUse,
    Io(io::Error),
}
impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(u) => f.write_str(u.0),
            Self::PortInUse => f.write_str(
                "Another program is using the assistant port. Assistant sign-in stays off.",
            ),
            Self::Io(_) => f.write_str("The assistant endpoint could not start."),
        }
    }
}

/// A running endpoint. Dropping it closes the listener, ends every session and cancels
/// in-flight work.
pub struct Endpoint {
    shared: Arc<state::Shared>,
    task: Option<tokio::task::JoinHandle<()>>,
    address: SocketAddr,
}

/// Why the endpoint cannot run on this platform, if it cannot. Checks nothing else and
/// creates nothing.
pub fn unavailable() -> Option<&'static str> {
    peer::native().err().map(|u| u.0)
}

/// Start the endpoint with the native peer-owner check. Fails closed where none exists.
pub async fn start(
    options: Options,
    broker: Arc<dyn Broker>,
    store: Arc<dyn Store>,
) -> Result<Endpoint, StartError> {
    let peers = peer::native().map_err(StartError::Unavailable)?;
    http::start(options, broker, store, peers).await
}

/// Start with a substitute peer check. Only for tests of rejection paths.
#[cfg(feature = "peer-fixture")]
pub async fn start_with_peers(
    options: Options,
    broker: Arc<dyn Broker>,
    store: Arc<dyn Store>,
    peers: Arc<dyn PeerCheck>,
) -> Result<Endpoint, StartError> {
    http::start(options, broker, store, peers).await
}

impl Endpoint {
    pub fn address(&self) -> SocketAddr {
        self.address
    }
    /// The canonical resource URL written into client configuration.
    pub fn resource(&self) -> &str {
        &self.shared.resource
    }
    /// Pending sign-in requests. The verification code is never included.
    pub fn pending(&self) -> Vec<PendingLogin> {
        self.shared.pending()
    }
    /// Approve one sign-in with the code the operator typed from the browser page.
    pub fn approve(&self, login: &str, typed: &str, trust: Trust) -> Result<(), ApproveError> {
        self.shared.approve(login, typed, trust)
    }
    pub fn deny(&self, login: &str) {
        self.shared.deny(login)
    }
    pub fn families(&self) -> Vec<FamilyView> {
        self.shared.families()
    }
    pub fn sessions(&self) -> Vec<SessionView> {
        self.shared.sessions()
    }
    /// End every session of the family immediately, including in-flight work, then wait
    /// until the revocation is durable. An error means it is not yet: the family stays
    /// disabled and the write is retried.
    ///
    /// The sessions have ended when this returns, before the future is awaited. The
    /// future borrows nothing, so the caller need not hold the endpoint while it waits.
    pub fn revoke_family(
        &self,
        family: &str,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        self.shared.revoke_family(family, "operator")
    }
    /// End one session. Other sessions of the assistant continue.
    pub fn revoke_session(&self, session: &str) -> bool {
        self.shared.revoke_session(session)
    }
}
impl Endpoint {
    /// Stop and wait until the listener has closed, so the port can be bound again, and
    /// until running writes are settled, within the write bound. A slower write can still
    /// land afterwards; the store refuses it for a family removed by then.
    ///
    /// Returns the revoked families whose removal is still owed, since nothing retries
    /// it any more.
    pub async fn stop(mut self) -> Vec<String> {
        self.shared.shutdown();
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        let _ = tokio::time::timeout(self.shared.limits.store_timeout, self.shared.slots.settle())
            .await;
        let owed = &self.shared.lock().unsaved_removals;
        owed.iter().cloned().collect()
    }
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.shared.shutdown();
    }
}
