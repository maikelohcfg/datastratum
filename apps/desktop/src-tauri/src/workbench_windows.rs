//! Native workbench windows and the ownership of their IPC requests.
use crate::profile_commands::connect_workspace;
use crate::profiles::{Profiles, id};
use crate::workspaces::{MAIN_WINDOW, Workspaces};
use std::{collections::HashMap, sync::Mutex};
use tauri::{
    AppHandle, Manager, Runtime, State, Webview, WebviewWindow, WebviewWindowBuilder,
    ipc::{CommandArg, CommandItem, Invoke, InvokeError},
    webview::NewWindowResponse,
};
use uuid::Uuid;

pub(crate) mod changes;
mod close_alert;
mod exit_question;
#[cfg(all(test, feature = "fixtures"))]
pub(crate) use exit_question::{
    answer_shown as answer_exit_question, exit_requests, shown as exit_questions,
};
#[cfg(test)]
mod exit_tests;
pub(crate) mod page;
pub(crate) mod schedule_exit;

const REFUSED: &str = "Use an open DataStratum workbench window.";
const QUITTING: &str = "DataStratum is quitting.";

/// A pending setup request for a newly created window whose profile needs attention.
#[derive(Default)]
pub(crate) struct WorkbenchWindows {
    setup: Mutex<HashMap<String, (Uuid, serde_json::Value)>>,
    exit_host: Mutex<Option<String>>,
    changes: Mutex<changes::Unfinished>,
    pages: page::Pages,
    /// The exit's own question is open.
    exit_asking: std::sync::atomic::AtomicBool,
    /// The exit began: every request from a page is refused (`exit_began`).
    exit_began: std::sync::atomic::AtomicBool,
    /// The scheduled-run close question, page or native.
    schedule_questions: Mutex<schedule_exit::Questions>,
    #[cfg(test)]
    exit_prompts: Mutex<Vec<(close_alert::Alert, close_alert::Done)>>,
    #[cfg(test)]
    exit_requests: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    fail_builds: std::sync::atomic::AtomicBool,
    /// Tests: a native question cannot be shown.
    #[cfg(test)]
    fail_prompts: std::sync::atomic::AtomicBool,
}

impl WorkbenchWindows {
    fn release_exit(&self, owner: &str) -> bool {
        self.exit_host
            .lock()
            .expect("scheduled exit review")
            .take_if(|host| host.as_str() == owner)
            .is_some()
    }

    fn close_app(&self, owner: &str, confirmed: bool) -> Result<bool, String> {
        let mut pending = self.exit_host.lock().expect("scheduled exit review");
        if pending.as_deref() != Some(owner) {
            return Ok(false);
        }
        if !confirmed {
            return Err("Review the running jobs before exiting DataStratum.".into());
        }
        *pending = None;
        Ok(true)
    }
}

fn registered<R: Runtime>(manager: &impl Manager<R>, label: &str) -> bool {
    manager
        .try_state::<Workspaces>()
        .map_or(label == MAIN_WINDOW, |workspaces| {
            workspaces.is_window(label)
        })
}

pub(crate) fn require_window<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), String> {
    if registered(window, window.label()) {
        Ok(())
    } else {
        Err(REFUSED.into())
    }
}

fn is_workbench<R: Runtime>(webview: &Webview<R>) -> bool {
    // A workbench uses a single webview with the same label as its native window.
    webview.window().label() == webview.label() && registered(webview, webview.label())
}

/// Grant the application's IPC surface only to the primary shell or a native registration.
/// The Tauri capability also restricts it to the local app origin and label namespace.
pub(crate) fn authorize<R: Runtime>(
    handler: impl Fn(Invoke<R>) -> bool + Send + Sync + 'static,
) -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
    move |invoke| {
        let webview = invoke.message.webview_ref();
        if exit_has_begun(webview.app_handle()) {
            invoke.resolver.reject(QUITTING);
            return true;
        }
        if !is_workbench(webview) {
            invoke.resolver.reject(REFUSED);
            return true;
        }
        // After the window check, never instead of it: the page number is not a security
        // boundary (see `page`).
        if let Err(refusal) = page::admit(&invoke) {
            invoke.resolver.reject(refusal);
            return true;
        }
        handler(invoke)
    }
}

