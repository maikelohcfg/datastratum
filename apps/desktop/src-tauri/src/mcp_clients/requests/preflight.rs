//! Nonblocking approval before native reads. An approval authorizes only a
//! repeated call with the same digest, unless the operator explicitly allows
//! this tool for these exact live grants for the rest of their session.
use super::*;
use crate::mcp_clients::policy;
use datastratum_core::McpPermission::{Allow, Ask, Block};
use serde::Serialize;
use std::collections::HashSet;

const MAX_PROMOTIONS: usize = 512;
const MAX_DETAIL: usize = 32 * 1024;
const PENDING_GUIDANCE: &str = "Review this request in DataStratum. Poll get_approval_status with the request ID and repeat the identical tool call only after approval.";
const REPEAT: &str = "Repeat the identical tool call.";
pub(in crate::mcp_clients) const DIFFERENT_WINDOWS: &str = "This comparison requires approval in one DataStratum window. Open both targets there before sharing them for this tool.";

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct ScopeKey {
    bridge: String,
    grants: Vec<String>,
    tool: &'static str,
}

impl ScopeKey {
    pub(super) fn new(bridge: &str, shares: &[access::Share], tool: &'static str) -> Self {
        Self {
            bridge: bridge.into(),
            grants: shares.iter().map(|share| share.view.id.clone()).collect(),
            tool,
        }
    }

    fn member<'a>(&self, registry: &'a Registry, id: &str) -> Result<&'a access::Share> {
        let share = registry.share_ref(&self.bridge, id)?;
        if !share.view.operations.iter().any(|op| op == self.tool)
            || policy::mode(&share.view.options, self.tool) == Block
        {
            return Err(CHANGED.into());
        }
        Ok(share)
    }

    fn live(&self, registry: &Registry) -> bool {
        self.grants
            .iter()
            .all(|id| self.member(registry, id).is_ok())
    }

    fn shares(&self, registry: &Registry) -> Result<Vec<access::Share>> {
        self.grants
            .iter()
            .map(|id| self.member(registry, id).cloned())
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Decision {
    Pending,
    Once,
    Session,
    Declined,
    Used,
    Ended,
    Expired,
}

impl Decision {
    fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending_approval",
            Self::Once | Self::Session => "accepted",
            Self::Declined => "declined",
            Self::Used => "used",
            Self::Ended => "ended",
            Self::Expired => "expired",
        }
    }
}

struct Held {
    key: ScopeKey,
    digest: String,
    review: Option<McpRequestReview>,
    reviewed: bool,
    decision: Decision,
    epoch: u64,
    deadline: Deadline,
    receipt_deadline: Deadline,
    opened: u64,
    audit: Audit,
}

#[derive(Default)]
pub(super) struct Preflights {
    held: HashMap<String, Held>,
    promotions: HashSet<ScopeKey>,
}

impl Preflights {
    pub(super) fn pending_count(&self, session: Option<&str>) -> usize {
        self.held
            .values()
            .filter(|entry| {
                entry.decision == Decision::Pending
                    && session.is_none_or(|session| entry.key.bridge == session)
            })
            .count()
    }

    fn accept_pending(&mut self, key: &ScopeKey, clock: &Clock, now: Now) {
        for held in self.held.values_mut().filter(|held| {
            &held.key == key
                && held.decision == Decision::Pending
                && clock.remaining(&held.deadline, now) > 0
        }) {
            held.review = None;
            held.decision = Decision::Session;
        }
    }
}

pub(in crate::mcp_clients) enum Admission {
    Proceed(u64),
    Hold(String),
}

fn held_payload(id: &str, status: &'static str) -> String {
    let mut response = json!({"requestId":id,"status":status});
    if status == "pending_approval" {
        response["nextStep"] = PENDING_GUIDANCE.into();
    } else if status == "accepted" {
        response["nextStep"] = REPEAT.into();
    }
    response.to_string()
}

fn input_digest<T: Serialize>(key: &ScopeKey, wire: &T) -> Result<String> {
    let encoded =
        serde_json::to_vec(&(&key.bridge, &key.grants, key.tool, wire)).map_err(|_| INVALID)?;
    if encoded.len() > MAX_DETAIL {
        return Err(INVALID.into());
    }
    Ok(format!("{:x}", Sha256::digest(encoded)))
}

impl Registry {
    pub(super) fn promoted(&self, key: &ScopeKey) -> bool {
        self.requests.preflights.promotions.contains(key)
    }

