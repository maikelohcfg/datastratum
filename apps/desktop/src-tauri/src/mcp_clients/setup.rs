//! Preview and update the one local assistant entry owned by DataStratum.
//! Opaque reviews belong to the invoking native window and exact on-disk state.
mod disk;
mod format;
#[cfg(test)]
mod tests;

use super::{Clock, Deadline, McpClients, Now, Result, configuration, new_id};
use crate::workbench_windows::WindowOwner;
use datastratum_core::McpSetupPreview;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::{AppHandle, Manager, Runtime};

const KEY: &str = "datastratum";
const MAX_FILE: usize = 1024 * 1024;
const MAX_PREVIEWS: usize = 16;
const REVIEW_LIFE: Duration = Duration::from_secs(300);
const STALE: &str = "The configuration or review changed. Preview it again before applying.";
const REFUSED: &str = "The assistant configuration cannot be safely updated. Use manual setup.";
const INVALID: &str = "The configuration is invalid or ambiguous. Use manual setup.";
const CONFLICT: &str =
    "A different entry already uses the name datastratum. Review it in your assistant’s settings.";
const COMPLETE: &str =
    "The local DataStratum entry was installed. Restart your assistant to load it.";
const REMOVED: &str =
    "The local DataStratum entry was removed. Existing client access can be revoked separately.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Assistant {
    Codex,
    Cursor,
    ClaudeDesktop,
}

impl Assistant {
    fn parse(name: &str) -> Result<Self> {
        match name {
            "codex" => Ok(Self::Codex),
            "cursor" => Ok(Self::Cursor),
            "claudeDesktop" => Ok(Self::ClaudeDesktop),
            _ => Err("This assistant uses manual setup.".into()),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::ClaudeDesktop => "claudeDesktop",
        }
    }

    fn file(
        self,
        home: &Path,
        codex_home: Option<OsString>,
        roaming: Option<&Path>,
    ) -> Result<PathBuf> {
        let path = match self {
            Self::Codex => codex_home
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex"))
                .join("config.toml"),
            Self::Cursor => home.join(".cursor").join("mcp.json"),
            Self::ClaudeDesktop if cfg!(target_os = "macos") => {
                home.join("Library/Application Support/Claude/claude_desktop_config.json")
            }
            Self::ClaudeDesktop if cfg!(windows) => roaming
                .ok_or(REFUSED)?
                .join("Claude")
                .join("claude_desktop_config.json"),
            Self::ClaudeDesktop => {
                return Err("Claude Desktop uses manual setup on this platform.".into());
            }
        };
        if !path.is_absolute() || path.to_str().is_none() {
            return Err("Use an absolute, displayable assistant configuration path.".into());
        }
        Ok(path)
    }

    fn path<R: Runtime>(self, app: &AppHandle<R>) -> Result<PathBuf> {
        let home = app.path().home_dir().map_err(|_| REFUSED)?;
        let roaming = if cfg!(windows) && self == Self::ClaudeDesktop {
            Some(app.path().data_dir().map_err(|_| REFUSED)?)
        } else {
            None
        };
        self.file(&home, std::env::var_os("CODEX_HOME"), roaming.as_deref())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    command: String,
    args: Vec<String>,
}

impl Entry {
    fn installed(state: &McpClients, assistant: Assistant) -> Result<Self> {
        let failure = state.failure.lock().map_err(|_| REFUSED)?;
        if failure.is_some() {
            return Err("The local MCP bridge is unavailable.".into());
        }
        let config = configuration(&state.directory, state.bridge.as_deref())
            .ok_or("The installed MCP companion was not found.")?;
        let value: serde_json::Value = serde_json::from_str(&config).map_err(|_| REFUSED)?;
        let entry: Self =
            serde_json::from_value(value["mcpServers"][KEY].clone()).map_err(|_| REFUSED)?;
        let path = Path::new(&entry.command);
        if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|info| info.is_file()) {
            return Err("The installed MCP companion is unavailable.".into());
        }
        if assistant == Assistant::Cursor
            && std::iter::once(&entry.command)
                .chain(&entry.args)
                .any(|value| value.contains("${"))
        {
            return Err("Cursor would expand part of the local path. Use manual setup.".into());
        }
        Ok(entry)
    }
}

struct Review {
    window: String,
    assistant: Assistant,
    path: PathBuf,
    snapshot: disk::Snapshot,
    entry: Entry,
    remove: bool,
    deadline: Deadline,
}

#[derive(Default)]
pub(super) struct Previews {
    reviews: HashMap<String, Review>,
}

