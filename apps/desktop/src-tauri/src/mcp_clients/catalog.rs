//! Session-only consent for four exact discovery responses. Other grants never
//! acquire these tools through pairing or role membership.
use super::*;
use datastratum_core::{
    McpCatalogEdge, McpCatalogGrant, McpCatalogObject, McpCatalogPair, McpCatalogReview,
    McpCatalogScope,
};
use datastratum_mcp_bridge::CatalogTool;
use datastratum_postgres::ai_context::edges::{self, Edge};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager, Runtime};

mod commands;
pub(crate) use commands::*;
const CHANGED: &str =
    "The catalog review or its authority changed. Review this relationship again.";
const REVIEW_LIFE: Duration = Duration::from_secs(300);
struct Scope {
    source: Source,
    view: McpCatalogScope,
    edges: Vec<Edge>,
    started: Instant,
}
struct Review {
    scope: Arc<Scope>,
    view: McpCatalogReview,
    edge: Edge,
    payload: Value,
    handle: String,
}
struct Active {
    review: Arc<Review>,
    deadline: Deadline,
    view: McpCatalogGrant,
}
#[derive(Default)]
pub(super) struct Slot {
    request: String,
    scope: Option<Arc<Scope>>,
    review: Option<Arc<Review>>,
    active: Option<Active>,
    receipt: Option<McpCatalogGrant>,
}

impl Slot {
    pub(super) fn view(&self) -> Option<McpCatalogGrant> {
        self.active.as_ref().map(|grant| grant.view.clone())
    }

    pub(super) fn current(&self) -> bool {
        self.active.is_some() || self.review.is_some() || self.scope.is_some()
    }
}
fn exact_edge(from: &McpCatalogObject, to: &McpCatalogObject, edge: &Edge) -> McpCatalogEdge {
    McpCatalogEdge {
        constraint: edge.constraint.clone(),
        from: from.clone(),
        to: to.clone(),
        pairs: edge
            .pairs
            .iter()
            .map(|(a, b)| McpCatalogPair {
                from: a.clone(),
                to: b.clone(),
            })
            .collect(),
    }
}
fn payload(handle: &str, edge: &McpCatalogEdge) -> Result<Value> {
    let mut objects = vec![&edge.from];
    if edge.from != edge.to {
        objects.push(&edge.to);
    }
    let value = json!({
        "list_connections":{"connections":[{"connection":handle}]},
        "get_connection_capabilities":{"operations":["list_connections","get_connection_capabilities","list_objects","get_relationships"]},
        "list_objects":{"objects":objects},
        "get_relationships":{"relationships":[edge]},
    });
    if value.to_string().len() > 4096 {
        return Err("The exact relationship disclosure exceeds four KiB.".into());
    }
    Ok(value)
}
async fn read<R: Runtime>(
    app: &AppHandle<R>,
    src: &Source,
    from: &McpCatalogObject,
    to: &McpCatalogObject,
) -> Result<Vec<Edge>> {
    let clients = app.state::<McpClients>();
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other metadata reads are in progress.")?;
    let w = app
        .state::<crate::workspaces::Workspaces>()
        .for_session(&src.target.session_id)
        .await;
    let p = app.state::<Profiles>();
    tokio::time::timeout(TOOL_LIMIT, async {
        src.check(&w, &p).await?;
        let mut live = src.connect(&p).await?;
        edges::observe(
            &mut live.session,
            &src.native,
            &from.schema,
            &from.table,
            &to.schema,
            &to.table,
        )
        .await
    })
    .await
    .map_err(|_| "The restricted relationship read timed out.")?
}
async fn recheck<R: Runtime>(app: &AppHandle<R>, review: &Review) -> Result<()> {
    let scope = &review.scope;
    let found = read(app, &scope.source, &scope.view.from, &scope.view.to).await?;
    if found.iter().any(|edge| edge == &review.edge) {
        Ok(())
    } else {
        Err(CHANGED.into())
    }
}
fn receipt(slot: &mut Slot, status: &str) -> Option<McpCatalogGrant> {
    let mut view = slot.active.take()?.view;
    view.status = status.into();
    slot.scope = None;
    slot.review = None;
    slot.receipt = Some(view.clone());
    Some(view)
}
impl Registry {
    pub(super) fn prune_catalog(&mut self, clock: &Clock, now: Now) -> Result<()> {
        for (session, slot) in &mut self.catalogs {
            if slot
                .active
                .as_ref()
                .is_some_and(|g| clock.remaining(&g.deadline, now) == 0)
            {
                receipt(slot, "expired");
                if let Some(owner) = self.sessions.get(session) {
                    self.store.event(owner, "Relationship grant expired", 0)?;
                }
            } else if slot.active.is_none()
                && slot
                    .scope
                    .as_ref()
                    .is_some_and(|s| s.started.elapsed() >= REVIEW_LIFE)
            {
                slot.scope = None;
                slot.review = None;
            }
        }
        Ok(())
    }
    pub(super) fn close_catalog(&mut self, session: &str) {
        if self
            .catalogs
            .remove(session)
            .is_some_and(|s| s.active.is_some())
            && let Some(owner) = self.sessions.get(session)
        {
            self.receipt_warning |= self
                .store
                .event(owner, "Relationship grant ended with session", 0)
                .is_err();
        }
    }

