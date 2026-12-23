//! Local PostgreSQL archive jobs. WebView requests identify receipts and saved profiles.
//! Paths, utilities, credentials, archive manifests, execution and recovery stay in Rust.
pub(crate) mod routes;
mod store;
#[cfg(test)]
mod tests;
mod worker;
use crate::{profiles::Profiles, workbench::Workbench};
use datastratum_core::{
    BackupCheck, BackupDifference, BackupEndpoint, BackupEntry, BackupOperation as Op,
    BackupPhase as Phase, BackupStatus, BackupSummary, BackupUtilities,
};
use datastratum_postgres::backup as pg;
use routes::{BoundSource, destinations, open_connection, profile};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::State;
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const STALE: &str =
    "This review is stale. Reopen the saved archive and check the destination again.";
const TTL: Duration = Duration::from_secs(300);
const INSPECTION_DEADLINE: Duration = Duration::from_secs(120);

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    status: BackupStatus,
    source_session: String,
    source_auth: String,
    origin: pg::Database,
    tools: pg::Utilities,
    path: PathBuf,
    // Only the backup receipt owns manifest data; restore attempts reference its immutable ID.
    archive: Option<pg::Archive>,
    target_auth: Option<String>,
    target: Option<pg::Database>,
    owner: String,
    held: bool,
    commit_possible: bool,
}

