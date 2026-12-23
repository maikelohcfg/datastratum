//! Native authority for pairing, revocable database access and approval of assistant requests.
use crate::private_state::clock;
mod access;
pub(crate) mod catalog;
mod changes;
mod commands;
mod comparison;
mod durable;
mod host;
mod inbox;
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
mod pairing_acceptance;
mod policy;
pub(crate) mod preferences;
mod queries;
mod requests;
mod rows;
mod setup;
mod sql;
mod store;
#[cfg(test)]
mod tests;

pub(crate) use access::commands::*;
pub(crate) use changes::commands::*;
pub(crate) use commands::*;
pub(crate) use comparison::commands::*;
pub(crate) use durable::*;
#[cfg(all(test, feature = "fixtures"))]
pub(crate) use host::hold_metadata;
pub(crate) use host::{start_mcp_host, trusted_links};
pub(crate) use inbox::*;
pub(crate) use policy::*;
pub(crate) use queries::commands::*;
pub(crate) use requests::commands::*;
pub(crate) use rows::commands::*;
pub(crate) use setup::*;
pub(crate) use sql::commands::*;

use crate::{ai_context::source::Source, profiles::Profiles, workbench::Workbench};
use clock::{Clock, Deadline, Now};
use datastratum_core::{
    McpClient, McpClientsState, McpGrant, McpPairingOutcome, McpPending, McpScope, McpSignedIn,
    WorkbenchTarget,
};
use datastratum_mcp_bridge::{Denial, Notice, Pairing, Peer, Trusted};
use datastratum_postgres::{administration::Identity, ai_context::Table};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use store::{Audit, Store};
use tokio::sync::Semaphore;
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const STALE: &str = "The reviewed PostgreSQL source changed. Open a fresh grant review.";
const UNPAIRED: &str = "This client has no connected, paired session awaiting a grant.";
const CODE_EXPIRED: &str = "This pairing request expired or ended. Start another bridge session.";
const MAX_CLIENTS: usize = 128;
const TOOL_LIMIT: Duration = Duration::from_secs(5);
/// An unreviewed request ends after this time.
const REQUEST_LIFETIME: Duration = Duration::from_secs(600);
/// Each code the operator asks to see is valid for this time and these attempts.
const CODE_LIFETIME: Duration = Duration::from_secs(90);
// Wrong codes allowed per request, across every code it shows, and codes per
// request. Review request never resets the attempts.
const CODE_ATTEMPTS: u32 = 3;
const MAX_CODES: u32 = 5;
// Wrong codes over all requests: after this many within the window, review
// and confirmation pause until the oldest of them leaves the window.
const MAX_WRONG_CODES: usize = 10;
const WRONG_CODE_WINDOW: Duration = Duration::from_secs(600);
/// Pending requests across all assistant processes.
const MAX_PENDING: usize = 16;
/// Requests one assistant process may start over its lifetime (one at a time).
const MAX_SESSION_REQUESTS: u8 = 3;
/// After a rejection, other processes with the same client label wait this long.
const REJECT_COOLDOWN: Duration = Duration::from_secs(60);
// Ended pairing requests stay visible to every window this long, at most this many.
const ENDED_LIFETIME: Duration = Duration::from_secs(300);
const MAX_ENDED: usize = 16;
const PAIRING_REFUSED: &str = "pairing_refused";
const PAIRING_PAUSED: &str = "Pairing is paused after 10 incorrect codes in 10 minutes. Try again once the oldest is 10 minutes old.";
const CODES_EXHAUSTED: &str =
    "This request has shown all its codes. Ask the assistant to request access again.";
const NO_CODE: &str = "Choose Review request to show a code in the assistant's pairing window.";

