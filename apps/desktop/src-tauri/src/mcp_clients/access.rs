//! Exact, expiring database shares owned by one authenticated bridge session.
pub(super) mod commands;
pub(super) mod dispatch;
mod reconnect;
pub(super) mod sets;
#[cfg(test)]
mod tests;

use super::{Audit, Clock, Deadline, Now, Registry, Result, UNPAIRED, new_id, sql};
use crate::workbench::ai_catalog::CatalogBinding;
use datastratum_core::{
    McpAccessGrant, McpAccessObject, McpAccessOptions, McpAccessReview, McpAccessScope,
    McpGrantDuration,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CHANGED: &str = "The client or selected database changed. Review database access again.";
const REVIEW_LIFE: Duration = Duration::from_secs(300);
const MAX_PENDING: usize = 4;
const MAX_SHARES: usize = 256;
const MAX_OBJECTS: usize = 128;

#[derive(Clone)]
struct Scope {
    view: McpAccessScope,
    binding: CatalogBinding,
    bridge: String,
    opened: Instant,
}

#[derive(Clone)]
pub(super) struct Review {
    view: McpAccessReview,
    scope: Scope,
    sql: Option<sql::Review>,
    replacing: Option<Replacement>,
    opened: Instant,
}

#[derive(Clone)]
pub(super) struct Share {
    pub(super) view: McpAccessGrant,
    pub(super) binding: CatalogBinding,
    bridge: String,
    deadline: Deadline,
    set: Option<String>,
    revision: Arc<()>,
}

#[derive(Clone)]
struct Replacement {
    id: String,
    revision: Arc<()>,
}

#[derive(Default)]
struct Obsolete {
    restoring: Option<String>,
    shares: HashSet<String>,
    sql: HashSet<String>,
    set: Option<String>,
}

#[derive(Default)]
pub(super) struct Access {
    scopes: HashMap<String, Scope>,
    reviews: HashMap<String, Review>,
    shares: HashMap<String, Share>,
    sets: sets::Sets,
}

impl Access {
    /// Ids of every share that exists now.
    pub(super) fn share_ids(&self) -> impl Iterator<Item = &String> {
        self.shares.keys()
    }
    pub(super) fn current(&self, session: &str) -> bool {
        self.shares.values().any(|share| share.bridge == session) || self.sets.current(session)
    }
}

impl Share {
    pub(super) fn remaining(&self, clock: &Clock, now: Now) -> u64 {
        clock.remaining(&self.deadline, now)
    }

    fn audit(&self) -> Audit {
        Audit {
            client: self.view.client_id.clone(),
            grant: self.view.id.clone(),
            profile: self.view.scope.connection_id.clone(),
            revision: self.view.scope.connection_revision,
            operation: None,
            tool: None,
        }
    }
}

impl Registry {
    fn check_duration(
        &self,
        client: &str,
        bridge: &str,
        binding: &CatalogBinding,
        minutes: McpGrantDuration,
    ) -> Result<()> {
        if !minutes.valid() {
            return Err("Choose a supported database access duration.".into());
        }
        if minutes.persistent() {
            if binding.engine == "sqlite" {
                return Err("Persistent access is available for saved server connections.".into());
            }
            self.verified_client_key(client, bridge)?;
        }
        Ok(())
    }

    fn standalone_share(&self, bridge: &str, id: &str) -> Result<&Share> {
        let share = self.share_ref(bridge, id)?;
        if share.set.is_some() {
            return Err("Edit the owning database policy for this grant.".into());
        }
        Ok(share)
    }

    fn single_replacement(&self, scope: &Scope, id: &str) -> Result<Replacement> {
        let old = self.standalone_share(&scope.bridge, id)?;
        if !same_scope(&old.binding, &scope.binding) {
            return Err(CHANGED.into());
        }
        Ok(Replacement {
            id: id.into(),
            revision: Arc::clone(&old.revision),
        })
    }

    fn single_obsolete(&self, scope: &Scope, replacing: Option<&Replacement>) -> Result<Obsolete> {
        let mut obsolete = Obsolete::default();
        if let Some(replacement) = replacing {
            let old = self.standalone_share(&scope.bridge, &replacement.id)?;
            if !Arc::ptr_eq(&replacement.revision, &old.revision)
                || !same_scope(&old.binding, &scope.binding)
            {
                return Err(CHANGED.into());
            }
            obsolete.include(old);
        }
        Ok(obsolete)
    }

    pub(super) fn access_client(&self, session: &str) -> Option<&str> {
        let id = self.sessions.get(session)?;
        self.clients
            .get(id)
            .filter(|client| {
                client.view.connected && matches!(client.view.status.as_str(), "active" | "paired")
            })
            .map(|_| id.as_str())
    }

    pub(super) fn shares(&self, session: &str) -> Vec<Share> {
        let Some(client) = self.access_client(session) else {
            return Vec::new();
        };
        let mut shares: Vec<_> = self
            .access
            .shares
            .values()
            .filter(|share| share.bridge == session && share.view.client_id == client)
            .cloned()
            .collect();
        shares.sort_by(|a, b| a.view.id.cmp(&b.view.id));
        shares
    }

    pub(super) fn share(&self, session: &str, id: &str) -> Result<Share> {
        self.share_ref(session, id).cloned()
    }

    pub(super) fn share_ref(&self, session: &str, id: &str) -> Result<&Share> {
        let client = self.access_client(session).ok_or(UNPAIRED)?;
        self.access
            .shares
            .get(id)
            .filter(|share| share.bridge == session && share.view.client_id == client)
            .ok_or_else(|| CHANGED.into())
    }

    pub(super) fn sql_share(&self, session: &str, id: &str) -> Option<Share> {
        let client = self.access_client(session)?;
        self.access
            .shares
            .values()
            .find(|share| {
                share.bridge == session
                    && share.view.client_id == client
                    && share.view.sql_grant_id.as_deref() == Some(id)
            })
            .cloned()
    }

    fn access_scope(&self, client: &str, id: &str, workspace: uuid::Uuid) -> Result<Scope> {
        let bridge = self.comparison_session(client)?;
        self.access
            .scopes
            .get(id)
            .filter(|scope| {
                scope.view.client_id == client
                    && scope.bridge == bridge
                    && scope.binding.workspace == workspace
                    && scope.opened.elapsed() < REVIEW_LIFE
            })
            .cloned()
            .ok_or_else(|| CHANGED.into())
    }

    fn access_review(&self, client: &str, id: &str, workspace: uuid::Uuid) -> Result<Review> {
        let bridge = self.comparison_session(client)?;
        self.access
            .reviews
            .get(id)
            .filter(|review| {
                review.scope.view.client_id == client
                    && review.scope.bridge == bridge
                    && review.scope.binding.workspace == workspace
                    && review.opened.elapsed() < REVIEW_LIFE
            })
            .cloned()
            .ok_or_else(|| CHANGED.into())
    }

    pub(super) fn end_access(&mut self, id: &str, status: &str, event: &'static str) -> Result<()> {
        if !self.access.shares.contains_key(id) {
            return Ok(());
        }
        let forgotten = self.forget_on_retirement(id, status);
        let share = self.access.shares.remove(id).ok_or(CHANGED)?;
        self.detach_set_member(&share);
        let sql = share.view.sql_grant_id.as_ref().map_or(Ok(()), |id| {
            self.end_sql_grant(id, status, "SQL grant ended with reviewed database access")
        });
        let access = self.store.scoped(&share.audit(), event, 0);
        forgotten.and(sql).and(access)
    }

    pub(super) fn forget_on_retirement(&mut self, id: &str, status: &str) -> Result<()> {
        if status != "revoked" {
            return Ok(());
        }
        let forgotten = self.forget_persistent(id);
        if forgotten.is_err() {
            self.pending_forget.insert(id.into());
        }
        forgotten
    }

    pub(super) fn close_access(&mut self, session: &str) {
        self.close_access_sets(session);
        self.access
            .scopes
            .retain(|_, scope| scope.bridge != session);
        self.access
            .reviews
            .retain(|_, review| review.scope.bridge != session);
        let ids: Vec<_> = self
            .access
            .shares
            .values()
            .filter(|share| share.bridge == session)
            .map(|share| share.view.id.clone())
            .collect();
        for id in ids {
            self.receipt_warning |= self
                .end_access(&id, "ended", "Database access bridge session closed")
                .is_err();
        }
    }

    pub(super) fn prune_access(&mut self, clock: &Clock, now: Now) -> Result<()> {
        self.prune_access_sets(clock, now)?;
        self.access
            .scopes
            .retain(|_, scope| scope.opened.elapsed() < REVIEW_LIFE);
        self.access
            .reviews
            .retain(|_, review| review.opened.elapsed() < REVIEW_LIFE);
        let ids: Vec<_> = self
            .access
            .shares
            .values()
            .filter(|share| clock.remaining(&share.deadline, now) == 0)
            .map(|share| share.view.id.clone())
            .collect();
        for id in ids {
            self.end_access(&id, "expired", "Database access expired")?;
        }
        Ok(())
    }
}

fn same_scope(left: &CatalogBinding, right: &CatalogBinding) -> bool {
    left.workspace == right.workspace
        && left.session == right.session
        && left.connection_id == right.connection_id
        && left.revision == right.revision
        && left.engine == right.engine
        && left.database == right.database
}

impl Obsolete {
    fn include(&mut self, share: &Share) {
        self.shares.insert(share.view.id.clone());
        if let Some(id) = &share.view.sql_grant_id {
            self.sql.insert(id.clone());
        }
    }
}

fn valid_object(object: &McpAccessObject) -> bool {
    object.namespace.len() <= 512
        && object.name.len() <= 1024
        && !object.name.trim().is_empty()
        && object.kind.len() <= 64
        && !object.kind.trim().is_empty()
        && ![&object.namespace, &object.name, &object.kind]
            .iter()
            .any(|part| part.contains('\0'))
}

fn validate_options(scope: &McpAccessScope, options: &McpAccessOptions) -> Result<()> {
    let names: HashSet<_> = options.capabilities.iter().map(String::as_str).collect();
    if names.is_empty()
        || names.len() != options.capabilities.len()
        || !super::policy::consistent(options)
        || options
            .capabilities
            .iter()
            .any(|capability| !scope.capabilities.contains(capability))
    {
        return Err("Choose supported capabilities for this database.".into());
    }
    if !options.minutes.valid() {
        return Err("Choose a supported database access duration.".into());
    }
    options.caps.checked().map_err(|error| error.message)?;
    if !names.contains("sql") && options.automatic_release {
        return Err("Automatic result release requires SQL access.".into());
    }
    if let Some(objects) = &options.objects {
        if names.contains("sql") || names.contains("monitoring") {
            return Err("SQL and session monitoring use database privileges and need the full eligible scope.".into());
        }
        if !(1..=MAX_OBJECTS).contains(&objects.len())
            || objects.iter().any(|object| !valid_object(object))
            || objects.iter().collect::<HashSet<_>>().len() != objects.len()
        {
            return Err("Choose one to 128 distinct catalog objects.".into());
        }
    }
    Ok(())
}

fn retain_latest<T>(
    items: &mut HashMap<String, T>,
    session: &str,
    owner: impl Fn(&T) -> (&str, Instant),
) {
    let mut owned: Vec<_> = items
        .iter()
        .filter_map(|(id, item)| {
            let (bridge, opened) = owner(item);
            (bridge == session).then_some((opened, id.clone()))
        })
        .collect();
    owned.sort_unstable();
    for (_, id) in owned.into_iter().rev().skip(MAX_PENDING - 1) {
        items.remove(&id);
    }
}

const SQL_OPERATIONS: &[&str] = &["execute_read_query", "explain_query", "get_query_result"];
const MONITORING: &[&str] = &[
    "get_index_usage",
    "get_table_health",
    "get_active_queries",
    "get_lock_waits",
];
const DRAFT_OPERATIONS: &[&str] = &["propose_index", "propose_migration", "propose_data_changes"];

fn groups(binding: &CatalogBinding) -> Vec<(&'static str, Vec<String>)> {
    let engine = binding.engine.as_str();
    let relational = matches!(
        engine,
        "postgresql" | "mysql" | "mariadb" | "sqlite" | "sqlserver"
    );
    let (monitoring, mut schema): (Vec<_>, Vec<_>) = binding
        .operations()
        .into_iter()
        .partition(|operation| MONITORING.contains(&operation.as_str()));
    if relational {
        schema.push("compare_schemas".to_owned());
    }
    let mut navigation = vec!["open_diagram".to_owned()];
    if relational || engine == "mongodb" {
        navigation.push("open_table".to_owned());
    }
    if relational {
        navigation.push("open_in_editor".to_owned());
    }
    let mut groups = vec![
        ("schema", schema),
        ("monitoring", monitoring),
        ("navigate", navigation),
    ];
    if relational {
        groups.push((
            "propose",
            DRAFT_OPERATIONS.iter().map(|op| (*op).to_owned()).collect(),
        ));
    }
    if sql::scope_engine(engine).is_some() {
        groups.push((
            "sql",
            SQL_OPERATIONS.iter().map(|op| (*op).to_owned()).collect(),
        ));
    }
    groups.retain(|(_, operations)| !operations.is_empty());
    groups
}

fn operations(binding: &CatalogBinding, options: &McpAccessOptions) -> Vec<String> {
    groups(binding)
        .into_iter()
        .filter(|(capability, _)| options.capabilities.iter().any(|name| name == capability))
        .flat_map(|(_, operations)| operations)
        .filter(|operation| {
            operation == "get_query_result"
                || super::policy::mode(options, operation) != datastratum_core::McpPermission::Block
        })
        .filter(|operation| {
            options.objects.is_none()
                || !matches!(
                    operation.as_str(),
                    "open_in_editor" | "propose_migration" | "propose_data_changes"
                )
        })
        .collect()
}

fn describe(binding: &CatalogBinding, production_enabled: bool) -> (Vec<String>, Vec<String>) {
    let mut warnings = Vec::new();
    if binding.environment == "production" {
        let warning = if sql::scope_engine(&binding.engine).is_none() {
            "This is a production database. Only share information the assistant may receive."
        } else if production_enabled {
            "This is a production database. SQL grants are enabled for this connection revision."
        } else {
            "This is a production database. SQL grants require a separate opt-in for this connection revision."
        };
        warnings.push(warning.into());
    }
    if matches!(binding.engine.as_str(), "postgresql" | "sqlserver") {
        warnings.push("The object picker lists the connection’s initial schema. All eligible objects can include other schemas visible to the database role.".into());
    }
    (
        groups(binding)
            .into_iter()
            .map(|(capability, _)| capability.to_owned())
            .collect(),
        warnings,
    )
}

impl Registry {
    fn grant_access(
        &mut self,
        client: &str,
        review_id: &str,
        workspace: uuid::Uuid,
        acknowledge_write: bool,
        clock: &Clock,
        now: Now,
    ) -> Result<McpAccessGrant> {
        let review = self.access_review(client, review_id, workspace)?;
        let scope = &review.scope;
        let obsolete = self.single_obsolete(scope, review.replacing.as_ref())?;
        self.check_remaining_shares(&scope.bridge, 1, &obsolete)?;
        self.check_single_overlap(scope, &obsolete)?;
        let options = &review.view.options;
        self.check_duration(client, &scope.bridge, &scope.binding, options.minutes)?;
        let deadline = clock.grant_deadline(now, options.minutes);
        let expires_at = deadline.grant_expiry()?;
        self.check_sql_capacity(
            &scope.bridge,
            usize::from(review.sql.is_some()),
            &obsolete.sql,
        )?;
        let sql = review
            .sql
            .as_ref()
            .map(|native| {
                self.prepare_sql(
                    native,
                    sql::Limits::guided(options, acknowledge_write),
                    &deadline,
                    &obsolete.sql,
                )
            })
            .transpose()?;
        let share = Share {
            view: McpAccessGrant {
                id: new_id(),
                client_id: client.into(),
                scope: scope.view.clone(),
                options: options.clone(),
                operations: review.view.operations.clone(),
                expires_at,
                sql_grant_id: sql.as_ref().map(|grant| grant.view.id.clone()),
            },
            binding: scope.binding.clone(),
            bridge: scope.bridge.clone(),
            deadline,
            set: None,
            revision: Arc::new(()),
        };
        let replacing = review.replacing.as_ref().map(|old| old.id.as_str());
        let mut events = self.retirement_events(
            &obsolete,
            "Database access replaced after review",
            "SQL grant replaced after review",
        );
        events.push((share.audit(), "Reviewed database access issued", 0));
        if let Some(grant) = &sql {
            events.push(grant.issuance_receipt());
        }
        self.commit_share(
            &share,
            sql.as_ref().map(|grant| &grant.identity),
            replacing,
            &events,
        )?;
        self.retire_obsolete(obsolete, "revoked");
        if let Some(grant) = sql {
            self.install_sql(grant);
        }
        self.access.reviews.remove(review_id);
        self.access
            .shares
            .insert(share.view.id.clone(), share.clone());
        Ok(share.view)
    }

    fn retirement_events(
        &self,
        obsolete: &Obsolete,
        access_event: &'static str,
        sql_event: &'static str,
    ) -> Vec<(Audit, &'static str, usize)> {
        let mut shares: Vec<_> = obsolete.shares.iter().collect();
        shares.sort_unstable();
        let mut events = Vec::new();
        for id in shares {
            if let Some(share) = self.access.shares.get(id) {
                events.push((share.audit(), access_event, 0));
                if let Some(id) = &share.view.sql_grant_id {
                    events.extend(self.sql_retirement(id, sql_event));
                }
            }
        }
        events
    }

    fn retire_obsolete(&mut self, obsolete: Obsolete, status: &'static str) {
        for id in obsolete.shares {
            self.access.shares.remove(&id);
        }
        for id in obsolete.sql {
            self.retire_sql(&id, status);
        }
    }

    fn update_share_duration(
        &mut self,
        client: &str,
        bridge: &str,
        id: &str,
        minutes: McpGrantDuration,
        clock: &Clock,
        now: Now,
    ) -> Result<McpAccessGrant> {
        let mut share = self.standalone_share(bridge, id)?.clone();
        if share.remaining(clock, now) == 0 {
            return Err(CHANGED.into());
        }
        self.check_duration(client, bridge, &share.binding, minutes)?;
        let deadline = clock.grant_deadline(now, minutes);
        share.view.expires_at = deadline.grant_expiry()?;
        share.view.options.minutes = minutes;
        share.deadline = deadline;
        share.revision = Arc::new(());
        let sql = share.view.sql_grant_id.as_deref();
        let identity = sql
            .map(|id| self.linked_sql_identity(bridge, id).cloned())
            .transpose()?;
        let events = [(share.audit(), "Database access duration changed", 0)];
        self.commit_share(&share, identity.as_ref(), Some(id), &events)?;
        if let Some(id) = sql {
            self.change_linked_sql_duration(
                id,
                minutes,
                &share.deadline,
                share.view.expires_at.clone(),
            );
        }
        let view = share.view.clone();
        self.access.shares.insert(id.into(), share);
        Ok(view)
    }

    /// The next check finds this grant, and the SQL grant linked to it, out of time.
    #[cfg(test)]
    pub(super) fn expire_share(&mut self, id: &str, clock: &Clock, now: Now) {
        let share = self.access.shares.get_mut(id).unwrap();
        share.deadline = clock.deadline(now, Duration::ZERO);
        let (minutes, deadline) = (share.view.options.minutes, share.deadline.clone());
        if let Some(sql) = share.view.sql_grant_id.clone() {
            self.change_linked_sql_duration(&sql, minutes, &deadline, deadline.expires().ok());
        }
    }

    pub(super) fn close_workspace_access(&mut self, workspace: uuid::Uuid) {
        self.close_workspace_sets(workspace);
        self.access
            .scopes
            .retain(|_, scope| scope.binding.workspace != workspace);
        self.access
            .reviews
            .retain(|_, review| review.scope.binding.workspace != workspace);
        let ids: Vec<_> = self
            .access
            .shares
            .values()
            .filter(|share| share.binding.workspace == workspace)
            .map(|share| share.view.id.clone())
            .collect();
        for id in ids {
            self.receipt_warning |= self
                .end_access(&id, "ended", "Shared database session closed")
                .is_err();
        }
        self.close_workspace_sql(workspace);
    }

    pub(super) fn detach_sql_share(&mut self, id: &str) {
        let Some((share_id, share)) = self
            .access
            .shares
            .iter_mut()
            .find(|(_, share)| share.view.sql_grant_id.as_deref() == Some(id))
        else {
            return;
        };
        share.view.sql_grant_id = None;
        share.revision = Arc::new(());
        share.view.options.automatic_release = false;
        if let Some(permissions) = &mut share.view.options.permissions {
            permissions.sql = datastratum_core::McpPermission::Block;
            permissions.explain = datastratum_core::McpPermission::Block;
        }
        share
            .view
            .options
            .capabilities
            .retain(|capability| capability != "sql");
        share
            .view
            .operations
            .retain(|operation| !SQL_OPERATIONS.contains(&operation.as_str()));
        let excluded = share
            .set
            .as_ref()
            .map(|set| (set.clone(), share.binding.database.clone()));
        if share.view.operations.is_empty() {
            let share_id = share_id.clone();
            if let Some(removed) = self.access.shares.remove(&share_id) {
                self.detach_set_member(&removed);
            }
        }
        if let Some((set, database)) = excluded {
            self.exclude_set_database(&set, &database);
        }
    }
}