/// A validated caller, derived from Tauri rather than from the invoke payload.
pub struct WindowOwner(String);

impl WindowOwner {
    pub(crate) fn label(&self) -> &str {
        &self.0
    }

    pub(crate) fn into_label(self) -> String {
        self.0
    }

    #[cfg(test)]
    pub(crate) fn primary() -> Self {
        Self(MAIN_WINDOW.into())
    }
}

impl<'de, R: Runtime> CommandArg<'de, R> for WindowOwner {
    fn from_command(item: CommandItem<'de, R>) -> Result<Self, InvokeError> {
        let webview = item.message.webview_ref();
        if !is_workbench(webview) {
            return Err(InvokeError::from(REFUSED));
        }
        Ok(Self(webview.label().into()))
    }
}

#[tauri::command]
pub(crate) async fn workbench_window_open<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    profile_id: Option<String>,
) -> Result<(), String> {
    let profile = profile_id.as_deref().map(id).transpose()?;
    let label = format!("workbench-{}", Uuid::new_v4());
    let workspaces = app.state::<Workspaces>();
    if !workspaces.is_window(caller.label()) {
        return Err(REFUSED.into());
    }
    // The label counts as a window for the close question only once its window exists.
    let workspace = workspaces.register_window(&label)?;
    let windows = app.state::<WorkbenchWindows>();

    if let Some(profile) = profile {
        let profiles = app.state::<Profiles>();
        let target_label = label.clone();
        let draft = match profiles
            .run(move |r| {
                r.refresh_storage();
                r.open_engine_for(&target_label, Some(profile), None)
            })
            .await
        {
            Ok(draft) => draft,
            Err(error) => {
                workspaces.revoke_window(&label);
                workspaces.close_window(&label).await;
                return Err(error);
            }
        };
        // The explicit Open in New Window action authorizes a fresh native connection to the
        // selected saved profile. If it needs attention, open its setup in the new window.
        let key = id(&draft.draft_id)?;
        let connected = connect_workspace(
            &profiles,
            &workspaces,
            &workspace,
            draft.draft_id,
            draft.fields,
        )
        .await;
        let _ = profiles.run(move |r| r.discard(key)).await;
        if let Err(diagnostic) = connected {
            windows
                .setup
                .lock()
                .expect("new workbench setup")
                .insert(label.clone(), (profile, diagnostic));
        }
    }

    match build(&app, &label) {
        Ok(()) => Ok(()),
        Err(_) => {
            windows
                .setup
                .lock()
                .expect("new workbench setup")
                .remove(&label);
            workspaces.revoke_window(&label);
            workspaces.close_window(&label).await;
            Err("The new workbench window could not be opened.".into())
        }
    }
}

/// Build the native window of the registered workbench `label`.
fn build<R: Runtime>(app: &AppHandle<R>, label: &str) -> tauri::Result<()> {
    #[cfg(test)]
    if app
        .state::<WorkbenchWindows>()
        .fail_builds
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(tauri::Error::WindowNotFound);
    }
    let _window = guarded(
        app,
        WebviewWindowBuilder::new(app, label, Default::default())
            .title("DataStratum")
            .inner_size(1280.0, 800.0)
            .min_inner_size(760.0, 500.0),
    )
    .build()?;
    #[cfg(target_os = "macos")]
    let _ = _window.with_webview(|view| unsafe { crate::ds_install_editor_history(view.inner()) });
    // Another workbench window now exists: an approved last-window close no longer names
    // what an exit stops, and an open last-window question says so.
    changes::opened(app);
    Ok(())
}

/// Open a new, empty workbench window: an ordinary registered window, with no connection.
/// The exit's own question opens one when the person keeps running work with no window.
pub(crate) fn open_fresh<R: Runtime>(app: &AppHandle<R>) -> Result<String, String> {
    let label = format!("workbench-{}", Uuid::new_v4());
    let workspaces = app.state::<Workspaces>();
    workspaces.register_window(&label)?;
    if build(app, &label).is_ok() {
        return Ok(label);
    }
    workspaces.revoke_window(&label);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        app.state::<Workspaces>().close_window(&label).await;
    });
    Err("The new workbench window could not be opened.".into())
}

