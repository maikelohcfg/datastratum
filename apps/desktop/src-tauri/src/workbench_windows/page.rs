//! The page number that tells a window's current page from one that a reload replaced.
//!
//! A reload keeps the window and its workspaces, so a command that the replaced page sent
//! looks like one of the new page's. Tauri reads an async command's arguments inside the
//! task it spawns, so nothing the host sees when that task starts tells the two pages
//! apart. The page therefore names itself: `page_loaded` gives the window a new number
//! before it does anything else, the page asks for that number once with
//! [`workbench_page`], and `native.ts` sends it with every command in the [`HEADER`]
//! header. `authorize` refuses a command whose number is not the window's current one,
//! after its own checks, unless the command only stops what an id names or only takes
//! access away ([`STOPS`]).
//!
//! This is not a security boundary. The number comes from the page, any script of the
//! current page can read it, and a page could send any number. It only keeps a request
//! that a replaced page sent, and that arrives after the window began showing the new page
//! (`PageLoadEvent::Started`), from acting on the connections the new page shows. A command
//! that arrived before then was admitted and still runs, and can still open a tab or
//! session the new page cannot reach; the per-engine checks with [`Page::current`] are
//! for that. The window and capability checks stay what they were.

use super::{REFUSED, WindowOwner, WorkbenchWindows, is_workbench, registered};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tauri::{
    AppHandle, Manager, Runtime, State,
    http::HeaderMap,
    ipc::{CommandArg, CommandItem, Invoke, InvokeError},
};

/// The invoke header that carries the page number.
pub(crate) const HEADER: &str = "datastratum-page";

/// The command a page sends, without a number, to learn its own.
const START: &str = "workbench_page";

/// Commands carried out whatever page number they carry, so that a Stop, Cancel or Revoke
/// the person pressed just before a reload is not lost. Each one either only signals a stop
/// to, or cancels, the run, job or read that its ids name, or only takes away an assistant's
/// access that its ids name, and does nothing else: no close, release, discard, commit,
/// save, grant, pairing or confirmation, and it answers with nothing a page could use
/// (`()` or whether a session was still open). Closes are left out because a close can end
/// what the new page still shows (a workspace, a connection, a file or a source), and some
/// closes discard staged edits or results. The assistant revokes, **Revoke remembered
/// access** (`mcp_access_forget`) among them, answer `()` or whether a session was still
/// open, so a page reads what changed afterwards through its own state command, which the
/// gate checks. A test pins what each answers for ids that name nothing: nothing, or a fixed
/// text with no id, name or count in it; and for `mcp_access_forget` also the store's fixed
/// text when its write fails. Their other errors come from the assistant registries,
/// their stores and the clock; that those are named constants too was read from the code.
pub(crate) const STOPS: &[&str] = &[
    "ai_context_stop",
    "analytics_cancel",
    "backup_stop",
    "customer_compare_cancel",
    "data_movement_stop",
    "duckdb_editor_cancel",
    "editor_cancel",
    "editor_cancel_estimate",
    "export_cancel",
    "import_cancel",
    "import_stop",
    "mcp_access_forget",
    "mcp_access_revoke",
    "mcp_access_set_revoke",
    "mcp_assistants_end_session",
    "mcp_assistants_revoke_trust",
    "mcp_catalog_revoke",
    "mcp_change_revoke",
    "mcp_clients_revoke",
    "mcp_comparison_revoke",
    "mcp_query_revoke",
    "mcp_row_revoke",
    "mcp_sql_revoke",
    "migration_apply_cancel",
    "mongo_aggregate_cancel",
    "mongo_cancel",
    "mysql_editor_cancel",
    "plugin_cancel",
    "private_fixture_cancel",
    "schedule_cancel",
    "snapshot_cancel",
    "sqlite_editor_cancel",
    "sqlserver_cancel",
    "sqlserver_grid_cancel_count",
    "table_cancel",
    "transfer_stop",
];

struct Current {
    number: u64,
    /// Whether the page has asked for the number. A number is given out once.
    given: bool,
}

#[derive(Default)]
struct Numbers {
    /// The last number given to any window. Numbers never repeat while the app runs.
    last: u64,
    windows: HashMap<String, Current>,
}

/// Each workbench window's current page number.
#[derive(Default, Clone)]
pub(crate) struct Pages(Arc<Mutex<Numbers>>);

