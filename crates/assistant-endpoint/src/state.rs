//! Registrations, pending sign-ins, token families and sessions.
use crate::{Broker, Ended, Event, Limits, SessionInfo, text, writes::Slots};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Trust {
    /// One MCP session. Never persisted.
    SessionOnly,
    /// 24 hours from approval.
    Day,
    UntilRevoked,
}

pub trait Clock: Send + Sync + 'static {
    /// Seconds since the Unix epoch.
    fn wall(&self) -> u64;
    /// Monotonic time since an arbitrary origin.
    fn elapsed(&self) -> Duration;
}
pub struct SystemClock(Instant);
impl SystemClock {
    pub fn new() -> Self {
        Self(Instant::now())
    }
}
impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}
impl Clock for SystemClock {
    fn wall(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

/// The durable form of an approved family. It holds digests only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FamilyRecord {
    pub id: String,
    pub client_id: String,
    pub client_name: String,
    pub trust: Trust,
    pub resource: String,
    pub created: u64,
    pub expires: Option<u64>,
    pub refresh: String,
    /// Digests of the most recent superseded refresh tokens, newest last. Presenting one
    /// outside the replay window is reuse and revokes the family.
    pub superseded: Vec<String>,
    pub rotated: Option<u64>,
    pub access: Vec<AccessRecord>,
    pub revoked: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessRecord {
    pub digest: String,
    pub expires: u64,
}
impl FamilyRecord {
    /// Whether timed trust is over by the wall clock, which is the only clock left after
    /// a restart. A clock set back to before the sign-in ends it too; five minutes allow
    /// for ordinary corrections.
    pub fn expired(&self, wall: u64) -> bool {
        self.expires
            .is_some_and(|e| wall >= e || wall.saturating_add(300) < self.created)
    }
}

/// Durable storage for approved families. Session-only families are never stored.
pub trait Store: Send + Sync + 'static {
    fn load(&self) -> io::Result<Vec<FamilyRecord>>;
    /// Must refuse a live record of a family that `remove` already removed. Family IDs
    /// are never used again, so such a save can only be a late one.
    fn save(&self, record: &FamilyRecord) -> io::Result<()>;
    fn remove(&self, family: &str) -> io::Result<()>;
    /// Make a revocation durable without touching the family's record, so it never
    /// waits behind a slow save. After success, `load` must treat the family as revoked
    /// and `save` must refuse a live record of it, until `remove` succeeds. Stores
    /// without such a mark return an error, and the revoked marker is the only copy.
    fn mark_revoked(&self, _family: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[derive(Default)]
pub struct MemoryStore {
    records: Mutex<HashMap<String, FamilyRecord>>,
    fail: std::sync::atomic::AtomicBool,
    fail_removals: std::sync::atomic::AtomicBool,
    save_delay: Mutex<Duration>,
    marked: Mutex<std::collections::HashSet<String>>,
    no_marks: std::sync::atomic::AtomicBool,
    removed: Mutex<std::collections::HashSet<String>>,
    log: Mutex<Vec<(String, &'static str)>>,
}
impl MemoryStore {
    /// Every write that landed, in order: `live`, `revoked`, `removed` or `marked`. A
    /// live save refused because the family was already removed is `late`.
    pub fn writes(&self, family: &str) -> Vec<&'static str> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| id == family)
            .map(|(_, w)| *w)
            .collect()
    }
    /// Behave like a store without a revocation mark, so the revoked marker written
    /// through the family's slot is the only copy.
    pub fn without_marks(&self, without: bool) {
        self.no_marks
            .store(without, std::sync::atomic::Ordering::SeqCst);
    }
    /// Make later saves of live records take this long, to exercise the write bound.
    /// Revoked markers stay fast, so a revocation would overtake a slow save without
    /// the family's write slot.
    pub fn delay_saves(&self, delay: Duration) {
        *self.save_delay.lock().unwrap() = delay;
    }
    /// Make later writes fail, to exercise failure handling.
    pub fn fail_writes(&self, fail: bool) {
        self.fail.store(fail, std::sync::atomic::Ordering::SeqCst);
    }
    /// Make later removals fail while saves still succeed.
    pub fn fail_removals(&self, fail: bool) {
        self.fail_removals
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn records(&self) -> Vec<FamilyRecord> {
        self.records.lock().unwrap().values().cloned().collect()
    }
    fn check(&self) -> io::Result<()> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            Err(io::Error::other("store_failed"))
        } else {
            Ok(())
        }
    }
}
impl Store for MemoryStore {
    fn load(&self) -> io::Result<Vec<FamilyRecord>> {
        Ok(self.records())
    }
    fn save(&self, record: &FamilyRecord) -> io::Result<()> {
        let delay = *self.save_delay.lock().unwrap();
        if !delay.is_zero() && !record.revoked {
            std::thread::sleep(delay);
        }
        self.check()?;
        if !record.revoked && self.marked.lock().unwrap().contains(&record.id) {
            return Err(io::Error::other("revoked"));
        }
        if !record.revoked && self.removed.lock().unwrap().contains(&record.id) {
            self.log.lock().unwrap().push((record.id.clone(), "late"));
            return Err(io::Error::other("removed"));
        }
        self.records
            .lock()
            .unwrap()
            .insert(record.id.clone(), record.clone());
        let kind = if record.revoked { "revoked" } else { "live" };
        self.log.lock().unwrap().push((record.id.clone(), kind));
        Ok(())
    }
    fn remove(&self, family: &str) -> io::Result<()> {
        self.check()?;
        if self.fail_removals.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(io::Error::other("store_failed"));
        }
        self.records.lock().unwrap().remove(family);
        self.removed.lock().unwrap().insert(family.into());
        self.marked.lock().unwrap().remove(family);
        self.log.lock().unwrap().push((family.into(), "removed"));
        Ok(())
    }
    fn mark_revoked(&self, family: &str) -> io::Result<()> {
        if self.no_marks.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.check()?;
        self.marked.lock().unwrap().insert(family.into());
        self.log.lock().unwrap().push((family.into(), "marked"));
        if let Some(r) = self.records.lock().unwrap().get_mut(family) {
            r.revoked = true;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLogin {
    pub id: String,
    /// Unverified text chosen by the client.
    pub client_name: String,
    pub redirect_port: u16,
    pub attempts_left: u8,
    pub remaining_seconds: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApproveError {
    /// The request expired, was answered or was cancelled.
    Ended,
    WrongCode {
        attempts_left: u8,
    },
    /// The third wrong code cancelled this request only.
    Cancelled,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FamilyView {
    pub id: String,
    pub client_name: String,
    pub trust: Trust,
    pub created: u64,
    pub expires: Option<u64>,
    pub sessions: usize,
    /// Revoked in memory; its tokens and sessions no longer work.
    pub disabled: bool,
    /// The revocation is not yet removed from the store and is being retried.
    pub removal_pending: bool,
    /// Nothing about the revocation could be stored: restarting now would restore the
    /// family. Stays set until a write succeeds.
    pub restart_restores: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionView {
    pub id: String,
    pub family: String,
    /// Wall-clock seconds when the session opened.
    pub opened: u64,
    /// A request of this session is running.
    pub busy: bool,
}

pub(crate) struct Client {
    pub name: String,
    pub redirect_uris: Vec<String>,
    pub last_used: Duration,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginStatus {
    Pending,
    Approved(Trust),
    Ended(&'static str),
}
pub(crate) struct Login {
    pub client_id: String,
    pub redirect_uri: String,
    pub state: Option<String>,
    pub challenge: String,
    // Exists only here and on the browser page.
    pub code: String,
    pub attempts_left: u8,
    pub created: Duration,
    pub status: LoginStatus,
}
pub(crate) struct AuthCode {
    pub client_id: String,
    pub redirect_uri: String,
    pub challenge: String,
    pub trust: Trust,
    pub expires: Duration,
}
pub(crate) struct Family {
    pub record: FamilyRecord,
    /// Monotonic deadline for a 24-hour family created in this process.
    pub deadline: Option<Duration>,
    pub consumed: bool,
    /// The response for the latest rotation, kept in memory for the replay window only.
    pub successor: Option<(String, Duration)>,
    /// Refresh token digests superseded in this process, each with the monotonic time it
    /// was replaced. A superseded token is replayed only within the window after its own
    /// replacement. Memory only: after a restart every superseded token is reuse.
    pub replaced: Vec<(String, Duration)>,
    /// Monotonic time an MCP request of the family last started or finished, or of
    /// creation. Ends session-only trust after `Limits::idle` with no request running.
    pub last_used: Duration,
    pub persisted: bool,
}
pub(crate) struct Session {
    pub info: Arc<SessionInfo>,
    pub ended: watch::Sender<Option<Ended>>,
    /// Monotonic time a request of this session last started or finished.
    pub last_used: Duration,
    /// Requests of this session that are running. A session never ends as idle while
    /// one runs.
    pub in_flight: usize,
    /// Wall-clock seconds when the session opened.
    pub opened: u64,
}

#[derive(Default)]
pub(crate) struct State {
    pub clients: HashMap<String, Client>,
    pub logins: HashMap<String, Login>,
    pub codes: HashMap<String, AuthCode>,
    pub families: HashMap<String, Family>,
    pub access: HashMap<String, String>,
    pub refresh: HashMap<String, String>,
    pub sessions: HashMap<String, Session>,
    /// Revoked families whose durable removal has not been confirmed.
    pub unsaved_removals: HashSet<String>,
    /// Families whose durable revocation is being written.
    pub revoking: HashSet<String>,
    /// Revocations whose write failure was already reported.
    pub revocation_failures: HashSet<String>,
    /// Revoked in memory, with nothing durable yet: neither a mark, nor a marker, nor
    /// the removal. A restart now would restore the family.
    pub not_durable: HashSet<String>,
    pub stopped: bool,
}

pub(crate) struct Shared {
    pub state: Mutex<State>,
    pub limits: Limits,
    pub clock: Arc<dyn Clock>,
    pub broker: Arc<dyn Broker>,
    pub store: Arc<dyn Store>,
    pub host: String,
    pub origin: String,
    pub resource: String,
    pub slots: Slots,
    /// This value's own handle, for writes that outlive a request.
    pub me: OnceLock<Weak<Shared>>,
}

/// Work to finish after the state lock is released.
#[derive(Default)]
pub(crate) struct After {
    pub closed: Vec<(Arc<SessionInfo>, Ended)>,
    pub events: Vec<Event>,
    /// Revoked families whose durable revocation must be written.
    pub revocations: Vec<String>,
}
impl After {
    pub fn run(self, shared: &Shared) {
        shared.spawn_revocations(self.revocations);
        let broker: &dyn Broker = shared.broker.as_ref();
        for (info, reason) in self.closed {
            broker.closed(&info, reason);
            broker.notify(Event::SessionEnded {
                session: info.id.clone(),
                reason,
            });
        }
        for e in self.events {
            broker.notify(e);
        }
    }
}

impl Family {
    pub fn live(&self, wall: u64, elapsed: Duration) -> bool {
        !self.record.revoked
            && !self.record.expired(wall)
            && self.deadline.is_none_or(|d| elapsed < d)
    }
}

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn restore(&self) -> io::Result<()> {
        let records = self.store.load()?;
        let mut s = self.lock();
        let wall = self.clock.wall();
        for r in records {
            // Tokens of another address can never be used here again.
            if r.revoked
                || r.trust == Trust::SessionOnly
                || r.expired(wall)
                || r.resource != self.resource
            {
                if self.store.remove(&r.id).is_err() {
                    s.unsaved_removals.insert(r.id.clone());
                }
                continue;
            }
            for a in &r.access {
                s.access.insert(a.digest.clone(), r.id.clone());
            }
            s.refresh.insert(r.refresh.clone(), r.id.clone());
            for p in &r.superseded {
                s.refresh.insert(p.clone(), r.id.clone());
            }
            s.families.insert(
                r.id.clone(),
                Family {
                    record: r,
                    deadline: None,
                    consumed: false,
                    successor: None,
                    replaced: Vec::new(),
                    last_used: self.clock.elapsed(),
                    persisted: true,
                },
            );
        }
        Ok(())
    }

    pub fn pending(&self) -> Vec<PendingLogin> {
        let now = self.clock.elapsed();
        let s = self.lock();
        let mut out: Vec<_> = s
            .logins
            .iter()
            .filter(|(_, l)| l.status == LoginStatus::Pending)
            .map(|(id, l)| PendingLogin {
                id: id.clone(),
                client_name: s
                    .clients
                    .get(&l.client_id)
                    .map_or_else(String::new, |c| c.name.clone()),
                redirect_port: text::loopback_redirect(&l.redirect_uri).unwrap_or(0),
                attempts_left: l.attempts_left,
                remaining_seconds: (l.created + self.limits.login_ttl)
                    .saturating_sub(now)
                    .as_secs(),
            })
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    pub fn approve(&self, id: &str, typed: &str, trust: Trust) -> Result<(), ApproveError> {
        let mut events = Vec::new();
        let result = {
            let mut s = self.lock();
            let now = self.clock.elapsed();
            let Some(login) = s.logins.get_mut(id) else {
                return Err(ApproveError::Ended);
            };
            if login.status != LoginStatus::Pending || now >= login.created + self.limits.login_ttl
            {
                Err(ApproveError::Ended)
            } else if text::same(typed.trim(), &login.code) {
                login.status = LoginStatus::Approved(trust);
                events.push(Event::LoginApproved { login: id.into() });
                Ok(())
            } else {
                login.attempts_left = login.attempts_left.saturating_sub(1);
                if login.attempts_left == 0 {
                    login.status = LoginStatus::Ended("code_attempts");
                    events.push(Event::LoginEnded {
                        login: id.into(),
                        reason: "code_attempts",
                    });
                    Err(ApproveError::Cancelled)
                } else {
                    Err(ApproveError::WrongCode {
                        attempts_left: login.attempts_left,
                    })
                }
            }
        };
        for e in events {
            self.broker.notify(e);
        }
        result
    }

    pub fn deny(&self, id: &str) {
        let denied = {
            let mut s = self.lock();
            match s.logins.get_mut(id) {
                Some(l) if l.status == LoginStatus::Pending => {
                    l.status = LoginStatus::Ended("denied");
                    true
                }
                _ => false,
            }
        };
        if denied {
            self.broker.notify(Event::LoginEnded {
                login: id.into(),
                reason: "denied",
            });
        }
    }

    pub fn families(&self) -> Vec<FamilyView> {
        let s = self.lock();
        let mut out: Vec<_> = s
            .families
            .values()
            .map(|f| FamilyView {
                id: f.record.id.clone(),
                client_name: f.record.client_name.clone(),
                trust: f.record.trust,
                created: f.record.created,
                expires: f.record.expires,
                sessions: s
                    .sessions
                    .values()
                    .filter(|x| x.info.family == f.record.id)
                    .count(),
                disabled: f.record.revoked,
                removal_pending: s.unsaved_removals.contains(&f.record.id),
                restart_restores: s.not_durable.contains(&f.record.id),
            })
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    pub fn sessions(&self) -> Vec<SessionView> {
        let s = self.lock();
        let mut out: Vec<_> = s
            .sessions
            .values()
            .map(|x| SessionView {
                id: x.info.id.clone(),
                family: x.info.family.clone(),
                opened: x.opened,
                // The initialize request counts until its answer is sent.
                busy: x.in_flight > 0,
            })
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// End the family in memory at once, then wait for its durable revocation.
    ///
    /// The family has ended when this returns. The returned future waits until that is
    /// durable; the write goes on if the future is dropped.
    pub fn revoke_family(
        self: &Arc<Self>,
        family: &str,
        reason: &'static str,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let mut after = After::default();
        let queued = {
            let mut s = self.lock();
            self.end_family(&mut s, family, reason, &mut after);
            let queued = std::mem::take(&mut after.revocations);
            s.revoking.extend(queued.iter().cloned());
            queued
        };
        after.run(self);
        let me = self.clone();
        let writing = tokio::spawn(async move {
            let mut result = Ok(());
            for id in queued {
                let written = me.persist_revocation(&id).await;
                me.lock().revoking.remove(&id);
                result = result.and(written);
            }
            result
        });
        async move {
            writing
                .await
                .unwrap_or_else(|_| Err(io::Error::other("revocation_not_saved")))
        }
    }

    /// Disable the family in memory: tokens, sessions and in-flight work end before the
    /// lock is released. A stored family is then revoked durably through its write slot;
    /// it stays listed as disabled until that is confirmed.
    pub fn end_family(&self, s: &mut State, family: &str, reason: &'static str, after: &mut After) {
        let Some(f) = s.families.get_mut(family) else {
            return;
        };
        let already = f.record.revoked;
        f.record.revoked = true;
        f.successor = None;
        f.replaced.clear();
        let persisted = f.persisted;
        s.access.retain(|_, v| v != family);
        s.refresh.retain(|_, v| v != family);
        let ids: Vec<String> = s
            .sessions
            .iter()
            .filter(|(_, x)| x.info.family == family)
            .map(|(k, _)| k.clone())
            .collect();
        for id in ids {
            if let Some(x) = s.sessions.remove(&id) {
                let _ = x.ended.send(Some(Ended::TrustEnded));
                after.closed.push((x.info, Ended::TrustEnded));
            }
        }
        if !already {
            after.events.push(Event::FamilyEnded {
                family: family.into(),
                reason,
            });
        }
        if persisted {
            // The revoked marker is saved before the removal, so a removal that fails
            // cannot bring the family back after a restart: restore drops revoked records.
            // Until a mark, the marker or the removal is stored, a restart would.
            if !already {
                s.not_durable.insert(family.into());
            }
            s.unsaved_removals.insert(family.into());
            after.revocations.push(family.into());
        } else {
            s.families.remove(family);
        }
    }

    pub fn revoke_session(&self, internal: &str) -> bool {
        let mut after = After::default();
        let found = {
            let mut s = self.lock();
            let key = s
                .sessions
                .iter()
                .find(|(_, x)| x.info.id == internal)
                .map(|(k, _)| k.clone());
            match key {
                Some(k) => {
                    self.end_session(&mut s, &k, Ended::Revoked, &mut after);
                    true
                }
                None => false,
            }
        };
        after.run(self);
        found
    }

    /// Ending the session of a session-only family ends its trust as well.
    pub fn end_session(&self, s: &mut State, key: &str, reason: Ended, after: &mut After) {
        let Some(x) = s.sessions.remove(key) else {
            return;
        };
        let _ = x.ended.send(Some(reason));
        let family = x.info.family.clone();
        after.closed.push((x.info, reason));
        if s.families
            .get(&family)
            .is_some_and(|f| f.record.trust == Trust::SessionOnly)
        {
            let why = if reason == Ended::Idle {
                "idle"
            } else {
                "session_ended"
            };
            self.end_family(s, &family, why, after);
        }
    }

    /// Expire timers and retry durable removals. Runs every second.
    pub fn sweep(&self) {
        let mut after = After::default();
        {
            let mut s = self.lock();
            let now = self.clock.elapsed();
            let wall = self.clock.wall();
            let limits = &self.limits;
            let expired: Vec<String> = s
                .families
                .values()
                .filter(|f| !f.record.revoked && !f.live(wall, now))
                .map(|f| f.record.id.clone())
                .collect();
            for id in expired {
                self.end_family(&mut s, &id, "expired", &mut after);
            }
            // A session ends after `idle` without a request, never while one runs. A
            // session-only family also ends when it has gone unused that long.
            let idle_sessions: Vec<String> = s
                .sessions
                .iter()
                .filter(|(_, x)| x.in_flight == 0 && now >= x.last_used + limits.idle)
                .map(|(k, _)| k.clone())
                .collect();
            for key in idle_sessions {
                self.end_session(&mut s, &key, Ended::Idle, &mut after);
            }
            let busy: HashSet<String> = s
                .sessions
                .values()
                .filter(|x| x.in_flight > 0)
                .map(|x| x.info.family.clone())
                .collect();
            let idle: Vec<String> = s
                .families
                .values()
                .filter(|f| {
                    !f.record.revoked
                        && f.record.trust == Trust::SessionOnly
                        && !busy.contains(&f.record.id)
                        && now >= f.last_used + limits.idle
                })
                .map(|f| f.record.id.clone())
                .collect();
            for id in idle {
                self.end_family(&mut s, &id, "idle", &mut after);
            }
            for f in s.families.values_mut() {
                if f.successor
                    .as_ref()
                    .is_some_and(|(_, at)| now >= *at + limits.refresh_grace)
                {
                    f.successor = None;
                }
                f.replaced
                    .retain(|(_, at)| now < *at + limits.refresh_grace);
            }
            // Retry durable revocations that failed, unless one is being written.
            let retry: Vec<String> = s
                .unsaved_removals
                .iter()
                .filter(|id| !s.revoking.contains(*id))
                .cloned()
                .collect();
            after.revocations.extend(retry);
            self.slots.prune(|id| s.families.contains_key(id));
            s.codes.retain(|_, c| now < c.expires);
            let mut ended = Vec::new();
            s.logins.retain(|id, l| {
                let alive = now < l.created + limits.login_ttl;
                if !alive && l.status == LoginStatus::Pending {
                    ended.push(id.clone());
                }
                alive
            });
            after
                .events
                .extend(ended.into_iter().map(|login| Event::LoginEnded {
                    login,
                    reason: "expired",
                }));
            let used: HashSet<String> = s
                .families
                .values()
                .map(|f| f.record.client_id.clone())
                .chain(s.logins.values().map(|l| l.client_id.clone()))
                .collect();
            s.clients
                .retain(|id, c| used.contains(id) || now < c.last_used + limits.registration_ttl);
        }
        after.run(self);
    }

    pub fn shutdown(&self) {
        let mut after = After::default();
        {
            let mut s = self.lock();
            s.stopped = true;
            let keys: Vec<String> = s.sessions.keys().cloned().collect();
            for k in keys {
                if let Some(x) = s.sessions.remove(&k) {
                    let _ = x.ended.send(Some(Ended::Shutdown));
                    after.closed.push((x.info, Ended::Shutdown));
                }
            }
            // Session-only trust never outlives the endpoint.
            let session_only: Vec<String> = s
                .families
                .values()
                .filter(|f| f.record.trust == Trust::SessionOnly)
                .map(|f| f.record.id.clone())
                .collect();
            for id in session_only {
                self.end_family(&mut s, &id, "shutdown", &mut after);
            }
        }
        after.run(self);
    }
}