/// The app's own pages: the bundled assets (`tauri://localhost`, or `http(s)://tauri.localhost` on
/// Windows), and the development server only in a development build.
fn app_page(url: &tauri::Url, dev_server: Option<&tauri::Url>) -> bool {
    match (url.scheme(), url.host_str(), url.port()) {
        ("tauri", Some("localhost"), None) | ("http" | "https", Some("tauri.localhost"), None) => {
            true
        }
        _ => dev_server.is_some_and(|dev| url.origin() == dev.origin()),
    }
}

/// Keep a window on the app's own pages, so a page script cannot carry data away by navigating,
/// and refuse every new window it asks for.
pub(crate) fn guarded<'a, R: Runtime, M: Manager<R>>(
    app: &AppHandle<R>,
    builder: WebviewWindowBuilder<'a, R, M>,
) -> WebviewWindowBuilder<'a, R, M> {
    let dev_server = if cfg!(dev) {
        app.config().build.dev_url.clone()
    } else {
        None
    };
    builder
        .on_navigation(move |url| app_page(url, dev_server.as_ref()))
        .on_new_window(|_, _| NewWindowResponse::Deny)
}

#[cfg(test)]
#[test]
fn windows_stay_on_the_app_pages() {
    let url = |s: &str| tauri::Url::parse(s).unwrap();
    for page in [
        "tauri://localhost/",
        "tauri://localhost/index.html#ai",
        "http://tauri.localhost/",
        "https://tauri.localhost/index.html",
    ] {
        assert!(app_page(&url(page), None), "{page}");
    }
    for elsewhere in [
        "https://attacker.example/?d=1",
        "http://localhost/",
        "tauri://localhost.attacker.example/",
        "http://tauri.localhost:8080/",
        "http://127.0.0.1:1420/",
        "file:///etc/hosts",
        "about:blank",
        "data:text/html,x",
    ] {
        assert!(!app_page(&url(elsewhere), None), "{elsewhere}");
    }
    // The development server is allowed only when a development build passes its origin.
    let dev = url("http://127.0.0.1:1420");
    assert!(app_page(
        &url("http://127.0.0.1:1420/index.html"),
        Some(&dev)
    ));
    assert!(!app_page(&url("http://127.0.0.1:1421/"), Some(&dev)));
}

#[tauri::command]
pub(crate) fn workbench_window_start(
    windows: State<'_, WorkbenchWindows>,
    caller: WindowOwner,
) -> Option<(String, serde_json::Value)> {
    windows
        .setup
        .lock()
        .expect("new workbench setup")
        .remove(caller.label())
        .map(|(profile, diagnostic)| (profile.to_string(), diagnostic))
}

#[tauri::command]
pub(crate) async fn workbench_window_close<R: Runtime>(
    window: WebviewWindow<R>,
) -> Result<(), String> {
    require_window(&window)?;
    let app = window.app_handle();
    if let Some(windows) = app.try_state::<WorkbenchWindows>() {
        let confirmed = app
            .try_state::<crate::schedules::Schedules>()
            .is_some_and(|schedules| schedules.exit_confirmed());
        if windows.close_app(window.label(), confirmed)? {
            app.exit(0);
            return Ok(());
        }
    }
    window
        .close()
        .map_err(|_| "The workbench window could not be closed.".into())
}

/// Work that a replaced page started and can no longer reach, ending in the background.
pub(crate) type Release = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// Wrap one engine's release; its result is not needed.
pub(crate) fn release<T>(work: impl std::future::Future<Output = T> + Send + 'static) -> Release {
    Box::pin(async move {
        let _ = work.await;
    })
}

