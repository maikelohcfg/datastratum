//! A remembered approval is a recipe for issuing fresh session-bound grants.
//! Only a key that proved possession in the native handshake can reuse a recipe.
//! The renderer never supplies keys, a new target or a substitute login.
use super::*;
use crate::{
    workbench::ai_catalog::CatalogBinding, workbench_windows::WindowOwner, workspaces::Workspaces,
};
use datastratum_core::{
    McpAccessOptions, McpPermission, McpPersistentAccess, McpSetMode, RestrictedIdentity,
};
use tauri::{AppHandle, Manager, Runtime};

pub(super) const DORMANT: &str = "This overlaps remembered access. Restore and edit it, or revoke it in Manage before granting new access.";
pub(super) const REVIEW: &str =
    "This approval no longer matches the connection, account or assistant. Review access again.";
const UNVERIFIED: &str =
    "This assistant has no unique verified client key. Choose No time limit for this session.";
const OPEN: &str =
    "Open the original saved connection in its workbench window, then try restoring access again.";

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    pub owner: String,
    pub profile: String,
    pub revision: u32,
    pub name: String,
    pub database: String,
    pub engine: String,
    pub environment: String,
    pub role: String,
    pub origin: [u8; 32],
}

impl Target {
    pub(super) fn matches(&self, binding: &CatalogBinding) -> Result<bool> {
        let mut captured = Self::capture(binding)?;
        // Only restore() chooses the window. All other identity fields must match.
        captured.owner.clone_from(&self.owner);
        Ok(*self == captured)
    }
    pub(super) fn capture(binding: &CatalogBinding) -> Result<Self> {
        let (owner, origin) = binding.remembered_origin()?;
        Ok(Self {
            owner: owner.to_owned(),
            profile: binding.connection_id.clone(),
            revision: binding.revision,
            name: binding.name.clone(),
            database: binding.database.clone(),
            engine: binding.engine.clone(),
            environment: binding.environment.clone(),
            role: binding.role.clone(),
            origin,
        })
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct SqlApproval {
    pub id: String,
    pub identity: RestrictedIdentity,
    pub failures: u32,
    pub suspended: bool,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Member {
    pub id: String,
    pub target: Target,
    pub options: McpAccessOptions,
    pub operations: Vec<String>,
    pub sql: Option<SqlApproval>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    pub mode: McpSetMode,
    pub defaults: McpAccessOptions,
    pub operations: Vec<String>,
    pub excluded: Vec<String>,
    pub future_login: Option<RestrictedIdentity>,
    pub future_sql_disabled: bool,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Registration {
    pub id: String,
    pub key: String,
    pub client: String,
    pub paused: bool,
    pub target: Target,
    pub policy: Option<Policy>,
    pub members: Vec<Member>,
}

impl Registration {
    fn audit(&self) -> Audit {
        Audit {
            client: self.client.clone(),
            grant: self.id.clone(),
            profile: self.target.profile.clone(),
            revision: self.target.revision,
            operation: None,
            tool: None,
        }
    }
    fn validate(&self) -> Result<()> {
        if self.key.is_empty()
            || self.key.len() > 256
            || !datastratum_mcp_bridge::strong_key(&self.key)
            || Uuid::parse_str(&self.id).is_err()
            || Uuid::parse_str(&self.client).is_err()
            || Uuid::parse_str(&self.target.profile).is_err()
            || self.target.engine == "sqlite"
            || self.members.len() > 256
            || self.members.iter().any(|member| {
                !member.options.minutes.persistent()
                    || member.target.profile != self.target.profile
                    || member.target.revision != self.target.revision
                    || member.target.owner != self.target.owner
                    || member.target.environment != self.target.environment
                    || member.target.engine != self.target.engine
                    || member.options.capabilities.iter().any(|c| c == "sql")
                        != member.sql.is_some()
            })
        {
            return Err(REVIEW.into());
        }
        if let Some(policy) = &self.policy {
            if !policy.defaults.minutes.persistent()
                || self.members.is_empty() && policy.mode != McpSetMode::Future
                || self.members.iter().any(|member| {
                    member.sql.is_some() && policy.excluded.contains(&member.target.database)
                })
            {
                return Err(REVIEW.into());
            }
        } else if self.members.len() != 1
            || self.members[0].target != self.target
            || self.members[0].id != self.id
        {
            return Err(REVIEW.into());
        }
        Ok(())
    }

    // Return false when the last permission was removed. A revoked set member
    // stays excluded, even for a policy that admits future databases.
    fn narrow(&mut self, id: &str) -> bool {
        if self.id == id {
            return false;
        }
        if let Some(member) = self
            .members
            .iter_mut()
            .find(|member| member.sql.as_ref().is_some_and(|sql| sql.id == id))
        {
            if let Some(policy) = &mut self.policy {
                let name = &member.target.database;
                if let Err(i) = policy.excluded.binary_search(name) {
                    policy.excluded.insert(i, name.clone());
                }
            }
            member.sql = None;
            member.options.automatic_release = false;
            member
                .options
                .capabilities
                .retain(|capability| capability != "sql");
            if let Some(p) = &mut member.options.permissions {
                p.sql = McpPermission::Block;
                p.explain = McpPermission::Block;
            }
            member.operations.retain(|op| {
                !matches!(
                    op.as_str(),
                    "execute_read_query" | "explain_query" | "get_query_result"
                )
            });
        }
        let Some(policy) = &mut self.policy else {
            return self
                .members
                .iter()
                .any(|member| !member.options.capabilities.is_empty());
        };
        self.members.retain(|member| {
            if member.id != id && !member.options.capabilities.is_empty() {
                return true;
            }
            let name = &member.target.database;
            if let Err(i) = policy.excluded.binary_search(name) {
                policy.excluded.insert(i, name.clone());
            }
            false
        });
        !self.members.is_empty() || policy.mode == McpSetMode::Future
    }
}

/// A stored key that is weak or non-canonical never resumes: its approval is
/// withdrawn with an audit event, so the client must pair and be reviewed again.
pub(super) const WEAK_KEY: &str = "Saved approval withdrawn: the client key failed verification";

pub(super) fn load(
    store: &mut Store,
    clients: &mut HashMap<String, Client>,
) -> Result<HashMap<String, Arc<Registration>>> {
    let mut remembered = HashMap::new();
    let (items, weak): (Vec<_>, Vec<_>) = store
        .registrations()?
        .into_iter()
        .partition(|item| datastratum_mcp_bridge::strong_key(&item.key));
    if !weak.is_empty() {
        let ids: Vec<_> = weak.iter().map(|item| item.id.as_str()).collect();
        let events: Vec<_> = weak
            .iter()
            .map(|item| (item.audit(), WEAK_KEY, 0))
            .collect();
        store.commit_registrations(&ids, &[], &events)?;
    }
    for item in items {
        item.validate()?;
        if clients
            .iter()
            .any(|(id, c)| id != &item.client && c.key.as_ref() == Some(&item.key))
        {
            return Err(store::PRIVATE.into());
        }
        let client = clients
            .entry(item.client.clone())
            .or_insert_with(|| Client {
                view: McpClient {
                    id: item.client.clone(),
                    label: "Registered client".into(),
                    key_fingerprint: String::new(),
                    client_key_fingerprint: Some(fingerprint(&item.key)),
                    connected: false,
                    status: "disconnected".into(),
                    grant: None,
                    signed_in: None,
                    comparison: None,
                    row_read: None,
                    query: None,
                    change: None,
                },
                key: Some(item.key.clone()),
                grant: None,
                binding: None,
                review: None,
                reviewing: None,
                family: None,
            });
        if client.key.as_ref() != Some(&item.key) || clients.len() > MAX_CLIENTS {
            return Err(store::PRIVATE.into());
        }
        remembered.insert(item.id.clone(), Arc::new(item));
    }
    Ok(remembered)
}

impl Registry {
    pub(super) fn remembers(&self, client: &str) -> bool {
        self.remembered.values().any(|item| item.client == client)
    }
    pub(super) fn verified_client_key(&self, client: &str, session: &str) -> Result<String> {
        if self.comparison_session(client)? != session {
            return Err(UNPAIRED.into());
        }
        let key = self
            .clients
            .get(client)
            .and_then(|c| c.key.as_ref())
            .filter(|key| !key.is_empty())
            .ok_or(UNVERIFIED)?;
        if self.clients.iter().any(|(id, c)| {
            id != client
                && c.key.as_ref() == Some(key)
                && (c.view.connected
                    || self.remembers(id)
                    || c.grant.as_ref().is_some_and(|g| g.view.reconnect))
        }) {
            return Err(UNVERIFIED.into());
        }
        Ok(key.clone())
    }

    pub(super) fn persistent_views(&self) -> Vec<McpPersistentAccess> {
        let mut views: Vec<_> = self
            .remembered
            .values()
            .map(|item| McpPersistentAccess {
                id: item.id.clone(),
                client_id: item.client.clone(),
                connection_name: item.target.name.clone(),
                engine: item.target.engine.clone(),
                environment: item.target.environment.clone(),
                database: item.policy.is_none().then(|| item.target.database.clone()),
                databases: item
                    .members
                    .iter()
                    .map(|m| m.target.database.clone())
                    .collect(),
                future: item
                    .policy
                    .as_ref()
                    .is_some_and(|p| p.mode == McpSetMode::Future),
                active: self.live_registration(item),
                paused: item.paused,
            })
            .collect();
        views.sort_by(|a, b| a.id.cmp(&b.id));
        views
    }

    fn replace_registrations(
        &mut self,
        remove: &[&str],
        add: Vec<Registration>,
        events: &[(Audit, &'static str, usize)],
    ) -> Result<()> {
        for item in &add {
            item.validate()?;
        }
        self.store.commit_registrations(remove, &add, events)?;
        for id in remove {
            self.remembered.remove(*id);
        }
        for item in add {
            self.remembered.insert(item.id.clone(), Arc::new(item));
        }
        Ok(())
    }
    pub(super) fn commit_remembered(
        &mut self,
        replacing: Option<&str>,
        add: Option<Registration>,
        events: &[(Audit, &'static str, usize)],
    ) -> Result<()> {
        let remove = replacing.filter(|id| self.remembered.contains_key(*id));
        self.replace_registrations(remove.as_slice(), add.into_iter().collect(), events)
    }
    pub(super) fn forget_client(&mut self, client: &str) -> Result<()> {
        let items: Vec<_> = self
            .remembered
            .values()
            .filter(|a| a.client == client)
            .cloned()
            .collect();
        if items.is_empty() {
            return Ok(());
        }
        let remove: Vec<_> = items.iter().map(|item| item.id.as_str()).collect();
        let events: Vec<_> = items
            .iter()
            .map(|item| (item.audit(), "Remembered access revoked", 0))
            .collect();
        self.replace_registrations(&remove, Vec::new(), &events)
    }
    pub(super) fn forget_persistent(&mut self, id: &str) -> Result<()> {
        let Some(mut item) = self
            .remembered
            .values()
            .find(|item| {
                item.id == id
                    || item.members.iter().any(|member| {
                        member.id == id || member.sql.as_ref().is_some_and(|sql| sql.id == id)
                    })
            })
            .map(|item| (**item).clone())
        else {
            return Ok(());
        };
        let name = item.id.clone();
        let event = (item.audit(), "Remembered access revoked or narrowed", 0);
        let keep = item.narrow(id);
        self.commit_remembered(Some(&name), keep.then_some(item), &[event])
    }
    pub(super) fn remember_pause(&mut self, client: &str, paused: bool) -> Result<()> {
        let items: Vec<_> = self
            .remembered
            .values()
            .filter(|item| item.client == client)
            .map(|item| Registration {
                paused,
                ..(**item).clone()
            })
            .collect();
        if items.is_empty() {
            return Ok(());
        }
        let ids: Vec<_> = items.iter().map(|item| item.id.clone()).collect();
        self.replace_registrations(
            &ids.iter().map(String::as_str).collect::<Vec<_>>(),
            items,
            &[],
        )
    }
    pub(super) fn persistently_paused(&self, client: &str) -> bool {
        self.remembered
            .values()
            .any(|item| item.client == client && item.paused)
    }
    pub(super) fn remember_sql_failures(
        &mut self,
        id: &str,
        failures: u32,
        suspended: bool,
        events: &[(Audit, &'static str, usize)],
    ) -> Result<()> {
        let Some(item) = self.remembered.values().find(|item| {
            item.members
                .iter()
                .any(|member| member.sql.as_ref().is_some_and(|sql| sql.id == id))
        }) else {
            return self.store.scoped_batch(events);
        };
        let mut item = (**item).clone();
        let sql = item
            .members
            .iter_mut()
            .filter_map(|m| m.sql.as_mut())
            .find(|sql| sql.id == id)
            .ok_or(REVIEW)?;
        sql.failures = failures;
        sql.suspended = suspended;
        let name = item.id.clone();
        self.commit_remembered(Some(&name), Some(item), events)
    }

    // All metadata work runs without the authority lock. The Arc comparison
    // invalidates an in-flight restore on any pause, revoke or policy edit.
    pub(super) fn check_restore(&self, item: &Arc<Registration>, session: &str) -> Result<()> {
        if !self.pending_forget.is_empty()
            || !self
                .remembered
                .get(&item.id)
                .is_some_and(|live| Arc::ptr_eq(live, item))
            || self.live_registration(item)
            || self.verified_client_key(&item.client, session)? != item.key
        {
            return Err(REVIEW.into());
        }
        if item.target.environment == "production"
            && (item.members.iter().any(|m| m.sql.is_some())
                || item.policy.as_ref().is_some_and(|p| {
                    p.mode == McpSetMode::Future
                        && p.future_login.is_some()
                        && !p.future_sql_disabled
                }))
            && !self.production_enabled(
                Uuid::parse_str(&item.target.profile).map_err(|_| REVIEW)?,
                item.target.revision,
            )
        {
            return Err(
                "Enable SQL access for this production connection before restoring the approval."
                    .into(),
            );
        }
        if self.client_paused(&item.client) {
            return Err(policy::PAUSED.into());
        }
        Ok(())
    }
}

#[tauri::command]
pub(crate) fn mcp_access_forget(
    clients: tauri::State<'_, McpClients>,
    _owner: WindowOwner,
    client_id: String,
    id: String,
) -> Result<()> {
    clients.access(|r, _| {
        let item = r
            .remembered
            .get(&id)
            .filter(|item| item.client == client_id)
            .ok_or(REVIEW)?;
        if r.live_registration(item) {
            return Err("This approval is active. Revoke its current grant instead.".into());
        }
        r.forget_on_retirement(&id, "revoked")
    })
}

#[tauri::command]
pub(crate) async fn mcp_access_restore<R: Runtime>(
    app: AppHandle<R>,
    owner: WindowOwner,
    client_id: String,
    id: String,
) -> Result<()> {
    let (item, session) = app.state::<McpClients>().access(|r, _| {
        let item = r
            .remembered
            .get(&id)
            .filter(|i| i.client == client_id)
            .ok_or(REVIEW)?;
        Ok((item.clone(), r.comparison_session(&client_id)?))
    })?;
    restore(&app, &session, item, Some(owner.label())).await
}

// The desktop only rebinds to a connection the operator already opened. Leave
// other approvals dormant and avoid exposing profile names on the wire.
pub(super) async fn restore_session<R: Runtime>(app: &AppHandle<R>, session: &str) {
    let clients = app.state::<McpClients>();
    let Ok(mut items) = clients.access(|r, _| {
        let client = r.access_client(session).ok_or(UNPAIRED)?;
        Ok(r.remembered
            .values()
            .filter(|item| item.client == client && !item.paused && !r.live_registration(item))
            .cloned()
            .collect::<Vec<_>>())
    }) else {
        return;
    };
    if items.is_empty() {
        return;
    }
    // Coalesce discovery requests for the same authenticated session. A slow
    // set can finish after discovery returns without starving other approvals.
    let mut completion = {
        let Ok(mut pending) = clients.restoring.lock() else {
            return;
        };
        pending.retain(|_, done| done.has_changed().is_ok());
        pending
            .entry(session.to_string())
            .or_insert_with(|| {
                let (finished, done) = tokio::sync::watch::channel(());
                let app = app.clone();
                let session = session.to_owned();
                items.sort_by_key(|item| item.members.len());
                tokio::spawn(async move {
                    let mut scans = tokio::task::JoinSet::new();
                    for item in items {
                        if scans.len() == 2 {
                            scans.join_next().await;
                        }
                        let app = app.clone();
                        let session = session.clone();
                        scans.spawn(async move {
                            let _ = tokio::time::timeout(
                                Duration::from_secs(110),
                                restore(&app, &session, item, None),
                            )
                            .await;
                        });
                    }
                    while scans.join_next().await.is_some() {}
                    drop(finished);
                });
                done
            })
            .clone()
    };
    let _ = tokio::time::timeout(Duration::from_secs(8), completion.changed()).await;
}

async fn restore<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    item: Arc<Registration>,
    requested_window: Option<&str>,
) -> Result<()> {
    let clients = app.state::<McpClients>();
    clients.access(|r, _| r.check_restore(&item, session))?;
    let workspaces = app.state::<Workspaces>();
    let target = &item.target;
    let server = item.policy.is_some();
    // Never route automatic navigation to a different window. When a secondary
    // window no longer exists, a desktop operator may choose Restore in a new one.
    let owner = requested_window.unwrap_or(&target.owner);
    if owner != target.owner && workspaces.is_window(&target.owner) {
        return Err("Restore this approval in the original workbench window.".into());
    }
    let mut found = None;
    for workspace in workspaces.entries_for(owner) {
        if workspace.is_closing() || server && workspace.is_database_target() {
            continue;
        }
        let Some(db_session) = workspace.matching_session(
            &target.profile,
            target.revision,
            (!server).then_some(target.database.as_str()),
        ) else {
            continue;
        };
        let binding = if server {
            crate::workbench::ai_catalog::bind_server(
                &workspaces,
                owner,
                workspace.key(),
                &db_session,
            )
            .await
        } else {
            crate::workbench::ai_catalog::bind(&workspaces, owner, workspace.key(), &db_session)
                .await
        };
        let Ok(mut binding) = binding else {
            continue;
        };
        if !server && binding.database != target.database {
            continue;
        }
        binding.require_established_login();
        if !server {
            binding.observe_origin(&workspaces).await?;
        }
        if !target.matches(&binding)? {
            continue;
        }
        if found.replace(binding).is_some() {
            return Err("More than one database session matches this approval. Keep one open and try again.".into());
        }
    }
    let binding = found.ok_or(OPEN)?;
    clients.access(|r, _| r.check_restore(&item, session))?;
    if server {
        Registry::restore_set(app, session, &item, binding).await
    } else {
        Registry::restore_single(app, session, &item, binding).await
    }
}

impl Registry {
    pub(super) fn forget_production_sql(&mut self, owner: Uuid, revision: u32) -> Result<()> {
        let profile = owner.to_string();
        let mut ids = Vec::new();
        let mut events = Vec::new();
        let mut next = Vec::new();
        for item in self.remembered.values().filter(|item| {
            item.target.profile == profile
                && item.target.revision == revision
                && item.target.environment == "production"
        }) {
            let mut updated = (**item).clone();
            let mut changed = false;
            if let Some(policy) = &mut updated.policy
                && policy.mode == McpSetMode::Future
                && policy.future_login.is_some()
            {
                policy.future_sql_disabled = true;
                changed = true;
            }
            let mut keep = true;
            for sql in item.members.iter().filter_map(|member| member.sql.as_ref()) {
                keep = updated.narrow(&sql.id);
                changed = true;
            }
            if changed {
                ids.push(item.id.clone());
                events.push((
                    item.audit(),
                    "Production SQL removed from remembered approval",
                    0,
                ));
                if keep {
                    next.push(updated);
                }
            }
        }
        if !ids.is_empty() {
            self.pending_production.insert((owner, revision));
            self.replace_registrations(
                &ids.iter().map(String::as_str).collect::<Vec<_>>(),
                next,
                &events,
            )?;
        }
        self.pending_production.remove(&(owner, revision));
        Ok(())
    }
}

impl Registry {
    /// Never let a narrower timed grant fall back to unobserved broader access.
    pub(super) fn check_dormant(
        &self,
        client: &str,
        profile: &str,
        database: &str,
        system: Option<bool>,
        restoring: Option<&str>,
    ) -> Result<()> {
        for item in self.remembered.values().filter(|item| {
            item.client == client
                && item.target.profile == profile
                && Some(item.id.as_str()) != restoring
                && !self.live_registration(item)
        }) {
            if item.members.iter().any(|m| m.target.database == database)
                || item.policy.as_ref().is_some_and(|p| {
                    p.mode == McpSetMode::Future
                        && !p.excluded.iter().any(|name| name == database)
                        && !system.unwrap_or_else(|| {
                            crate::workbench::ai_catalog::is_system_database(
                                &item.target.engine,
                                database,
                            )
                        })
                })
            {
                return Err(DORMANT.into());
            }
        }
        Ok(())
    }
}
