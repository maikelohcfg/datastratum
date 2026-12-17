//! One-use disclosures bound to the reviewed page and the authenticated companion.
pub(super) mod commands;
mod dispatch;

use super::*;
use crate::mcp_row_source::{BoundPage, RowSource};
use datastratum_core::{McpRowGrant, McpRowReview, McpRowScope};
pub(super) use dispatch::invoke;
use store::RowAudit;
use tauri::{AppHandle, Manager, Runtime};

const CHANGED: &str = "The reviewed page, source or access changed. Review a fresh page.";
const REVIEW_LIFE: Duration = Duration::from_secs(300);

struct Scope {
    view: McpRowScope,
    source: RowSource,
    started: Instant,
}
struct Review {
    view: McpRowReview,
    scope: Arc<Scope>,
    page: BoundPage,
}
struct Grant {
    id: String,
    expires: String,
    review: Arc<Review>,
    deadline: Deadline,
    audit: RowAudit,
}
impl Grant {
    fn view(&self, status: &str) -> McpRowGrant {
        let mut review = self.review.view.clone();
        if status != "active" {
            review.result_json = String::new();
            review.after_key = None;
        }
        McpRowGrant {
            id: self.id.clone(),
            expires_at: self.expires.clone(),
            status: status.into(),
            review,
        }
    }
}
#[derive(Default)]
pub(super) struct Slot {
    request: String,
    scope: Option<Arc<Scope>>,
    review: Option<Arc<Review>>,
    grant: Option<Grant>,
    // Terminal receipts retain counts and labels only. The original page is dropped.
    pub(super) receipt: Option<McpRowGrant>,
}

impl Slot {
    pub(super) fn current(&self) -> bool {
        self.scope.is_some() || self.review.is_some() || self.has_grant()
    }
    pub(super) fn has_grant(&self) -> bool {
        self.grant.is_some()
    }

    pub(super) fn can_discover(&self, clock: &Clock, now: Now) -> bool {
        self.grant
            .as_ref()
            .is_some_and(|grant| clock.remaining(&grant.deadline, now) > 0)
    }
}

impl Registry {
    pub(super) fn row_view(&self, owner: &str) -> Option<McpRowGrant> {
        self.sessions
            .iter()
            .filter(|(_, id)| id.as_str() == owner)
            .find_map(|(s, _)| {
                let slot = self.rows.get(s)?;
                slot.grant
                    .as_ref()
                    .map(|g| g.view("active"))
                    .or_else(|| slot.receipt.clone())
            })
    }
    fn row_grant(&self, session: &str, id: &str) -> Result<&Grant> {
        let owner = self.sessions.get(session).ok_or(UNPAIRED)?;
        self.clients
            .get(owner)
            .filter(|c| c.view.connected && matches!(c.view.status.as_str(), "active" | "paired"))
            .ok_or(UNPAIRED)?;
        self.rows
            .get(session)
            .and_then(|s| s.grant.as_ref())
            .filter(|g| g.id == id)
            .ok_or_else(|| CHANGED.into())
    }
    fn end_row(
        &mut self,
        session: &str,
        id: &str,
        status: &'static str,
        event: &'static str,
    ) -> Result<()> {
        self.row_grant(session, id)?;
        let slot = self.rows.get_mut(session).ok_or(CHANGED)?;
        let g = slot.grant.take().ok_or(CHANGED)?;
        slot.receipt = Some(g.view(status));
        self.store.row(&g.audit, event)
    }
    pub(super) fn close_row(&mut self, session: &str) {
        self.row_stdout.remove(session);
        if let Some(slot) = self.rows.remove(session)
            && let Some(g) = slot.grant
        {
            self.receipt_warning |= self
                .store
                .row(&g.audit, "Row grant ended with session")
                .is_err();
        }
    }
    pub(super) fn prune_rows(&mut self, clock: &Clock, now: Now) -> Result<()> {
        let mut expired = vec![];
        for (session, s) in &mut self.rows {
            if let Some(g) = &s.grant
                && clock.remaining(&g.deadline, now) == 0
            {
                expired.push((session.clone(), g.id.clone()));
            }
            if s.scope
                .as_ref()
                .is_some_and(|v| v.started.elapsed() >= REVIEW_LIFE)
            {
                s.scope = None;
                s.review = None;
            }
        }
        for (session, id) in expired {
            self.end_row(&session, &id, "expired", "Row grant expired")?;
        }
        Ok(())
    }
    pub(super) fn row_flushed(&mut self, session: &str, grant: &str) -> Result<()> {
        let pending = self.row_stdout.get_mut(session).ok_or(CHANGED)?;
        let audit = pending.get(grant).ok_or(CHANGED)?;
        self.store
            .row(audit, "Reviewed row page delivered to STDIO")?;
        pending.remove(grant);
        if let Some(receipt) = self
            .rows
            .get_mut(session)
            .and_then(|slot| slot.receipt.as_mut())
            && receipt.id == grant
            && receipt.status == "uncertain"
        {
            receipt.status = "delivered".into();
        }
        Ok(())
    }
}

async fn checked_page<R: Runtime>(
    app: &AppHandle<R>,
    scope: &Scope,
    columns: &[String],
    after: Option<&str>,
    limit: u32,
) -> Result<BoundPage> {
    let clients = app.state::<McpClients>();
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other database reads are in progress.")?;
    let page = tokio::time::timeout(
        TOOL_LIMIT,
        scope.source.page(
            &app.state::<crate::workspaces::Workspaces>()
                .for_session(scope.source.session_id())
                .await
                .workbench,
            &app.state::<Profiles>(),
            columns,
            after,
            limit,
        ),
    )
    .await
    .map_err(|_| "Checking the reviewed page timed out.")??;
    if page.result_json.len() > 4096 || page.row_count > limit {
        return Err("The complete row page exceeds its disclosure limit.".into());
    }
    Ok(page)
}
async fn recheck<R: Runtime>(app: &AppHandle<R>, review: &Review) -> Result<()> {
    let current = checked_page(
        app,
        &review.scope,
        &review.view.columns,
        review.view.after_key.as_deref(),
        review.view.limit,
    )
    .await?;
    if current != review.page {
        return Err(CHANGED.into());
    }
    Ok(())
}
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
impl McpClients {
    pub(crate) fn hold_next_row_read(&self) -> comparison::HeldComparison {
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, gate) = tokio::sync::oneshot::channel();
        *self.row_gate.lock().unwrap() = Some((arrived, gate));
        comparison::HeldComparison { ready, release }
    }
    async fn pause_row_fixture(&self) {
        let gate = self.row_gate.lock().unwrap().take();
        if let Some((arrived, gate)) = gate {
            let _ = arrived.send(());
            let _ = tokio::time::timeout(Duration::from_secs(10), gate).await;
        }
    }
}