#[derive(Clone)]
pub(crate) struct Backups {
    store: Result<Arc<store::Store>>,
    instance: Uuid,
    running: Arc<Mutex<HashMap<Uuid, Arc<AtomicBool>>>>,
    /// Set by the exit's `stop_for_exit` while it holds `running`'s lock, and read only
    /// under that lock: a job is either listed before the exit's snapshot, or refused.
    closed: Arc<AtomicBool>,
    /// Restores that recorded `commit_possible` and may send COMMIT. An exit never stops
    /// them, so that record and its recovery at the next start stay as they are. The
    /// record is written under this lock, and an exit takes it before it stops a job.
    committing: Arc<Mutex<HashSet<Uuid>>>,
    /// The window that started each running backup or restore. Closing and quitting ask
    /// about them.
    windows: Arc<Mutex<HashMap<Uuid, String>>>,
    /// The latest progress of each running utility, shown instead of its start message.
    progress: Arc<Mutex<HashMap<Uuid, String>>>,
    workers: Arc<tokio::sync::Semaphore>,
    inspections: Arc<tokio::sync::Semaphore>,
}
fn uuid(id: &str) -> Result<Uuid> {
    Uuid::parse_str(id)
        .ok()
        .filter(|v| v.to_string() == id)
        .ok_or_else(|| "Invalid backup receipt or profile identifier.".into())
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}
fn current(review: &BackupStatus) -> bool {
    review
        .updated_ms
        .parse::<u64>()
        .ok()
        .and_then(|t| now().checked_sub(t))
        .is_some_and(|elapsed| elapsed < TTL.as_millis() as u64)
}
fn message(error: &pg::Error) -> String {
    match &error.sqlstate {
        Some(code) => format!("{} [PostgreSQL SQLSTATE {code}]", error.message),
        None => error.message.clone(),
    }
}
fn present_tools(t: &pg::Utilities) -> BackupUtilities {
    BackupUtilities {
        dump_path: t.dump.display().to_string(),
        restore_path: t.restore.display().to_string(),
        version: t.version.clone(),
    }
}
fn stage(s: &mut BackupStatus, p: Phase, name: &str, description: impl Into<String>) {
    s.phase = p;
    s.stage = name.into();
    s.message = description.into();
    s.updated_ms = now().to_string();
}
impl Backups {
    pub fn open(dir: &Path) -> Self {
        Self {
            store: store::Store::open(dir).map(Arc::new),
            instance: Uuid::new_v4(),
            running: Default::default(),
            closed: Default::default(),
            committing: Default::default(),
            windows: Default::default(),
            progress: Default::default(),
            workers: Arc::new(tokio::sync::Semaphore::new(2)),
            inspections: Arc::new(tokio::sync::Semaphore::new(3)),
        }
    }
    /// Tests: a running job started in `window`, until the returned entries drop.
    #[cfg(test)]
    pub(crate) fn running_in(&self, window: &str) -> impl Drop + use<> {
        let id = Uuid::new_v4();
        if let Ok(mut running) = self.running.lock() {
            running.insert(id, Arc::default());
        }
        if let Ok(mut windows) = self.windows.lock() {
            windows.insert(id, window.to_owned());
        }
        worker::Entries {
            backups: self.clone(),
            id,
        }
    }
    /// The id and starting window of each running backup and restore.
    pub(crate) fn running_jobs(&self) -> Vec<(Uuid, String)> {
        self.windows
            .lock()
            .map(|windows| {
                windows
                    .iter()
                    .map(|(id, owner)| (*id, owner.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
    /// At exit, stop every running backup, and every restore that has not recorded that
    /// COMMIT may be sent, as **Stop** does: cancel on the server, then end the utility.
    /// The stops are set before this returns; the future resolves once those jobs have
    /// ended and recorded their outcome. The caller bounds the wait. From here on no job
    /// starts: one not yet listed is refused before it sends anything to its database.
    pub(crate) fn stop_for_exit(&self) -> impl std::future::Future<Output = ()> + Send + use<> {
        let stopped: Vec<Uuid> = match self.committing.lock() {
            Ok(committing) => match self.running.lock() {
                Ok(running) => {
                    self.closed.store(true, Ordering::Release);
                    running
                        .iter()
                        .filter(|(id, _)| !committing.contains(id))
                        .map(|(id, stop)| {
                            stop.store(true, Ordering::Release);
                            *id
                        })
                        .collect()
                }
                Err(_) => Vec::new(),
            },
            Err(_) => Vec::new(),
        };
        let running = self.running.clone();
        async move {
            while running
                .lock()
                .is_ok_and(|running| stopped.iter().any(|id| running.contains_key(id)))
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
    fn ledger(&self) -> Result<&store::Store> {
        self.store.as_deref().map_err(Clone::clone)
    }
    fn inspect(&self) -> Result<tokio::sync::OwnedSemaphorePermit> {
        self.inspections
            .clone()
            .try_acquire_owned()
            .map_err(|_| "Another backup inspection is running. Try again in a moment.".into())
    }
    fn require_archive(&self, id: Uuid) -> Result<(Record, pg::Archive)> {
        let mut r = self.ledger()?.read(id)?;
        if r.status.operation != Op::Backup || r.status.phase != Phase::Saved {
            return Err("Choose a completed backup receipt.".into());
        }
        let archive = r
            .archive
            .take()
            .ok_or("The backup baseline is unavailable.")?;
        Ok((r, archive))
    }
    fn status(&self, id: Uuid) -> Result<BackupStatus> {
        let ledger = self.ledger()?;
        ledger.exists(id)?;
        let Some(_lease) = ledger.try_lease(id)? else {
            let mut s = ledger.read(id)?.status;
            let stopping = self
                .running
                .lock()
                .map_err(|_| "The backup service stopped.")?
                .get(&id)
                .is_some_and(|s| s.load(Ordering::Acquire));
            if stopping && matches!(s.phase, Phase::Dumping | Phase::Restoring) {
                stage(
                    &mut s,
                    Phase::Stopping,
                    "Stop requested",
                    "Waiting for the operating system and PostgreSQL to report the outcome.",
                );
            } else if matches!(s.phase, Phase::Dumping | Phase::Restoring)
                && let Some(progress) = self
                    .progress
                    .lock()
                    .map_err(|_| "The backup service stopped.")?
                    .get(&id)
            {
                s.message = progress.clone();
            }
            return Ok(s);
        };
        let mut r = ledger.read(id)?;
        let s = &mut r.status;
        match s.phase {
            Phase::Restoring | Phase::Dumping | Phase::Stopping => {
                if s.operation == Op::Restore && !r.commit_possible {
                    stage(
                        s,
                        Phase::Failed,
                        "Restore interrupted before commit",
                        "The desktop stopped before it authorized COMMIT. Verify the bound target before another restore.",
                    );
                } else if s.operation == Op::Restore {
                    s.unknown_outcome = true;
                    stage(
                        s,
                        Phase::Unknown,
                        "Original outcome unavailable",
                        "The desktop stopped before it recorded the restore result. Reconnect and check the original writer and target.",
                    );
                } else {
                    stage(
                        s,
                        Phase::Incomplete,
                        "Backup interrupted",
                        "The desktop stopped before it recorded a complete backup and baseline. Choose a new archive name for another backup.",
                    );
                }
                ledger.save(&mut r)?;
            }
            Phase::Ready if r.owner != self.instance.to_string() || !current(s) => {
                s.approval_id = None;
                stage(s, Phase::Blocked, "Review expired", STALE);
                // An instance inspecting a receipt cannot revoke another live window's review.
                if r.owner == self.instance.to_string() {
                    ledger.save(&mut r)?;
                }
            }
            _ => {}
        }
        Ok(r.status)
    }
}
async fn discover(major: u32) -> Result<pg::Utilities> {
    tokio::task::spawn_blocking(move || pg::discover(major))
        .await
        .map_err(|_| "The PostgreSQL utility inspection stopped.")?
        .map_err(|e| message(&e))
}

#[tauri::command]
pub(crate) async fn backup_open(
    app: State<'_, Backups>,
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    after: Option<String>,
) -> Result<BackupEntry> {
    let _permit = app.inspect()?;
    let source = BoundSource::get(&w, &profiles, &session_id).await?;
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::Backup,
        datastratum_core::UsageEngine::Postgresql,
    );
    let (receipts, next_receipt) = app
        .ledger()?
        .list(&source.endpoint.profile_id, after.as_deref())?;
    let mut entry = BackupEntry {
        receipts,
        next_receipt,
        source: source.endpoint.clone(),
        estimated_bytes: None,
        message: String::new(),
        utilities: None,
        destinations: destinations(&profiles).await?,
    };
    match source.origin {
        Ok(origin) => {
            entry.estimated_bytes = Some(origin.estimated_bytes.to_string());
            match discover(origin.major).await {
                Ok(t) => entry.utilities = Some(present_tools(&t)),
                Err(e) => entry.message = e,
            }
        }
        Err(e) => entry.message = e,
    }
    Ok(entry)
}
#[tauri::command]
pub(crate) async fn backup_choose(
    window: tauri::WebviewWindow,
    app: State<'_, Backups>,
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
) -> Result<Option<BackupStatus>> {
    let _permit = app.inspect()?;
    BoundSource::get(&w, &profiles, &session_id).await?;
    let Some(path) = crate::export_picker::choose_backup(window).await? else {
        return Ok(None);
    };
    select(&app, &w, &profiles, &session_id, path)
        .await
        .map(Some)
}
async fn select(
    app: &Backups,
    w: &Workbench,
    profiles: &Profiles,
    session_id: &str,
    path: PathBuf,
) -> Result<BackupStatus> {
    let source = BoundSource::get(w, profiles, session_id).await?;
    let origin = source.origin?;
    let tools = discover(origin.major).await?;
    let id = Uuid::new_v4();
    let mut s = BackupStatus {
        id: id.to_string(),
        operation: Op::Backup,
        archive_id: None,
        phase: Phase::Selected,
        stage: "Archive location selected".into(),
        source: source.endpoint,
        target: None,
        archive_path: path.display().to_string(),
        archive_bytes: None,
        archive_hash: None,
        baseline_hash: None,
        utilities: Some(present_tools(&tools)),
        estimated_bytes: Some(origin.estimated_bytes.to_string()),
        approval_id: None,
        message: "Review the source and the new archive location before creating the backup."
            .into(),
        exit_code: None,
        sqlstate: None,
        unknown_outcome: false,
        holds_target: false,
        updated_ms: now().to_string(),
        checks: vec![],
        differences: vec![],
        baseline_samples: vec![],
        target_samples: vec![],
    };
    if !path.is_absolute()
        || !std::fs::symlink_metadata(&path)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        stage(
            &mut s,
            Phase::Blocked,
            "Archive path occupied",
            "Choose an unused local filename for the backup.",
        );
    } else if let Some(reason) = origin.scale.beyond_design() {
        // Say so before the utility runs, not after it has written the archive.
        stage(&mut s, Phase::Blocked, "Database too large", &reason);
    } else if let Some(warning) = origin.scale.may_exceed() {
        s.message = format!("{} {warning}", s.message);
    }
    let mut record = Record {
        status: s,
        source_session: session_id.into(),
        source_auth: source.auth,
        origin,
        tools,
        path,
        archive: None,
        target_auth: None,
        target: None,
        owner: app.instance.to_string(),
        held: false,
        commit_possible: false,
    };
    let _lease = app.ledger()?.lease(id)?;
    app.ledger()?.save(&mut record)?;
    Ok(record.status)
}

#[tauri::command]
pub(crate) async fn backup_start(
    app: State<'_, Backups>,
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    id: String,
) -> Result<BackupStatus> {
    let id = uuid(&id)?;
    let lease = app.ledger()?.existing_lease(id)?;
    let r = app.ledger()?.read(id)?;
    if r.status.phase != Phase::Selected || r.status.operation != Op::Backup {
        return Err("This backup location has already been used or needs a new selection.".into());
    }
    let source = BoundSource::get(&w, &profiles, &r.source_session).await?;
    if source.endpoint.profile_id != r.status.source.profile_id
        || source.endpoint.revision != r.status.source.revision
        || source.auth != r.source_auth
    {
        return Err(STALE.into());
    }
    let actual = source.origin?;
    if actual.oid != r.origin.oid || actual.cluster != r.origin.cluster {
        return Err(STALE.into());
    }
    if let Some(reason) = actual.scale.beyond_design() {
        return Err(reason);
    }
    let window = w.workspace().owner().to_owned();
    worker::launch(
        app.inner(),
        &source.profiles,
        &w.jobs,
        &window,
        id,
        r,
        lease,
    )
    .await
}

#[tauri::command]
pub(crate) async fn backup_prepare(
    app: State<'_, Backups>,
    profiles: State<'_, Profiles>,
    id: String,
    profile_id: String,
    revision: u32,
) -> Result<BackupStatus> {
    let _permit = app.inspect()?;
    let archive_id = uuid(&id)?;
    let (mut r, archive) = app.require_archive(archive_id)?;
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::Restore,
        datastratum_core::UsageEngine::Postgresql,
    );
    let next = Uuid::new_v4();
    let (_, endpoint, auth, production) =
        profile(&profiles, uuid(&profile_id)?, Some(revision)).await?;
    r.status.id = next.to_string();
    r.status.operation = Op::Restore;
    r.status.archive_id = Some(id);
    r.status.target = Some(endpoint.clone());
    r.status.exit_code = None;
    r.status.sqlstate = None;
    r.status.approval_id = None;
    r.status.unknown_outcome = false;
    r.status.differences.clear();
    r.target_auth = Some(auth);
    r.owner = app.instance.to_string();
    let admission = async {
        if production {
            return Err("Restore is protected on production profiles. Choose a development or staging target.".into());
        }
        let checked_tools = discover(archive.origin.major).await?;
        r.status.utilities = Some(present_tools(&checked_tools));
        r.tools = checked_tools;
        let mut db = open_connection(
            &profiles,
            &endpoint,
            r.target_auth.as_deref().ok_or(STALE)?,
            false,
            false,
        )
        .await?;
        let checked = pg::prepare(&mut db.live.session, &archive, &r.tools)
            .await
            .map_err(|e| {
                r.status.sqlstate = e.sqlstate.clone();
                message(&e)
            })?;
        db.check(&profiles)?;
        Ok(checked)
    };
    // Checking the archive's fingerprint reads all of it. Allow one second per 64 MiB.
    let deadline = INSPECTION_DEADLINE + Duration::from_secs(archive.bytes / (64 * 1024 * 1024));
    let admission: Result<pg::Database> = tokio::time::timeout(deadline, admission)
        .await
        .unwrap_or_else(|_| {
            Err(
                "Checking the archive and destination timed out. Check the destination again."
                    .into(),
            )
        });
    match admission {
        Ok(target) => {
            if let Some(e) = &mut r.status.target {
                e.version = Some(target.major.to_string());
            }
            r.target = Some(target);
            r.status.approval_id = Some(Uuid::new_v4().to_string());
            r.status.checks.extend(
                [
                    "Separate database",
                    "Empty restore target",
                    "Restore role and utility",
                ]
                .map(|label| BackupCheck {
                    label: label.into(),
                    expected: "Required".into(),
                    observed: "Checked".into(),
                    matched: Some(true),
                }),
            );
            stage(
                &mut r.status,
                Phase::Ready,
                "Destination checked",
                "Review the selected archive, empty database and one-transaction scope before approving.",
            );
        }
        Err(e) => stage(&mut r.status, Phase::Blocked, "Destination check failed", e),
    }
    let _lease = app.ledger()?.lease(next)?;
    app.ledger()?.save(&mut r)?;
    Ok(r.status)
}

#[tauri::command]
pub(crate) async fn backup_restore(
    w: crate::workspaces::Scoped<Workbench>,
    app: State<'_, Backups>,
    profiles: State<'_, Profiles>,
    id: String,
    approval_id: String,
    trusted_archive_hash: String,
) -> Result<BackupStatus> {
    let id = uuid(&id)?;
    let lease = app.ledger()?.existing_lease(id)?;
    let r = app.ledger()?.read(id)?;
    if r.status.phase != Phase::Ready
        || r.status.operation != Op::Restore
        || r.owner != app.instance.to_string()
        || !current(&r.status)
        || r.status.approval_id.as_deref() != Some(&approval_id)
        || r.status.archive_hash.as_deref() != Some(trusted_archive_hash.as_str())
    {
        return Err(STALE.into());
    }
    let window = w.workspace().owner().to_owned();
    worker::launch(
        app.inner(),
        profiles.inner(),
        &w.jobs,
        &window,
        id,
        r,
        lease,
    )
    .await
}
#[tauri::command]
pub(crate) async fn backup_status(app: State<'_, Backups>, id: String) -> Result<BackupStatus> {
    app.status(uuid(&id)?)
}
#[tauri::command]
pub(crate) async fn backup_stop(app: State<'_, Backups>, id: String) -> Result<BackupStatus> {
    let id = uuid(&id)?;
    let flag = app
        .running
        .lock()
        .map_err(|_| "The backup service stopped.")?
        .get(&id)
        .cloned();
    if let Some(stop) = flag {
        stop.store(true, Ordering::Release);
    }
    let mut s = app.status(id)?;
    if matches!(s.phase, Phase::Restoring | Phase::Dumping) {
        if !app
            .running
            .lock()
            .map_err(|_| "The backup service stopped.")?
            .contains_key(&id)
        {
            return Err("Stop this job from the desktop instance running its utility.".into());
        }
        stage(
            &mut s,
            Phase::Stopping,
            "Stop requested",
            "Waiting for the operating system and PostgreSQL to report the outcome.",
        );
    }
    Ok(s)
}
#[tauri::command]
pub(crate) async fn backup_verify(
    app: State<'_, Backups>,
    profiles: State<'_, Profiles>,
    id: String,
) -> Result<BackupStatus> {
    let _permit = app.inspect()?;
    let id = uuid(&id)?;
    app.status(id)?;
    worker::verify(&app, &profiles, id, None).await
}
/// Release a failed or unknown restore whose saved target profile was edited
/// or deleted. The operator names a current profile that reaches the same
/// database as the same role; the receipt then follows the normal verification.
#[tauri::command]
pub(crate) async fn backup_verify_through(
    app: State<'_, Backups>,
    profiles: State<'_, Profiles>,
    id: String,
    profile_id: String,
    revision: u32,
) -> Result<BackupStatus> {
    let _permit = app.inspect()?;
    let id = uuid(&id)?;
    app.status(id)?;
    let (_, endpoint, auth, _) = profile(&profiles, uuid(&profile_id)?, Some(revision)).await?;
    worker::verify(&app, &profiles, id, Some((endpoint, auth))).await
}