/// A window's page was replaced: reloaded, or reloaded after its web content process
/// ended. The old page's cleanup never ran and the new page cannot name what it opened,
/// so each engine releases that work here, as closing it would. A first load has nothing
/// to release.
///
/// Each engine adds one line below. A release must:
/// - signal the stop at call time, through a flag or channel the running read observes;
///   this is the main thread, so any network cancel runs in the returned future or in
///   the read's own task;
/// - touch only the workspaces (or the work) of `label`, the window that loaded;
/// - take no workspace state lock and wait for no I/O before it returns;
/// - take the set it releases at call time, so a tab or editor the new page opens
///   afterwards is untouched.
///
/// An engine whose tabs and cancels live inside the workbench state lock (MySQL,
/// MariaDB and SQLite today) first needs a registry of its running reads outside that
/// lock, so that no release takes the state lock.
pub(crate) fn page_loaded<R: Runtime>(app: &AppHandle<R>, label: &str) {
    // First, so that a request the old page sent is refused from now on.
    page::advance(app, label);
    // The page that was asked about scheduled runs is gone: wait for the new one to ask.
    schedule_exit::page_replaced(app, label);
    let Some(workspaces) = app.try_state::<Workspaces>() else {
        return;
    };
    let mut releases: Vec<Release> = Vec::new();
    for workspace in workspaces.owned_by(label) {
        // PostgreSQL Data tabs.
        releases.push(release(workspace.workbench.release_tables()));
        // MySQL, MariaDB and SQLite Data tabs.
        releases.push(release(workspace.workbench.release_engine_tables()));
        // DuckDB Table Data tabs and MongoDB collection reads.
        releases.push(release(workspace.workbench.release_duckdb_tables()));
        releases.push(release(workspace.mongo.release_reads()));
        // SQL editors on every engine but SQL Server; one running a query export is
        // closed when the export ends.
        releases.push(crate::query_export::release_page_editors(app, &workspace));
        // PostgreSQL import file reads and verifications; an import's append keeps going.
        releases.push(crate::import_commands::release_page(app, &workspace));
        // Add each engine's release for one of the window's workspaces here.
    }
    // SQL Server editors and Data tabs, kept per window outside the workspaces.
    releases.push(crate::sqlserver::release_page_editors(app, label));
    // Add the release of work kept per window outside the workspaces here.
    tauri::async_runtime::spawn(async move {
        let mut running = tokio::task::JoinSet::new();
        for release in releases {
            running.spawn(release);
        }
        while running.join_next().await.is_some() {}
    });
}

