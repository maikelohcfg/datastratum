//! Session-only requests for navigation or unsent drafts. A bridge can enqueue
//! and poll a receipt. Only the owning workbench can review or decide.
use super::{
    Audit, Clock, Deadline, McpClients, Now, Registry, Result, access, denied, new_id, policy,
};
use crate::workspaces::Workspaces;
use content::Content;
use datastratum_core::{McpAccessGrant, McpAssistantRequest, McpRequestReview, McpSetGrant};
use datastratum_mcp_bridge::{AssistantTool, Denial};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tauri::{AppHandle, Manager, Runtime};

pub(super) mod commands;
mod content;
pub(super) mod preflight;
#[cfg(test)]
mod tests;

const INVALID: &str = "The requested draft or navigation is unavailable in this scope.";
const CHANGED: &str = "The assistant request expired, was decided, or its database access changed.";
const REVIEW_LIFE: Duration = Duration::from_secs(300);
const METADATA_LIMIT: Duration = Duration::from_secs(10);
const MAX_PENDING: usize = 64;
const MAX_PENDING_PER_BRIDGE: usize = 8;
const MAX_RECEIPTS: usize = 128;

type SendResponse<'s> = dyn for<'a> FnMut(&'a str) -> bool + Send + 's;

#[derive(Clone)]
struct Pending {
    view: McpRequestReview,
    content: Content,
    tool: AssistantTool,
    bridge: String,
    deadline: Deadline,
    audit: Audit,
    epoch: u64,
}

struct Entry {
    pending: Arc<Pending>,
    reviewed: bool,
}

struct Receipt {
    bridge: String,
    audit: Audit,
    status: &'static str,
    deadline: Deadline,
    opened: u64,
    forwarded: bool,
    handoff: Option<Handoff>,
}

/// One local continuation of reviewed database set navigation or an unsent draft.
/// The bridge status receipt can outlive this original review deadline.
struct Handoff {
    digest: String,
    set: Option<String>,
    deadline: Deadline,
    epoch: u64,
}

impl Handoff {
    fn for_request(pending: &Pending, set: Option<String>) -> Self {
        Self {
            digest: pending.view.digest.clone(),
            set,
            deadline: pending.deadline.clone(),
            epoch: pending.epoch,
        }
    }
}

#[derive(Default)]
pub(super) struct Requests {
    pending: HashMap<String, Entry>,
    receipts: HashMap<String, Receipt>,
    preflights: preflight::Preflights,
}

impl Requests {
    fn entry(&self, request: &Arc<Pending>) -> Result<&Entry> {
        self.pending
            .get(&request.view.request.id)
            .filter(|entry| Arc::ptr_eq(&entry.pending, request))
            .ok_or_else(|| CHANGED.into())
    }

    fn require_capacity(&self, session: &str) -> Result<()> {
        if self.pending.len() + self.preflights.pending_count(None) >= MAX_PENDING
            || self
                .pending
                .values()
                .filter(|entry| entry.pending.bridge == session)
                .count()
                + self.preflights.pending_count(Some(session))
                >= MAX_PENDING_PER_BRIDGE
        {
            return Err("The assistant review queue is full.".into());
        }
        Ok(())
    }

    fn enqueue(&mut self, request: Arc<Pending>) -> Result<()> {
        self.require_capacity(&request.bridge)?;
        let id = request.view.request.id.clone();
        if self.pending.contains_key(&id) || self.receipts.contains_key(&id) {
            return Err(CHANGED.into());
        }
        self.pending.insert(
            id,
            Entry {
                pending: request,
                reviewed: false,
            },
        );
        Ok(())
    }

    fn finish(
        &mut self,
        request: &Arc<Pending>,
        status: &'static str,
        clock: &Clock,
        now: Now,
        handoff: Option<Handoff>,
    ) -> Result<()> {
        self.entry(request)?;
        if self.receipts.len() >= MAX_RECEIPTS
            && let Some(oldest) = self
                .receipts
                .iter()
                .min_by_key(|(id, item)| (item.opened, *id))
                .map(|(id, _)| id.clone())
        {
            self.receipts.remove(&oldest);
        }
        let id = request.view.request.id.clone();
        self.pending.remove(&id);
        self.receipts.insert(
            id,
            Receipt {
                bridge: request.bridge.clone(),
                audit: request.audit.clone(),
                status,
                deadline: clock.deadline(now, REVIEW_LIFE),
                opened: now.ticks,
                forwarded: false,
                handoff: handoff.filter(|_| status == "accepted"),
            },
        );
        Ok(())
    }

    fn approved_handoff(
        &self,
        id: &str,
        digest: &str,
        clock: &Clock,
        now: Now,
    ) -> Result<(&Receipt, &Handoff)> {
        let receipt = self
            .receipts
            .get(id)
            .filter(|receipt| receipt.status == "accepted")
            .ok_or(CHANGED)?;
        let handoff = receipt
            .handoff
            .as_ref()
            .filter(|handoff| {
                handoff.digest == digest && clock.remaining(&handoff.deadline, now) > 0
            })
            .ok_or(CHANGED)?;
        Ok((receipt, handoff))
    }

    fn consume_handoff(&mut self, id: &str, digest: &str, clock: &Clock, now: Now) -> Result<()> {
        self.approved_handoff(id, digest, clock, now)?;
        let receipt = self.receipts.get_mut(id).ok_or(CHANGED)?;
        receipt.handoff = None;
        Ok(())
    }
}

impl Registry {
    fn automatic_request(&self, bridge: &str, share: &access::Share, tool: &'static str) -> bool {
        match policy::mode(&share.view.options, tool) {
            datastratum_core::McpPermission::Allow => true,
            datastratum_core::McpPermission::Ask => self.promoted(&preflight::ScopeKey::new(
                bridge,
                std::slice::from_ref(share),
                tool,
            )),
            datastratum_core::McpPermission::Block => false,
        }
    }

    pub(super) fn pending_requests(&self, session: &str) -> Vec<McpAssistantRequest> {
        self.requests
            .pending
            .values()
            .filter(|entry| entry.pending.bridge == session)
            .map(|entry| entry.pending.view.request.clone())
            .chain(self.preflight_pending(session))
            .collect()
    }

    pub(super) fn prune_requests(&mut self, clock: &Clock, now: Now) -> Result<()> {
        let ended: Vec<_> = self
            .requests
            .pending
            .values()
            .filter_map(|entry| {
                let request = &entry.pending;
                let status = if clock.remaining(&request.deadline, now) == 0 {
                    "expired"
                } else if self
                    .share(&request.bridge, &request.view.request.grant_id)
                    .is_err()
                {
                    "ended"
                } else {
                    return None;
                };
                Some((request.clone(), status))
            })
            .collect();
        for (request, status) in ended {
            self.requests.finish(&request, status, clock, now, None)?;
            self.store.scoped(
                &request.audit,
                if status == "expired" {
                    "Assistant request expired"
                } else {
                    "Assistant request ended with database access"
                },
                0,
            )?;
        }
        self.requests
            .receipts
            .retain(|_, receipt| clock.remaining(&receipt.deadline, now) > 0);
        self.prune_preflight(clock, now);
        Ok(())
    }

    pub(super) fn close_requests(&mut self, session: &str) {
        self.retire_requests(session, false);
    }

    pub(super) fn pause_requests(&mut self, session: &str) {
        self.retire_requests(session, true);
    }

    fn retire_requests(&mut self, session: &str, paused: bool) {
        self.close_preflight(session, paused);
        let store = &self.store;
        let mut warning = false;
        self.requests.pending.retain(|_, entry| {
            if entry.pending.bridge != session {
                return true;
            }
            warning |= store
                .scoped(
                    &entry.pending.audit,
                    if paused {
                        "Assistant request withdrawn on pause"
                    } else {
                        "Assistant request ended with bridge session"
                    },
                    0,
                )
                .is_err();
            false
        });
        self.requests.receipts.retain(|_, receipt| {
            if receipt.bridge != session {
                return true;
            }
            receipt.handoff = None;
            paused
        });
        self.receipt_warning |= warning;
    }

    pub(super) fn send_request_status(
        &mut self,
        session: &str,
        approval: &str,
        send: &mut SendResponse<'_>,
    ) -> Result<bool> {
        if self.preflight_status(session, approval, send)? {
            return Ok(true);
        }
        let Some(owner) = self.sessions.get(session) else {
            return Ok(false);
        };
        if let Some(entry) = self.requests.pending.get(approval) {
            let request = &entry.pending;
            if request.bridge != session || request.view.request.client_id != *owner {
                return Ok(false);
            }
            return forward_status(approval, pending_status(request), send).map(|()| true);
        }
        let Some(receipt) = self.requests.receipts.get_mut(approval) else {
            return Ok(false);
        };
        if receipt.bridge != session || receipt.audit.client != *owner {
            return Ok(false);
        }
        if !receipt.forwarded {
            self.store.scoped(
                &receipt.audit,
                "Assistant request decision status offered",
                0,
            )?;
        }
        forward_status(approval, receipt.status, send)?;
        receipt.forwarded = true;
        Ok(true)
    }

    fn request(&self, id: &str) -> Result<(Arc<Pending>, access::Share)> {
        let pending = self
            .requests
            .pending
            .get(id)
            .ok_or(CHANGED)?
            .pending
            .clone();
        let share = self.share(&pending.bridge, &pending.view.request.grant_id)?;
        self.check_activity(&pending.bridge, pending.epoch)?;
        Ok((pending, share))
    }

    fn request_set(&self, share: &access::Share) -> Option<McpSetGrant> {
        let scope = &share.view.scope;
        self.access_sets(&share.view.client_id)
            .into_iter()
            .find(|set| {
                set.grant_ids.contains(&share.view.id)
                    && set.server.workspace_id == scope.workspace_id
                    && set.server.session_id == scope.session_id
                    && set.server.connection_id == scope.connection_id
                    && set.server.connection_revision == scope.connection_revision
            })
    }

    fn downgrade_automatic(&mut self, pending: &Arc<Pending>, share: &access::Share) -> Result<()> {
        self.requests.entry(pending)?;
        let mut manual = (**pending).clone();
        manual.view.request.automatic = false;
        manual.view.digest =
            review_digest(&manual.view, &manual.content, &manual.bridge, &share.view)?;
        self.store.scoped(
            &manual.audit,
            "Assistant request needs a desktop decision to open its database",
            0,
        )?;
        let entry = self
            .requests
            .pending
            .get_mut(&manual.view.request.id)
            .ok_or(CHANGED)?;
        entry.pending = Arc::new(manual);
        entry.reviewed = false;
        Ok(())
    }

    fn handoff_share(
        &self,
        id: &str,
        digest: &str,
        clock: &Clock,
        now: Now,
    ) -> Result<(access::Share, Audit)> {
        let (receipt, handoff) = self.requests.approved_handoff(id, digest, clock, now)?;
        let audit = &receipt.audit;
        let share = self.share(&receipt.bridge, &audit.grant)?;
        self.check_activity(&receipt.bridge, handoff.epoch)?;
        if share.view.client_id != audit.client
            || share.view.scope.connection_id != audit.profile
            || share.view.scope.connection_revision != audit.revision
            || share.remaining(clock, now) == 0
            || audit
                .tool
                .is_none_or(|tool| !share.view.operations.iter().any(|name| name == tool))
            || self.request_set(&share).map(|set| set.id) != handoff.set
        {
            return Err(CHANGED.into());
        }
        Ok((share, audit.clone()))
    }
}

fn pending_status(request: &Pending) -> &'static str {
    if request.view.request.automatic {
        "queued_automatic"
    } else {
        "awaiting_review"
    }
}