    pub(super) fn promote_tool(&mut self, key: ScopeKey, clock: &Clock, now: Now) -> Result<()> {
        if self.requests.preflights.promotions.len() >= MAX_PROMOTIONS && !self.promoted(&key) {
            return Err("Too many session tool allowances. Allow this call once instead.".into());
        }
        self.requests.preflights.accept_pending(&key, clock, now);
        self.requests.preflights.promotions.insert(key);
        Ok(())
    }

    /// The calling registry access has already pruned ended or expired grants.
    pub(in crate::mcp_clients) fn session_allowances(
        &self,
        client: &str,
    ) -> Vec<datastratum_core::McpSessionAllowance> {
        let mut allowances: Vec<_> = self
            .requests
            .preflights
            .promotions
            .iter()
            .filter(|key| {
                self.sessions
                    .get(&key.bridge)
                    .is_some_and(|id| id == client)
            })
            .map(|key| datastratum_core::McpSessionAllowance {
                grant_ids: key.grants.clone(),
                operation: key.tool.into(),
            })
            .collect();
        allowances.sort_by(|a, b| {
            a.grant_ids
                .cmp(&b.grant_ids)
                .then(a.operation.cmp(&b.operation))
        });
        allowances
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::mcp_clients) fn preflight<T: Serialize>(
        &mut self,
        session: &str,
        tool: &'static str,
        shares: &[access::Share],
        wire: &T,
        sql: Option<&str>,
        same_window: bool,
        clock: &Clock,
        now: Now,
    ) -> Result<Admission> {
        let epoch = self.activity_epoch(session)?;
        let key = ScopeKey::new(session, shares, tool);
        let active = key.shares(self)?;
        if active.is_empty() {
            return Err(INVALID.into());
        }
        if active
            .iter()
            .all(|share| policy::mode(&share.view.options, tool) == Allow)
        {
            return Ok(Admission::Proceed(epoch));
        }
        if !active
            .iter()
            .any(|share| policy::mode(&share.view.options, tool) == Ask)
        {
            return Err(INVALID.into());
        }
        if !same_window {
            return Err(DIFFERENT_WINDOWS.into());
        }
        let digest = input_digest(&key, wire)?;
        if let Some((id, held)) = self.requests.preflights.held.iter_mut().find(|(_, held)| {
            held.key == key
                && held.digest == digest
                && held.epoch == epoch
                && matches!(
                    held.decision,
                    Decision::Pending | Decision::Once | Decision::Declined
                )
                && clock.remaining(&held.deadline, now) > 0
        }) {
            if held.decision == Decision::Once {
                self.store
                    .scoped(&held.audit, "Assistant preflight approval consumed", 0)?;
                if clock.remaining(&held.deadline, clock.now()?) == 0 {
                    return Err(CHANGED.into());
                }
                held.decision = Decision::Used;
                return Ok(Admission::Proceed(epoch));
            }
            return Ok(Admission::Hold(held_payload(id, held.decision.label())));
        }
        if self.promoted(&key) {
            return Ok(Admission::Proceed(epoch));
        }
        self.requests.require_capacity(session)?;
        if self.requests.preflights.held.len() >= MAX_RECEIPTS {
            let oldest = self
                .requests
                .preflights
                .held
                .iter()
                .filter(|(_, entry)| {
                    matches!(
                        entry.decision,
                        Decision::Declined
                            | Decision::Used
                            | Decision::Ended
                            | Decision::Session
                            | Decision::Expired
                    )
                })
                .min_by_key(|(id, entry)| (entry.opened, *id))
                .map(|(id, _)| id.clone())
                .ok_or("The assistant review queue is full.")?;
            self.requests.preflights.held.remove(&oldest);
        }
        let share = active.first().ok_or(INVALID)?;
        let remaining = active
            .iter()
            .map(|share| share.remaining(clock, now))
            .min()
            .unwrap_or(0)
            .min(REVIEW_LIFE.as_millis() as u64);
        if remaining == 0 {
            return Err(CHANGED.into());
        }
        let deadline = clock.deadline(now, Duration::from_millis(remaining));
        let scope = share.view.scope.clone();
        let id = new_id();
        let request = McpAssistantRequest {
            id: id.clone(),
            client_id: share.view.client_id.clone(),
            grant_id: share.view.id.clone(),
            operation: tool.into(),
            connection_name: scope.connection_name.clone(),
            database: scope.database.clone(),
            expires_at: deadline.expires()?,
            preflight: true,
            automatic: false,
        };
        let reason = if sql.is_some() {
            "Approve this exact restricted statement before it reaches the database. Result disclosure is controlled separately.".to_owned()
        } else {
            let context = active
                .iter()
                .map(|share| (&share.view.scope.connection_name, &share.binding.database))
                .collect::<Vec<_>>();
            serde_json::to_string_pretty(&json!({"targets":context,"arguments":wire}))
                .map_err(|_| INVALID)?
        };
        if reason.len() > MAX_DETAIL {
            return Err(INVALID.into());
        }
        let audit = Audit {
            client: request.client_id.clone(),
            grant: request.grant_id.clone(),
            profile: scope.connection_id.clone(),
            revision: scope.connection_revision,
            operation: Some(id.clone()),
            tool: Some(tool),
        };
        self.store
            .scoped(&audit, "Assistant preflight awaiting desktop approval", 0)?;
        if clock.remaining(&deadline, clock.now()?) == 0 {
            return Err(CHANGED.into());
        }
        self.requests.preflights.held.insert(
            id.clone(),
            Held {
                key,
                digest: digest.clone(),
                review: Some(McpRequestReview {
                    request,
                    scope,
                    object: None,
                    sql: sql.map(str::to_owned),
                    reason,
                    digest,
                }),
                reviewed: false,
                decision: Decision::Pending,
                epoch,
                deadline,
                receipt_deadline: clock.deadline(now, REVIEW_LIFE * 2),
                opened: now.ticks,
                audit,
            },
        );
        Ok(Admission::Hold(held_payload(&id, "pending_approval")))
    }

