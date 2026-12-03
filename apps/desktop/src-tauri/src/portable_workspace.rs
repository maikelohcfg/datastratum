//! One operator-selected folder, inspected by native handles. Trust and profile
//! references are private to this OS account and never written to the workspace.
pub(crate) mod draft;
mod schedules;
pub(crate) use schedules::{
    schedule_folder, schedule_review, schedule_saved, with_schedule_authority,
};
mod store;

use crate::{portable_profile, profiles::Profiles, workbench::Workbench};
use datastratum_core::{
    PortableFile, PortableProfile, PortableQuery, PortableReference, PortableWorkspaceView,
    WorkbenchTarget,
};
use datastratum_workspace::{Folder, Snapshot};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, Runtime};
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const STALE: &str = "The folder, reviewed files or local mapping changed. Refresh the workspace.";
const TRUST: &str = "Review and trust these workspace files on this device first.";
const PROFILE: &str = "The saved profile changed. Resolve this connection reference again.";

pub(crate) struct PortableWorkspace {
    directory: PathBuf,
    state: Mutex<State>,
}
#[derive(Default)]
struct State {
    overlay: Option<store::Overlay>,
    active: Option<Active>,
    pending: Option<draft::Pending>,
    opening: String,
    retiring: std::collections::HashMap<String, TrustChange>,
    overlay_error: Option<String>,
}
#[derive(Clone, Copy)]
enum TrustChange {
    FilesChanged,
    Forget,
}

