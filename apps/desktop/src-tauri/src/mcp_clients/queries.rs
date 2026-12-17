//! One reviewed estimate and an optional, separately consented, unsent SQL editor.
pub(super) mod commands;
mod dispatch;
pub(super) use dispatch::invoke;

use super::*;
use crate::mcp_row_source::{BoundEstimate, RowSource};
use datastratum_core::{EditorSnapshot, McpQueryGrant, McpQueryReview, McpRowScope};
use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::oneshot;
use tokio::time::timeout;

const CHANGED: &str = "The estimate, target or query grant changed. Review a fresh estimate.";
const LIFE: Duration = Duration::from_secs(300);
const HANDOFF: Duration = Duration::from_secs(20);

struct Scope {
    view: McpRowScope,
    source: RowSource,
    started: Instant,
}
struct Review {
    scope: Arc<Scope>,
    view: McpQueryReview,
    plan: BoundEstimate,
}
type Cleanup = Box<
    dyn FnOnce() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync,
>;
struct Draft {
    snapshot: EditorSnapshot,
    release: Option<Cleanup>,
}
impl Draft {
    fn new<R: Runtime>(app: AppHandle<R>, catalog: Uuid, snapshot: EditorSnapshot) -> Result<Self> {
        let id = Uuid::parse_str(&snapshot.editor_id).map_err(|_| CHANGED)?;
        let release: Cleanup = Box::new(move || {
            Box::pin(async move {
                let w = app
                    .state::<crate::workspaces::Workspaces>()
                    .for_session(&catalog.to_string())
                    .await;
                if w.editor_adopted(catalog, id) == Some(false) {
                    let _ = w.close_editor(catalog, id).await;
                }
            })
        });
        Ok(Self {
            snapshot,
            release: Some(release),
        })
    }
    async fn close(mut self) {
        if let Some(release) = self.release.take() {
            release().await
        }
    }
}
impl Drop for Draft {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            tauri::async_runtime::spawn(release());
        }
    }
}
struct Open {
    id: String,
    started: Instant,
    allocating: bool,
    draft: Option<Draft>,
    ack: Option<oneshot::Sender<()>>,
    adopted: bool,
    audit: Audit,
}
struct Grant {
    view: McpQueryGrant,
    deadline: Deadline,
    review: Option<Arc<Review>>,
    audit: Audit,
    open: Option<Open>,
    awaiting_stdout: Option<Instant>,
}
impl Grant {
    fn transition(&mut self, status: &str) {
        self.view.status = status.into();
        self.view.review.sql = String::new();
        self.view.review.after_key = String::new();
        self.view.review.result_json = String::new();
    }
    fn end(&mut self, status: &str) {
        if status == "uncertainEstimate" {
            self.view.allow_editor = false;
        }
        self.transition(status);
        self.awaiting_stdout = None;
        self.review = None;
        self.open = None;
    }
    fn can_open(&self) -> bool {
        self.view.status == "delivered" && self.view.allow_editor && self.review.is_some()
    }
}
#[derive(Default)]
pub(super) struct Slot {
    request: String,
    scope: Option<Arc<Scope>>,
    review: Option<Arc<Review>>,
    grant: Option<Grant>,
}
impl Slot {
    pub(super) fn current(&self) -> bool {
        self.scope.is_some() || self.review.is_some() || self.in_use()
    }
    pub(super) fn in_use(&self) -> bool {
        self.grant.as_ref().is_some_and(|g| {
            matches!(
                g.view.status.as_str(),
                "active" | "pendingEstimate" | "pendingEditor"
            ) || g.can_open()
        })
    }

    pub(super) fn available_operation(&self, clock: &Clock, now: Now) -> Option<&'static str> {
        let grant = self.grant.as_ref()?;
        if grant.review.is_none() || clock.remaining(&grant.deadline, now) == 0 {
            return None;
        }
        if grant.view.status == "active" {
            Some("explain_query")
        } else if grant.can_open() {
            Some("open_in_editor")
        } else {
            None
        }
    }
}

impl Registry {
    pub(super) fn pause_query(&mut self, session: &str) {
        let pending = self
            .queries
            .get(session)
            .and_then(|slot| slot.grant.as_ref())
            .filter(|grant| grant.open.is_some())
            .map(|grant| grant.view.id.clone());
        if let Some(id) = pending {
            self.receipt_warning |= self
                .end_query(
                    session,
                    &id,
                    "changed",
                    "Unsent editor handoff withdrawn on assistant pause",
                )
                .is_err();
        }
    }

