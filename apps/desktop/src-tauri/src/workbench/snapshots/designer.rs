//! Review one typed additive change on the current Explorer table.
pub(crate) mod execution;
mod journal;
mod source;

use super::{Snapshots, Workbench};
use crate::profile_network::LiveDatabase;
use datastratum_core::{
    DesignerBaseline, DesignerDraft, DesignerError, DesignerErrorKind as Kind,
    DesignerPhase as Phase, DesignerSource, DesignerVerification as Verification, DesignerView,
};
use datastratum_postgres::{
    designer::{self, Baseline, Plan},
    migration::{Failure, MigrationError},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};
use uuid::Uuid;

type Result<T> = std::result::Result<T, DesignerError>;

#[derive(Clone)]
pub(super) struct Runtime {
    directory: PathBuf,
    entry: Arc<Mutex<Option<Entry>>>,
}
impl Runtime {
    pub(super) fn new(path: &Path) -> Self {
        Self {
            directory: path.to_owned(),
            entry: Default::default(),
        }
    }
}

struct Entry {
    baseline: Baseline,
    view: DesignerView,
    previous: Option<String>,
    prepared: Option<Prepared>,
}
struct Prepared {
    writer: LiveDatabase,
    plan: Plan,
    expires: Instant,
}

fn baseline(b: &Baseline) -> DesignerBaseline {
    DesignerBaseline {
        database: b.database.clone(),
        schema: b.schema.clone(),
        table: b.table.clone(),
        login: b.login.clone(),
        role: b.role.clone(),
        server_version: b.server_version.clone(),
        fingerprint: b.fingerprint.clone(),
        can_alter: b.can_alter,
        max_identifier_bytes: b.max_identifier_bytes,
        columns: b.columns.clone(),
        definitions: b.definitions.clone(),
    }
}
fn problem(kind: Kind, message: &str) -> DesignerError {
    DesignerError {
        kind,
        message: message.into(),
        sqlstate: None,
    }
}
fn stale() -> DesignerError {
    problem(
        Kind::Stale,
        "The reviewed source or table changed. Read the current definition again.",
    )
}
fn local(e: super::Error) -> DesignerError {
    if e.kind == datastratum_core::SnapshotErrorKind::Stale {
        return stale();
    }
    problem(
        Kind::Unavailable,
        "The local table designer receipt could not be read or saved.",
    )
}
fn native(e: MigrationError) -> DesignerError {
    let kind = match e.kind {
        _ if e.sqlstate.as_deref() == Some("55P03") => Kind::Busy,
        Failure::Stale => Kind::Stale,
        Failure::Denied => Kind::Denied,
        Failure::Limit => Kind::Limit,
        Failure::Database => Kind::Database,
        Failure::Cancelled | Failure::Interrupted => Kind::Unavailable,
    };
    DesignerError {
        kind,
        message: e.message,
        sqlstate: e.sqlstate,
    }
}
fn draft_entry<'a>(
    slot: &'a mut Option<Entry>,
    source: &DesignerSource,
    id: &str,
) -> Result<&'a mut Entry> {
    slot.as_mut()
        .filter(|e| e.view.source == *source && e.view.baseline_id == id)
        .ok_or_else(stale)
}

#[tauri::command]
pub(crate) async fn pg_designer_open(
    workbench: tauri::State<'_, Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    source: DesignerSource,
    fresh: bool,
) -> Result<DesignerView> {
    let mut slot = snapshots.designer.entry.lock().await;
    let bound = source::bind(&workbench, &source).await?;
    let mut reader = bound.open().await?;
    let prior = journal::read(&snapshots, bound.owner.clone(), None)
        .await
        .map_err(local)?;
    if let Some(r) = &prior
        && (!fresh || !journal::may_start(&r.view))
    {
        bound.check_receipt(&mut reader, &r.plan).await?;
        bound.current(&workbench, &source).await?;
        let mut view = r.view.clone();
        view.source = source;
        *slot = None;
        return Ok(view);
    }
    let b = designer::capture(&mut reader.session, &source.schema, &source.table)
        .await
        .map_err(native)?;
    bound.matches(&b)?;
    bound.current(&workbench, &source).await?;
    let view = DesignerView {
        source,
        baseline_id: Uuid::new_v4().to_string(),
        review_id: None,
        phase: Phase::Draft,
        draft: None,
        sql: Vec::new(),
        baseline: baseline(&b),
        verification: Verification::Unchecked,
        observed: None,
        error: None,
    };
    *slot = Some(Entry {
        baseline: b,
        view: view.clone(),
        previous: prior.and_then(|r| r.view.review_id),
        prepared: None,
    });
    Ok(view)
}

#[tauri::command]
pub(crate) async fn pg_designer_preview(
    workbench: tauri::State<'_, Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    source: DesignerSource,
    baseline_id: String,
    draft: DesignerDraft,
) -> Result<Vec<String>> {
    let mut slot = snapshots.designer.entry.lock().await;
    let entry = draft_entry(&mut slot, &source, &baseline_id)?;
    source::check_selection(&workbench, &source).await?;
    designer::preview(&entry.baseline, &draft).map_err(native)
}

#[tauri::command]
pub(crate) async fn pg_designer_review(
    workbench: tauri::State<'_, Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    source: DesignerSource,
    baseline_id: String,
    draft: DesignerDraft,
) -> Result<DesignerView> {
    let mut slot = snapshots.designer.entry.lock().await;
    let entry = draft_entry(&mut slot, &source, &baseline_id)?;
    entry.prepared = None;
    let bound = source::bind(&workbench, &source).await?;
    bound.matches(&entry.baseline)?;
    let mut writer = bound.open().await?;
    let plan = designer::prepare(&mut writer.session, &entry.baseline, &draft)
        .await
        .map_err(native)?;
    bound.current(&workbench, &source).await?;
    let id = Uuid::new_v4().to_string();
    let expires = Instant::now() + Duration::from_secs(300);
    entry.view.review_id = Some(id.clone());
    entry.view.phase = Phase::Reviewed;
    entry.view.draft = Some(draft);
    entry.view.sql = plan.sql.clone();
    entry.prepared = Some(Prepared {
        writer,
        plan,
        expires,
    });
    let shared = Arc::downgrade(&snapshots.designer.entry);
    tokio::spawn(async move {
        tokio::time::sleep_until(expires).await;
        if let Some(shared) = shared.upgrade()
            && let Some(entry) = shared.lock().await.as_mut()
            && entry.view.review_id.as_ref() == Some(&id)
        {
            entry.prepared = None;
        }
    });
    Ok(entry.view.clone())
}
