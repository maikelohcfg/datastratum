//! One lightweight, window-level poll. The renderer asks for statement payloads
//! and draft text separately, when the operator opens the corresponding review.
use super::*;
use crate::workbench_windows::WindowOwner;
use datastratum_core::{McpAssistantSummary, McpInbox};

impl Registry {
    pub(super) fn inbox(&self, window: &str) -> McpInbox {
        let mut pending = self.pairs.len() as u32;
        let mut clients = Vec::new();
        for (id, client) in &self.clients {
            if !client.view.connected || !matches!(client.view.status.as_str(), "paired" | "active")
            {
                continue;
            }
            let (sql, pending_sql) = self.sql_summary(id);
            let verification = self.comparison_session(id).ok().and_then(|session| {
                let (_, key) = self.peers.get(&session)?;
                Some((
                    key.clone(),
                    self.context_receipts
                        .get(&session)
                        .copied()
                        .unwrap_or_default(),
                ))
            });
            let mut summary = McpAssistantSummary {
                client_id: id.clone(),
                client_label: client.view.label.clone(),
                paused: self.client_paused(id),
                query_count: self.query_count(id),
                session_allowances: self.session_allowances(id),
                context_requests: verification.as_ref().map_or(0, |(_, count)| *count),
                verification_key: verification.map(|(key, _)| key),
                catalog: None,
                access: Vec::new(),
                sets: self.access_sets(id),
                sql,
                pending_sql,
                requests: Vec::new(),
            };
            for (session, _) in self.sessions.iter().filter(|(_, owner)| *owner == id) {
                if let Some(grant) = self.catalogs.get(session).and_then(catalog::Slot::view) {
                    summary.catalog = Some(grant);
                }
                // Revocation is app-wide. Navigation and editors, however, can
                // only open in the window that owns the original workspace.
                let shares = self.shares(session);
                summary
                    .requests
                    .extend(
                        self.pending_requests(session)
                            .into_iter()
                            .filter(|request| {
                                shares.iter().any(|share| {
                                    share.view.id == request.grant_id
                                        && share.binding.belongs_to(window)
                                })
                            }),
                    );
                summary.access.extend(shares.into_iter().map(|s| s.view));
            }
            summary.access.sort_by(|a, b| a.id.cmp(&b.id));
            summary
                .requests
                .sort_by(|a, b| a.expires_at.cmp(&b.expires_at).then(a.id.cmp(&b.id)));
            pending += summary.pending_sql
                + summary
                    .requests
                    .iter()
                    .filter(|request| !request.automatic)
                    .count() as u32
                + u32::from(self.change_awaits_review(id));
            clients.push(summary);
        }
        clients.sort_by(|a, b| a.client_id.cmp(&b.client_id));
        McpInbox {
            paired: clients.len() as u32,
            pending,
            clients,
            pairing: Vec::new(),
            pairing_ended: Vec::new(),
        }
    }
    /// Count only a successful context handoff to this exact paired socket.
    pub(super) fn record_context(&mut self, session: &str) {
        let count = self.context_receipts.entry(session.to_owned()).or_default();
        *count = count.saturating_add(1);
    }
}

#[tauri::command]
pub(crate) fn mcp_inbox(
    state: tauri::State<'_, McpClients>,
    caller: WindowOwner,
) -> Result<McpInbox> {
    state.access(|r, now| {
        let mut inbox = r.inbox(caller.label());
        inbox.pairing = r.pending_views(&state.clock, now);
        inbox.pairing_ended = r.ended_pairs();
        Ok(inbox)
    })
}
