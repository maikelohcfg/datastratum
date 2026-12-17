//! Re-run normal native checks against an existing open database before using
//! an approval from a previous, independently authenticated bridge session.
use super::*;
use crate::mcp_clients::{
    McpClients,
    durable::{Member, REVIEW, Registration, SqlApproval, Target},
};
use crate::workspaces::Workspaces;
use datastratum_core::RestrictedIdentity;
use tauri::{AppHandle, Manager, Runtime};

impl Member {
    pub(in crate::mcp_clients::access) fn capture(
        registry: &Registry,
        share: &Share,
        identity: Option<&RestrictedIdentity>,
    ) -> Result<Self> {
        let sql = match (&share.view.sql_grant_id, identity) {
            (Some(id), Some(identity)) => {
                let grant = registry.sql.grants.get(id);
                Some(SqlApproval {
                    id: id.clone(),
                    identity: identity.clone(),
                    failures: grant.map_or(0, |g| g.view.failures),
                    suspended: grant.is_some_and(|g| g.view.status == "suspended"),
                })
            }
            (None, None) => None,
            _ => return Err(REVIEW.into()),
        };
        Ok(Self {
            id: share.view.id.clone(),
            target: Target::capture(&share.binding)?,
            options: share.view.options.clone(),
            operations: share.view.operations.clone(),
            sql,
        })
    }

    pub(in crate::mcp_clients::access) fn verify(
        &self,
        binding: &CatalogBinding,
        review: Option<&sql::Review>,
    ) -> Result<()> {
        if !self.target.matches(binding)?
            || self.operations != operations(binding, &self.options)
            || self.sql.as_ref().map(|s| &s.identity) != review.map(|r| &r.view.identity)
            || review.is_some_and(|r| !r.view.grantable)
        {
            return Err(REVIEW.into());
        }
        Ok(())
    }

    pub(in crate::mcp_clients::access) fn restore_budget(&self, grant: &mut sql::Grant) {
        if let Some(previous) = &self.sql {
            grant.view.failures = previous.failures;
            if previous.suspended || previous.failures >= grant.view.failure_budget {
                grant.view.status = "suspended".into();
            }
        }
    }
}

impl Registry {
    pub(in crate::mcp_clients) fn live_registration(&self, item: &Registration) -> bool {
        if item.policy.is_some() {
            self.live_set(&item.id)
        } else {
            self.access.shares.contains_key(&item.id)
        }
    }

    pub(in crate::mcp_clients::access) fn commit_share(
        &mut self,
        share: &Share,
        identity: Option<&RestrictedIdentity>,
        replacing: Option<&str>,
        events: &[(Audit, &'static str, usize)],
    ) -> Result<()> {
        let registration = if share.view.options.minutes.persistent() {
            let client = &share.view.client_id;
            let member = Member::capture(self, share, identity)?;
            Some(Registration {
                id: share.view.id.clone(),
                client: client.clone(),
                key: self.verified_client_key(client, &share.bridge)?,
                target: member.target.clone(),
                paused: self.client_paused(client),
                policy: None,
                members: vec![member],
            })
        } else {
            None
        };
        self.commit_remembered(replacing, registration, events)
    }

    pub(in crate::mcp_clients) async fn restore_single<R: Runtime>(
        app: &AppHandle<R>,
        session: &str,
        item: &Arc<Registration>,
        binding: CatalogBinding,
    ) -> Result<()> {
        let member = item.members.first().ok_or(REVIEW)?;
        let clients = app.state::<McpClients>();
        let scope = clients.access(|r, _| {
            r.check_restore(item, session)?;
            let view = commands::describe_scope(r, &binding, &item.client)?;
            validate_options(&view, &member.options)?;
            let scope = Scope {
                view,
                binding: binding.clone(),
                bridge: session.into(),
                opened: Instant::now(),
            };
            r.check_single_overlap(
                &scope,
                &Obsolete {
                    restoring: Some(item.id.clone()),
                    ..Default::default()
                },
            )?;
            Ok(scope)
        })?;
        commands::validate_objects(app, &binding, &member.options).await?;
        let review = if member.sql.is_some() {
            Some(sql::inspect_scope(app, binding.clone(), &item.client, session.into()).await?)
        } else {
            None
        };
        member.verify(&binding, review.as_ref())?;

        binding
            .with_authority(&app.state::<Workspaces>(), || {
                clients.access(|r, now| {
                    r.check_restore(item, session)?;
                    r.check_share_capacity(session, 1)?;
                    r.check_single_overlap(
                        &scope,
                        &Obsolete {
                            restoring: Some(item.id.clone()),
                            ..Default::default()
                        },
                    )?;
                    r.check_sql_capacity(session, usize::from(review.is_some()), &HashSet::new())?;
                    let deadline = clients.clock.grant_deadline(now, member.options.minutes);
                    let mut sql = review
                        .as_ref()
                        .map(|review| {
                            r.prepare_sql(
                                review,
                                sql::Limits::guided(&member.options, true),
                                &deadline,
                                &HashSet::new(),
                            )
                        })
                        .transpose()?;
                    let share = Share {
                        view: McpAccessGrant {
                            id: new_id(),
                            client_id: item.client.clone(),
                            scope: scope.view.clone(),
                            options: member.options.clone(),
                            operations: member.operations.clone(),
                            expires_at: None,
                            sql_grant_id: sql.as_ref().map(|g| g.view.id.clone()),
                        },
                        binding: binding.clone(),
                        bridge: session.into(),
                        deadline,
                        set: None,
                        revision: Arc::new(()),
                    };
                    let mut events = vec![(share.audit(), "Verified database access restored", 0)];
                    if let Some(grant) = &mut sql {
                        member.restore_budget(grant);
                        events.push(grant.issuance_receipt());
                    }
                    let mut renewed = (**item).clone();
                    renewed.target = Target::capture(&binding)?;
                    renewed.members[0].target.clone_from(&renewed.target);
                    renewed.id.clone_from(&share.view.id);
                    renewed.members[0].id.clone_from(&share.view.id);
                    if let (Some(saved), Some(grant)) = (&mut renewed.members[0].sql, &sql) {
                        saved.id.clone_from(&grant.view.id);
                    }
                    r.commit_remembered(Some(&item.id), Some(renewed), &events)?;
                    if let Some(grant) = sql {
                        r.install_sql(grant);
                    }
                    r.access.shares.insert(share.view.id.clone(), share);
                    Ok(())
                })
            })
            .await
    }
}
