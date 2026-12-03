//! A provisional editor has no Run authority until its exact visible SQL and
//! workspace, file, profile and session authorities are acknowledged together.
use super::*;
use datastratum_core::{EditorSnapshot, EditorTransaction, McpQueryOpen, PortableDraft};
use sha2::{Digest, Sha256};

const HANDOFF: Duration = Duration::from_secs(30);
type Cleanup = Box<
    dyn FnOnce() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync,
>;
struct Lease {
    snapshot: EditorSnapshot,
    cleanup: Option<Cleanup>,
}
impl Lease {
    fn new<R: Runtime>(app: AppHandle<R>, session: Uuid, snapshot: EditorSnapshot) -> Result<Self> {
        let editor = Uuid::parse_str(&snapshot.editor_id).map_err(|_| STALE)?;
        let cleanup: Cleanup = Box::new(move || {
            Box::pin(async move {
                let w = app
                    .state::<crate::workspaces::Workspaces>()
                    .for_session(&session.to_string())
                    .await;
                if w.editor_adopted(session, editor) == Some(false) {
                    let _ = w.close_editor(session, editor).await;
                }
            })
        });
        Ok(Self {
            snapshot,
            cleanup: Some(cleanup),
        })
    }
    async fn close(mut self) {
        if let Some(release) = self.cleanup.take() {
            release().await
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(release) = self.cleanup.take() {
            tauri::async_runtime::spawn(release());
        }
    }
}
#[derive(Clone)]
struct Request {
    id: String,
    workspace: String,
    fingerprint: String,
    generation: u64,
    reference: String,
    profile: PortableProfile,
    session: String,
    path: String,
    sql_hash: String,
}
pub(super) struct Pending {
    request: Request,
    started: Instant,
    draft: Option<Lease>,
    source: Option<Arc<crate::ai_context::source::Source>>,
}
impl Pending {
    pub(super) fn mapping_is_stale(&self, view: &PortableWorkspaceView) -> bool {
        self.request.workspace == view.id
            && self.request.fingerprint == view.fingerprint
            && view.references.iter().any(|r| {
                r.stale
                    && r.id == self.request.reference
                    && r.mapping.as_ref() == Some(&self.request.profile)
            })
    }
    pub(super) fn expired(&self) -> bool {
        self.started.elapsed() >= HANDOFF
    }
}
impl State {
    fn validate_request(&mut self, request: &Request) -> Result<()> {
        self.refresh(&request.workspace)?;
        let pending = self
            .pending
            .as_ref()
            .filter(|p| p.request.id == request.id && !p.expired())
            .ok_or(STALE)?;
        let profile = self.bound(&request.workspace, &request.fingerprint, &request.reference)?;
        let active = self.active(&request.workspace)?;
        let snapshot = active.snapshot.as_ref().ok_or(STALE)?;
        if active.generation != request.generation
            || pending.request.profile != profile
            || !snapshot
                .queries
                .iter()
                .any(|q| q.path == request.path && q.connection == request.reference)
        {
            return Err(STALE.into());
        }
        Ok(())
    }
    fn release(&mut self, id: &str) -> Option<Lease> {
        if self.pending.as_ref().is_some_and(|p| p.request.id == id) {
            return self.pending.take().and_then(|p| p.draft);
        }
        None
    }
}
fn hash(sql: &str) -> String {
    format!("{:x}", Sha256::digest(sql.as_bytes()))
}
#[tauri::command]
pub(crate) async fn portable_draft<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
    fingerprint: String,
    path: String,
    session_id: String,
) -> Result<PortableDraft> {
    let workspace = app.state::<PortableWorkspace>();
    let catalog = Uuid::parse_str(&session_id).map_err(|_| STALE)?;
    let (request, sql) = workspace.access(|s| {
        s.refresh(&workspace_id)?;
        let (_, snapshot) = s.checked(&workspace_id, &fingerprint, true)?;
        let query = snapshot
            .queries
            .iter()
            .find(|q| q.path == path)
            .ok_or(STALE)?;
        let sql = snapshot
            .files
            .iter()
            .find(|f| f.path == path)
            .ok_or(STALE)?
            .content
            .clone();
        let profile = s.bound(&workspace_id, &fingerprint, &query.connection)?;
        let request = Request {
            id: Uuid::new_v4().to_string(),
            workspace: workspace_id.clone(),
            fingerprint: fingerprint.clone(),
            generation: s.active(&workspace_id)?.generation,
            reference: query.connection.clone(),
            profile,
            session: session_id.clone(),
            path: path.clone(),
            sql_hash: hash(&sql),
        };
        if s.pending.is_some() {
            return Err("A workspace SQL draft is already opening.".into());
        }
        s.pending = Some(Pending {
            request: request.clone(),
            started: Instant::now(),
            draft: None,
            source: None,
        });
        Ok((request, sql))
    })?;
    let expiry_app = app.clone();
    let expiring = request.id.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(HANDOFF).await;
        let _ = expiry_app.state::<PortableWorkspace>().inspection(|s| {
            s.release(&expiring);
            Ok(())
        });
    });
    let w = app
        .state::<crate::workspaces::Workspaces>()
        .for_session(&session_id)
        .await;
    let p = app.state::<Profiles>();
    let result = async {
        let source =
            Arc::new(portable_profile::source(&w, &p, &session_id, &request.profile).await?);
        source
            .with_authority(&w, &p, || {
                workspace.access(|s| s.validate_request(&request))
            })
            .await?;
        let snapshot = w.open_external_draft(catalog, &source.native).await?;
        let lease = Lease::new(app.clone(), catalog, snapshot.clone())?;
        let mut lease = Some(lease);
        let result = source
            .with_authority(&w, &p, || {
                workspace.access(|s| {
                    s.validate_request(&request)?;
                    let pending = s.pending.as_mut().ok_or(STALE)?;
                    if snapshot.connection_id != request.profile.id
                        || snapshot.connection_revision != request.profile.revision
                    {
                        return Err(PROFILE.into());
                    }
                    pending.source = Some(source.clone());
                    pending.draft = lease.take();
                    Ok(())
                })
            })
            .await;
        if let Some(orphan) = lease {
            orphan.close().await
        }
        result?;
        Ok(PortableDraft {
            request_id: request.id.clone(),
            open: McpQueryOpen {
                editor: snapshot,
                session_id,
                connection_id: request.profile.id.clone(),
                connection_revision: request.profile.revision,
                sql,
                sql_fingerprint: request.sql_hash.clone(),
            },
        })
    }
    .await;
    if result.is_err() {
        portable_release(app, request.id).await?;
    }
    result
}
#[tauri::command]
pub(crate) async fn portable_opened<R: Runtime>(
    app: AppHandle<R>,
    request_id: String,
    sql_fingerprint: String,
    editor_id: String,
) -> Result<()> {
    let workspace = app.state::<PortableWorkspace>();
    let (request, original) = workspace.inspection(|s| {
        s.pending
            .as_ref()
            .filter(|p| p.request.id == request_id)
            .and_then(|p| {
                p.source
                    .as_ref()
                    .map(|source| (p.request.clone(), source.clone()))
            })
            .ok_or_else(|| STALE.into())
    })?;
    let w = app
        .state::<crate::workspaces::Workspaces>()
        .for_session(&request.session)
        .await;
    let p = app.state::<Profiles>();
    let result = async {
        let catalog = Uuid::parse_str(&request.session).map_err(|_| STALE)?;
        let editor = Uuid::parse_str(&editor_id).map_err(|_| STALE)?;
        if request.sql_hash != sql_fingerprint {
            return Err(STALE.into());
        }
        let current = portable_profile::source(&w, &p, &request.session, &request.profile).await?;
        if current.native != original.native
            || current.authority != original.authority
            || current.target != original.target
        {
            return Err(PROFILE.into());
        }
        original
            .with_authority(&w, &p, || {
                workspace.access(|s| {
                    s.validate_request(&request)?;
                    let lease = s
                        .pending
                        .as_mut()
                        .and_then(|p| p.draft.as_mut())
                        .filter(|l| l.snapshot.editor_id == editor_id)
                        .ok_or(STALE)?;
                    let current = w.attached_editor(catalog, editor)?.peek();
                    if w.editor_adopted(catalog, editor) != Some(false)
                        || current.connection_id != request.profile.id
                        || current.connection_revision != request.profile.revision
                        || current.transaction != EditorTransaction::Idle
                        || current.batch.is_some()
                    {
                        return Err(STALE.into());
                    }
                    w.mark_editor_adopted(catalog, editor)?;
                    lease.cleanup = None;
                    s.pending = None;
                    Ok(())
                })
            })
            .await
    }
    .await;
    if result.is_err() {
        portable_release(app, request.id).await?;
    }
    result
}
#[tauri::command]
pub(crate) async fn portable_release<R: Runtime>(
    app: AppHandle<R>,
    request_id: String,
) -> Result<()> {
    let lease = app
        .state::<PortableWorkspace>()
        .inspection(|s| Ok(s.release(&request_id)))?;
    if let Some(lease) = lease {
        lease.close().await
    }
    Ok(())
}