    pub(super) fn query_view(&self, owner: &str) -> Option<McpQueryGrant> {
        self.sessions
            .iter()
            .filter(|(_, id)| id.as_str() == owner)
            .find_map(|(s, _)| Some(self.queries.get(s)?.grant.as_ref()?.view.clone()))
    }
    fn query_grant(&self, s: &str, id: &str) -> Result<&Grant> {
        let owner = self.sessions.get(s).ok_or(UNPAIRED)?;
        self.clients
            .get(owner)
            .filter(|c| c.view.connected && matches!(c.view.status.as_str(), "active" | "paired"))
            .ok_or(UNPAIRED)?;
        self.queries
            .get(s)
            .and_then(|v| v.grant.as_ref())
            .filter(|g| g.view.id == id)
            .ok_or_else(|| CHANGED.into())
    }
    fn end_query(&mut self, s: &str, id: &str, status: &str, event: &'static str) -> Result<()> {
        self.query_grant(s, id)?;
        let grant = self
            .queries
            .get_mut(s)
            .and_then(|s| s.grant.as_mut())
            .ok_or(CHANGED)?;
        if grant.review.is_none() && grant.open.is_none() && grant.awaiting_stdout.is_none() {
            return Err(CHANGED.into());
        }
        // Preserve the original terminal decision when a queued database check returns late.
        // Preserve uncertainty if a handoff has already been attempted.
        let status = match grant.view.status.as_str() {
            "pendingEstimate" | "uncertainEstimate" => "uncertainEstimate",
            "pendingEditor" | "uncertainEditor" => "uncertainEditor",
            _ => status,
        };
        grant.end(status);
        self.store
            .scoped(&grant.audit, event, grant.view.review.columns.len())
    }
    pub(super) fn close_query(&mut self, s: &str) {
        self.query_stdout.remove(s);
        if let Some(g) = self.queries.remove(s).and_then(|s| s.grant) {
            self.receipt_warning |= self
                .store
                .scoped(
                    &g.audit,
                    "Query grant session closed",
                    g.view.review.columns.len(),
                )
                .is_err();
        }
    }
    pub(super) fn prune_queries(&mut self, clock: &Clock, now: Now) -> Result<()> {
        let mut expired = Vec::new();
        for (s, slot) in &mut self.queries {
            if slot
                .scope
                .as_ref()
                .is_some_and(|s| s.started.elapsed() >= LIFE)
            {
                slot.scope = None;
                slot.review = None
            }
            if let Some(g) = &slot.grant {
                let reason = if g.review.is_some() && clock.remaining(&g.deadline, now) == 0 {
                    Some(("expired", "Query grant expired"))
                } else if g
                    .awaiting_stdout
                    .is_some_and(|started| started.elapsed() >= HANDOFF)
                {
                    if g.view.status == "pendingEditor" {
                        Some(("uncertainEditor", "Editor STDIO acknowledgement timed out"))
                    } else {
                        Some((
                            "uncertainEstimate",
                            "Estimate STDIO acknowledgement timed out",
                        ))
                    }
                } else if g
                    .open
                    .as_ref()
                    .is_some_and(|o| o.started.elapsed() >= HANDOFF)
                {
                    Some(("uncertainEditor", "Editor handoff unconfirmed"))
                } else {
                    None
                };
                if let Some((status, event)) = reason {
                    expired.push((s.clone(), g.view.id.clone(), status, event));
                }
            }
        }
        for (s, id, status, event) in expired {
            self.end_query(&s, &id, status, event)?;
        }
        Ok(())
    }
    pub(super) fn query_flushed(&mut self, session: &str, id: &str, editor: bool) -> Result<()> {
        let key = (id.to_owned(), editor);
        let pending = self.query_stdout.get_mut(session).ok_or(CHANGED)?;
        let audit = pending.get(&key).ok_or(CHANGED)?;
        self.store.scoped(
            audit,
            if editor {
                "Editor receipt delivered to STDIO"
            } else {
                "Estimate delivered to STDIO"
            },
            0,
        )?;
        pending.remove(&key);
        if let Some(g) = self
            .queries
            .get_mut(session)
            .and_then(|s| s.grant.as_mut())
            .filter(|g| g.view.id == id)
        {
            if editor && matches!(g.view.status.as_str(), "pendingEditor" | "uncertainEditor") {
                g.end("opened");
            }
            if !editor
                && matches!(
                    g.view.status.as_str(),
                    "pendingEstimate" | "uncertainEstimate"
                )
            {
                g.awaiting_stdout = None;
                g.transition("delivered");
                if !g.view.allow_editor {
                    g.review = None
                }
            }
        }
        Ok(())
    }
    fn query_request(&self, request: &str) -> Result<(String, String, Arc<Review>)> {
        self.queries
            .iter()
            .find_map(|(s, slot)| {
                let g = slot.grant.as_ref()?;
                let o = g.open.as_ref()?;
                (o.id == request
                    && o.started.elapsed() < HANDOFF
                    && !o.adopted
                    && o.ack.as_ref().is_some_and(|a| !a.is_closed()))
                .then_some((s.clone(), g.view.id.clone(), g.review.clone()?))
            })
            .ok_or_else(|| CHANGED.into())
    }
}

