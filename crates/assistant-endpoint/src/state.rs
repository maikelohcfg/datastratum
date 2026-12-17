//! Registrations, pending sign-ins, token families and sessions.
use crate::{Broker, Ended, Event, Limits, SessionInfo, text};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{Arc, Mutex, MutexGuard},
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

/// Durable storage for approved families. Session-only families are never stored.
pub trait Store: Send + Sync + 'static {
    fn load(&self) -> io::Result<Vec<FamilyRecord>>;
    fn save(&self, record: &FamilyRecord) -> io::Result<()>;
    fn remove(&self, family: &str) -> io::Result<()>;
}

#[derive(Default)]
pub struct MemoryStore {
    records: Mutex<HashMap<String, FamilyRecord>>,
    fail: std::sync::atomic::AtomicBool,
    fail_removals: std::sync::atomic::AtomicBool,
}
impl MemoryStore {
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
        self.check()?;
        self.records
            .lock()
            .unwrap()
            .insert(record.id.clone(), record.clone());
        Ok(())
    }
    fn remove(&self, family: &str) -> io::Result<()> {
        self.check()?;
        if self.fail_removals.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(io::Error::other("store_failed"));
        }
        self.records.lock().unwrap().remove(family);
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
    pub disabled: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionView {
    pub id: String,
    pub family: String,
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
    /// Monotonic time of the last MCP request, or of creation. Ends session-only trust
    /// after `Limits::session_only_idle`.
    pub last_used: Duration,
    pub persisted: bool,
}
pub(crate) struct Session {
    pub info: Arc<SessionInfo>,
    pub ended: watch::Sender<Option<Ended>>,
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
    pub unsaved_removals: HashSet<String>,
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
}

/// Work to finish after the state lock is released.
#[derive(Default)]
pub(crate) struct After {
    pub closed: Vec<(Arc<SessionInfo>, Ended)>,
    pub events: Vec<Event>,
}
impl After {
    pub fn run(self, broker: &dyn Broker) {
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
            && self.record.expires.is_none_or(|e| wall < e)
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
            if r.revoked || r.trust == Trust::SessionOnly || r.expires.is_some_and(|e| wall >= e) {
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
            })
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    pub fn revoke_family(&self, family: &str, reason: &'static str) -> io::Result<()> {
        let mut after = After::default();
        let result = {
            let mut s = self.lock();
            self.end_family(&mut s, family, reason, &mut after)
        };
        after.run(self.broker.as_ref());
        result
    }

    /// Disable the family in memory first, then remove its durable record.
    pub fn end_family(
        &self,
        s: &mut State,
        family: &str,
        reason: &'static str,
        after: &mut After,
    ) -> io::Result<()> {
        let Some(f) = s.families.get_mut(family) else {
            return Ok(());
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
        // Make the revocation durable before removing the record, so a removal that fails
        // cannot bring the family back after a restart: restore drops revoked records.
        let removed = if persisted {
            let tombstone = s.families.get(family).map(|f| f.record.clone());
            let marked = tombstone.map(|r| self.store.save(&r));
            match self.store.remove(family) {
                Ok(()) => Ok(()),
                Err(e) => {
                    if !matches!(marked, Some(Ok(()))) {
                        after.events.push(Event::RevocationNotDurable {
                            family: family.into(),
                        });
                    }
                    Err(e)
                }
            }
        } else {
            Ok(())
        };
        match removed {
            Ok(()) => {
                s.families.remove(family);
                s.unsaved_removals.remove(family);
                Ok(())
            }
            Err(e) => {
                // Keep the disabled family visible and retry before further access.
                s.unsaved_removals.insert(family.into());
                after.events.push(Event::StoreFailed {
                    family: family.into(),
                });
                Err(e)
            }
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
        after.run(self.broker.as_ref());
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
            let _ = self.end_family(s, &family, "session_ended", after);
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
                let _ = self.end_family(&mut s, &id, "expired", &mut after);
            }
            let idle: Vec<String> = s
                .families
                .values()
                .filter(|f| {
                    !f.record.revoked
                        && f.record.trust == Trust::SessionOnly
                        && now >= f.last_used + limits.session_only_idle
                })
                .map(|f| f.record.id.clone())
                .collect();
            for id in idle {
                let _ = self.end_family(&mut s, &id, "idle", &mut after);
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
            for id in s.unsaved_removals.clone() {
                if self.store.remove(&id).is_ok() {
                    s.unsaved_removals.remove(&id);
                    if s.families.get(&id).is_some_and(|f| f.record.revoked) {
                        s.families.remove(&id);
                    }
                }
            }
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
        after.run(self.broker.as_ref());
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
                let _ = self.end_family(&mut s, &id, "shutdown", &mut after);
            }
        }
        after.run(self.broker.as_ref());
    }
}