fn open_destination_exists(
    workspaces: &Workspaces,
    share: &access::Share,
    set: Option<&McpSetGrant>,
) -> bool {
    let Some(set) = set.filter(|set| set.server.database != share.binding.database) else {
        // A one-database share or a grant for the anchor's own database already
        // has its workspace. Its ordinary session check still applies at handoff.
        return true;
    };
    let Ok(profile) = uuid::Uuid::parse_str(&set.server.connection_id) else {
        return false;
    };
    let owner = (profile, set.server.connection_revision);
    let Some(root) = workspaces.get(share.binding.workspace) else {
        return false;
    };
    workspaces
        .entries_for(root.owner())
        .iter()
        .any(|workspace| {
            !workspace.is_closing()
                && workspace.is_database_child_of(root.key(), owner, &share.binding.database)
                && workspace.holds_saved_revision(owner)
        })
}

fn forward_status(id: &str, status: &'static str, send: &mut SendResponse<'_>) -> Result<()> {
    let response = json!({"requestId":id, "status":status}).to_string();
    if send(&response) {
        Ok(())
    } else {
        Err("The bridge did not accept the assistant request status.".into())
    }
}

fn review_digest(
    review: &McpRequestReview,
    content: &Content,
    bridge: &str,
    grant: &McpAccessGrant,
) -> Result<String> {
    let bytes = serde_json::to_vec(&(&review.request, &review.scope, content, bridge, grant))
        .map_err(|_| INVALID)?;
    Ok(format!("{:x}", Sha256::digest(&bytes)))
}