    pub(super) fn preflight_view(
        &self,
        id: &str,
        clock: &Clock,
        now: Now,
    ) -> Result<Option<(McpRequestReview, Vec<access::Share>)>> {
        let Some(held) = self.requests.preflights.held.get(id) else {
            return Ok(None);
        };
        self.check_activity(&held.key.bridge, held.epoch)?;
        if held.decision != Decision::Pending || clock.remaining(&held.deadline, now) == 0 {
            return Err(CHANGED.into());
        }
        Ok(Some((
            held.review.clone().ok_or(CHANGED)?,
            held.key.shares(self)?,
        )))
    }

    pub(super) fn reveal_preflight(
        &mut self,
        id: &str,
        clock: &Clock,
        now: Now,
    ) -> Result<McpRequestReview> {
        let (review, _) = self.preflight_view(id, clock, now)?.ok_or(CHANGED)?;
        let held = self.requests.preflights.held.get_mut(id).ok_or(CHANGED)?;
        if !held.reviewed {
            self.store.scoped(
                &held.audit,
                "Assistant preflight opened for desktop review",
                0,
            )?;
            held.reviewed = true;
        }
        if clock.remaining(&held.deadline, clock.now()?) == 0 {
            return Err(CHANGED.into());
        }
        Ok(review)
    }

    pub(super) fn decide_preflight(
        &mut self,
        id: &str,
        digest: &str,
        accept: bool,
        for_session: bool,
        clock: &Clock,
        now: Now,
    ) -> Result<()> {
        self.preflight_view(id, clock, now)?.ok_or(CHANGED)?;
        let held = self.requests.preflights.held.get(id).ok_or(CHANGED)?;
        if !held.reviewed || held.digest != digest {
            return Err(CHANGED.into());
        }
        let decision = match (accept, for_session) {
            (false, _) => Decision::Declined,
            (true, false) => Decision::Once,
            (true, true) => Decision::Session,
        };
        let event = match decision {
            Decision::Declined => "Assistant preflight denied",
            Decision::Once => "Assistant preflight allowed once",
            _ => "Assistant tool allowed for this grant session",
        };
        self.store.scoped(&held.audit, event, 0)?;
        let decision_time = clock.now()?;
        if clock.remaining(&held.deadline, decision_time) == 0 {
            return Err(CHANGED.into());
        }
        if decision == Decision::Session {
            self.promote_tool(held.key.clone(), clock, decision_time)?;
        }
        let held = self.requests.preflights.held.get_mut(id).ok_or(CHANGED)?;
        held.decision = decision;
        held.review = None;
        Ok(())
    }

    pub(super) fn preflight_status(
        &self,
        session: &str,
        id: &str,
        send: &mut SendResponse<'_>,
    ) -> Result<bool> {
        let Some(held) = self.requests.preflights.held.get(id) else {
            return Ok(false);
        };
        if held.key.bridge != session || self.sessions.get(session) != Some(&held.audit.client) {
            return Ok(false);
        }
        if !send(&held_payload(id, held.decision.label())) {
            return Err("The bridge did not accept the assistant request status.".into());
        }
        Ok(true)
    }

