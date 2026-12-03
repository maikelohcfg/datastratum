//! Only the desktop can choose native paths, trust a particular archive and export a retained page.
mod export;
#[cfg(all(test, feature = "fixtures"))]
mod tests;
use datastratum_core::{InstalledPlugin, PluginInfo, PluginReview, PluginRun};
use datastratum_plugin_host::{Installed, Package, Registry, Summary};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tauri::State;
use tokio::sync::watch;
use uuid::Uuid;

const STALE: &str = "This plugin review expired or changed. Review the current selection again.";
const TTL: Duration = Duration::from_secs(300);
struct Review {
    id: String,
    created: Instant,
    package: Package,
}
struct Run {
    receipt: PluginRun,
    cancel: watch::Sender<bool>,
    fingerprint: String,
}
struct Inner {
    directory: PathBuf,
    db: Option<Registry>,
    package: Option<Review>,
    export: Option<export::Review>,
    runs: VecDeque<Run>,
}
#[derive(Clone)]
pub(crate) struct Plugins(Arc<Mutex<Inner>>);
impl Plugins {
    pub fn new(directory: PathBuf) -> Self {
        Self(Arc::new(Mutex::new(Inner {
            directory,
            db: None,
            package: None,
            export: None,
            runs: VecDeque::new(),
        })))
    }
    fn lock(&self) -> Result<MutexGuard<'_, Inner>, String> {
        self.0
            .lock()
            .map_err(|_| "The plugin host is unavailable.".into())
    }
}
impl Inner {
    fn db(&mut self) -> Result<&mut Registry, String> {
        if self.db.is_none() {
            std::fs::create_dir_all(&self.directory)
                .map_err(|_| "The private plugin installation directory is unavailable.")?;
            self.db = Some(Registry::open(&self.directory.join("plugins.sqlite"))?);
        }
        self.db
            .as_mut()
            .ok_or_else(|| "The private plugin store is unavailable.".into())
    }
    fn invalidate(&mut self, id: &str) {
        if self.export.as_ref().is_some_and(|p| p.view.plugin.id == id) {
            self.export = None;
        }
        for r in &mut self.runs {
            if r.receipt.plugin_id == id {
                r.cancel();
            }
        }
    }
}
impl Run {
    fn active(&self) -> bool {
        matches!(
            self.receipt.phase.as_str(),
            "queued" | "running" | "cancelling"
        )
    }
    fn cancel(&mut self) {
        if self.active() {
            self.cancel.send_replace(true);
            self.receipt.phase = "cancelling".into();
        }
    }
}
fn info(s: &Summary) -> PluginInfo {
    PluginInfo {
        id: s.id.clone(),
        name: s.name.clone(),
        publisher: s.publisher.clone(),
        version: s.version.clone(),
        extension: s.extension.clone(),
        fingerprint: s.fingerprint.clone(),
        signer: s.signer.clone(),
        protocol: s.protocol,
    }
}
fn installed(s: Installed) -> InstalledPlugin {
    InstalledPlugin {
        plugin: info(&s.plugin),
        enabled: s.enabled,
    }
}