#[allow(clippy::too_many_arguments)]
fn new_request(
    clients: &McpClients,
    now: Now,
    bridge: &str,
    share: &access::Share,
    tool: AssistantTool,
    content: Content,
    automatic: bool,
    epoch: u64,
) -> Result<Arc<Pending>> {
    let remaining = share
        .remaining(&clients.clock, now)
        .min(REVIEW_LIFE.as_millis() as u64);
    if remaining == 0 {
        return Err(CHANGED.into());
    }
    let deadline = clients
        .clock
        .deadline(now, Duration::from_millis(remaining));
    let scope = share.view.scope.clone();
    let request = McpAssistantRequest {
        id: new_id(),
        client_id: share.view.client_id.clone(),
        grant_id: share.view.id.clone(),
        operation: tool.name().into(),
        preflight: false,
        automatic,
        connection_name: scope.connection_name.clone(),
        database: scope.database.clone(),
        expires_at: deadline.expires()?,
    };
    let audit = Audit {
        client: request.client_id.clone(),
        grant: request.grant_id.clone(),
        profile: scope.connection_id.clone(),
        revision: scope.connection_revision,
        operation: Some(request.id.clone()),
        tool: Some(tool.name()),
    };
    let mut view = McpRequestReview {
        request,
        scope,
        object: content.object.clone(),
        sql: content.sql.clone(),
        reason: content.reason.clone(),
        digest: String::new(),
    };
    view.digest = review_digest(&view, &content, bridge, &share.view)?;
    Ok(Arc::new(Pending {
        view,
        content,
        tool,
        bridge: bridge.into(),
        deadline,
        audit,
        epoch,
    }))
}