struct Active {
    id: String,
    path: PathBuf,
    folder: Option<Arc<Folder>>,
    snapshot: Option<Snapshot>,
    problem: Option<String>,
    generation: u64,
}
impl PortableWorkspace {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            state: Mutex::default(),
        }
    }
    fn with_state<T>(
        &self,
        require_overlay: bool,
        call: impl FnOnce(&mut State) -> Result<T>,
    ) -> Result<T> {
        let mut state = self.state.lock().map_err(|_| STALE)?;
        if state.pending.as_ref().is_some_and(|p| p.expired()) {
            state.pending = None;
        }
        let opened = if state.overlay.is_none() {
            store::Overlay::open(&self.directory).map(|overlay| state.overlay = Some(overlay))
        } else {
            Ok(())
        };
        state.overlay_error = opened.and_then(|_| state.persist_retirement()).err();
        if require_overlay && let Some(error) = state.overlay_error.as_ref() {
            return Err(error.clone());
        }
        call(&mut state)
    }
    fn inspection<T>(&self, call: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        self.with_state(false, call)
    }
    fn access<T>(&self, call: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        self.with_state(true, call)
    }
}
impl State {
    fn persist_retirement(&mut self) -> Result<()> {
        while let Some((folder, change)) = self
            .retiring
            .iter()
            .next()
            .map(|(id, reason)| (id.clone(), *reason))
        {
            match change {
                TrustChange::Forget => self.overlay()?.forget(&folder)?,
                TrustChange::FilesChanged => self.overlay()?.invalidate(&folder)?,
            }
            self.retiring.remove(&folder);
        }
        Ok(())
    }
    fn retire_trust(&mut self, folder: &str, change: TrustChange) -> Result<()> {
        // A pending explicit forget takes precedence over observing a file change.
        self.pending = None;
        if matches!(change, TrustChange::Forget) || !self.retiring.contains_key(folder) {
            self.retiring.insert(folder.to_owned(), change);
        }
        self.persist_retirement()
    }
    fn overlay(&self) -> Result<&store::Overlay> {
        self.overlay.as_ref().ok_or_else(|| {
            self.overlay_error
                .clone()
                .unwrap_or_else(|| "The private workspace trust store is unavailable.".into())
        })
    }
    fn active(&self, id: &str) -> Result<&Active> {
        self.active
            .as_ref()
            .filter(|a| a.id == id)
            .ok_or_else(|| STALE.into())
    }
    fn refresh(&mut self, id: &str) -> Result<()> {
        let a = self.active(id)?;
        let Some(folder) = a.folder.clone() else {
            return Ok(());
        };
        let (snapshot, problem) = match folder.inspect() {
            Ok(snapshot) => (Some(snapshot), None),
            Err(e) => (None, Some(e.to_string())),
        };
        if a.snapshot != snapshot || a.problem != problem {
            if let Err(error) = self.retire_trust(folder.identity(), TrustChange::FilesChanged) {
                self.overlay_error = Some(error)
            }
            let a = self.active.as_mut().ok_or(STALE)?;
            a.generation = a.generation.wrapping_add(1);
            a.snapshot = snapshot;
            a.problem = problem;
        }
        Ok(())
    }
    fn checked(
        &self,
        id: &str,
        fingerprint: &str,
        require_trust: bool,
    ) -> Result<(&Folder, &Snapshot)> {
        let a = self.active(id)?;
        if let Some(error) = self.overlay_error.as_ref() {
            return Err(error.clone());
        }
        let folder = a.folder.as_deref().ok_or(STALE)?;
        let s = a
            .snapshot
            .as_ref()
            .filter(|s| s.fingerprint == fingerprint)
            .ok_or(STALE)?;
        if require_trust && !self.overlay()?.status(folder.identity(), fingerprint)?.0 {
            return Err(TRUST.into());
        }
        Ok((folder, s))
    }
    fn bound(&self, id: &str, fingerprint: &str, reference: &str) -> Result<PortableProfile> {
        let (folder, s) = self.checked(id, fingerprint, true)?;
        let r = s
            .connections
            .iter()
            .find(|r| r.id == reference)
            .ok_or(STALE)?;
        self.overlay()?
            .mapping(folder.identity(), reference)?
            .filter(|p| matches(p, &r.driver, &r.environment))
            .ok_or_else(|| PROFILE.into())
    }
    fn view(&self, id: &str) -> Result<PortableWorkspaceView> {
        let a = self.active(id)?;
        let folder = a
            .path
            .to_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{:?}", a.path.as_os_str()));
        let mut view = PortableWorkspaceView {
            id: id.into(),
            folder,
            name: a
                .path
                .file_name()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            version: 0,
            fingerprint: String::new(),
            trusted: false,
            changed: false,
            jobs: vec![],
            files: vec![],
            references: vec![],
            queries: vec![],
            profiles: vec![],
            profile_problem: None,
            trust_problem: self.overlay_error.clone(),
            profiles_after: None,
            problem: a.problem.clone(),
        };
        let Some(s) = a.snapshot.as_ref() else {
            return Ok(view);
        };
        let root = a.folder.as_ref().ok_or(STALE)?.identity();
        view.name = s.name.clone();
        view.version = 1;
        view.fingerprint = s.fingerprint.clone();
        if view.trust_problem.is_none() {
            match self.overlay().and_then(|o| o.status(root, &s.fingerprint)) {
                Ok((trusted, changed)) => {
                    view.trusted = trusted;
                    view.changed = changed
                }
                Err(error) => view.trust_problem = Some(error),
            }
        }
        for f in &s.files {
            let kind = if f.path == "datastratum.yaml" {
                "manifest"
            } else if s.connections.iter().any(|c| c.path == f.path) {
                "reference"
            } else if s.jobs.iter().any(|j| j.path == f.path) {
                "job"
            } else if let Some(a) = s.artifacts.iter().find(|a| a.path == f.path) {
                a.kind
            } else {
                "sql"
            };
            view.files.push(PortableFile {
                path: f.path.clone(),
                kind: kind.into(),
                contents: f.content.clone(),
            });
        }
        for r in &s.connections {
            let mapping = if view.trust_problem.is_none() {
                match self.overlay().and_then(|o| o.mapping(root, &r.id)) {
                    Ok(mapping) => mapping,
                    Err(error) => {
                        view.trust_problem = Some(error);
                        None
                    }
                }
            } else {
                None
            };
            view.references.push(PortableReference {
                id: r.id.clone(),
                path: r.path.clone(),
                environment: r.environment.clone(),
                driver: r.driver.clone(),
                mapping,
                stale: false,
            });
        }
        if view.trust_problem.is_some() {
            view.trusted = false;
            for r in &mut view.references {
                r.mapping = None;
            }
        }
        view.jobs = s
            .jobs
            .iter()
            .map(|j| datastratum_core::PortableJob {
                id: j.id.clone(),
                name: j.name.clone(),
                path: j.path.clone(),
                reference: j.reference.clone(),
            })
            .collect();
        view.queries = s
            .queries
            .iter()
            .map(|q| PortableQuery {
                path: q.path.clone(),
                reference: q.connection.clone(),
            })
            .collect();
        Ok(view)
    }
}
fn matches(profile: &PortableProfile, driver: &str, environment: &str) -> bool {
    profile.driver.eq_ignore_ascii_case(driver)
        && profile.environment.eq_ignore_ascii_case(environment)
}
async fn public_view<R: Runtime>(app: &AppHandle<R>, id: &str) -> Result<PortableWorkspaceView> {
    let profiles = app.state::<Profiles>();
    let mut view = app.state::<PortableWorkspace>().inspection(|s| {
        s.refresh(id)?;
        s.view(id)
    })?;
    match portable_profile::page(&profiles, None).await {
        Ok(page) => {
            view.profiles = page.profiles;
            view.profiles_after = page.after;
        }
        Err(e) => view.profile_problem = Some(e),
    }
    for reference in &mut view.references {
        if let Some(mapped) = reference.mapping.as_ref() {
            let found = match view.profiles.iter().find(|p| p.id == mapped.id) {
                Some(profile) => Some(profile.clone()),
                None => portable_profile::lookup(&profiles, &mapped.id).await.ok(),
            };
            reference.stale = match found {
                Some(current) => {
                    current != *mapped
                        || !matches(&current, &reference.driver, &reference.environment)
                }
                None => view.profile_problem.is_none(),
            };
        }
    }
    if view.references.iter().any(|r| r.stale) {
        app.state::<PortableWorkspace>().inspection(|s| {
            if s.pending
                .as_ref()
                .is_some_and(|p| p.mapping_is_stale(&view))
            {
                s.pending = None
            }
            Ok(())
        })?;
    }
    Ok(view)
}
pub(crate) async fn open_folder<R: Runtime>(
    app: &AppHandle<R>,
    path: PathBuf,
) -> Result<PortableWorkspaceView> {
    let state = app.state::<PortableWorkspace>();
    let id = Uuid::new_v4().to_string();
    state.inspection(|s| {
        s.opening = id.clone();
        s.pending = None;
        s.active = None;
        Ok(())
    })?;
    let (path, opened) = tauri::async_runtime::spawn_blocking(move || {
        let opened = Folder::open(&path).map(|folder| {
            let snapshot = folder.inspect();
            (Arc::new(folder), snapshot)
        });
        (path, opened)
    })
    .await
    .map_err(|_| STALE)?;
    let (folder, snapshot, problem) = match opened {
        Ok((f, Ok(s))) => (Some(f), Some(s), None),
        Ok((f, Err(e))) => (Some(f), None, Some(e.to_string())),
        Err(e) => (None, None, Some(e.to_string())),
    };
    state.inspection(|s| {
        if s.opening != id {
            return Err(STALE.into());
        }
        if let Some(f) = &folder
            && snapshot.is_none()
            && let Err(error) = s.retire_trust(f.identity(), TrustChange::FilesChanged)
        {
            s.overlay_error = Some(error);
        }
        let path = folder.as_ref().map(|f| f.path().to_owned()).unwrap_or(path);
        s.active = Some(Active {
            id: id.clone(),
            path,
            folder,
            snapshot,
            problem,
            generation: 0,
        });
        Ok(())
    })?;
    public_view(app, &id).await
}
#[tauri::command]
pub(crate) async fn portable_state<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
) -> Result<PortableWorkspaceView> {
    public_view(&app, &workspace_id).await
}
#[tauri::command]
pub(crate) async fn portable_trust<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
    fingerprint: String,
    consent: bool,
) -> Result<PortableWorkspaceView> {
    if !consent {
        return Err(TRUST.into());
    }
    app.state::<PortableWorkspace>().access(|s| {
        s.refresh(&workspace_id)?;
        let (folder, _) = s.checked(&workspace_id, &fingerprint, false)?;
        s.overlay()?.trust(folder.identity(), &fingerprint)
    })?;
    public_view(&app, &workspace_id).await
}
#[tauri::command]
pub(crate) async fn portable_forget<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
) -> Result<PortableWorkspaceView> {
    let state = app.state::<PortableWorkspace>();
    state.access(|s| {
        let folder = s.active(&workspace_id)?.folder.clone().ok_or(STALE)?;
        s.pending = None;
        s.active.as_mut().ok_or(STALE)?.generation += 1;
        s.retire_trust(folder.identity(), TrustChange::Forget)?;
        s.refresh(&workspace_id)
    })?;
    portable_state(app, workspace_id).await
}
#[tauri::command]
pub(crate) async fn portable_map<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
    fingerprint: String,
    reference: String,
    profile_id: String,
    revision: u32,
) -> Result<PortableWorkspaceView> {
    let profiles = app.state::<Profiles>();
    let profile = portable_profile::lookup(&profiles, &profile_id).await?;
    if profile.revision != revision {
        return Err(PROFILE.into());
    }
    portable_profile::with_profile(&profiles, &profile, || {
        app.state::<PortableWorkspace>().access(|s| {
            s.refresh(&workspace_id)?;
            let (folder, snapshot) = s.checked(&workspace_id, &fingerprint, false)?;
            let r = snapshot
                .connections
                .iter()
                .find(|r| r.id == reference && matches(&profile, &r.driver, &r.environment))
                .ok_or(PROFILE)?;
            s.overlay()?.map(folder.identity(), &r.id, &profile)?;
            s.pending = None;
            s.active.as_mut().ok_or(STALE)?.generation += 1;
            Ok(())
        })
    })?;
    public_view(&app, &workspace_id).await
}
#[tauri::command]
pub(crate) async fn portable_connect<R: Runtime>(
    app: AppHandle<R>,
    connection: crate::workspaces::Scoped<Workbench>,
    workspace_id: String,
    fingerprint: String,
    reference: String,
) -> Result<WorkbenchTarget> {
    let state = app.state::<PortableWorkspace>();
    let (profile, generation) = state.access(|s| {
        s.refresh(&workspace_id)?;
        Ok((
            s.bound(&workspace_id, &fingerprint, &reference)?,
            s.active(&workspace_id)?.generation,
        ))
    })?;
    let admit = |publish: Box<dyn FnOnce() + '_>| {
        state.access(|s| {
            s.refresh(&workspace_id)?;
            if s.active(&workspace_id)?.generation != generation
                || s.bound(&workspace_id, &fingerprint, &reference)? != profile
            {
                return Err(STALE.into());
            }
            publish();
            Ok(())
        })
    };
    portable_profile::connect(&app, connection.workspace(), &profile, admit).await
}

#[cfg(test)]
mod tests;