#[tauri::command]
pub(crate) async fn plugin_choose(
    window: tauri::WebviewWindow,
    plugins: State<'_, Plugins>,
) -> Result<Option<PluginReview>, String> {
    if window.label() != "main" {
        return Err("Choose a package in the main desktop window.".into());
    }
    let Some(path) = crate::export_picker::choose_plugin(window).await? else {
        return Ok(None);
    };
    let package = tokio::task::spawn_blocking(move || Package::read(&path))
        .await
        .map_err(|_| "Package inspection stopped.")??;
    review_package(&plugins, package).map(Some)
}
fn review_package(plugins: &Plugins, package: Package) -> Result<PluginReview, String> {
    let view = PluginReview {
        review_id: Uuid::new_v4().to_string(),
        plugin: info(package.summary()),
    };
    plugins.lock()?.package = Some(Review {
        id: view.review_id.clone(),
        created: Instant::now(),
        package,
    });
    Ok(view)
}
#[tauri::command]
pub(crate) fn plugin_install(
    plugins: State<'_, Plugins>,
    review_id: String,
    fingerprint: String,
    trust_native: bool,
) -> Result<InstalledPlugin, String> {
    let mut state = plugins.lock()?;
    if !trust_native
        || state.package.as_ref().is_none_or(|p| {
            p.id != review_id
                || p.package.summary().fingerprint != fingerprint
                || p.created.elapsed() > TTL
        })
    {
        return Err(STALE.into());
    }
    let p = state.package.take().ok_or(STALE)?;
    state
        .db()?
        .install(p.package, &fingerprint, true)
        .map(installed)
        .map_err(str::to_owned)
}
#[tauri::command]
pub(crate) fn plugin_list(plugins: State<'_, Plugins>) -> Result<Vec<InstalledPlugin>, String> {
    Ok(plugins
        .lock()?
        .db()?
        .list()?
        .into_iter()
        .map(installed)
        .collect())
}
#[tauri::command]
pub(crate) fn plugin_enable(
    plugins: State<'_, Plugins>,
    id: String,
    fingerprint: String,
    enabled: bool,
) -> Result<InstalledPlugin, String> {
    let mut state = plugins.lock()?;
    let record = state.db()?.enable(&id, &fingerprint, enabled)?;
    if !enabled {
        state.invalidate(&id);
    }
    Ok(installed(record))
}
#[tauri::command]
pub(crate) fn plugin_remove(
    plugins: State<'_, Plugins>,
    id: String,
    fingerprint: String,
) -> Result<(), String> {
    let mut state = plugins.lock()?;
    state.db()?.remove(&id, &fingerprint)?;
    state.invalidate(&id);
    Ok(())
}
// Keep the Tauri #[command] wrappers in this module for generate_handler's path lookup.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn plugin_destination(
    window: tauri::WebviewWindow,
    plugins: State<'_, Plugins>,
    workbench: crate::workspaces::Scoped<crate::workbench::Workbench>,
    id: String,
    fingerprint: String,
    session_id: String,
    editor_id: String,
    run_id: String,
    statement: u32,
    index: u32,
) -> Result<Option<datastratum_core::PluginExportReview>, String> {
    if window.label() != "main" {
        return Err("Choose a destination in the main desktop window.".into());
    }
    let key = export::Source::new(&session_id, &editor_id, &run_id, statement, index)?;
    let summary = export::enabled(&plugins, &id, &fingerprint)?;
    let Some(path) = crate::export_picker::choose_plugin_output(
        window,
        format!("result-page.{}", summary.extension),
        summary.extension.clone(),
    )
    .await?
    else {
        return Ok(None);
    };
    export::review(&plugins, &workbench, key, summary, &path)
        .await
        .map(Some)
}
#[tauri::command]
pub(crate) async fn plugin_start(
    plugins: State<'_, Plugins>,
    workbench: crate::workspaces::Scoped<crate::workbench::Workbench>,
    review_id: String,
    fingerprint: String,
) -> Result<PluginRun, String> {
    export::start(&plugins, &workbench, &review_id, &fingerprint).await
}
#[tauri::command]
pub(crate) fn plugin_status(
    plugins: State<'_, Plugins>,
    run_id: String,
) -> Result<PluginRun, String> {
    plugins
        .lock()?
        .runs
        .iter()
        .find(|r| r.receipt.id == run_id)
        .map(|r| r.receipt.clone())
        .ok_or_else(|| "This formatter run is no longer available in this desktop session.".into())
}
#[tauri::command]
pub(crate) fn plugin_cancel(
    plugins: State<'_, Plugins>,
    run_id: String,
) -> Result<PluginRun, String> {
    let mut state = plugins.lock()?;
    let r = state
        .runs
        .iter_mut()
        .find(|r| r.receipt.id == run_id)
        .ok_or("Unknown formatter run.")?;
    r.cancel();
    Ok(r.receipt.clone())
}