impl Previews {
    fn preview(
        &mut self,
        (clock, now): (&Clock, Now),
        window: &str,
        assistant: Assistant,
        path: PathBuf,
        entry: Entry,
        remove: bool,
    ) -> Result<McpSetupPreview> {
        self.reviews.retain(|_, review| {
            clock.remaining(&review.deadline, now) > 0
                && (review.window != window || review.assistant != assistant)
        });
        let id = new_id();
        let configuration = format::show(assistant, &entry)?;
        let (notice, snapshot) = match disk::read(&path) {
            Ok(original) => {
                match format::patch(assistant, original.content.as_deref(), &entry, remove) {
                    Ok(Some(_)) if !original.snapshot.can_publish() => (REFUSED, None),
                    Ok(Some(_)) => (
                        if remove {
                            "Only the DataStratum entry will be removed."
                        } else {
                            "Only the DataStratum entry will be added."
                        },
                        Some(original.snapshot),
                    ),
                    Ok(None) => (
                        if remove {
                            "There is no DataStratum entry to remove."
                        } else {
                            "The DataStratum entry is already installed."
                        },
                        None,
                    ),
                    Err(message) => (message, None),
                }
            }
            Err(message) => (message, None),
        };
        let can_apply = snapshot.is_some();
        let display = path.to_str().ok_or(REFUSED)?.to_owned();
        if let Some(snapshot) = snapshot {
            if self.reviews.len() >= MAX_PREVIEWS {
                return Err("Too many configuration previews are open. Try again after an earlier preview expires.".into());
            }
            self.reviews.insert(
                id.clone(),
                Review {
                    window: window.into(),
                    assistant,
                    path,
                    snapshot,
                    entry,
                    remove,
                    deadline: clock.deadline(now, REVIEW_LIFE),
                },
            );
        }
        Ok(McpSetupPreview {
            id,
            assistant: assistant.name().into(),
            path: display,
            remove,
            configuration,
            notice: notice.into(),
            can_apply,
        })
    }

    fn take(
        &mut self,
        clock: &Clock,
        now: Now,
        window: &str,
        id: &str,
        consent: bool,
    ) -> Result<Review> {
        if !consent {
            return Err("Confirm the reviewed configuration change before applying it.".into());
        }
        self.reviews
            .retain(|_, review| clock.remaining(&review.deadline, now) > 0);
        if self
            .reviews
            .get(id)
            .is_none_or(|review| review.window != window)
        {
            return Err(STALE.into());
        }
        self.reviews.remove(id).ok_or_else(|| STALE.into())
    }
}

fn apply(review: Review, path: &Path, entry: &Entry, clock: &Clock) -> Result<String> {
    if path != review.path || entry != &review.entry {
        return Err(STALE.into());
    }
    let original = disk::read(path).map_err(|_| STALE)?;
    if original.snapshot != review.snapshot {
        return Err(STALE.into());
    }
    let replacement = format::patch(
        review.assistant,
        original.content.as_deref(),
        entry,
        review.remove,
    )?
    .ok_or(STALE)?;
    disk::publish(path, original, replacement.as_bytes(), || {
        if clock.remaining(&review.deadline, clock.now().map_err(|_| STALE)?) == 0 {
            return Err(STALE);
        }
        Ok(())
    })?;
    Ok(if review.remove { REMOVED } else { COMPLETE }.into())
}

#[tauri::command]
pub(crate) async fn mcp_setup_preview<R: Runtime>(
    app: AppHandle<R>,
    owner: WindowOwner,
    assistant: String,
    remove: bool,
) -> Result<McpSetupPreview> {
    let assistant = Assistant::parse(&assistant)?;
    let path = assistant.path(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let clients = app.state::<McpClients>();
        let entry = Entry::installed(&clients, assistant)?;
        let mut previews = clients.setup.lock().map_err(|_| REFUSED)?;
        let now = clients.clock.now()?;
        previews.preview(
            (&clients.clock, now),
            owner.label(),
            assistant,
            path,
            entry,
            remove,
        )
    })
    .await
    .map_err(|_| REFUSED)?
}

#[tauri::command]
pub(crate) async fn mcp_setup_apply<R: Runtime>(
    app: AppHandle<R>,
    owner: WindowOwner,
    review_id: String,
    consent: bool,
) -> Result<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let clients = app.state::<McpClients>();
        let mut previews = clients.setup.lock().map_err(|_| REFUSED)?;
        let review = previews.take(
            &clients.clock,
            clients.clock.now()?,
            owner.label(),
            &review_id,
            consent,
        )?;
        let path = review.assistant.path(&app)?;
        let entry = Entry::installed(&clients, review.assistant)?;
        apply(review, &path, &entry, &clients.clock)
    })
    .await
    .map_err(|_| REFUSED)?
}
