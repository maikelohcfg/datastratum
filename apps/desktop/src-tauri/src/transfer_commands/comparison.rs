//! Run a read-only comparison for one saved PostgreSQL Table Data tab and MySQL profile.
mod merge;
mod worker;
use super::{endpoint, mysql_targets, profile, source_entry};
use crate::{
    profiles::Profiles,
    workbench::{TableExportSource, Workbench},
};
use datastratum_core::{
    CustomerCompareEngine as Engine, CustomerCompareEntry, CustomerCompareError as Error,
    CustomerComparePhase as Phase, CustomerCompareStatus as Status, ProfileEngine,
    TransferEndpoint,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{Manager, Runtime, State};
use tokio::sync::watch;
use uuid::Uuid;

type Result<T> = std::result::Result<T, Error>;
fn desktop(message: &str) -> Error {
    Error {
        engine: Engine::Desktop,
        message: message.into(),
        native_code: None,
        sqlstate: None,
    }
}
fn stale() -> Error {
    desktop(
        "The comparison source or selected profile changed. Reopen the customer table to compare again.",
    )
}
fn id(s: &str) -> Result<Uuid> {
    Uuid::parse_str(s)
        .ok()
        .filter(|v| v.to_string() == s)
        .ok_or_else(stale)
}
#[derive(Clone, PartialEq, Eq)]
struct Selection {
    session: Uuid,
    tab: Uuid,
    target: Uuid,
    target_revision: u32,
}
struct Scope {
    selection: Selection,
    table: TableExportSource,
    source_auth: String,
    target_auth: String,
}
struct Job {
    scope: Scope,
    status: Mutex<Status>,
    cancel: watch::Sender<bool>,
}
#[derive(Clone)]
pub(crate) struct Comparisons {
    jobs: Arc<Mutex<HashMap<Uuid, Arc<Job>>>>,
    readers: Arc<tokio::sync::Semaphore>,
}
impl Default for Comparisons {
    fn default() -> Self {
        Self {
            jobs: Default::default(),
            readers: Arc::new(tokio::sync::Semaphore::new(2)),
        }
    }
}
impl Comparisons {
    fn job(&self, run: Uuid, session: Uuid, tab: Uuid) -> Result<Arc<Job>> {
        self.jobs
            .lock()
            .expect("comparison jobs")
            .get(&run)
            .filter(|j| j.scope.selection.session == session && j.scope.selection.tab == tab)
            .cloned()
            .ok_or_else(stale)
    }
    fn release_later(&self, run: Uuid, job: &Arc<Job>) {
        let weak = Arc::downgrade(&self.jobs);
        let expected = Arc::downgrade(job);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1800)).await;
            if let (Some(jobs), Some(expected)) = (weak.upgrade(), expected.upgrade()) {
                let mut jobs = jobs.lock().expect("comparison jobs");
                if jobs.get(&run).is_some_and(|j| Arc::ptr_eq(j, &expected)) {
                    jobs.remove(&run);
                }
            }
        });
    }
}
impl Job {
    fn view(&self) -> Status {
        self.status.lock().expect("comparison status").clone()
    }
    fn stop(&self) {
        let mut s = self.status.lock().expect("comparison status");
        if s.phase == Phase::Running {
            s.phase = Phase::Cancelled;
            s.result = None;
            self.cancel.send_replace(true);
        }
    }
    async fn validate(&self, w: &Workbench, p: &Profiles) -> Result<()> {
        let sel = &self.scope.selection;
        let source = w
            .capture_table_export(sel.session, sel.tab)
            .await
            .map_err(|_| stale())?;
        if source.connection != self.scope.table.connection
            || source.revision != self.scope.table.revision
            || source.table != self.scope.table.table
        {
            return Err(stale());
        }
        p.check_migration_profile(
            (source.connection, source.revision),
            &self.scope.source_auth,
        )
        .map_err(|_| stale())?;
        p.check_migration_profile((sel.target, sel.target_revision), &self.scope.target_auth)
            .map_err(|_| stale())
    }
}
async fn origin(
    w: &Workbench,
    p: &Profiles,
    session: &str,
    tab: &str,
) -> Result<(TableExportSource, TransferEndpoint, String)> {
    let (table, source, auth) = source_entry(w, p, session, tab).await.map_err(|_| {
        desktop("Open public.customers in Table Data from a saved PostgreSQL connection.")
    })?;
    if source.schema != "public" || source.table != "customers" {
        return Err(desktop(
            "This comparison supports the public.customers mapping.",
        ));
    }
    Ok((table, source, auth))
}
#[tauri::command]
pub(crate) async fn customer_compare_open(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    tab_id: String,
) -> Result<CustomerCompareEntry> {
    let (_, source, _) = origin(&w, &profiles, &session_id, &tab_id).await?;
    let mut targets = mysql_targets(&profiles).await.map_err(|e| desktop(&e))?;
    for t in &mut targets {
        t.table = "customers".into();
    }
    let (_, current, _) = origin(&w, &profiles, &session_id, &tab_id).await?;
    if current != source {
        return Err(stale());
    }
    Ok(CustomerCompareEntry { source, targets })
}
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn customer_compare_start<R: Runtime>(
    app: tauri::AppHandle<R>,
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    comparisons: State<'_, Comparisons>,
    session_id: String,
    tab_id: String,
    run_id: String,
    target_id: String,
    target_revision: u32,
    interpret_utc: bool,
) -> Result<Status> {
    if !interpret_utc {
        return Err(desktop(
            "Choose UTC interpretation for the target DATETIME(6) before starting.",
        ));
    }
    let run = id(&run_id)?;
    let selection = Selection {
        session: id(&session_id)?,
        tab: id(&tab_id)?,
        target: id(&target_id)?,
        target_revision,
    };
    let (table, source, source_auth) = origin(&w, &profiles, &session_id, &tab_id).await?;
    let (fields, target_auth) = profile(
        &profiles,
        selection.target,
        target_revision,
        ProfileEngine::Mysql,
        false,
    )
    .await
    .map_err(|_| stale())?;
    let target = endpoint(
        selection.target,
        target_revision,
        &fields,
        &fields.database,
        "customers",
    );
    let bound_session = session_id.clone();
    let blank = Status {
        run_id,
        session_id,
        tab_id,
        source,
        target,
        phase: Phase::Running,
        source_rows: "0".into(),
        target_rows: "0".into(),
        source_at: None,
        target_at: None,
        row_security_active: None,
        error: None,
        result: None,
    };
    let scope = Scope {
        selection,
        table,
        source_auth,
        target_auth,
    };
    let (tx, rx) = watch::channel(false);
    let new = Arc::new(Job {
        scope,
        status: Mutex::new(blank),
        cancel: tx,
    });
    new.validate(&w, &profiles).await?;
    let admitted = {
        let mut jobs = comparisons.jobs.lock().expect("comparison jobs");
        if let Some(j) = jobs.get(&run) {
            Err(j.clone())
        } else {
            if jobs.len() >= 16 {
                return Err(desktop(
                    "Close a comparison document before starting another.",
                ));
            }
            let permit=comparisons.readers.clone().try_acquire_owned().map_err(|_|desktop("Two comparisons are still using database connections. Wait for one to finish."))?;
            let global = w.jobs.admit().map_err(desktop)?;
            jobs.insert(run, new.clone());
            Ok((permit, global))
        }
    };
    let permit = match admitted {
        Ok(permit) => permit,
        Err(j) => {
            if j.scope.selection != new.scope.selection
                || j.scope.table.connection != new.scope.table.connection
                || j.scope.source_auth != new.scope.source_auth
                || j.scope.target_auth != new.scope.target_auth
            {
                return Err(stale());
            }
            j.validate(&w, &profiles).await?;
            return Ok(j.view());
        }
    };
    let view = new.view();
    tauri::async_runtime::spawn(async move {
        let p = app.state::<Profiles>();
        let w = app
            .state::<crate::workspaces::Workspaces>()
            .for_session(&bound_session)
            .await;
        worker::run(&new, &w, &p, rx).await;
        drop(permit);
        app.state::<Comparisons>().release_later(run, &new);
    });
    Ok(view)
}
#[tauri::command]
pub(crate) async fn customer_compare_status(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    comparisons: State<'_, Comparisons>,
    session_id: String,
    tab_id: String,
    run_id: String,
) -> Result<Status> {
    let j = comparisons.job(id(&run_id)?, id(&session_id)?, id(&tab_id)?)?;
    if let Err(e) = j.validate(&w, &profiles).await {
        j.stop();
        return Err(e);
    }
    Ok(j.view())
}
#[tauri::command]
pub(crate) async fn customer_compare_cancel(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    comparisons: State<'_, Comparisons>,
    session_id: String,
    tab_id: String,
    run_id: String,
) -> Result<Status> {
    let j = comparisons.job(id(&run_id)?, id(&session_id)?, id(&tab_id)?)?;
    j.stop();
    j.validate(&w, &profiles).await?;
    Ok(j.view())
}
#[tauri::command]
pub(crate) async fn customer_compare_close(
    comparisons: State<'_, Comparisons>,
    session_id: String,
    tab_id: String,
    run_id: String,
) -> Result<()> {
    let run = id(&run_id)?;
    let mut jobs = comparisons.jobs.lock().expect("comparison jobs");
    if let Some(j) = jobs.get(&run) {
        if j.scope.selection.session != id(&session_id)? || j.scope.selection.tab != id(&tab_id)? {
            return Err(stale());
        }
        j.stop();
        jobs.remove(&run);
    }
    Ok(())
}
