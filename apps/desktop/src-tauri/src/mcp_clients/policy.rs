//! Permission modes and process-local controls for a paired assistant.
use super::{Registry, Result, UNPAIRED};
use datastratum_core::{McpAccessOptions, McpPermission};
use std::collections::HashMap;

pub(super) const PAUSED: &str = "This assistant is paused in DataStratum.";
pub(super) const POLICY_CHANGED: &str =
    "The assistant’s access changed before the operation could finish.";

#[derive(Default)]
pub(super) struct State {
    clients: HashMap<String, ClientActivity>,
}

#[derive(Default)]
struct ClientActivity {
    paused: bool,
    epoch: u64,
    queries: u32,
}

pub(super) fn mode(options: &McpAccessOptions, operation: &str) -> McpPermission {
    use McpPermission::{Allow, Ask};
    let explicit = options.permissions.as_ref();
    match operation {
        "execute_read_query" => explicit.map_or(Allow, |p| p.sql),
        "explain_query" => explicit.map_or(Allow, |p| p.explain),
        "get_index_usage" | "get_table_health" | "get_active_queries" | "get_lock_waits" => {
            explicit.map_or(Allow, |p| p.monitoring)
        }
        "open_table" | "open_diagram" | "open_in_editor" => explicit.map_or(Ask, |p| p.navigate),
        "propose_index" | "propose_migration" | "propose_data_changes" => {
            explicit.map_or(Ask, |p| p.propose)
        }
        _ => explicit.map_or(Allow, |p| p.schema),
    }
}

pub(super) fn consistent(options: &McpAccessOptions) -> bool {
    use McpPermission::Block;
    let Some(p) = &options.permissions else {
        return true;
    };
    let expected = [
        ("schema", p.schema != Block),
        ("sql", p.sql != Block || p.explain != Block),
        ("monitoring", p.monitoring != Block),
        ("navigate", p.navigate != Block),
        ("propose", p.propose != Block),
    ];
    expected.into_iter().all(|(name, enabled)| {
        options
            .capabilities
            .iter()
            .any(|capability| capability == name)
            == enabled
    })
}

impl Registry {
    pub(super) fn client_paused(&self, id: &str) -> bool {
        self.policy
            .clients
            .get(id)
            .map_or_else(|| self.persistently_paused(id), |client| client.paused)
    }

    pub(super) fn query_count(&self, id: &str) -> u32 {
        self.policy
            .clients
            .get(id)
            .map_or(0, |client| client.queries)
    }

    pub(super) fn count_query(&mut self, id: &str) {
        let activity = self.policy.clients.entry(id.into()).or_default();
        activity.queries = activity.queries.saturating_add(1);
    }

    pub(super) fn activity_epoch(&self, session: &str) -> Result<u64> {
        let client = self.access_client(session).ok_or(UNPAIRED)?;
        if self.client_paused(client) {
            return Err(PAUSED.into());
        }
        Ok(self
            .policy
            .clients
            .get(client)
            .map_or(0, |state| state.epoch))
    }

    pub(super) fn check_activity(&self, session: &str, expected: u64) -> Result<()> {
        if self.activity_epoch(session)? != expected {
            return Err(POLICY_CHANGED.into());
        }
        Ok(())
    }

    pub(super) fn prune_client_activity(&mut self) {
        self.policy
            .clients
            .retain(|id, _| self.clients.contains_key(id));
    }

    pub(super) fn set_pause(&mut self, id: &str, paused: bool) -> Result<()> {
        let sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|(session, client)| {
                client.as_str() == id && self.access_client(session).is_some()
            })
            .map(|(session, _)| session.clone())
            .collect();
        // A remembered client can be paused or resumed while disconnected, so
        // the operator can stop "until revoked" access without revoking it.
        if sessions.is_empty() && !self.remembers(id) {
            return Err(UNPAIRED.into());
        }
        if self.client_paused(id) == paused {
            return Ok(());
        }
        let event = if paused {
            "Assistant paused"
        } else {
            "Assistant resumed"
        };
        // An audit failure never restores live authority. Resuming requires
        // successful journaling before the client can use an existing grant.
        if !paused {
            self.store.event(id, event, 0)?;
            self.remember_pause(id, false)?;
        }
        let activity = self.policy.clients.entry(id.to_owned()).or_default();
        activity.epoch = activity.epoch.saturating_add(1);
        activity.paused = paused;
        if paused {
            for session in sessions {
                self.pause_requests(&session);
                self.pause_sql(&session);
                self.pause_comparison(&session);
                self.pause_query(&session);
                self.pause_change(&session);
                if let Some(held) = self.held.remove(&session) {
                    self.receipt_warning |= self
                        .store
                        .scoped(&held.audit, "Metadata withheld on assistant pause", 0)
                        .is_err();
                }
            }
            self.pending_pause.insert(id.to_owned());
            self.remember_pause(id, true)?;
            self.pending_pause.remove(id);
            self.store.event(id, event, 0)?;
        }
        Ok(())
    }
}

#[tauri::command]
pub(crate) fn mcp_client_pause(
    clients: tauri::State<'_, super::McpClients>,
    _caller: crate::workbench_windows::WindowOwner,
    client_id: String,
    paused: bool,
) -> Result<()> {
    clients.access(|r, _| r.set_pause(&client_id, paused))
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_core::{
        McpPermission::{Allow, Ask, Block},
        McpPermissions, RestrictedReadCaps,
    };

    #[test]
    fn exact_modes_keep_explain_and_execution_separate_and_legacy_behavior_stable() {
        let mut options = McpAccessOptions {
            capabilities: vec!["sql".into(), "navigate".into()],
            permissions: None,
            objects: None,
            minutes: 15.into(),
            caps: RestrictedReadCaps::default(),
            automatic_release: false,
        };
        assert_eq!(mode(&options, "open_in_editor"), Ask);
        assert_eq!(mode(&options, "execute_read_query"), Allow);
        options.permissions = Some(McpPermissions {
            schema: Block,
            sql: Ask,
            explain: Block,
            monitoring: Block,
            navigate: Allow,
            propose: Block,
        });
        assert!(consistent(&options));
        assert_eq!(mode(&options, "execute_read_query"), Ask);
        assert_eq!(mode(&options, "explain_query"), Block);
        assert_eq!(mode(&options, "open_in_editor"), Allow);
        assert_eq!(mode(&options, "propose_index"), Block);
        options.capabilities.push("schema".into());
        assert!(!consistent(&options));
    }
}
