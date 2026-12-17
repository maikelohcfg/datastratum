//! Ephemeral comparison authority belongs to the verified STDIO session, including during reconnect.
pub(super) mod commands;
pub(super) mod dispatch;

use super::*;
use crate::workbench::snapshots::Snapshots;
use crate::workbench::snapshots::external::{self, BoundPair};
use datastratum_core::{McpComparisonGrant, McpComparisonReview};
use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::oneshot;
use tokio::time::timeout;

const CHANGED: &str = "Comparison access changed. Review the capture pair again.";
const CHECK_LIMIT: Duration = Duration::from_secs(12);
const REVIEW_LIFE: Duration = Duration::from_secs(300);
const OPEN_LIFE: Duration = Duration::from_secs(20);

struct Review {
    view: McpComparisonReview,
    pair: BoundPair,
    window_owner: String,
    started: Instant,
}

pub(super) struct ComparisonGrant {
    view: McpComparisonGrant,
    review: Arc<Review>,
    deadline: Deadline,
    identity: String,
}

struct Open {
    id: String,
    started: Instant,
    taken: bool,
    ack: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub(super) struct Slot {
    review_id: Option<String>,
    review: Option<Arc<Review>>,
    pub(super) grant: Option<ComparisonGrant>,
    open: Option<Open>,
}

impl Slot {
    pub(super) fn current(&self) -> bool {
        self.review.is_some() || self.grant.is_some()
    }

    pub(super) fn discovery_operations(&self, clock: &Clock, now: Now) -> &[&'static str] {
        let Some(grant) = self
            .grant
            .as_ref()
            .filter(|g| clock.remaining(&g.deadline, now) > 0)
        else {
            return &[];
        };
        if grant.view.delivered && grant.view.allow_proposal {
            &["compare_schemas", "propose_migration"]
        } else {
            &["compare_schemas"]
        }
    }
}

impl Registry {
    pub(super) fn pause_comparison(&mut self, session: &str) {
        if let Some(slot) = self.comparisons.get_mut(session) {
            slot.open = None;
        }
    }

    // A reconnectable identity can have two concurrent STDIO sessions. Only issue a fresh
    // grant when the displayed client identifies one unambiguous session.
    pub(super) fn comparison_session(&self, client: &str) -> Result<String> {
        let c = self
            .clients
            .get(client)
            .filter(|c| c.view.connected && matches!(c.view.status.as_str(), "paired" | "active"))
            .ok_or(UNPAIRED)?;
        let mut sessions = self.sessions.iter().filter(|(_, id)| *id == &c.view.id);
        let (session, _) = sessions.next().ok_or(UNPAIRED)?;
        if sessions.next().is_some() {
            return Err("Use one connected STDIO session for this grant.".into());
        }
        Ok(session.clone())
    }

    pub(super) fn comparison_peer(&self, client: &str) -> Option<&(String, String)> {
        if let Some((s, _)) = self.sessions.iter().find(|(s, id)| {
            id.as_str() == client
                && self
                    .changes
                    .slots
                    .get(*s)
                    .is_some_and(|slot| slot.has_grant())
        }) {
            return self.peers.get(s);
        }
        let session = self.sessions.iter().find_map(|(s, id)| {
            (id == client
                && (self
                    .comparisons
                    .get(s)
                    .is_some_and(|slot| slot.grant.is_some())
                    || self.queries.get(s).is_some_and(|slot| slot.in_use())
                    || self.rows.get(s).is_some_and(|slot| slot.has_grant())))
            .then_some(s)
        });
        if let Some(s) = session {
            return self.peers.get(s);
        }
        let s = self.comparison_session(client).ok()?;
        self.peers.get(&s)
    }

    pub(super) fn comparison_view(&self, client: &str) -> Option<McpComparisonGrant> {
        self.sessions
            .iter()
            .filter(|(_, id)| id.as_str() == client)
            .find_map(|(s, _)| {
                self.comparisons
                    .get(s)?
                    .grant
                    .as_ref()
                    .map(|g| g.view.clone())
            })
    }

