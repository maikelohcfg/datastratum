//! Review one typed additive change on the current Explorer table, or the creation of a
//! table whose name is still free in the current Explorer schema.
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
    collections::VecDeque,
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
    entries: Arc<Mutex<VecDeque<Entry>>>,
}
impl Runtime {
    pub(super) fn new(path: &Path) -> Self {
        Self {
            directory: path.to_owned(),
            entries: Default::default(),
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
fn expired() -> DesignerError {
    problem(
        Kind::Expired,
        "No transaction was admitted for this review. Read the current table and review the SQL again.",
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
    slot: &'a mut VecDeque<Entry>,
    source: &DesignerSource,
    id: &str,
) -> Result<&'a mut Entry> {
    slot.iter_mut()
        .find(|e| e.view.source == *source && e.view.baseline_id == id)
        .ok_or_else(stale)
}

#[tauri::command]
pub(crate) async fn pg_designer_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    source: DesignerSource,
    fresh: bool,
    create: Option<bool>,
) -> Result<DesignerView> {
    let create = create.unwrap_or(false);
    let mut slot = snapshots.designer.entries.lock().await;
    let bound = source::bind(&workbench, &source).await?;
    let mut reader = bound.open().await?;
    // A table that does not exist yet is identified by its schema and the role that
    // would own it; receipts for its creation are kept apart from any table's receipts.
    let current = if create {
        designer::schema_authority(&mut reader.session, &source.schema, &source.table).await
    } else {
        designer::authority(&mut reader.session, &source.schema, &source.table).await
    }
    .map_err(native)?;
    bound.matches(&current)?;
    let prior = journal::latest(&snapshots, bound.owner.clone(), &current)
        .await
        .map_err(local)?;
    if let Some(r) = &prior {
        let settled = journal::may_start(&r.view);
        if r.plan.baseline.same_verification_target(&current) {
            if !fresh || !settled {
                bound.current(&workbench, &source).await?;
                let mut view = r.view.clone();
                view.source = source;
                return Ok(view);
            }
        } else if !settled {
            return Err(problem(
                Kind::Stale,
                "An unresolved receipt exists for this table. The original PostgreSQL cluster identity could not be verified.",
            ));
        }
    }
    let b = if create {
        designer::vacancy(&mut reader.session, &source.schema, &source.table).await
    } else {
        designer::capture(&mut reader.session, &source.schema, &source.table).await
    }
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
    const OPEN_BASELINES: usize = 32;
    if slot.len() >= OPEN_BASELINES {
        slot.pop_front();
    }
    slot.push_back(Entry {
        baseline: b,
        view: view.clone(),
        previous: prior.and_then(|r| r.view.review_id),
        prepared: None,
    });
    Ok(view)
}

#[tauri::command]
pub(crate) async fn pg_designer_preview(
    workbench: crate::workspaces::Scoped<Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    source: DesignerSource,
    baseline_id: String,
    draft: DesignerDraft,
) -> Result<Vec<String>> {
    let mut slot = snapshots.designer.entries.lock().await;
    let entry = draft_entry(&mut slot, &source, &baseline_id)?;
    source::check_selection(&workbench, &source).await?;
    designer::preview(&entry.baseline, &draft).map_err(native)
}

#[tauri::command]
pub(crate) async fn pg_designer_review(
    workbench: crate::workspaces::Scoped<Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    source: DesignerSource,
    baseline_id: String,
    draft: DesignerDraft,
) -> Result<DesignerView> {
    let mut slot = snapshots.designer.entries.lock().await;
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
    let shared = Arc::downgrade(&snapshots.designer.entries);
    tokio::spawn(async move {
        tokio::time::sleep_until(expires).await;
        if let Some(shared) = shared.upgrade()
            && let Some(entry) = shared
                .lock()
                .await
                .iter_mut()
                .find(|e| e.view.baseline_id == baseline_id)
            && entry.view.review_id.as_ref() == Some(&id)
        {
            entry.prepared = None;
        }
    });
    Ok(entry.view.clone())
}