async fn estimate<R: Runtime>(
    app: &AppHandle<R>,
    scope: &Scope,
    columns: &[String],
    after: &str,
) -> Result<BoundEstimate> {
    let clients = app.state::<McpClients>();
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other PostgreSQL reviews are in progress.")?;
    let plan = timeout(
        TOOL_LIMIT,
        scope.source.estimate(
            &app.state::<crate::workspaces::Workspaces>()
                .for_session(scope.source.session_id())
                .await
                .workbench,
            &app.state::<Profiles>(),
            columns,
            after,
        ),
    )
    .await
    .map_err(|_| "Checking the PostgreSQL estimate timed out.")??;
    if plan.result_json.len() > 4096 || !(1..=64).contains(&plan.node_count) {
        return Err(CHANGED.into());
    }
    Ok(plan)
}
async fn recheck<R: Runtime>(app: &AppHandle<R>, review: &Review) -> Result<()> {
    if estimate(
        app,
        &review.scope,
        &review.view.columns,
        &review.view.after_key,
    )
    .await?
        != review.plan
    {
        return Err(CHANGED.into());
    }
    Ok(())
}
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
impl McpClients {
    pub(crate) fn hold_next_query_estimate(&self) -> comparison::HeldComparison {
        let (arrived, ready) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        *self.query_gate.lock().unwrap() = Some((arrived, gate));
        comparison::HeldComparison { ready, release }
    }
    async fn pause_query_fixture(&self) {
        let gate = self.query_gate.lock().unwrap().take();
        if let Some((arrived, gate)) = gate {
            let _ = arrived.send(());
            let _ = timeout(Duration::from_secs(10), gate).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grants_and_late_flushes_are_bound_to_the_actual_session_operation_and_generation() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Registry::open(dir.path()).unwrap();
        let clock = Clock::new();
        let now = clock.now().unwrap();
        let p = Peer {
            session: "01".repeat(16),
            label: "Query test".into(),
            bridge_key: "02".repeat(32),
            client_key: None,
        };
        let Pairing::Code(code) = r.opened(&clock, now, &p).unwrap() else {
            panic!("new pairing expected")
        };
        let owner = r.pairs.values().next().unwrap().view.id.clone();
        r.confirm(&owner, &code).unwrap();
        let id = new_id();
        let audit = Audit {
            client: owner.clone(),
            grant: id.clone(),
            profile: new_id(),
            revision: 3,
            operation: Some(new_id()),
            tool: Some("explain_query"),
        };
        let review = McpQueryReview {
            id: new_id(),
            scope: McpRowScope {
                id: new_id(),
                connection_name: "fixture".into(),
                connection_revision: "3".into(),
                database: "local".into(),
                schema: "public".into(),
                table: "orders".into(),
                role: "ds_mcp_reader".into(),
                primary_key: "id".into(),
                columns: vec![],
            },
            columns: vec!["id".into()],
            after_key: "7".into(),
            sql: "SELECT id".into(),
            result_json: r#"{"nodes":[]}"#.into(),
            node_count: 0,
        };
        let deadline = clock.deadline(now, Duration::from_secs(900));
        let view = McpQueryGrant {
            id: id.clone(),
            expires_at: deadline.expires().unwrap(),
            status: "pendingEstimate".into(),
            allow_editor: true,
            review,
        };
        r.queries.entry(p.session.clone()).or_default().grant = Some(Grant {
            view,
            deadline,
            review: None,
            open: None,
            audit: audit.clone(),
            awaiting_stdout: Some(Instant::now() - HANDOFF),
        });
        r.query_stdout
            .entry(p.session.clone())
            .or_default()
            .insert((id.clone(), false), audit);
        assert!(
            r.queries[&p.session].in_use(),
            "an in-flight receipt reserves its grant"
        );
        assert!(r.query_grant("wrong session", &id).is_err());
        assert!(r.query_flushed("wrong session", &id, false).is_err());
        assert!(r.query_flushed(&p.session, &id, true).is_err());
        r.prune_queries(&clock, now).unwrap();
        let g = r.query_grant(&p.session, &id).unwrap();
        assert_eq!(g.view.status, "uncertainEstimate");
        assert!(
            !r.queries[&p.session].in_use(),
            "a terminal timeout permits a new review"
        );
        assert!(
            !g.view.allow_editor
                && g.view.review.after_key.is_empty()
                && g.view.review.sql.is_empty()
        );
        r.query_flushed(&p.session, &id, false).unwrap();
        let delivered = r.query_grant(&p.session, &id).unwrap();
        assert_eq!(delivered.view.status, "delivered");
        assert!(!delivered.can_open());
        assert!(r.end_query(&p.session, &id, "changed", "Withheld").is_err());
        assert!(r.query_flushed(&p.session, &id, false).is_err());
        r.close(&p.session).unwrap();
        assert!(r.query_view(&owner).is_none());
    }
}
