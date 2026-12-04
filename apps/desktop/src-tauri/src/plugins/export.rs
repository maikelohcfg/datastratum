use super::{PluginRun, Plugins, Run, STALE, TTL, info};
use crate::workbench::Workbench;
use datastratum_core::{EditorState, PluginExportReview};
use datastratum_plugin_host::{Destination, Input, Summary};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Instant};
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(super) struct Source {
    session: Uuid,
    editor: Uuid,
    batch: Uuid,
    statement: u32,
    index: u32,
    page_size: Option<usize>,
}
impl Source {
    pub fn new(
        session: &str,
        editor: &str,
        run: &str,
        statement: u32,
        index: u32,
        page_size: Option<usize>,
    ) -> Result<Self, String> {
        let parse =
            |s: &str| Uuid::parse_str(s).map_err(|_| "Invalid SQL result reference.".to_string());
        Ok(Self {
            session: parse(session)?,
            editor: parse(editor)?,
            batch: parse(run)?,
            statement,
            index,
            page_size,
        })
    }
    async fn page(self, w: &Workbench) -> Result<Page, String> {
        let editor = w.editor(self.session, self.editor).await?;
        let check = |e: &datastratum_core::EditorSnapshot| {
            let batch = e
                .batch
                .as_ref()
                .filter(|b| !b.active && b.id == self.batch.to_string())
                .ok_or(STALE)?;
            let s = batch
                .statements
                .get(self.statement as usize)
                .filter(|s| s.state == EditorState::Completed)
                .ok_or("Select a completed statement result.")?;
            if s.pages == 0 || self.page_size.is_none() && self.index >= s.pages {
                return Err("This result page is unavailable.");
            }
            Ok(())
        };
        let owner = editor.peek();
        check(&owner)?;
        let p = match self.page_size {
            Some(size) => {
                editor
                    .page_sized(self.batch, self.statement, self.index, size)
                    .await
            }
            None => editor.page(self.batch, self.statement, self.index).await,
        }
        .map_err(|e| e.to_string())?;
        check(&w.editor(self.session, self.editor).await?.peek())?;
        let input = Input {
            columns: p.columns,
            rows: p.page.rows,
        };
        let bytes = input.encode()?;
        Ok(Page {
            digest: Sha256::digest(&bytes).into(),
            length: bytes.len() as u32,
            input,
            first: p.first_row,
            connection: owner.connection_id,
            revision: owner.connection_revision,
        })
    }
}
struct Page {
    input: Input,
    digest: [u8; 32],
    length: u32,
    first: String,
    connection: String,
    revision: u32,
}
pub(super) struct Review {
    pub(super) view: PluginExportReview,
    source: Source,
    destination: Destination,
    digest: [u8; 32],
    created: Instant,
}
pub(super) fn enabled(plugins: &Plugins, id: &str, hash: &str) -> Result<Summary, String> {
    plugins
        .lock()?
        .db()?
        .list()?
        .into_iter()
        .find(|p| p.enabled && p.plugin.id == id && p.plugin.fingerprint == hash)
        .map(|p| p.plugin)
        .ok_or_else(|| STALE.into())
}
pub(super) async fn review(
    plugins: &Plugins,
    w: &Workbench,
    source: Source,
    plugin: Summary,
    path: &Path,
) -> Result<PluginExportReview, String> {
    let destination = Destination::capture(path, &plugin.extension)?;
    let private = plugins
        .lock()?
        .directory
        .canonicalize()
        .map_err(|_| "The private store is unavailable.")?;
    if destination.path().starts_with(private) {
        return Err("Choose a destination outside the private DataStratum state folder.".into());
    }
    let page = source.page(w).await?;
    let view = PluginExportReview {
        review_id: Uuid::new_v4().to_string(),
        plugin: info(&plugin),
        destination: destination.path().to_string_lossy().into_owned(),
        connection_id: page.connection,
        connection_revision: page.revision,
        session_id: source.session.to_string(),
        editor_id: source.editor.to_string(),
        run_id: source.batch.to_string(),
        statement: source.statement,
        index: source.index,
        first_row: page.first,
        rows: page.input.rows.len() as u32,
        input_bytes: page.length,
        columns: page.input.columns,
    };
    let _ = enabled(plugins, &plugin.id, &plugin.fingerprint)?;
    plugins.lock()?.export = Some(Review {
        view: view.clone(),
        source,
        destination,
        digest: page.digest,
        created: Instant::now(),
    });
    Ok(view)
}
pub(super) async fn start(
    plugins: &Plugins,
    w: &Workbench,
    id: &str,
    hash: &str,
) -> Result<PluginRun, String> {
    let source = {
        let state = plugins.lock()?;
        if let Some(run) = state
            .runs
            .iter()
            .find(|r| r.receipt.id == id && r.fingerprint == hash)
        {
            return Ok(run.receipt.clone());
        }
        state
            .export
            .as_ref()
            .filter(|r| {
                r.view.review_id == id
                    && r.view.plugin.fingerprint == hash
                    && r.created.elapsed() < TTL
            })
            .ok_or(STALE)?
            .source
    };
    let page = source.page(w).await?;
    let mut state = plugins.lock()?;
    if let Some(run) = state
        .runs
        .iter()
        .find(|r| r.receipt.id == id && r.fingerprint == hash)
    {
        return Ok(run.receipt.clone());
    }
    if state.runs.iter().any(Run::active) {
        return Err("Finish or cancel the active formatter run first.".into());
    }
    let r = state
        .export
        .as_ref()
        .filter(|r| {
            r.view.review_id == id
                && r.view.plugin.fingerprint == hash
                && r.digest == page.digest
                && r.created.elapsed() < TTL
                && r.view.connection_id == page.connection
                && r.view.connection_revision == page.revision
        })
        .ok_or(STALE)?;
    let plugin_id = r.view.plugin.id.clone();
    let permit = w.jobs.admit()?;
    let package = state.db()?.load(&plugin_id, hash)?;
    let r = state.export.take().ok_or(STALE)?;
    let (cancel, receiver) = watch::channel(false);
    let receipt = PluginRun {
        id: id.to_owned(),
        plugin_id,
        phase: "queued".into(),
        rows: 0,
        bytes: 0,
        message: None,
    };
    if state.runs.len() >= 32 {
        state.runs.pop_front();
    }
    state.runs.push_back(Run {
        receipt: receipt.clone(),
        cancel,
        fingerprint: hash.to_owned(),
    });
    drop(state);
    let owner = plugins.clone();
    let rid = id.to_owned();
    tauri::async_runtime::spawn(async move {
        let _permit = permit;
        let status = |rows| {
            if let Ok(mut state) = owner.lock()
                && let Some(r) = state.runs.iter_mut().find(|r| r.receipt.id == rid)
                && !*r.cancel.borrow()
            {
                r.receipt.phase = "running".into();
                r.receipt.rows = rows;
            }
        };
        status(0);
        let outcome = datastratum_plugin_host::run(package, page.input, receiver, status).await;
        // Publication and local cancellation/removal share one lock. A cancel before
        // publication never creates a destination; duplicate start returns this receipt.
        let Ok(mut state) = owner.lock() else { return };
        let Some(run) = state.runs.iter_mut().find(|r| r.receipt.id == rid) else {
            return;
        };
        if *run.cancel.borrow() {
            run.receipt.phase = "cancelled".into();
            return;
        }
        match outcome.and_then(|o| r.destination.publish(&o.bytes).map(|()| o)) {
            Ok(out) => {
                run.receipt.phase = "published".into();
                run.receipt.rows = out.rows;
                run.receipt.bytes = out.bytes.len() as u32;
            }
            Err(error) => {
                run.receipt.phase = "failed".into();
                run.receipt.message = Some(error.into());
            }
        }
    });
    Ok(receipt)
}
