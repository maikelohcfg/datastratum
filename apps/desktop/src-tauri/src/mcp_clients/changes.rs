//! A transport may propose one value. Only a digest-bound desktop decision admits a writer.
pub(super) mod commands;
mod job;

use super::*;
use crate::mcp_change_source::ChangeSource;
use datastratum_core::{McpChangeGrant, McpChangeScope};
use datastratum_mcp_bridge::ChangeTool;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, Runtime};

const CHANGED: &str = "This proposal scope or paired session changed. Review a fresh scope.";
const DECISION: Duration = Duration::from_secs(300);
const LIFE: Duration = Duration::from_secs(900);

#[derive(Default)]
pub(super) struct Changes {
    pub(super) slots: HashMap<String, Slot>,
    grants: HashMap<String, Change>,
    pub(super) finishing: HashMap<String, job::Finish>,
}
impl Changes {
    pub(super) fn current(&self, session: &str) -> bool {
        self.slots
            .get(session)
            .is_some_and(|slot| slot.pending.is_some())
            || self
                .grants
                .values()
                .any(|grant| grant.session == session && grant.enabled)
    }
}
#[derive(Default)]
pub(super) struct Slot {
    ticket: String,
    pending: Option<Arc<Scope>>,
    latest: Option<String>,
}
impl Slot {
    pub(super) fn has_grant(&self) -> bool {
        self.latest.is_some()
    }
}
struct Scope {
    source: Arc<ChangeSource>,
    view: McpChangeScope,
    started: Instant,
}
struct Change {
    owner: String,
    window_owner: String,
    session: String,
    source: Arc<ChangeSource>,
    view: McpChangeGrant,
    deadline: Deadline,
    decision: Option<Deadline>,
    enabled: bool,
}
impl Change {
    fn audit(&self, operation: Option<&str>, tool: &'static str) -> Audit {
        Audit {
            client: self.owner.clone(),
            grant: self.view.id.clone(),
            profile: self.view.scope.connection_id.clone(),
            revision: self.view.scope.connection_revision,
            operation: operation.map(str::to_owned),
            tool: Some(tool),
        }
    }
    fn digest(&self, approval: &str, decision: &Deadline) -> Result<String> {
        let bytes = serde_json::to_vec(&(
            "datastratum-staging-cell-v1",
            &self.owner,
            &self.session,
            &self.view.id,
            &self.view.proposal_id,
            approval,
            &self.source,
            &self.view.scope,
            &self.view.replacement,
            &self.deadline,
            decision,
        ))
        .map_err(|_| CHANGED)?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }
    fn accepts_scope_replacement(&self) -> bool {
        !self.enabled
            || !matches!(
                self.view.phase.as_str(),
                "granted" | "proposed" | "review" | "running"
            )
    }
}
impl Registry {
    pub(super) fn discover_change_operations(
        &self,
        session: &str,
        clock: &Clock,
        now: Now,
    ) -> Vec<&'static str> {
        let Some(owner) = self.sessions.get(session) else {
            return Vec::new();
        };
        let mut operations = std::collections::BTreeSet::new();
        for grant in self.changes.grants.values().filter(|grant| {
            grant.enabled
                && grant.session == session
                && grant.owner == *owner
                && clock.remaining(&grant.deadline, now) > 0
        }) {
            if grant.view.phase == "granted" {
                operations.insert("propose_data_changes");
            }
            if grant.view.phase == "proposed" && grant.view.proposal_id.is_some() {
                operations.insert("request_execution");
            }
            if grant.view.approval_id.is_some() {
                operations.insert("get_approval_status");
            }
            if grant.view.job_id.is_some() {
                operations.insert("get_job_status");
            }
        }
        operations.into_iter().collect()
    }

    pub(super) fn change_awaits_review(&self, client: &str) -> bool {
        self.sessions.iter().any(|(session, owner)| {
            owner == client
                && self
                    .changes
                    .slots
                    .get(session)
                    .and_then(|slot| slot.latest.as_ref())
                    .and_then(|id| self.changes.grants.get(id))
                    .is_some_and(|g| g.enabled && g.view.phase == "review")
        })
    }
    pub(super) fn change_view(&self, client: &str) -> Option<McpChangeGrant> {
        self.sessions
            .iter()
            .filter(|(_, owner)| owner.as_str() == client)
            .find_map(|(session, _)| {
                self.changes
                    .slots
                    .get(session)?
                    .latest
                    .as_ref()
                    .and_then(|id| self.changes.grants.get(id))
                    .map(|g| {
                        let mut v = g.view.clone();
                        v.can_revoke = g.enabled;
                        v
                    })
            })
    }
    fn change(&self, session: &str, id: &str) -> Result<&Change> {
        let owner = self.sessions.get(session).ok_or(UNPAIRED)?;
        self.changes
            .grants
            .get(id)
            .filter(|g| g.enabled && g.session == session && g.owner == *owner)
            .ok_or_else(|| CHANGED.into())
    }
    pub(super) fn close_change(&mut self, session: &str) {
        self.changes.slots.remove(session);
        self.changes.grants.retain(|_, g| {
            if g.session != session {
                return true;
            }
            if g.enabled {
                let audit = g.audit(g.view.approval_id.as_deref(), "request_execution");
                self.receipt_warning |= self
                    .store
                    .scoped(&audit, "Staging proposal session closed", 0)
                    .is_err();
            }
            false
        });
    }

    pub(super) fn pause_change(&mut self, session: &str) {
        for grant in self.changes.grants.values_mut().filter(|grant| {
            grant.session == session
                && grant.enabled
                && matches!(grant.view.phase.as_str(), "proposed" | "review")
        }) {
            let audit = grant.audit(grant.view.approval_id.as_deref(), "request_execution");
            grant.view.phase = "denied".into();
            grant.view.replacement = None;
            grant.view.digest = None;
            grant.decision = None;
            self.receipt_warning |= self
                .store
                .scoped(
                    &audit,
                    "Unapproved staging proposal withdrawn on assistant pause",
                    0,
                )
                .is_err();
        }
    }
    pub(super) fn prune_changes(&mut self, clock: &Clock, now: Now) -> Result<()> {
        for g in self.changes.grants.values_mut().filter(|g| g.enabled) {
            let expired = clock.remaining(&g.deadline, now) == 0;
            let decision_expired = g.view.phase == "review"
                && g.decision
                    .as_ref()
                    .is_some_and(|d| clock.remaining(d, now) == 0);
            if expired || decision_expired {
                // If only the decision expired, clients may still see the coarse denial.
                if expired {
                    g.enabled = false
                }
                if matches!(g.view.phase.as_str(), "granted" | "proposed" | "review") {
                    g.view.phase = if expired { "expired" } else { "denied" }.into()
                }
                let audit = g.audit(g.view.approval_id.as_deref(), "request_execution");
                self.store
                    .scoped(&audit, "Staging proposal deadline elapsed", 0)?;
            }
        }
        for slot in self.changes.slots.values_mut() {
            if slot
                .pending
                .as_ref()
                .is_some_and(|s| s.started.elapsed() >= DECISION)
            {
                slot.pending = None
            }
        }
        self.changes.grants.retain(|id, g| {
            g.enabled
                || self
                    .changes
                    .slots
                    .get(&g.session)
                    .and_then(|s| s.latest.as_ref())
                    == Some(id)
        });
        Ok(())
    }
    fn grant_for_request(&self, session: &str, request: &ChangeTool) -> Result<String> {
        if let ChangeTool::Propose { grant, .. } = request {
            return Ok(self.change(session, grant)?.view.id.clone());
        }
        self.changes
            .grants
            .values()
            .find(|g| {
                g.enabled
                    && g.session == session
                    && self.sessions.get(session) == Some(&g.owner)
                    && match request {
                        ChangeTool::Request { proposal } => {
                            g.view.proposal_id.as_ref() == Some(proposal)
                        }
                        ChangeTool::Approval { approval } => {
                            g.view.approval_id.as_ref() == Some(approval)
                        }
                        ChangeTool::Job { job } => g.view.job_id.as_ref() == Some(job),
                        _ => false,
                    }
            })
            .map(|g| g.view.id.clone())
            .ok_or_else(|| CHANGED.into())
    }
    fn change_response(
        &mut self,
        clock: &Clock,
        now: Now,
        session: &str,
        request: &ChangeTool,
    ) -> Result<(Value, Option<String>)> {
        if !request.valid() {
            return Err(CHANGED.into());
        }
        if matches!(request, ChangeTool::Discover) {
            let owner = self.sessions.get(session).ok_or(UNPAIRED)?;
            let grants: Vec<_> = self
                .changes
                .grants
                .values()
                .filter(|g| {
                    g.enabled
                        && g.session == session
                        && g.owner == *owner
                        && g.view.phase == "granted"
                })
                .map(|g| {
                    json!({
                        "grant":g.view.id,
                        "type":"text",
                        "operations":["propose_data_changes"]
                    })
                })
                .collect();
            return Ok((json!({"grants":grants}), None));
        }
        let id = self.grant_for_request(session, request)?;
        let g = self.changes.grants.get_mut(&id).ok_or(CHANGED)?;
        let mut notify = None;
        let response = match request {
            ChangeTool::Propose { replacement, .. } => {
                if g.view.phase != "granted" {
                    return Err(CHANGED.into());
                }
                // Proposal-only consent keeps the original private. Every valid
                // replacement takes the same path to a trusted desktop decision.
                let proposal = new_id();
                self.store.scoped(
                    &g.audit(Some(&proposal), "propose_data_changes"),
                    "One staging proposal sealed",
                    0,
                )?;
                g.view.proposal_id = Some(proposal.clone());
                g.view.replacement = Some(replacement.value.clone());
                g.view.phase = "proposed".into();
                json!({"proposal":proposal,"status":"proposed"})
            }
            ChangeTool::Request { .. } => {
                if let Some(approval) = g.view.approval_id.as_ref() {
                    return Ok((
                        json!({"approval":approval,"status":approval_status(g)}),
                        None,
                    ));
                }
                if g.view.phase != "proposed" {
                    return Err(CHANGED.into());
                }
                let approval = new_id();
                let remaining = clock.remaining(&g.deadline, now);
                let decision = clock.deadline(now, DECISION.min(Duration::from_millis(remaining)));
                let digest = g.digest(&approval, &decision)?;
                let expires = decision.expires()?;
                self.store.scoped(
                    &g.audit(Some(&approval), "request_execution"),
                    "Desktop staging decision requested",
                    0,
                )?;
                g.view.digest = Some(digest);
                g.view.decision_expires_at = Some(expires);
                g.decision = Some(decision);
                g.view.approval_id = Some(approval.clone());
                g.view.phase = "review".into();
                notify = Some(g.owner.clone());
                json!({"approval":approval,"status":"pending"})
            }
            ChangeTool::Approval { .. } => {
                if let Some(job) = g.view.job_id.as_ref() {
                    json!({"status":"approved","job":job})
                } else {
                    json!({"status":approval_status(g)})
                }
            }
            ChangeTool::Job { .. } => {
                // The live phase advances only after the journal write succeeds.
                // Bounded disk history may rotate during a still-valid transport grant.
                let status = match g.view.phase.as_str() {
                    "running" => "running",
                    "committed" => "committed",
                    "conflict" | "archived" => "conflict",
                    "unknown" => "commit_unknown",
                    _ => "failed",
                };
                json!({"status":status})
            }
            ChangeTool::Discover => unreachable!(),
        };
        Ok((response, notify))
    }
}
fn approval_status(g: &Change) -> &'static str {
    match g.view.phase.as_str() {
        "review" => "pending",
        "declined" => "declined",
        _ if g.view.job_id.is_some() => "approved",
        _ => "denied",
    }
}
pub(super) async fn invoke<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    request: ChangeTool,
    send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
) -> Result<()> {
    let clients = app.state::<McpClients>();
    let epoch = if matches!(
        request,
        ChangeTool::Approval { .. } | ChangeTool::Job { .. }
    ) {
        None
    } else {
        Some(clients.access(|r, _| r.activity_epoch(session))?)
    };
    let mut call = || {
        clients.access(|r, now| {
            if let Some(epoch) = epoch {
                r.check_activity(session, epoch)?;
            }
            let (response, notify) = r.change_response(&clients.clock, now, session, &request)?;
            if !send(&response.to_string()) {
                return Err(CHANGED.into());
            }
            Ok(notify)
        })
    };
    if matches!(
        request,
        ChangeTool::Propose { .. } | ChangeTool::Request { .. }
    ) {
        let source = clients.access(|r, _| {
            let id = r.grant_for_request(session, &request)?;
            Ok(r.change(session, &id)?.source.clone())
        })?;
        let workspace = app
            .state::<crate::workspaces::Workspaces>()
            .for_session(&source.target.session_id)
            .await;
        let notify = source
            .with_authority(&workspace.workbench, &app.state::<Profiles>(), call)
            .await?;
        if let Some(owner) = notify {
            let _ = app.emit_to(
                workspace.owner(),
                "mcp-change-request",
                json!({"clientId":owner}),
            );
        }
    } else {
        call()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
