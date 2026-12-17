//! Reattach a reviewed set as a unit. "Current" means the original snapshot.
//! Future additions continue through ordinary discovery and its exclusions.
use super::*;
use crate::{
    mcp_clients::{
        McpClients,
        durable::{Member, Policy, REVIEW, Registration, Target},
    },
    workspaces::Workspaces,
};
use tauri::{AppHandle, Manager, Runtime};

impl Registry {
    pub(in crate::mcp_clients::access) fn live_set(&self, id: &str) -> bool {
        self.access.sets.grants.contains_key(id)
    }

    fn capture_set(&self, set: &SetGrant, additions: &[PreparedMember]) -> Result<Registration> {
        let client = &set.view.server.client_id;
        let mut members = Vec::with_capacity(set.view.grant_ids.len() + additions.len());
        for id in &set.view.grant_ids {
            let share = self.share_ref(&set.bridge, id)?;
            if share.set.as_deref() != Some(&set.view.id) {
                return Err(CHANGED.into());
            }
            let identity = share
                .view
                .sql_grant_id
                .as_deref()
                .map(|id| self.linked_sql_identity(&set.bridge, id))
                .transpose()?;
            let mut member = Member::capture(self, share, identity)?;
            member.options.minutes = set.view.defaults.minutes;
            members.push(member);
        }
        for added in additions {
            let mut member =
                Member::capture(self, &added.share, added.sql.as_ref().map(|g| &g.identity))?;
            if let (Some(saved), Some(sql)) = (&mut member.sql, &added.sql) {
                saved.failures = sql.view.failures;
                saved.suspended = sql.view.status == "suspended";
            }
            members.push(member);
        }
        Ok(Registration {
            id: set.view.id.clone(),
            client: client.clone(),
            key: self.verified_client_key(client, &set.bridge)?,
            paused: self.client_paused(client),
            target: Target::capture(&set.anchor)?,
            policy: Some(Policy {
                mode: set.view.mode,
                defaults: set.view.defaults.clone(),
                operations: operations(&set.anchor, &set.view.defaults),
                excluded: set.view.excluded.clone(),
                future_login: set.sql_login.clone(),
                future_sql_disabled: set.future_sql_disabled,
            }),
            members,
        })
    }
    pub(super) fn commit_set(
        &mut self,
        set: &SetGrant,
        members: &[PreparedMember],
        replacing: Option<&str>,
        events: &[(Audit, &'static str, usize)],
    ) -> Result<()> {
        let add = set
            .view
            .defaults
            .minutes
            .persistent()
            .then(|| self.capture_set(set, members))
            .transpose()?;
        self.commit_remembered(replacing, add, events)
    }
    pub(super) fn commit_set_duration(
        &mut self,
        set: &SetGrant,
        events: &[(Audit, &'static str, usize)],
    ) -> Result<()> {
        self.commit_set(set, &[], Some(&set.view.id), events)
    }
    pub(super) fn commit_set_refresh(
        &mut self,
        set: &SetGrant,
        members: &[PreparedMember],
        events: &[(Audit, &'static str, usize)],
    ) -> Result<()> {
        self.commit_set(set, members, Some(&set.view.id), events)
    }

    pub(in crate::mcp_clients) async fn restore_set<R: Runtime>(
        app: &AppHandle<R>,
        session: &str,
        item: &Arc<Registration>,
        anchor: CatalogBinding,
    ) -> Result<()> {
        let policy = item.policy.as_ref().ok_or(REVIEW)?;
        let clients = app.state::<McpClients>();
        let server = clients.access(|r, _| {
            r.check_restore(item, session)?;
            let view =
                crate::mcp_clients::access::commands::describe_scope(r, &anchor, &item.client)?;
            validate_options(&view, &policy.defaults)?;
            if operations(&anchor, &policy.defaults) != policy.operations {
                return Err(REVIEW.into());
            }
            Ok(ServerScope {
                view,
                anchor: anchor.clone(),
                bridge: session.into(),
                opened: Instant::now(),
            })
        })?;
        let inventory = commands::inventory(app, &anchor).await?;
        let mut members = Vec::with_capacity(item.members.len());
        for saved in &item.members {
            clients.access(|r, _| r.check_restore(item, session))?;
            let db = &saved.target.database;
            if policy.mode != McpSetMode::Selected && inventory.is_system(db) {
                return Err(REVIEW.into());
            }
            let review =
                commands::inspect_member(app, &server, &inventory, db, saved.options.clone())
                    .await?;
            saved.verify(review.binding(), review.sql.as_ref())?;
            members.push(review);
        }
        let review = SetReview {
            view: McpSetReview {
                id: new_id(),
                server: server.view.clone(),
                selection: McpSetSelection {
                    mode: policy.mode,
                    databases: item
                        .members
                        .iter()
                        .map(|m| m.target.database.clone())
                        .collect(),
                    defaults: policy.defaults.clone(),
                    overrides: Vec::new(),
                },
                members: Vec::new(),
                warnings: Vec::new(),
            },
            scope: server,
            members,
            replacing: None,
            opened: Instant::now(),
        };
        // Re-read inventory immediately before admitting any member. In
        // particular a recreated DB with the same name is not a new approval.
        let inventory = commands::inventory(app, &anchor).await?;
        if review
            .members
            .iter()
            .any(|m| !inventory.same_member(m.binding()))
        {
            return Err(REVIEW.into());
        }
        let mut bindings: Vec<_> = review.members.iter().map(Review::binding).collect();
        bindings.push(&anchor);
        CatalogBinding::with_authorities(&app.state::<Workspaces>(), &bindings, || {
            clients.access(|r, now| {
                r.check_restore(item, session)?;
                r.check_set_overlap(&review, &inventory, Some(&item.id))?;
                let mut set = SetGrant {
                    view: McpSetGrant {
                        id: new_id(),
                        server: review.scope.view.clone(),
                        mode: policy.mode,
                        defaults: policy.defaults.clone(),
                        expires_at: None,
                        grant_ids: Vec::new(),
                        excluded: policy.excluded.clone(),
                        notice: policy
                            .future_sql_disabled
                            .then(|| PRODUCTION_SQL_WITHDRAWN.into()),
                    },
                    anchor: anchor.clone(),
                    bridge: session.into(),
                    deadline: clients.clock.grant_deadline(now, policy.defaults.minutes),
                    refreshing: Arc::new(AtomicBool::new(false)),
                    sql_login: policy.future_login.clone(),
                    future_sql_disabled: policy.future_sql_disabled,
                    system_databases: commands::system_names(&inventory),
                    revision: Arc::new(()),
                };
                let mut prepared = r.prepare_members(&set, &review.members, true)?;
                for (member, previous) in prepared.iter_mut().zip(&item.members) {
                    if let Some(sql) = &mut member.sql {
                        previous.restore_budget(sql);
                    }
                }
                let events =
                    Self::member_events(&set, &prepared, "Verified database policy restored");
                r.commit_set(&set, &prepared, Some(&item.id), &events)?;
                r.publish_members(&mut set, prepared);
                r.access.sets.grants.insert(set.view.id.clone(), set);
                Ok(())
            })
        })
        .await
    }
}