    pub(super) fn preflight_pending(
        &self,
        session: &str,
    ) -> impl Iterator<Item = McpAssistantRequest> + '_ {
        let session = session.to_owned();
        self.requests
            .preflights
            .held
            .values()
            .filter(move |held| held.key.bridge == session)
            .filter_map(|held| held.review.as_ref().map(|review| review.request.clone()))
    }

    pub(super) fn prune_preflight(&mut self, clock: &Clock, now: Now) {
        let mut preflights = std::mem::take(&mut self.requests.preflights);
        preflights.held.retain(|_, held| {
            if clock.remaining(&held.receipt_deadline, now) == 0 {
                return false;
            }
            let event = if matches!(held.decision, Decision::Pending | Decision::Once)
                && clock.remaining(&held.deadline, now) == 0
            {
                held.decision = Decision::Expired;
                Some("Assistant preflight expired")
            } else if matches!(
                held.decision,
                Decision::Pending | Decision::Once | Decision::Session
            ) && !held.key.live(self)
            {
                held.decision = Decision::Ended;
                Some("Assistant preflight ended with database access")
            } else {
                None
            };
            if let Some(event) = event {
                held.review = None;
                self.receipt_warning |= self.store.scoped(&held.audit, event, 0).is_err();
            }
            true
        });
        preflights.promotions.retain(|key| key.live(self));
        self.requests.preflights = preflights;
    }

    pub(super) fn close_preflight(&mut self, session: &str, pause: bool) {
        self.requests
            .preflights
            .promotions
            .retain(|key| key.bridge != session);
        self.requests.preflights.held.retain(|_, entry| {
            if entry.key.bridge != session {
                return true;
            }
            if pause {
                entry.review = None;
                entry.decision = Decision::Ended;
            }
            pause
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_pins_the_operation_socket_exact_statement_and_ordered_grants() {
        let mut key = ScopeKey {
            bridge: "first".into(),
            grants: vec!["left".into(), "right".into()],
            tool: "compare_schemas",
        };
        let digest = input_digest(&key, &"exact").unwrap();
        assert_ne!(digest, input_digest(&key, &"exact ").unwrap());
        key.grants.reverse();
        assert_ne!(digest, input_digest(&key, &"exact").unwrap());
        key.grants.reverse();
        key.bridge = "second".into();
        assert_ne!(digest, input_digest(&key, &"exact").unwrap());
        key.bridge = "first".into();
        key.tool = "describe_object";
        assert_ne!(digest, input_digest(&key, &"exact").unwrap());
    }

    #[test]
    fn session_approval_covers_pending_exact_scope_and_keeps_declines_and_other_tools() {
        let clock = Clock::new();
        let now = clock.now().unwrap();
        let (_, pending) = super::super::tests::fixtures(&clock, now);
        let key = ScopeKey {
            bridge: pending.bridge.clone(),
            grants: vec![pending.audit.grant.clone()],
            tool: "execute_read_query",
        };
        let another = ScopeKey {
            tool: "explain_query",
            ..key.clone()
        };
        let another_grant = ScopeKey {
            grants: vec!["another member".into()],
            ..key.clone()
        };
        let another_bridge = ScopeKey {
            bridge: "other bridge".into(),
            ..key.clone()
        };
        let mut preflights = Preflights::default();
        for (id, scope, decision, remaining) in [
            ("pending", key.clone(), Decision::Pending, 10),
            ("denied", key.clone(), Decision::Declined, 10),
            ("expired", key.clone(), Decision::Pending, 0),
            ("another tool", another, Decision::Pending, 10),
            ("another grant", another_grant, Decision::Pending, 10),
            ("another bridge", another_bridge, Decision::Pending, 10),
        ] {
            preflights.held.insert(
                id.into(),
                Held {
                    key: scope,
                    digest: id.into(),
                    review: Some(pending.view.clone()),
                    reviewed: false,
                    decision,
                    epoch: 0,
                    deadline: clock.deadline(now, Duration::from_secs(remaining)),
                    receipt_deadline: clock.deadline(now, REVIEW_LIFE),
                    opened: now.ticks,
                    audit: pending.audit.clone(),
                },
            );
        }
        preflights.accept_pending(&key, &clock, now);
        assert_eq!(preflights.held["pending"].decision, Decision::Session);
        assert!(preflights.held["pending"].review.is_none());
        assert_eq!(preflights.held["denied"].decision, Decision::Declined);
        for id in ["expired", "another tool", "another grant", "another bridge"] {
            assert_eq!(preflights.held[id].decision, Decision::Pending);
        }
    }
}