/// A code exists only after the operator chooses Review request, only in
/// native memory, and only for this request's own bridge socket.
struct Shown {
    code: String,
    deadline: Deadline,
    sent: bool,
}
struct Pair {
    view: McpPending,
    shown: Option<Shown>,
    // A delivered code window must close.
    hide: bool,
    deadline: Deadline,
    session: String,
    key: Option<String>,
    // Codes shown for this request so far.
    codes: u32,
}
/// An authenticated bridge socket with no authorization. It has no request
/// until the assistant needs access.
struct Unpaired {
    label: String,
    key_fingerprint: String,
    client_key: Option<String>,
    requests: u8,
    rejected: bool,
}
struct Client {
    view: McpClient,
    key: Option<String>,
    grant: Option<Grant>,
    binding: Option<String>,
    review: Option<Arc<Review>>,
    reviewing: Option<String>,
    /// The trust family of a session signed in through the loopback endpoint
    /// (ADR 0027). Such a client lives only as long as its session.
    family: Option<String>,
}
struct Review {
    view: McpScope,
    bridge_session: String,
    source: Source,
    table: Table,
    opened: Instant,
}
#[derive(Clone, Serialize, Deserialize)]
struct Grant {
    id: String,
    // Only reconnectable grants are persisted. Live socket identities never survive restart.
    #[serde(skip)]
    bridge_session: Option<String>,
    view: McpGrant,
    owner: String,
    revision: u32,
    environment: String,
    authority: String,
    native: Identity,
    shape: [u8; 32],
    deadline: Deadline,
}
#[derive(Clone)]
struct Held {
    audit: Audit,
    ready: bool,
    names: Vec<String>,
    started: Instant,
}
struct Registry {
    pairs: HashMap<String, Pair>,
    unpaired: HashMap<String, Unpaired>,
    // Final pairing outcome per bridge session, awaiting delivery as a notice.
    outcomes: HashMap<String, &'static str>,
    // Recently ended requests, newest first. The deadline is set at the next prune.
    ended: std::collections::VecDeque<(McpPairingOutcome, Option<Deadline>)>,
    rejected_labels: Vec<(String, Deadline)>,
    // Recent wrong codes over all requests; each deadline is set at the next prune.
    wrong_codes: std::collections::VecDeque<Option<Deadline>>,
    pair_sequence: u32,
    pairing_changed: bool,
    comparisons: HashMap<String, comparison::Slot>,
    changes: changes::Changes,
    rows: HashMap<String, rows::Slot>,
    catalogs: HashMap<String, catalog::Slot>,
    queries: HashMap<String, queries::Slot>,
    access: access::Access,
    requests: requests::Requests,
    policy: policy::State,
    context_receipts: HashMap<String, u32>,
    sql: sql::Sql,
    query_stdout: HashMap<String, HashMap<(String, bool), Audit>>,
    row_stdout: HashMap<String, HashMap<String, store::RowAudit>>,
    clients: HashMap<String, Client>,
    remembered: HashMap<String, Arc<durable::Registration>>,
    pending_forget: std::collections::HashSet<String>,
    pending_pause: std::collections::HashSet<String>,
    pending_production: std::collections::HashSet<(Uuid, u32)>,
    sessions: HashMap<String, String>,
    // Label and bridge fingerprint belong to a socket. Resumed sockets can share one registered client.
    peers: HashMap<String, (String, String)>,
    held: HashMap<String, Held>,
    store: Store,
    retiring: HashMap<String, (&'static str, &'static str, Option<Audit>)>,
    receipt_warning: bool,
}
pub(crate) struct McpClients {
    directory: PathBuf,
    setup: Mutex<setup::Previews>,
    restoring: Mutex<HashMap<String, tokio::sync::watch::Receiver<()>>>,
    bridge: Option<PathBuf>,
    inner: Arc<Mutex<Option<Registry>>>,
    clock: Clock,
    readers: Semaphore,
    writers: Arc<Semaphore>,
    /// Approved changes being committed, from their claim until their outcome is
    /// recorded, with the window that approved each. Quitting asks about them.
    pub(crate) running: crate::running_work::Registry,
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    change_gate: Mutex<Option<comparison::FixturePause>>,
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    lose_change: std::sync::atomic::AtomicBool,
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    comparison_gate: Mutex<Option<comparison::FixturePause>>,
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    row_gate: Mutex<Option<comparison::FixturePause>>,
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    query_gate: Mutex<Option<comparison::FixturePause>>,
    // An endpoint bind failure disables the connection instructions.
    failure: Mutex<Option<String>>,
    pairing: tokio::sync::watch::Sender<()>,
}

fn denied() -> Denial {
    Denial::new("permission_denied")
}
fn new_id() -> String {
    Uuid::new_v4().to_string()
}
fn code() -> Result<String> {
    loop {
        let n = getrandom::u32().map_err(|_| "The native random source is unavailable.")?;
        // Reject the short remainder of the interval for uniform six-digit codes.
        if n < u32::MAX - u32::MAX % 1_000_000 {
            return Ok(format!("{:06}", n % 1_000_000));
        }
    }
}
fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
fn fingerprint(key: &str) -> String {
    use sha2::{Digest, Sha256};
    let bytes: Vec<u8> = key
        .as_bytes()
        .chunks_exact(2)
        .filter_map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|p| u8::from_str_radix(p, 16).ok())
        })
        .collect();
    Sha256::digest(bytes)
        .chunks_exact(2)
        .map(|p| format!("{:02X}{:02X}", p[0], p[1]))
        .collect::<Vec<_>>()
        .join(" ")
}
fn matches_object(view: &McpGrant, object: &str) -> bool {
    // Consume each bound name before its delimiter. A dot or doubled quote in
    // a quoted name belongs to that identifier only.
    fn strip_ident<'a>(input: &'a str, name: &str) -> Option<&'a str> {
        if input.starts_with('"') {
            let quoted = format!("\"{}\"", name.replace('"', "\"\""));
            return input.strip_prefix(&quoted);
        }
        let plain = !name.is_empty()
            && name.bytes().enumerate().all(|(i, b)| {
                b == b'_' || b.is_ascii_lowercase() || (i > 0 && (b.is_ascii_digit() || b == b'$'))
            });
        if plain {
            input.strip_prefix(name)
        } else {
            None
        }
    }
    strip_ident(object, &view.schema)
        .and_then(|tail| tail.strip_prefix('.'))
        .and_then(|tail| strip_ident(tail, &view.table))
        == Some("")
}

