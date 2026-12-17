//! Expiring server policies and their ordinary, database-scoped member grants.
pub(super) mod commands;
mod reconnect;
pub(crate) use commands::refresh_session;
#[cfg(test)]
mod tests;

use super::*;
use crate::workbench::ai_catalog::{DatabaseInventory, is_system_database};
use datastratum_core::{
    McpSetGrant, McpSetMode, McpSetReview, McpSetSelection, RestrictedIdentity,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

const MAX_SETS: usize = 8;
const MAX_EXCLUSIONS: usize = 1024;
const OVERLAP: &str = "Revoke this client’s overlapping database access before granting it again.";
const EXCLUSION_LIMIT: &str = "Future expansion ended after 1024 member exclusions. Review a new policy to share more databases.";
const PRODUCTION_SQL_WITHDRAWN: &str =
    "Production SQL access was withdrawn. Review a new policy to share SQL with future databases.";
const DISCOVERY_INCOMPLETE: &str = "Database discovery may be incomplete. Ask the operator to review the database set in DataStratum.";
const DISCOVER_LATER: &str =
    "Try database discovery again later as eligible databases become available.";

#[derive(Default)]
pub(super) struct Sets {
    scopes: HashMap<String, ServerScope>,
    reviews: HashMap<String, SetReview>,
    grants: HashMap<String, SetGrant>,
}

#[derive(Clone)]
pub(in crate::mcp_clients) struct ServerScope {
    view: McpAccessScope,
    anchor: CatalogBinding,
    bridge: String,
    opened: Instant,
}

#[derive(Clone)]
struct SetReview {
    view: McpSetReview,
    scope: ServerScope,
    members: Vec<Review>,
    replacing: Option<Replacement>,
    opened: Instant,
}

#[derive(Clone)]
struct SetGrant {
    view: McpSetGrant,
    anchor: CatalogBinding,
    bridge: String,
    deadline: Deadline,
    refreshing: Arc<AtomicBool>,
    sql_login: Option<RestrictedIdentity>,
    future_sql_disabled: bool,
    system_databases: HashSet<String>,
    revision: Arc<()>,
}

impl Sets {
    pub(super) fn current(&self, session: &str) -> bool {
        self.grants.values().any(|grant| grant.bridge == session)
    }
}

impl SetGrant {
    fn audit(&self) -> Audit {
        Audit {
            client: self.view.server.client_id.clone(),
            grant: self.view.id.clone(),
            profile: self.view.server.connection_id.clone(),
            revision: self.view.server.connection_revision,
            operation: None,
            tool: None,
        }
    }

    fn covers_future(&self, database: &str) -> bool {
        !self.system_databases.contains(database) && self.covers_non_system(database)
    }

    fn covers_non_system(&self, database: &str) -> bool {
        matches!(self.view.mode, McpSetMode::Future)
            && self.view.excluded.len() < MAX_EXCLUSIONS
            && !is_system_database(&self.anchor.engine, database)
            && !self.view.excluded.iter().any(|name| name == database)
    }

    fn exclude(&mut self, database: &str) {
        if let Err(index) = self
            .view
            .excluded
            .binary_search_by(|name| name.as_str().cmp(database))
        {
            // Only existing members can add tombstones after this threshold.
            self.view.excluded.insert(index, database.into());
            self.revision = Arc::new(());
            if self.view.excluded.len() == MAX_EXCLUSIONS {
                self.view.notice = Some(EXCLUSION_LIMIT.into());
            }
        }
    }
}

struct Refresh(Arc<AtomicBool>);

impl Drop for Refresh {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct PreparedMember {
    share: Share,
    sql: Option<sql::Grant>,
}

impl Registry {
    fn set_replacement(
        &self,
        bridge: &str,
        anchor: &CatalogBinding,
        id: &str,
    ) -> Result<Replacement> {
        let set = self.set_grant(bridge, id)?;
        if !same_scope(&set.anchor, anchor) {
            return Err(CHANGED.into());
        }
        Ok(Replacement {
            id: id.into(),
            revision: Arc::clone(&set.revision),
        })
    }

    fn set_obsolete(
        &self,
        bridge: &str,
        anchor: &CatalogBinding,
        replacing: Option<&Replacement>,
    ) -> Result<Obsolete> {
        let mut obsolete = Obsolete::default();
        if let Some(replacement) = replacing {
            let set = self.set_grant(bridge, &replacement.id)?;
            if !Arc::ptr_eq(&replacement.revision, &set.revision)
                || !same_scope(&set.anchor, anchor)
            {
                return Err(CHANGED.into());
            }
            for id in &set.view.grant_ids {
                let share = self.share_ref(bridge, id)?;
                if share.set.as_deref() != Some(replacement.id.as_str()) {
                    return Err(CHANGED.into());
                }
                obsolete.include(share);
            }
            obsolete.set = Some(replacement.id.clone());
        }
        Ok(obsolete)
    }

    pub(in crate::mcp_clients) fn preference_set(
        &self,
        session: &str,
        id: &str,
        clock: &Clock,
        now: Now,
    ) -> Result<(McpSetGrant, CatalogBinding)> {
        let set = self.set_grant(session, id)?;
        if set.future_sql_disabled || clock.remaining(&set.deadline, now) == 0 {
            return Err(CHANGED.into());
        }
        Ok((set.view, set.anchor))
    }

    /// Assistant guidance only. The cause of an incomplete refresh stays in
    /// the desktop, and a policy is visible only to its authenticated session.
    pub(in crate::mcp_clients) fn future_hint(&self, session: &str) -> Option<&'static str> {
        let client = self.access_client(session)?;
        let mut empty = false;
        for set in self.access.sets.grants.values().filter(|set| {
            set.bridge == session
                && set.view.server.client_id == client
                && set.view.mode == McpSetMode::Future
        }) {
            if set.view.notice.is_some() {
                return Some(DISCOVERY_INCOMPLETE);
            }
            empty |= set.view.grant_ids.is_empty();
        }
        empty.then_some(DISCOVER_LATER)
    }

    pub(in crate::mcp_clients) fn access_sets(&self, client: &str) -> Vec<McpSetGrant> {
        let mut grants: Vec<_> = self
            .access
            .sets
            .grants
            .values()
            .filter(|grant| grant.view.server.client_id == client)
            .map(|grant| grant.view.clone())
            .collect();
        grants.sort_by(|a, b| a.id.cmp(&b.id));
        grants
    }

    fn set_scope(&self, client: &str, id: &str, workspace: Uuid) -> Result<ServerScope> {
        let bridge = self.comparison_session(client)?;
        self.access
            .sets
            .scopes
            .get(id)
            .filter(|scope| {
                scope.view.client_id == client
                    && scope.bridge == bridge
                    && scope.anchor.workspace == workspace
                    && scope.opened.elapsed() < REVIEW_LIFE
            })
            .cloned()
            .ok_or_else(|| CHANGED.into())
    }

    fn set_review(&self, client: &str, id: &str, workspace: Uuid) -> Result<SetReview> {
        let bridge = self.comparison_session(client)?;
        self.access
            .sets
            .reviews
            .get(id)
            .filter(|review| {
                review.scope.view.client_id == client
                    && review.scope.bridge == bridge
                    && review.scope.anchor.workspace == workspace
                    && review.opened.elapsed() < REVIEW_LIFE
            })
            .cloned()
            .ok_or_else(|| CHANGED.into())
    }

    fn set_grant(&self, session: &str, id: &str) -> Result<SetGrant> {
        let client = self.access_client(session).ok_or(UNPAIRED)?;
        self.access
            .sets
            .grants
            .get(id)
            .filter(|set| set.bridge == session && set.view.server.client_id == client)
            .cloned()
            .ok_or_else(|| CHANGED.into())
    }

    pub(super) fn check_share_capacity(&self, session: &str, added: usize) -> Result<()> {
        self.check_remaining_shares(session, added, &Obsolete::default())
    }

    pub(super) fn check_remaining_shares(
        &self,
        session: &str,
        added: usize,
        obsolete: &Obsolete,
    ) -> Result<()> {
        let existing = self
            .access
            .shares
            .values()
            .filter(|share| share.bridge == session && !obsolete.shares.contains(&share.view.id))
            .count();
        if existing + added > MAX_SHARES {
            return Err("This client can hold up to 256 database shares per session.".into());
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn check_share_overlap(
        &self,
        session: &str,
        anchor: &CatalogBinding,
        database: &str,
        own_set: Option<&str>,
    ) -> Result<()> {
        self.check_inventory_overlap(session, anchor, database, own_set, None)
    }

    pub(super) fn check_single_overlap(&self, scope: &Scope, obsolete: &Obsolete) -> Result<()> {
        self.check_database_overlap(
            &scope.bridge,
            &scope.binding,
            &scope.binding.database,
            obsolete,
            None,
        )
    }

    fn check_inventory_overlap(
        &self,
        session: &str,
        anchor: &CatalogBinding,
        database: &str,
        own_set: Option<&str>,
        system: Option<bool>,
    ) -> Result<()> {
        self.check_database_overlap(
            session,
            anchor,
            database,
            &Obsolete {
                set: own_set.map(str::to_owned),
                ..Default::default()
            },
            system,
        )
    }

    fn check_database_overlap(
        &self,
        session: &str,
        anchor: &CatalogBinding,
        database: &str,
        obsolete: &Obsolete,
        system: Option<bool>,
    ) -> Result<()> {
        if let Some(client) = self.access_client(session) {
            self.check_dormant(
                client,
                &anchor.connection_id,
                database,
                system,
                obsolete.restoring.as_deref(),
            )?;
        }
        let other_share = self.access.shares.values().any(|share| {
            share.bridge == session
                && share.binding.connection_id == anchor.connection_id
                && share.binding.database == database
                && !obsolete.shares.contains(&share.view.id)
        });
        let future_cover = self.access.sets.grants.values().any(|grant| {
            grant.bridge == session
                && grant.anchor.connection_id == anchor.connection_id
                && Some(grant.view.id.as_str()) != obsolete.set.as_deref()
                && match system {
                    Some(true) => false,
                    Some(false) => grant.covers_non_system(database),
                    None => grant.covers_future(database),
                }
        });
        if other_share || future_cover {
            return Err(OVERLAP.into());
        }
        Ok(())
    }

    fn check_new_set(&self, review: &SetReview, inventory: &DatabaseInventory) -> Result<Obsolete> {
        self.check_set_overlap(review, inventory, None)
    }

    fn check_set_overlap(
        &self,
        review: &SetReview,
        inventory: &DatabaseInventory,
        restoring: Option<&str>,
    ) -> Result<Obsolete> {
        let scope = &review.scope;
        let mut obsolete =
            self.set_obsolete(&scope.bridge, &scope.anchor, review.replacing.as_ref())?;
        obsolete.restoring = restoring.map(str::to_owned);
        let same_client = |grant: &&SetGrant| {
            grant.bridge == scope.bridge && Some(grant.view.id.as_str()) != obsolete.set.as_deref()
        };
        if self.access.sets.grants.values().filter(same_client).count() >= MAX_SETS {
            return Err("This client can hold up to eight database policies per session.".into());
        }
        if matches!(review.view.selection.mode, McpSetMode::Future) {
            if self.remembered.values().any(|item| {
                item.client == scope.view.client_id
                    && item.target.profile == scope.anchor.connection_id
                    && Some(item.id.as_str()) != restoring
                    && !self.live_registration(item)
                    && (item
                        .policy
                        .as_ref()
                        .is_some_and(|p| p.mode == McpSetMode::Future)
                        || item
                            .members
                            .iter()
                            .any(|m| !inventory.is_system(&m.target.database)))
            }) {
                return Err(crate::mcp_clients::durable::DORMANT.into());
            }
            let future = self
                .access
                .sets
                .grants
                .values()
                .filter(same_client)
                .any(|set| {
                    set.anchor.connection_id == scope.anchor.connection_id
                        && matches!(set.view.mode, McpSetMode::Future)
                });
            let overlaps = self.access.shares.values().any(|share| {
                share.bridge == scope.bridge
                    && share.binding.connection_id == scope.anchor.connection_id
                    && !inventory.is_system(&share.binding.database)
                    && !obsolete.shares.contains(&share.view.id)
            });
            if future || overlaps {
                return Err(OVERLAP.into());
            }
        }
        self.check_remaining_shares(&scope.bridge, review.members.len(), &obsolete)?;
        for member in &review.members {
            self.check_database_overlap(
                &scope.bridge,
                &scope.anchor,
                &member.binding().database,
                &obsolete,
                Some(inventory.is_system(&member.binding().database)),
            )
            .map_err(|error| member_error(&member.binding().database, error))?;
        }
        Ok(obsolete)
    }

    fn prepare_members(
        &self,
        set: &SetGrant,
        members: &[Review],
        acknowledge_write: bool,
    ) -> Result<Vec<PreparedMember>> {
        self.prepare_replacing_members(&Obsolete::default(), set, members, acknowledge_write)
    }

    fn prepare_replacing_members(
        &self,
        obsolete: &Obsolete,
        set: &SetGrant,
        members: &[Review],
        acknowledge_write: bool,
    ) -> Result<Vec<PreparedMember>> {
        self.check_remaining_shares(&set.bridge, members.len(), obsolete)?;
        self.check_sql_capacity(
            &set.bridge,
            members.iter().filter(|m| m.sql.is_some()).count(),
            &obsolete.sql,
        )?;
        members
            .iter()
            .map(|member| {
                let mut options = member.view.options.clone();
                options.minutes = set.view.defaults.minutes;
                let sql = member
                    .sql
                    .as_ref()
                    .map(|review| {
                        self.prepare_sql(
                            review,
                            sql::Limits::guided(&options, acknowledge_write),
                            &set.deadline,
                            &obsolete.sql,
                        )
                    })
                    .transpose()
                    .map_err(|error| member_error(&member.binding().database, error))?;
                Ok(PreparedMember {
                    share: Share {
                        view: McpAccessGrant {
                            id: new_id(),
                            client_id: set.view.server.client_id.clone(),
                            scope: member.view.scope.clone(),
                            options,
                            operations: member.view.operations.clone(),
                            expires_at: set.view.expires_at.clone(),
                            sql_grant_id: sql.as_ref().map(|grant| grant.view.id.clone()),
                        },
                        binding: member.binding().clone(),
                        bridge: set.bridge.clone(),
                        deadline: set.deadline.clone(),
                        set: Some(set.view.id.clone()),
                        revision: Arc::new(()),
                    },
                    sql,
                })
            })
            .collect()
    }

    #[cfg(test)]
    fn record_members(
        &mut self,
        set: &SetGrant,
        prepared: &[PreparedMember],
        event: &'static str,
    ) -> Result<()> {
        self.store
            .scoped_batch(&Self::member_events(set, prepared, event))
    }

    fn member_events(
        set: &SetGrant,
        prepared: &[PreparedMember],
        event: &'static str,
    ) -> Vec<(Audit, &'static str, usize)> {
        let mut audits = vec![(set.audit(), event, prepared.len())];
        for member in prepared {
            audits.push((member.share.audit(), "Database policy member issued", 0));
            if let Some(sql) = &member.sql {
                audits.push(sql.issuance_receipt());
            }
        }
        audits
    }

    fn publish_members(&mut self, set: &mut SetGrant, prepared: Vec<PreparedMember>) {
        if !prepared.is_empty() {
            set.revision = Arc::new(());
        }
        for member in prepared {
            if let Some(sql) = member.sql {
                self.install_sql(sql);
            }
            let id = member.share.view.id.clone();
            self.access.shares.insert(id.clone(), member.share);
            set.view.grant_ids.push(id);
        }
    }

    fn update_set_duration(
        &mut self,
        original: &SetGrant,
        minutes: McpGrantDuration,
        clock: &Clock,
        now: Now,
    ) -> Result<McpSetGrant> {
        let mut set = self.set_grant(&original.bridge, &original.view.id)?;
        if clock.remaining(&set.deadline, now) == 0 {
            return Err(CHANGED.into());
        }
        self.check_duration(
            &set.view.server.client_id,
            &set.bridge,
            &set.anchor,
            minutes,
        )?;
        let deadline = clock.grant_deadline(now, minutes);
        let expires_at = deadline.grant_expiry()?;
        set.view.defaults.minutes = minutes;
        set.view.expires_at.clone_from(&expires_at);
        set.deadline = deadline;
        set.revision = Arc::new(());
        let mut members = Vec::with_capacity(set.view.grant_ids.len());
        for id in &set.view.grant_ids {
            let member = self.share_ref(&set.bridge, id)?;
            if member.set.as_deref() != Some(set.view.id.as_str()) {
                return Err(CHANGED.into());
            }
            let sql = member.view.sql_grant_id.clone();
            if let Some(id) = &sql {
                self.linked_sql_identity(&set.bridge, id)?;
            }
            members.push((id.clone(), sql));
        }
        let events = [(
            set.audit(),
            "Database policy duration changed",
            members.len(),
        )];
        self.commit_set_duration(&set, &events)?;
        for (id, sql) in members {
            if let Some(member) = self.access.shares.get_mut(&id) {
                member.view.options.minutes = minutes;
                member.view.expires_at.clone_from(&expires_at);
                member.deadline = set.deadline.clone();
                member.revision = Arc::new(());
            }
            if let Some(id) = sql {
                self.change_linked_sql_duration(&id, minutes, &set.deadline, expires_at.clone());
            }
        }
        let view = set.view.clone();
        self.access.sets.grants.insert(view.id.clone(), set);
        Ok(view)
    }

    pub(super) fn detach_set_member(&mut self, share: &Share) {
        let Some(id) = &share.set else {
            return;
        };
        let Some(set) = self.access.sets.grants.get_mut(id) else {
            return;
        };
        set.view.grant_ids.retain(|member| member != &share.view.id);
        set.revision = Arc::new(());
        if set.view.grant_ids.is_empty() && set.view.mode != McpSetMode::Future {
            self.receipt_warning |= self
                .end_set(id, "ended", "Database policy ended with its last member")
                .is_err();
        } else {
            self.exclude_set_database(id, &share.binding.database);
        }
    }

    pub(super) fn exclude_set_database(&mut self, id: &str, database: &str) {
        if let Some(set) = self.access.sets.grants.get_mut(id) {
            set.exclude(database);
        }
    }

    fn end_set(&mut self, id: &str, status: &str, event: &'static str) -> Result<()> {
        if !self.access.sets.grants.contains_key(id) {
            return Ok(());
        }
        let forgotten = self.forget_on_retirement(id, status);
        let set = self.access.sets.grants.remove(id).ok_or(CHANGED)?;
        let mut receipt = forgotten.and(self.store.scoped(&set.audit(), event, 0));
        for member in &set.view.grant_ids {
            let ended = self.end_access(member, status, "Database policy member ended");
            receipt = receipt.and(ended);
        }
        receipt
    }

    pub(super) fn close_access_sets(&mut self, session: &str) {
        self.access
            .sets
            .scopes
            .retain(|_, scope| scope.bridge != session);
        self.access
            .sets
            .reviews
            .retain(|_, review| review.scope.bridge != session);
        self.close_sets(
            |set| set.bridge == session,
            "Database policy bridge session closed",
        );
    }

    pub(super) fn close_workspace_sets(&mut self, workspace: Uuid) {
        self.access
            .sets
            .scopes
            .retain(|_, scope| scope.anchor.workspace != workspace);
        self.access
            .sets
            .reviews
            .retain(|_, review| review.scope.anchor.workspace != workspace);
        self.close_sets(
            |set| set.anchor.workspace == workspace,
            "Database policy server session closed",
        );
    }

    pub(in crate::mcp_clients) fn disable_production_set_sql(
        &mut self,
        profile: Uuid,
        revision: u32,
    ) {
        let profile = profile.to_string();
        for set in self.access.sets.grants.values_mut() {
            if set.view.mode == McpSetMode::Future
                && set.view.server.connection_id == profile
                && set.view.server.connection_revision == revision
                && set
                    .view
                    .defaults
                    .capabilities
                    .iter()
                    .any(|capability| capability == "sql")
            {
                set.future_sql_disabled = true;
                set.revision = Arc::new(());
                set.view.notice = Some(PRODUCTION_SQL_WITHDRAWN.into());
            }
        }
    }

    fn close_sets(&mut self, matches: impl Fn(&SetGrant) -> bool, event: &'static str) {
        let ids: Vec<_> = self
            .access
            .sets
            .grants
            .values()
            .filter(|set| matches(set))
            .map(|set| set.view.id.clone())
            .collect();
        for id in ids {
            self.receipt_warning |= self.end_set(&id, "ended", event).is_err();
        }
    }

    pub(super) fn prune_access_sets(&mut self, clock: &Clock, now: Now) -> Result<()> {
        self.access
            .sets
            .scopes
            .retain(|_, scope| scope.opened.elapsed() < REVIEW_LIFE);
        self.access
            .sets
            .reviews
            .retain(|_, review| review.opened.elapsed() < REVIEW_LIFE);
        let expired: Vec<_> = self
            .access
            .sets
            .grants
            .values()
            .filter(|set| clock.remaining(&set.deadline, now) == 0)
            .map(|set| set.view.id.clone())
            .collect();
        let mut receipt = Ok(());
        for id in expired {
            let ended = self.end_set(&id, "expired", "Database policy expired");
            receipt = receipt.and(ended);
        }
        receipt
    }
}

impl Review {
    fn binding(&self) -> &CatalogBinding {
        &self.scope.binding
    }
}

fn member_error(database: &str, error: impl std::fmt::Display) -> String {
    format!("Database {database:?} could not be shared. {error}")
}