/// The exit began: refuse every request a page sends from now on, before anything is
/// stopped or closed. The exit's waits keep the main run loop turning on macOS
/// (`exit_wait`), which hands WebKit the answers of work that was already running; a
/// request it would also take in then must not start anything new.
pub(crate) fn exit_began<R: Runtime>(app: &AppHandle<R>) {
    if let Some(windows) = app.try_state::<WorkbenchWindows>() {
        windows
            .exit_began
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

/// The app is exiting: stop what is running, then close every workspace. Data tab stops
/// (PostgreSQL, MySQL, MariaDB, SQLite, DuckDB and MongoDB reads) and backup and restore
/// stops are sent first, so a held workspace state lock cannot delay them; the MySQL,
/// MariaDB and SQLite Data tabs are then closed by a task on the runtime. The closes, the
/// utilities' ends, the running exports' cancels through their journal and the
/// MongoDB reads' stops on the server share one wait of `CLOSE_WAIT`. Running PostgreSQL
/// imports are cancelled through their journal at the same time, and waited for up to
/// `import_commands::EXIT_WAIT`, so an import whose COMMIT was sent can settle.
pub(crate) fn exiting<R: Runtime>(app: &AppHandle<R>) {
    use crate::smoke::milestone;
    let workspaces = app.state::<Workspaces>();
    workspaces.stop_table_reads();
    milestone("exit: Data tab reads told to stop");
    let reads = workspaces.release_reads();
    milestone("exit: DuckDB and MongoDB reads told to stop");
    let utilities = app
        .try_state::<crate::backup_commands::Backups>()
        .map(|backups| backups.stop_for_exit());
    milestone("exit: backups and restores told to stop");
    let exports = app
        .try_state::<crate::export_commands::Exports>()
        .map(|exports| exports.stop_for_exit());
    milestone("exit: exports listed");
    let imports = app
        .try_state::<crate::import_commands::Imports>()
        .map(|imports| imports.stop_for_exit());
    milestone("exit: imports listed");
    if crate::smoke::enabled() {
        // The wait below needs a free runtime worker for its timeouts and the closes it
        // spawns. A hang that prints neither probe had every worker stuck.
        tauri::async_runtime::spawn(async {
            milestone("exit: a runtime worker ran a new task");
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            milestone("exit: the runtime's timers fire");
        });
    }
    crate::exit_wait::block_on(async {
        milestone("exit: waiting for work to end");
        let imports = async {
            if let Some(ended) = imports {
                let _ = tokio::time::timeout(crate::import_commands::EXIT_WAIT, ended).await;
            }
            milestone("exit: imports ended or timed out");
        };
        let utilities = async {
            let ended = async {
                let backups = async {
                    if let Some(ended) = utilities {
                        ended.await;
                    }
                };
                let exports = async {
                    if let Some(ended) = exports {
                        ended.await;
                    }
                };
                tokio::join!(backups, exports)
            };
            let _ = tokio::time::timeout(crate::workspaces::CLOSE_WAIT, ended).await;
            milestone("exit: backups and exports ended or timed out");
        };
        let reads = async {
            let _ = tokio::time::timeout(crate::workspaces::CLOSE_WAIT, reads).await;
            milestone("exit: reads released or timed out");
        };
        let close = async {
            workspaces.close_all().await;
            milestone("exit: workspaces closed or timed out");
        };
        tokio::join!(close, utilities, reads, imports);
    });
}

/// A window was destroyed: forget it, then stop and close the work it kept outside its
/// workspaces, its SQL Server editors and Data tabs and its query exports.
pub(crate) fn window_destroyed<R: Runtime>(app: &AppHandle<R>, label: &str) {
    destroyed(app, label);
    if let Some(server) = app.try_state::<crate::sqlserver::SqlServer>() {
        server.release_window(label);
    }
    if let Some(exports) = app.try_state::<crate::export_commands::Exports>() {
        crate::query_export::release_window(&exports, label);
    }
}

pub(crate) fn destroyed<R: Runtime>(app: &AppHandle<R>, label: &str) {
    page::forget(app, label);
    if !app.state::<Workspaces>().revoke_window(label) {
        return;
    }
    let windows = app.state::<WorkbenchWindows>();
    windows
        .changes
        .lock()
        .expect("window changes")
        .forget(label);
    windows
        .setup
        .lock()
        .expect("new workbench setup")
        .remove(label);
    changes::refresh_open(app);
    if windows.release_exit(label)
        && let Some(host) = hold_scheduled_exit(app)
    {
        schedule_exit::ask(app, &host);
    }
    let app = app.clone();
    let label = label.to_owned();
    tauri::async_runtime::spawn(async move {
        let profiles = app.state::<Profiles>();
        let workspaces = app.state::<Workspaces>();
        let drafts = async {
            let _action = profiles.actions.lock().await;
            let owner = label.clone();
            let _ = profiles
                .run(move |registry| {
                    registry.discard_window(&owner);
                    Ok(())
                })
                .await;
        };
        tokio::join!(workspaces.close_window(&label), drafts);
    });
}

/// Hold an application exit for unfinished work, then for running scheduled
/// jobs, and ask the matching question. Approving a question exits again
/// through here.
///
/// The exit never stops a running table or query export, backup, restore or import that no
/// approved question named: an approved quit, or an approved close of the last workbench
/// window, names the jobs running then, each by id. Any other exit with such work running
/// is held and asked about: in a workbench window when one is open, otherwise natively.
/// Scheduled runs are asked about by the scheduled-jobs dialog in a workbench window, or
/// with no window open, by the native question.
pub(crate) fn exit_held<R: Runtime>(app: &AppHandle<R>) -> bool {
    if changes::hold(app, None) {
        return true;
    }
    let windowless = !app
        .webview_windows()
        .keys()
        .any(|label| registered(app, label));
    let runs = if windowless {
        app.state::<crate::schedules::Schedules>()
            .unconfirmed_runs()
    } else {
        Default::default()
    };
    let work = changes::unnamed(app);
    if work.is_some() || !runs.is_empty() {
        exit_question::ask(app, work, runs);
        return true;
    }
    if app.state::<crate::schedules::Schedules>().closing_request()
        && let Some(label) = hold_scheduled_exit(app)
    {
        schedule_exit::ask(app, &label);
        return true;
    }
    false
}

/// Whether the exit has begun (`exit_began`).
fn exit_has_begun<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<WorkbenchWindows>().is_some_and(|windows| {
        windows
            .exit_began
            .load(std::sync::atomic::Ordering::Acquire)
    })
}

/// AppKit's answer to a quit request: held once the exit has begun, otherwise `exit_held`.
/// While the exit waits, its turning run loop could deliver a second quit (Dock Quit,
/// logout); letting it terminate would enter the windowing library's exit again while the
/// first one holds its handler. The first quit passes here before `exit_began` is set.
pub(crate) fn quit_held<R: Runtime>(app: &AppHandle<R>) -> bool {
    exit_has_begun(app) || exit_held(app)
}

/// Route AppKit's own quit requests through `quit_held`. They otherwise end
/// the app without an exit request.
#[cfg(target_os = "macos")]
pub(crate) fn guard_quit(app: &AppHandle) {
    use std::sync::OnceLock;
    static APP: OnceLock<AppHandle> = OnceLock::new();
    unsafe extern "C" {
        fn ds_guard_quit(held: extern "C" fn() -> bool) -> bool;
    }
    extern "C" fn held() -> bool {
        // A failed check keeps the app open; closing windows still works.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            APP.get().is_some_and(quit_held)
        }))
        .unwrap_or(true)
    }
    if APP.set(app.clone()).is_ok() && !unsafe { ds_guard_quit(held) } {
        eprintln!("DataStratum could not review quitting from the application menu.");
    }
}