    fn comparison_grant(&self, session: &str, grant: &str) -> Result<&ComparisonGrant> {
        let owner = self.sessions.get(session).ok_or(UNPAIRED)?;
        self.clients
            .get(owner)
            .filter(|c| c.view.connected && matches!(c.view.status.as_str(), "active" | "paired"))
            .ok_or(UNPAIRED)?;
        self.comparisons
            .get(session)
            .and_then(|s| s.grant.as_ref())
            .filter(|g| g.view.id == grant)
            .ok_or_else(|| CHANGED.into())
    }

    fn revoke_comparison(
        &mut self,
        session: &str,
        grant_id: &str,
        reason: &'static str,
    ) -> Result<()> {
        let grant = self.comparison_grant(session, grant_id)?;
        let audit = grant.audit(self.sessions.get(session).ok_or(UNPAIRED)?, None);
        self.comparisons.remove(session);
        self.store.scoped(&audit, reason, 0)
    }

    pub(super) fn prune_comparisons(&mut self, clock: &Clock, now: Now) -> Result<()> {
        let expired: Vec<_> = self
            .comparisons
            .iter()
            .filter_map(|(s, slot)| {
                let g = slot.grant.as_ref()?;
                (clock.remaining(&g.deadline, now) == 0).then(|| (s.clone(), g.view.id.clone()))
            })
            .collect();
        for (session, id) in expired {
            self.revoke_comparison(&session, &id, "Comparison grant expired")?;
        }
        for slot in self.comparisons.values_mut() {
            if slot
                .open
                .as_ref()
                .is_some_and(|o| o.started.elapsed() >= OPEN_LIFE)
            {
                slot.open = None;
            }
            if slot
                .review
                .as_ref()
                .is_some_and(|r| r.started.elapsed() >= REVIEW_LIFE)
            {
                slot.review = None;
                slot.review_id = None;
            }
        }
        Ok(())
    }

    fn open_request(&self, id: &str) -> Result<(String, String, Arc<Review>)> {
        self.comparisons
            .iter()
            .find_map(|(session, slot)| {
                let open = slot.open.as_ref()?;
                let g = slot.grant.as_ref()?;
                (open.id == id
                    && open.started.elapsed() < OPEN_LIFE
                    && g.view.allow_proposal
                    && g.view.delivered)
                    .then(|| (session.clone(), g.view.id.clone(), g.review.clone()))
            })
            .ok_or_else(|| CHANGED.into())
    }
}

impl ComparisonGrant {
    pub(super) fn audit(&self, owner: &str, tool: Option<&'static str>) -> Audit {
        Audit {
            client: owner.into(),
            grant: self.view.id.clone(),
            profile: self.review.pair.target.connection_id.clone(),
            revision: self.review.pair.target.connection_revision,
            operation: tool.map(|_| new_id()),
            tool,
        }
    }
}

async fn read_pair<R: Runtime>(
    app: &AppHandle<R>,
    reference: &str,
    target: &str,
) -> Result<BoundPair> {
    let snapshots = app.state::<Snapshots>();
    let profiles = app.state::<Profiles>();
    let clients = app.state::<McpClients>();
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other catalog checks are in progress.")?;
    timeout(
        CHECK_LIMIT,
        external::review(&snapshots, &profiles, reference, target),
    )
    .await
    .map_err(|_| "Checking the two PostgreSQL sources timed out.")?
}

async fn recheck<R: Runtime>(app: &AppHandle<R>, review: &Review) -> Result<()> {
    let pair = read_pair(app, &review.pair.reference.id, &review.pair.target.id).await?;
    if pair != review.pair {
        return Err(CHANGED.into());
    }
    Ok(())
}

// The live fixture holds an admitted read before delivery to exercise revocation and privilege loss.
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
pub(super) type FixturePause = (oneshot::Sender<()>, oneshot::Receiver<()>);
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
pub(crate) struct HeldComparison {
    pub ready: oneshot::Receiver<()>,
    pub release: oneshot::Sender<()>,
}
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
impl McpClients {
    pub(crate) fn hold_next_comparison(&self) -> HeldComparison {
        let (arrived, ready) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        *self.comparison_gate.lock().unwrap() = Some((arrived, gate));
        HeldComparison { ready, release }
    }
    async fn pause_comparison_fixture(&self) {
        let gate = self.comparison_gate.lock().unwrap().take();
        if let Some((arrived, gate)) = gate {
            let _ = arrived.send(());
            let _ = timeout(Duration::from_secs(10), gate).await;
        }
    }
}