impl Pages {
    fn lock(&self) -> std::sync::MutexGuard<'_, Numbers> {
        self.0.lock().expect("page numbers")
    }

    /// A new page started loading in the window: the number of the page before it stops
    /// being current.
    fn advance(&self, label: &str) -> u64 {
        let mut numbers = self.lock();
        numbers.last += 1;
        let number = numbers.last;
        numbers.windows.insert(
            label.to_owned(),
            Current {
                number,
                given: false,
            },
        );
        number
    }

    fn forget(&self, label: &str) {
        self.lock().windows.remove(label);
    }

    /// Give the current page its number, once.
    fn give(&self, label: &str) -> Result<u64, String> {
        let mut numbers = self.lock();
        let Some(current) = numbers.windows.get_mut(label) else {
            return Err(NOT_STARTED.into());
        };
        if std::mem::replace(&mut current.given, true) {
            return Err(NOT_STARTED.into());
        }
        Ok(current.number)
    }

    /// The window's current page number, if a page of it has started.
    pub(crate) fn current(&self, label: &str) -> Option<u64> {
        self.lock().windows.get(label).map(|current| current.number)
    }
}

const NOT_STARTED: &str =
    "This window's page could not be confirmed. Reload the window to continue.";

/// The number a request carries, if it carries a well-formed one.
fn sent(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(HEADER)?
        .to_str()
        .ok()?
        .parse()
        .ok()
        .filter(|number| *number > 0)
}

/// A refusal names the command and the window only, never the request's arguments.
fn refusal(command: &str, label: &str) -> String {
    format!(
        "{command} was refused for window {label}: it did not come from the page the window shows now."
    )
}

/// Admit a command only from the window's current page. Called by `authorize` after its
/// window check, never instead of it.
pub(super) fn admit<R: Runtime>(invoke: &Invoke<R>) -> Result<(), String> {
    let command = invoke.message.command();
    if command == START || STOPS.contains(&command) {
        return Ok(());
    }
    let webview = invoke.message.webview_ref();
    let label = webview.label();
    let current = webview
        .try_state::<WorkbenchWindows>()
        .and_then(|windows| windows.pages.current(label));
    match (current, sent(invoke.message.headers())) {
        (Some(current), Some(sent)) if current == sent => Ok(()),
        _ => {
            let refusal = refusal(command, label);
            // The diagnostic names the command and the window only, as the refusal does.
            eprintln!("{refusal}");
            Err(refusal)
        }
    }
}

/// Called first when a page starts loading in a workbench window.
pub(super) fn advance<R: Runtime>(app: &AppHandle<R>, label: &str) {
    if registered(app, label)
        && let Some(windows) = app.try_state::<WorkbenchWindows>()
    {
        windows.pages.advance(label);
    }
}

/// Called first when a window is destroyed.
pub(super) fn forget<R: Runtime>(app: &AppHandle<R>, label: &str) {
    if let Some(windows) = app.try_state::<WorkbenchWindows>() {
        windows.pages.forget(label);
    }
}

/// The page's own number, given once per page. A page that cannot have it shows that the
/// window could not start and offers a reload.
#[tauri::command]
pub(crate) fn workbench_page(
    windows: State<'_, WorkbenchWindows>,
    caller: WindowOwner,
) -> Result<u64, String> {
    let given = windows.pages.give(caller.label()).inspect_err(|_| {
        eprintln!(
            "workbench_page was refused for window {}: its page already has its number or has not started.",
            caller.label()
        );
    });
    if given.is_ok() {
        crate::smoke::milestone("workbench_page answered");
    }
    given
}

/// The page that sent a command, for a check made when the command registers what it
/// opens. `authorize` admitted the request when it arrived; [`Page::current`] says whether
/// that page is still the window's page now, after the command's task started.
pub(crate) struct Page {
    label: String,
    number: u64,
    pages: Pages,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the per-engine registration checks (step 2) use it; step 1 only tests it"
    )
)]
impl Page {
    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    pub(crate) fn number(&self) -> u64 {
        self.number
    }

    /// Err once the window has loaded another page or was destroyed.
    pub(crate) fn current(&self, command: &str) -> Result<(), String> {
        if self.pages.current(&self.label) == Some(self.number) {
            Ok(())
        } else {
            Err(refusal(command, &self.label))
        }
    }
}

impl<'de, R: Runtime> CommandArg<'de, R> for Page {
    fn from_command(item: CommandItem<'de, R>) -> Result<Self, InvokeError> {
        let webview = item.message.webview_ref();
        if !is_workbench(webview) {
            return Err(InvokeError::from(REFUSED));
        }
        let label = webview.label();
        let refused = || InvokeError::from(refusal(item.message.command(), label));
        let windows = webview
            .try_state::<WorkbenchWindows>()
            .ok_or_else(refused)?;
        let number = sent(item.message.headers()).ok_or_else(refused)?;
        Ok(Self {
            label: label.to_owned(),
            number,
            pages: windows.pages.clone(),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
pub(crate) use tests::test_header;