/// Keep the app-wide exit request with the workbench that hosts its scheduled-job decision.
pub(crate) fn hold_scheduled_exit<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    let state = app.state::<WorkbenchWindows>();
    let mut pending = state.exit_host.lock().expect("scheduled exit review");
    if let Some(owner) = pending.as_ref()
        && registered(app, owner)
    {
        return Some(owner.clone());
    }
    let windows = app.webview_windows();
    let mut workbenches = windows
        .values()
        .filter(|window| registered(app, window.label()));
    *pending = workbenches
        .clone()
        .find(|window| window.is_focused().unwrap_or(false))
        .or_else(|| workbenches.next())
        .map(|window| window.label().to_owned());
    pending.clone()
}

pub(crate) fn require_exit_review_owner<R: Runtime>(
    app: &AppHandle<R>,
    caller: &WindowOwner,
) -> Result<(), String> {
    if let Some(windows) = app.try_state::<WorkbenchWindows>()
        && windows
            .exit_host
            .lock()
            .expect("scheduled exit review")
            .as_deref()
            .is_some_and(|owner| owner != caller.label())
    {
        return Err("Use the workbench showing the scheduled-job exit review.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scheduled_quit_can_only_resume_from_its_review_window_after_confirmation() {
        let windows = WorkbenchWindows::default();
        assert_eq!(windows.close_app(MAIN_WINDOW, true), Ok(false));
        *windows.exit_host.lock().unwrap() = Some("workbench-review".into());
        assert_eq!(windows.close_app(MAIN_WINDOW, true), Ok(false));
        assert!(windows.close_app("workbench-review", false).is_err());
        assert!(!windows.release_exit(MAIN_WINDOW));
        assert_eq!(windows.close_app("workbench-review", true), Ok(true));
        assert_eq!(windows.close_app("workbench-review", true), Ok(false));

        *windows.exit_host.lock().unwrap() = Some(MAIN_WINDOW.into());
        assert!(windows.release_exit(MAIN_WINDOW));
        assert_eq!(windows.close_app(MAIN_WINDOW, true), Ok(false));
    }

    /// Compiles and runs the AppKit control test for the quit guard. It
    /// creates the shared NSApplication but opens no window, so it needs no
    /// unlocked screen and no Accessibility access.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_quit_guard_cancels_terminate_while_work_is_held() {
        use std::process::Command;
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/workbench_windows/tests/quit_guard.m");
        let dir =
            std::env::temp_dir().join(format!("datastratum-quit-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("quit-guard");
        let built = Command::new("xcrun")
            .args([
                "clang",
                "-fobjc-arc",
                "-Wall",
                "-Werror",
                "-framework",
                "AppKit",
            ])
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .output()
            .expect("xcrun clang runs");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let run = Command::new(&binary)
            .output()
            .expect("the quit guard test runs");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "Quit guard checks passed."
        );
    }
}