    /// Context can name the legacy discovery tool without reading the relationship.
    pub(super) fn can_discover_relationship(&self, session: &str, clock: &Clock, now: Now) -> bool {
        self.sessions
            .get(session)
            .is_some_and(|owner| self.comparison_session(owner).ok().as_deref() == Some(session))
            && self
                .catalogs
                .get(session)
                .and_then(|slot| slot.active.as_ref())
                .is_some_and(|grant| clock.remaining(&grant.deadline, now) > 0)
    }
}

/// A mixed discovery response prepares the reviewed relationship without handing
/// its payload to a temporary sink. The final send still owns the original checks.
pub(super) struct ConnectionDiscovery {
    owner: String,
    review: Arc<Review>,
    pub(super) binding: crate::workbench::ai_catalog::CatalogBinding,
}

impl ConnectionDiscovery {
    pub(super) async fn prepare<R: Runtime>(
        app: &AppHandle<R>,
        session: &str,
    ) -> Result<Option<Self>> {
        let clients = app.state::<McpClients>();
        let candidate = clients.access(|registry, _| {
            let owner = registry.sessions.get(session).ok_or(UNPAIRED)?;
            if registry.comparison_session(owner).ok().as_deref() != Some(session) {
                return Ok(None);
            }
            Ok(registry
                .catalogs
                .get(session)
                .and_then(|slot| slot.active.as_ref())
                .map(|active| (owner.clone(), active.review.clone())))
        })?;
        let Some((owner, review)) = candidate else {
            return Ok(None);
        };
        let src = &review.scope.source;
        let workspaces = app.state::<crate::workspaces::Workspaces>();
        let workspace = workspaces.for_session(&src.target.session_id).await;
        // Capture first, then check the original native authority and exact edge.
        // A later change in either binding invalidates final publication.
        let binding = crate::workbench::ai_catalog::bind(
            &workspaces,
            workspace.owner(),
            workspace.key(),
            &src.target.session_id,
        )
        .await;
        if let Ok(binding) = binding
            && recheck(app, &review).await.is_ok()
        {
            return Ok(Some(Self {
                owner,
                review,
                binding,
            }));
        }
        clients.access(|registry, _| {
            if let Some(slot) = registry.catalogs.get_mut(session)
                && slot
                    .active
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(&current.review, &review))
            {
                receipt(slot, "changed");
                registry
                    .store
                    .event(&owner, "Relationship disclosure withheld", 0)?;
            }
            Ok(None)
        })
    }

    pub(super) fn entry(
        &self,
        registry: &Registry,
        session: &str,
        clock: &Clock,
        now: Now,
    ) -> Option<Value> {
        let active = registry.catalogs.get(session)?.active.as_ref()?;
        if registry.comparison_session(&self.owner).ok().as_deref() != Some(session)
            || !Arc::ptr_eq(&active.review, &self.review)
            || clock.remaining(&active.deadline, now) == 0
        {
            return None;
        }
        self.review.payload["list_connections"]["connections"]
            .get(0)
            .cloned()
    }

    pub(super) fn audit(&self) -> Audit {
        let src = &self.review.scope.source;
        Audit {
            client: self.owner.clone(),
            grant: self.review.handle.clone(),
            profile: src.owner.to_string(),
            revision: src.target.connection_revision,
            operation: Some(new_id()),
            tool: Some("list_connections"),
        }
    }
}