impl Grant {
    fn matches_target(&self, t: &WorkbenchTarget) -> bool {
        t.connection_id == self.owner
            && t.connection_revision == self.revision
            && t.database == self.native.database
            && t.environment == self.environment
            && !t.environment_launched
    }
    fn source(&self, target: WorkbenchTarget) -> Result<Source> {
        if !self.matches_target(&target) {
            return Err(STALE.into());
        }
        Ok(Source {
            target,
            owner: Uuid::parse_str(&self.owner).map_err(|_| STALE)?,
            native: self.native.clone(),
            authority: self.authority.clone(),
        })
    }
}
/// Grants whose journal summaries must stay: every saved reconnect grant and
/// every remembered registration, member and member SQL grant.
fn live_grants(
    clients: &HashMap<String, Client>,
    remembered: &HashMap<String, Arc<durable::Registration>>,
) -> std::collections::HashSet<String> {
    let saved = clients
        .values()
        .filter_map(|client| client.grant.as_ref().map(|grant| grant.id.clone()));
    let kept = remembered.values().flat_map(|item| {
        std::iter::once(item.id.clone()).chain(item.members.iter().flat_map(|member| {
            std::iter::once(member.id.clone()).chain(member.sql.as_ref().map(|sql| sql.id.clone()))
        }))
    });
    saved.chain(kept).collect()
}
impl Registry {
    fn open(directory: &Path) -> Result<Self> {
        let mut store = Store::open(directory)?;
        let mut clients = HashMap::new();
        for (id, key, grant) in store.load()? {
            if clients.len() >= MAX_CLIENTS || !grant.view.reconnect {
                return Err(store::PRIVATE.into());
            }
            if !datastratum_mcp_bridge::strong_key(&key) {
                store.end(
                    &id,
                    durable::WEAK_KEY,
                    Some(&store::Audit::grant(&id, &grant)),
                )?;
                continue;
            }
            clients.insert(
                id.clone(),
                Client {
                    view: McpClient {
                        id,
                        label: "Registered client".into(),
                        key_fingerprint: String::new(),
                        client_key_fingerprint: Some(fingerprint(&key)),
                        connected: false,
                        status: "active".into(),
                        grant: Some(grant.view.clone()),
                        signed_in: None,
                        comparison: None,
                        row_read: None,
                        query: None,
                        change: None,
                    },
                    key: Some(key),
                    grant: Some(grant),
                    binding: None,
                    review: None,
                    reviewing: None,
                    family: None,
                },
            );
        }
        let remembered = durable::load(&mut store, &mut clients)?;
        store.prune_summaries(&live_grants(&clients, &remembered))?;
        Ok(Self {
            remembered,
            pending_forget: Default::default(),
            pending_pause: Default::default(),
            pending_production: Default::default(),
            pairs: HashMap::new(),
            unpaired: HashMap::new(),
            outcomes: HashMap::new(),
            ended: Default::default(),
            rejected_labels: Vec::new(),
            wrong_codes: Default::default(),
            pair_sequence: 0,
            pairing_changed: false,
            comparisons: HashMap::new(),
            changes: changes::Changes::default(),
            rows: HashMap::new(),
            catalogs: HashMap::new(),
            queries: HashMap::new(),
            access: access::Access::default(),
            requests: requests::Requests::default(),
            policy: policy::State::default(),
            context_receipts: HashMap::new(),
            sql: sql::Sql::default(),
            query_stdout: HashMap::new(),
            row_stdout: HashMap::new(),
            clients,
            sessions: HashMap::new(),
            peers: HashMap::new(),
            held: HashMap::new(),
            store,
            retiring: HashMap::new(),
            receipt_warning: false,
        })
    }
    fn finish(&mut self, id: &str, status: &'static str, event: &'static str) -> Result<()> {
        // A metadata grant can expire or lose its own profile while a separately
        // approved comparison is still valid on the same live session.
        let mut keep_connected = false;
        for session in self
            .sessions
            .iter()
            .filter_map(|(s, owner)| (owner == id).then_some(s.clone()))
            .collect::<Vec<_>>()
        {
            let keep = matches!(status, "expired" | "stale")
                && (self
                    .comparisons
                    .get(&session)
                    .is_some_and(comparison::Slot::current)
                    || self.rows.get(&session).is_some_and(rows::Slot::current)
                    || self
                        .row_stdout
                        .get(&session)
                        .is_some_and(|pending| !pending.is_empty())
                    || self
                        .queries
                        .get(&session)
                        .is_some_and(queries::Slot::current)
                    || self
                        .query_stdout
                        .get(&session)
                        .is_some_and(|pending| !pending.is_empty())
                    || self.changes.current(&session)
                    || self.access.current(&session)
                    || self.sql.current(&session)
                    || self
                        .catalogs
                        .get(&session)
                        .is_some_and(catalog::Slot::current));
            if let Some(h) = self.held.remove(&session) {
                self.receipt_warning |= self
                    .store
                    .scoped(&h.audit, "describe_object withheld", 0)
                    .is_err();
            }
            if keep {
                keep_connected = true;
            } else {
                self.close_row(&session);
                self.close_catalog(&session);
                self.close_query(&session);
                self.close_change(&session);
                self.close_access(&session);
                self.close_requests(&session);
                self.context_receipts.remove(&session);
                self.close_sql(&session);
                self.comparisons.remove(&session);
                self.peers.remove(&session);
                self.sessions.remove(&session);
            }
        }
        let client = self.clients.get_mut(id).ok_or(UNPAIRED)?;
        let scope = client.grant.take().map(|g| Audit::grant(id, &g));
        client.review = None;
        client.view.grant = None;
        client.view.status = "retiring".into();
        client.binding = None;
        client.view.connected = keep_connected;
        self.retiring.insert(
            id.into(),
            (if keep_connected { "paired" } else { status }, event, scope),
        );
        self.settle_retirements()
    }
    fn settle_retirements(&mut self) -> Result<()> {
        // Disable live deliveries before touching disk. If the deletion fails, all
        // subsequent access retries it and no success is reported to the reviewer.
        for (id, (status, event, scope)) in self.retiring.clone() {
            if status == "revoked" {
                self.forget_client(&id)?;
            }
            self.store.end(&id, event, scope.as_ref())?;
            self.retiring.remove(&id);
            let client = self.clients.get_mut(&id).ok_or(UNPAIRED)?;
            client.view.status = status.into();
            // A trusted session's client ends with it, so ended sessions never fill
            // the registry or push out paired STDIO clients.
            if client.family.is_some() && !client.view.connected {
                self.clients.remove(&id);
            }
        }
        Ok(())
    }
    fn prune(&mut self, clock: &Clock, now: Now) -> Result<()> {
        self.retry_job_receipts();
        self.settle_retirements()?;
        for id in self.pending_pause.clone() {
            self.remember_pause(&id, true)?;
            self.pending_pause.remove(&id);
        }
        for (owner, revision) in self.pending_production.clone() {
            self.forget_production_sql(owner, revision)?;
        }
        for id in self.pending_forget.clone() {
            self.forget_persistent(&id)?;
            self.pending_forget.remove(&id);
        }
        self.prune_changes(clock, now)?;
        self.prune_queries(clock, now)?;
        self.prune_sql(clock, now)?;
        self.prune_access(clock, now)?;
        self.prune_requests(clock, now)?;
        self.prune_rows(clock, now)?;
        self.prune_catalog(clock, now)?;
        self.prune_comparisons(clock, now)?;
        self.prune_client_activity();
        let expired_pairs: Vec<_> = self
            .pairs
            .iter()
            .filter(|(_, p)| clock.remaining(&p.deadline, now) == 0)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired_pairs {
            self.end_pair(&id, "expired", "Pairing expired")?;
        }
        for pair in self.pairs.values_mut() {
            if pair
                .shown
                .as_ref()
                .is_some_and(|shown| clock.remaining(&shown.deadline, now) == 0)
            {
                pair.hide |= pair.shown.take().is_some_and(|shown| shown.sent);
                pair.view.phase = "waiting".into();
                self.pairing_changed = true;
            }
        }
        self.rejected_labels
            .retain(|(_, until)| clock.remaining(until, now) > 0);
        for deadline in &mut self.wrong_codes {
            deadline.get_or_insert_with(|| clock.deadline(now, WRONG_CODE_WINDOW));
        }
        self.wrong_codes.retain(|until| {
            until
                .as_ref()
                .is_some_and(|until| clock.remaining(until, now) > 0)
        });
        for (_, deadline) in &mut self.ended {
            deadline.get_or_insert_with(|| clock.deadline(now, ENDED_LIFETIME));
        }
        let before = self.ended.len();
        self.ended.retain(|(_, until)| {
            until
                .as_ref()
                .is_some_and(|until| clock.remaining(until, now) > 0)
        });
        self.pairing_changed |= before != self.ended.len();
        let expired: Vec<_> = self
            .clients
            .iter()
            .filter(|(_, c)| {
                c.grant
                    .as_ref()
                    .is_some_and(|g| clock.remaining(&g.deadline, now) == 0)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            self.finish(&id, "expired", "Grant expired")?;
        }
        Ok(())
    }
    fn paired(&self, id: &str) -> Result<&Client> {
        self.clients
            .get(id)
            .filter(|c| c.view.status == "paired" && c.view.connected)
            .ok_or_else(|| UNPAIRED.into())
    }
    fn admitted(&self, session: &str) -> Result<(&str, &Client, &Grant)> {
        let owner = self.sessions.get(session).ok_or(UNPAIRED)?;
        let c = self.clients.get(owner).ok_or(UNPAIRED)?;
        let grant = c
            .grant
            .as_ref()
            .filter(|_| c.view.status == "active" && c.view.connected)
            .filter(|g| g.view.reconnect || g.bridge_session.as_deref() == Some(session))
            .ok_or(UNPAIRED)?;
        Ok((owner, c, grant))
    }
    fn opened(&mut self, _clock: &Clock, _now: Now, peer: &Peer) -> Result<Pairing> {
        if self.sessions.contains_key(&peer.session)
            || self.unpaired.contains_key(&peer.session)
            || self.pairs.values().any(|p| p.session == peer.session)
        {
            return Err(UNPAIRED.into());
        }
        if let Some(key) = peer.client_key.as_ref()
            && let Some((id, c)) = self.clients.iter_mut().find(|(id, c)| {
                c.key.as_ref() == Some(key)
                    && (c.grant.as_ref().is_some_and(|g| g.view.reconnect)
                        || self.remembered.values().any(|item| item.client == **id))
            })
        {
            if c.view.connected && self.remembered.values().any(|item| item.client == *id) {
                return Err("Use one session for a remembered assistant.".into());
            }
            self.store.event(id, "Verified client reconnected", 0)?;
            if c.grant.is_none() {
                c.view.status = "paired".into();
            }
            self.sessions.insert(peer.session.clone(), id.clone());
            c.view.connected = true;
            c.view.label = peer.label.clone();
            c.view.key_fingerprint = fingerprint(&peer.bridge_key);
            self.peers.insert(
                peer.session.clone(),
                (c.view.label.clone(), c.view.key_fingerprint.clone()),
            );
            return Ok(Pairing::Resumed);
        }
        // Starting a conversation asks the operator nothing. The socket waits
        // without a request until the assistant needs access.
        self.unpaired.insert(
            peer.session.clone(),
            Unpaired {
                label: peer.label.clone(),
                key_fingerprint: fingerprint(&peer.bridge_key),
                client_key: peer.client_key.clone(),
                requests: 0,
                rejected: false,
            },
        );
        Ok(Pairing::Unpaired)
    }
    /// Admit one session of an assistant trusted through the loopback endpoint
    /// (ADR 0027). The desktop's in-process link supplies `family`; nothing on the
    /// wire can. Each session is its own client: paired, with no grant, so trust
    /// alone opens no database, and no pairing request or code ever exists for it.
    /// It has no verified client key, so it can hold neither a reconnect grant nor
    /// a remembered approval: every approval ends with the session. A client key
    /// the assistant offers is ignored.
    fn opened_trusted(&mut self, peer: &Peer, trusted: &Trusted) -> Result<Pairing> {
        let family = trusted.family.as_str();
        let name = trusted.name.trim();
        if family.len() != 32
            || !family
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || name.is_empty()
            || name.chars().count() > 128
            || name
                .chars()
                .any(|c| c.is_control() || datastratum_mcp_bridge::deceptive(c))
            || self.sessions.contains_key(&peer.session)
            || self.unpaired.contains_key(&peer.session)
            || self.pairs.values().any(|p| p.session == peer.session)
        {
            return Err(UNPAIRED.into());
        }
        if self.clients.len() >= MAX_CLIENTS {
            let old = self
                .clients
                .iter()
                .find(|(id, c)| !c.view.connected && c.grant.is_none() && !self.remembers(id))
                .map(|(k, _)| k.clone())
                .ok_or("Revoke an unused client before another assistant connects.")?;
            self.clients.remove(&old);
        }
        let id = new_id();
        self.store
            .trusted_event(&id, "Trusted assistant session opened", family)?;
        let key_fingerprint = fingerprint(&peer.bridge_key);
        // The name the operator approved at sign-in, never the one in `initialize`.
        self.peers.insert(
            peer.session.clone(),
            (name.to_owned(), key_fingerprint.clone()),
        );
        self.sessions.insert(peer.session.clone(), id.clone());
        self.clients.insert(
            id.clone(),
            Client {
                key: None,
                grant: None,
                binding: None,
                review: None,
                reviewing: None,
                family: Some(family.to_owned()),
                view: McpClient {
                    id,
                    label: name.to_owned(),
                    key_fingerprint,
                    client_key_fingerprint: None,
                    connected: true,
                    status: "paired".into(),
                    grant: None,
                    signed_in: Some(McpSignedIn {
                        trust_id: family.to_owned(),
                        session_id: trusted.session.clone(),
                    }),
                    comparison: None,
                    row_read: None,
                    query: None,
                    change: None,
                },
            },
        );
        Ok(Pairing::Resumed)
    }
    /// Test stand-in for an operator who requests, reviews and reads a code.
    #[cfg(test)]
    fn test_code(&mut self, clock: &Clock, now: Now, session: &str) -> (String, String) {
        self.request_pairing(clock, now, session).unwrap().unwrap();
        let id = self
            .pairs
            .values()
            .find(|p| p.session == session)
            .unwrap()
            .view
            .id
            .clone();
        self.review_pair(clock, now, &id).unwrap();
        let code = self.pairs[&id].shown.as_ref().unwrap().code.clone();
        (id, code)
    }
    /// Create, or reuse, the session's single pending request. No code exists
    /// until the operator chooses Review request.
    fn request_pairing(
        &mut self,
        clock: &Clock,
        now: Now,
        session: &str,
    ) -> Result<std::result::Result<(), &'static str>> {
        if self.pairs.values().any(|p| p.session == session) {
            return Ok(Ok(()));
        }
        let Some(unpaired) = self.unpaired.get(session) else {
            return Ok(Err("session_ended"));
        };
        // The process gets one neutral refusal; the reason, which can concern
        // other processes, goes only to the operator's activity.
        let refusal = if unpaired.rejected {
            Some("Pairing request refused: this process was rejected")
        } else if unpaired.requests >= MAX_SESSION_REQUESTS {
            Some("Pairing request refused: this process asked three times")
        } else if self
            .rejected_labels
            .iter()
            .any(|(label, _)| label == &unpaired.label)
        {
            Some("Pairing request refused: this label was rejected in the last minute")
        } else if self.pairs.len() >= MAX_PENDING {
            Some("Pairing request refused: 16 requests are waiting")
        } else {
            None
        };
        if let Some(reason) = refusal {
            self.store.event("unpaired", reason, 0)?;
            return Ok(Err(PAIRING_REFUSED));
        }
        let id = new_id();
        self.store.event(&id, "Pairing requested", 0)?;
        let unpaired = self.unpaired.get_mut(session).ok_or(UNPAIRED)?;
        unpaired.requests += 1;
        self.pair_sequence = self.pair_sequence.wrapping_add(1);
        let group = {
            use sha2::{Digest, Sha256};
            Sha256::digest(unpaired.label.as_bytes())[..8]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        self.outcomes.remove(session);
        self.pairs.insert(
            id.clone(),
            Pair {
                view: McpPending {
                    id,
                    label: unpaired.label.clone(),
                    key_fingerprint: unpaired.key_fingerprint.clone(),
                    client_key_fingerprint: unpaired.client_key.as_deref().map(fingerprint),
                    remaining_seconds: REQUEST_LIFETIME.as_secs() as u32,
                    attempts_left: CODE_ATTEMPTS,
                    phase: "waiting".into(),
                    code_remaining_seconds: None,
                    group,
                    sequence: self.pair_sequence,
                    dismissed: false,
                },
                shown: None,
                hide: false,
                deadline: clock.deadline(now, REQUEST_LIFETIME),
                session: session.into(),
                key: unpaired.client_key.clone(),
                codes: 0,
            },
        );
        self.pairing_changed = true;
        Ok(Ok(()))
    }
    /// The operator asked to see a code. Replace any earlier one.
    /// The attempts left carry over to the new code, so reviewing again never
    /// buys more guesses. After the last code the request ends.
    fn review_pair(&mut self, clock: &Clock, now: Now, id: &str) -> Result<()> {
        self.pairing_open()?;
        let pair = self.pairs.get_mut(id).ok_or(CODE_EXPIRED)?;
        // Reviewing while a code is still valid shows that same code again,
        // with its deadline, attempts and code count unchanged, so the bridge
        // reopens or raises its window. Two windows reviewing at once neither
        // use up codes nor replace each other's.
        if let Some(shown) = pair
            .shown
            .as_mut()
            .filter(|shown| clock.remaining(&shown.deadline, now) > 0)
        {
            if shown.sent {
                shown.sent = false;
                self.pairing_changed = true;
            }
            return Ok(());
        }
        if pair.codes >= MAX_CODES {
            self.end_pair(id, "attempts_exhausted", "Pairing codes exhausted")?;
            return Err(CODES_EXHAUSTED.into());
        }
        let pair = self.pairs.get_mut(id).ok_or(CODE_EXPIRED)?;
        pair.codes += 1;
        pair.shown = Some(Shown {
            code: code()?,
            deadline: clock.deadline(now, CODE_LIFETIME),
            sent: false,
        });
        pair.hide = false;
        pair.view.phase = "codeShown".into();
        self.pairing_changed = true;
        self.store.event(id, "Pairing code shown", 0)
    }
    fn dismiss_pair(&mut self, id: &str) -> Result<()> {
        self.pairs.get_mut(id).ok_or(CODE_EXPIRED)?.view.dismissed = true;
        Ok(())
    }
    /// End a request and record the outcome for its bridge.
    fn end_pair(&mut self, id: &str, outcome: &'static str, event: &'static str) -> Result<()> {
        let pair = self.pairs.remove(id).ok_or(CODE_EXPIRED)?;
        self.record_end(id, outcome);
        self.outcomes.insert(pair.session.clone(), outcome);
        self.pairing_changed = true;
        self.store.event(id, event, 0)
    }
    /// Remember how a request ended so other windows can close its review.
    fn record_end(&mut self, id: &str, outcome: &str) {
        let (outcome, client_id) = match outcome {
            "approved" => ("confirmed", Some(id.to_string())),
            "attempts_exhausted" => ("attemptsExhausted", None),
            "rejected" => ("rejected", None),
            "expired" => ("expired", None),
            _ => ("disconnected", None),
        };
        self.ended.push_front((
            McpPairingOutcome {
                request_id: id.into(),
                outcome: outcome.into(),
                client_id,
            },
            None,
        ));
        self.ended.truncate(MAX_ENDED);
    }
    fn ended_pairs(&self) -> Vec<McpPairingOutcome> {
        self.ended.iter().map(|(o, _)| o.clone()).collect()
    }
    /// Rejection ends the request, keeps that process from asking again and
    /// holds back new requests with the same client label for a minute.
    fn reject_pair(
        &mut self,
        clock: &Clock,
        now: Now,
        id: &str,
        event: &'static str,
    ) -> Result<()> {
        let pair = self.pairs.get(id).ok_or(CODE_EXPIRED)?;
        let (session, label) = (pair.session.clone(), pair.view.label.clone());
        self.end_pair(id, "rejected", event)?;
        if let Some(unpaired) = self.unpaired.get_mut(&session) {
            unpaired.rejected = true;
        }
        self.rejected_labels
            .push((label, clock.deadline(now, REJECT_COOLDOWN)));
        Ok(())
    }
    /// The next instruction for this session's bridge while its request is pending.
    fn pairing_notice(&mut self, session: &str) -> Option<Notice> {
        if let Some(outcome) = self.outcomes.remove(session) {
            return Some(match outcome {
                "approved" => Notice::Approved,
                other => Notice::Ended(other.into()),
            });
        }
        let pair = self.pairs.values_mut().find(|p| p.session == session)?;
        if let Some(shown) = pair.shown.as_mut().filter(|shown| !shown.sent) {
            shown.sent = true;
            pair.hide = false;
            return Some(Notice::Show(shown.code.clone()));
        }
        if std::mem::take(&mut pair.hide) {
            return Some(Notice::Hide);
        }
        None
    }
    fn pending_views(&self, clock: &Clock, now: Now) -> Vec<McpPending> {
        let mut pending: Vec<_> = self
            .pairs
            .values()
            .map(|p| {
                let mut view = p.view.clone();
                view.remaining_seconds = clock.remaining(&p.deadline, now).div_ceil(1000) as u32;
                view.code_remaining_seconds = p
                    .shown
                    .as_ref()
                    .map(|s| clock.remaining(&s.deadline, now).div_ceil(1000) as u32);
                view
            })
            .collect();
        pending.sort_by(|a, b| a.sequence.cmp(&b.sequence).then(a.id.cmp(&b.id)));
        pending
    }
    /// Refuse review and confirmation while too many wrong codes are recent,
    /// across every request, so cycling requests cannot keep guessing.
    fn pairing_open(&self) -> Result<()> {
        if self.wrong_codes.len() >= MAX_WRONG_CODES {
            return Err(PAIRING_PAUSED.into());
        }
        Ok(())
    }
    fn confirm(&mut self, id: &str, code: &str) -> Result<()> {
        self.pairing_open()?;
        let pair = self.pairs.get_mut(id).ok_or(CODE_EXPIRED)?;
        let shown = pair.shown.as_ref().ok_or(NO_CODE)?;
        if !constant_eq(shown.code.as_bytes(), code.as_bytes()) {
            self.wrong_codes.push_back(None);
            if self.wrong_codes.len() == MAX_WRONG_CODES {
                self.store
                    .event(id, "Pairing paused after 10 incorrect codes", 0)?;
            }
            let pair = self.pairs.get_mut(id).ok_or(CODE_EXPIRED)?;
            pair.view.attempts_left = pair.view.attempts_left.saturating_sub(1);
            if pair.view.attempts_left == 0 {
                self.end_pair(id, "attempts_exhausted", "Pairing attempts exhausted")?;
                return Err(CODE_EXPIRED.into());
            }
            return Err(format!(
                "The code did not match. {} attempts remain.",
                pair.view.attempts_left
            ));
        }
        if self.clients.len() >= MAX_CLIENTS {
            let old = self
                .clients
                .iter()
                .find(|(id, c)| !c.view.connected && c.grant.is_none() && !self.remembers(id))
                .map(|(k, _)| k.clone())
                .ok_or("Revoke an unused client before pairing another.")?;
            self.clients.remove(&old);
        }
        self.store.event(id, "Pairing confirmed", 0)?;
        let pair = self.pairs.remove(id).ok_or(CODE_EXPIRED)?;
        crate::usage_statistics::assistant_paired(&pair.view.label);
        self.unpaired.remove(&pair.session);
        self.record_end(id, "approved");
        self.outcomes.insert(pair.session.clone(), "approved");
        self.pairing_changed = true;
        self.peers.insert(
            pair.session.clone(),
            (pair.view.label.clone(), pair.view.key_fingerprint.clone()),
        );
        self.sessions.insert(pair.session, id.into());
        self.clients.insert(
            id.into(),
            Client {
                key: pair.key,
                grant: None,
                binding: None,
                review: None,
                reviewing: None,
                family: None,
                view: McpClient {
                    id: id.into(),
                    label: pair.view.label,
                    key_fingerprint: pair.view.key_fingerprint,
                    client_key_fingerprint: pair.view.client_key_fingerprint,
                    connected: true,
                    status: "paired".into(),
                    grant: None,
                    signed_in: None,
                    comparison: None,
                    row_read: None,
                    query: None,
                    change: None,
                },
            },
        );
        Ok(())
    }
    fn end_call(&mut self, session: &str, ticket: &str, event: &'static str, count: usize) {
        if self
            .held
            .get(session)
            .and_then(|h| h.audit.operation.as_deref())
            == Some(ticket)
            && let Some(held) = self.held.remove(session)
        {
            self.receipt_warning |= self.store.scoped(&held.audit, event, count).is_err();
        }
    }
    fn close(&mut self, session: &str) -> Result<()> {
        self.close_access(session);
        self.close_requests(session);
        self.context_receipts.remove(session);
        self.close_sql(session);
        self.peers.remove(session);
        self.close_row(session);
        self.close_catalog(session);
        self.close_query(session);
        self.close_change(session);
        if let Some(slot) = self.comparisons.remove(session)
            && let (Some(grant), Some(owner)) = (slot.grant, self.sessions.get(session))
        {
            self.receipt_warning |= self
                .store
                .scoped(&grant.audit(owner, None), "Comparison session closed", 0)
                .is_err();
        }
        let gone: Vec<_> = self
            .pairs
            .iter()
            .filter(|(_, p)| p.session == session)
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.pairs.remove(&id);
            self.record_end(&id, "disconnected");
            self.pairing_changed = true;
            self.receipt_warning |= self
                .store
                .event(&id, "Pairing ended by disconnect", 0)
                .is_err();
        }
        self.unpaired.remove(session);
        self.outcomes.remove(session);
        if let Some(held) = self.held.remove(session) {
            self.receipt_warning |= self
                .store
                .scoped(&held.audit, "describe_object cancelled", 0)
                .is_err();
        }
        let Some(id) = self.sessions.remove(session) else {
            return Ok(());
        };
        let Some(c) = self.clients.get_mut(&id) else {
            return Ok(());
        };
        c.view.connected = self.sessions.values().any(|s| s == &id);
        if !c.view.connected && !c.grant.as_ref().is_some_and(|g| g.view.reconnect) {
            self.finish(&id, "disconnected", "Bridge disconnected")?;
        }
        Ok(())
    }
}
impl McpClients {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            bridge: None,
            setup: Mutex::default(),
            restoring: Mutex::default(),
            inner: Arc::default(),
            clock: Clock::new(),
            readers: Semaphore::new(4),
            writers: Arc::new(Semaphore::new(4)),
            running: Default::default(),
            #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
            change_gate: Mutex::default(),
            #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
            lose_change: Default::default(),
            #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
            comparison_gate: Mutex::default(),
            #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
            row_gate: Mutex::default(),
            #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
            query_gate: Mutex::default(),
            failure: Mutex::new(None),
            pairing: tokio::sync::watch::Sender::new(()),
        }
    }
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    pub(crate) fn with_bridge(directory: PathBuf, path: PathBuf) -> Self {
        Self {
            bridge: Some(path),
            ..Self::new(directory)
        }
    }
    /// The operator reads this code from the companion's native window. Like
    /// Review request, this shows a code for the oldest pending request.
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    pub(crate) fn fixture_pairing_code(&self) -> Option<(String, String)> {
        self.access(|r, now| {
            let Some(id) = r
                .pending_views(&self.clock, now)
                .first()
                .map(|p| p.id.clone())
            else {
                return Ok(None);
            };
            if r.pairs.get(&id).is_some_and(|p| p.shown.is_none()) {
                r.review_pair(&self.clock, now, &id)?;
            }
            Ok(r.pairs
                .get(&id)
                .and_then(|p| Some((id.clone(), p.shown.as_ref()?.code.clone()))))
        })
        .ok()
        .flatten()
    }
    /// The registry's clients, for tests outside this module.
    #[cfg(test)]
    pub(crate) fn listed_clients(&self) -> Vec<McpClient> {
        self.access(|r, _| Ok(r.clients.values().map(|c| c.view.clone()).collect()))
            .unwrap_or_default()
    }
    /// Let the clock run out on one database grant, for tests outside this module.
    #[cfg(test)]
    pub(crate) fn expire_access(&self, id: &str) {
        self.access(|r, now| {
            r.expire_share(id, &self.clock, now);
            Ok(())
        })
        .unwrap();
    }
    fn access<T>(&self, f: impl FnOnce(&mut Registry, Now) -> Result<T>) -> Result<T> {
        let mut inner = self.inner.lock().map_err(|_| store::PRIVATE)?;
        if inner.is_none() {
            *inner = Some(Registry::open(&self.directory)?);
        }
        let r = inner.as_mut().ok_or(store::PRIVATE)?;
        let now = self.clock.now()?;
        let result = r.prune(&self.clock, now).and_then(|()| f(r, now));
        if std::mem::take(&mut r.pairing_changed) {
            // Wake each idle bridge socket so it can deliver its own notices.
            self.pairing.send_replace(());
        }
        result
    }
    fn view(&self) -> Result<McpClientsState> {
        let failure = self.failure.lock().map_err(|_| store::PRIVATE)?.clone();
        let config = if failure.is_none() {
            configuration(&self.directory, self.bridge.as_deref())
        } else {
            None
        };
        self.access(|r, now| {
            let pending = r.pending_views(&self.clock, now);
            let mut clients: Vec<_> = r.clients.values().map(|c| {
                let mut view = c.view.clone();
                view.comparison = r.comparison_view(&view.id);
                view.row_read = r.row_view(&view.id);
                view.query=r.query_view(&view.id);
                view.change = r.change_view(&view.id);
                if let Some((label,fingerprint)) = r.comparison_peer(&view.id) {
                    view.label.clone_from(label);
                    view.key_fingerprint.clone_from(fingerprint);
                }
                view
            }).collect();
            clients.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(McpClientsState {
                message: failure.unwrap_or_else(|| {
                    if !r.changes.finishing.is_empty() {
                        "A staging job finished. Its final receipt is awaiting local storage.".into()
                    } else if r.receipt_warning {
                        "A final MCP activity record could not be saved. Check the earlier dispatch record.".into()
                    } else if config.is_some() {
                        String::new()
                    } else {
                        "The installed MCP companion executable could not be found.".into()
                    }
                }),
                configuration: config,
                pending,
                clients,
                persistent: r.persistent_views(),
                activity: {
                    let mut live = live_grants(&r.clients, &r.remembered);
                    live.extend(r.access.share_ids().cloned());
                    live.extend(r.sql.grants.keys().cloned());
                    r.store.activity_with(&live)?
                },
                change_receipts: r.store.change_receipts()?,
            })
        })
    }
}
fn configuration(dir: &Path, bridge: Option<&Path>) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let name = format!("datastratum-mcp{}", std::env::consts::EXE_SUFFIX);
    let companion = bridge
        .map(PathBuf::from)
        .unwrap_or(exe.parent()?.join(name));
    if !companion.is_file() || !dir.is_absolute() {
        return None;
    }
    serde_json::to_string_pretty(&serde_json::json!({"mcpServers":{"datastratum":{"command":companion.to_str()?,"args":["serve","--transport","stdio","--state-dir",dir.to_str()?]}}})).ok()
}