pub(super) async fn dispatch<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    tool: AssistantTool,
    send: &mut SendResponse<'_>,
) -> std::result::Result<(), Denial> {
    let clients = app.state::<McpClients>();
    let workspaces = app.state::<Workspaces>();
    let grant_id = tool.connection().ok_or_else(denied)?.to_owned();
    let (share, epoch, set) = clients
        .access(|registry, _| {
            let epoch = registry.activity_epoch(session)?;
            let share = registry.share(session, &grant_id)?;
            if !share.view.operations.iter().any(|op| op == tool.name())
                || policy::mode(&share.view.options, tool.name())
                    == datastratum_core::McpPermission::Block
            {
                return Err(INVALID.into());
            }
            let set = registry.request_set(&share);
            Ok((share, epoch, set))
        })
        .map_err(|error| {
            if error == policy::PAUSED {
                Denial::new("client_paused")
            } else {
                denied()
            }
        })?;
    let destination_open = open_destination_exists(&workspaces, &share, set.as_ref());
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| Denial::new("request_in_progress"))?;
    let content =
        tokio::time::timeout(METADATA_LIMIT, content::prepare(&workspaces, &share, &tool))
            .await
            .map_err(|_| Denial::new("metadata_unavailable"))?
            .map_err(|_| denied())?;
    share
        .binding
        .with_authority(&workspaces, || {
            clients.access(|registry, now| {
                registry.check_activity(session, epoch)?;
                let confirmed = registry.share(session, &grant_id)?;
                if confirmed.view.scope.session_id != share.view.scope.session_id
                    || !confirmed.view.operations.iter().any(|op| op == tool.name())
                {
                    return Err(CHANGED.into());
                }
                let automatic = destination_open
                    && registry.automatic_request(session, &confirmed, tool.name());
                if let Some(existing) = registry.requests.pending.values().find(|entry| {
                    let request = &entry.pending;
                    request.bridge == session
                        && request.view.request.grant_id == grant_id
                        && request.tool.name() == tool.name()
                        && request.content == content
                        && request.view.request.automatic == automatic
                }) {
                    let existing = &existing.pending;
                    if clients
                        .clock
                        .remaining(&existing.deadline, clients.clock.now()?)
                        == 0
                    {
                        return Err(CHANGED.into());
                    }
                    return forward_status(
                        &existing.view.request.id,
                        pending_status(existing),
                        send,
                    );
                }
                let pending = new_request(
                    &clients, now, session, &confirmed, tool, content, automatic, epoch,
                )?;
                registry.requests.enqueue(pending.clone())?;
                let id = &pending.view.request.id;
                let publish = (|| {
                    registry.store.scoped(
                        &pending.audit,
                        if automatic {
                            "Assistant request queued for authorized desktop handoff"
                        } else {
                            "Assistant request queued for desktop review"
                        },
                        0,
                    )?;
                    if clients
                        .clock
                        .remaining(&pending.deadline, clients.clock.now()?)
                        == 0
                    {
                        return Err(CHANGED.into());
                    }
                    forward_status(id, pending_status(&pending), send)
                })();
                if publish.is_err() {
                    registry.requests.pending.remove(id);
                    registry.receipt_warning |= registry
                        .store
                        .scoped(&pending.audit, "Assistant request handoff withheld", 0)
                        .is_err();
                }
                publish
            })
        })
        .await
        .map_err(|_| denied())
}