pub(super) async fn dispatch<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    tool: CatalogTool,
    send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
) -> Result<()> {
    let clients = app.state::<McpClients>();
    let review = clients.access(|r, _| {
        let epoch = r.activity_epoch(session)?;
        let owner = r.sessions.get(session).ok_or(UNPAIRED)?;
        if r.comparison_session(owner)? != session {
            return Err(UNPAIRED.into());
        }
        let active = r.catalogs.get(session).and_then(|s| s.active.as_ref());
        if matches!(tool, CatalogTool::Connections) && active.is_none() {
            return if send("{\"connections\":[]}") {
                Ok(None)
            } else {
                Err(CHANGED.into())
            };
        }
        let g = active.ok_or(CHANGED)?;
        if tool.connection().is_some_and(|h| h != g.review.handle) {
            return Err(CHANGED.into());
        }
        Ok(Some((owner.clone(), g.review.clone(), epoch)))
    })?;
    let Some((owner, review, epoch)) = review else {
        return Ok(());
    };
    if recheck(app, &review).await.is_err() {
        clients.access(|r, _| {
            if let Some(slot) = r.catalogs.get_mut(session)
                && slot
                    .active
                    .as_ref()
                    .is_some_and(|g| Arc::ptr_eq(&g.review, &review))
            {
                receipt(slot, "changed");
                r.store
                    .event(&owner, "Relationship disclosure withheld", 0)?;
            }
            Ok(())
        })?;
        return Err(CHANGED.into());
    }
    let src = &review.scope.source;
    src.with_authority(
        &app.state::<crate::workspaces::Workspaces>()
            .for_session(&src.target.session_id)
            .await
            .workbench,
        &app.state::<Profiles>(),
        || {
            clients.access(|r, _| {
                r.check_activity(session, epoch)?;
                if r.comparison_session(&owner)? != session {
                    return Err(CHANGED.into());
                }
                let active = r
                    .catalogs
                    .get(session)
                    .and_then(|s| s.active.as_ref())
                    .filter(|g| Arc::ptr_eq(&g.review, &review))
                    .ok_or(CHANGED)?;
                let audit = Audit {
                    client: owner,
                    grant: review.handle.clone(),
                    profile: src.owner.to_string(),
                    revision: src.target.connection_revision,
                    operation: Some(new_id()),
                    tool: Some(tool.name()),
                };
                let bytes = review.payload.get(tool.name()).ok_or(CHANGED)?.to_string();
                r.store.scoped(&audit, "Catalog disclosure admitted", 0)?;
                if clients
                    .clock
                    .remaining(&active.deadline, clients.clock.now()?)
                    == 0
                {
                    return Err(CHANGED.into());
                }
                let sent = send(&bytes);
                let result = if sent {
                    "Catalog handed to paired bridge"
                } else {
                    "Catalog handoff unconfirmed"
                };
                r.receipt_warning |= r.store.scoped(&audit, result, 0).is_err();
                if sent { Ok(()) } else { Err(CHANGED.into()) }
            })
        },
    )
    .await
}
