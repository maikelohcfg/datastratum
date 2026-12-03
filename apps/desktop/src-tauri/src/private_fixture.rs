//! Desktop admission for the approved PostgreSQL → local SQLite private fixture.
mod keys;
mod source;
mod store;
#[cfg(test)]
mod testing;
mod writer;

use crate::{profiles::Profiles, workbench::Workbench};
use datastratum_core::{
    FixtureDestination, FixtureEntry, FixtureHistoryPage, FixtureKey, FixtureKeyPage, FixturePhase,
    FixturePreset, FixturePreview, FixtureReceipt, SqliteFileIntent, WorkbenchTarget,
};
use datastratum_sqlite::private_fixture as sqlite;
use keys::Keys;
use source::Origin;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use store::{Record, Store};
use tauri::{Manager, Runtime, State};
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const STALE: &str =
    "The source, key, destination or review changed. Prepare a fresh fixture preview.";
const KEY: &str = "The selected device key is unavailable. Open the system credential vault or choose another key.";
fn parse(s: &str) -> Result<Uuid> {
    Uuid::parse_str(s).map_err(|_| STALE.into())
}
fn local_error(e: datastratum_sqlite::Error) -> String {
    match e.code {
        Some(code) => format!("{e} [SQLite {code}]"),
        None => e.to_string(),
    }
}
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| "The local fixture worker stopped.")?
}
struct Choice {
    source: Origin,
    destination: Arc<sqlite::Destination>,
    view: FixtureDestination,
    generation: Uuid,
    review: Option<Arc<Review>>,
    opened: Instant,
}
struct Review {
    view: FixturePreview,
    source: Origin,
    shape: String,
    key_stamp: [u8; 32],
    destination: Arc<sqlite::Destination>,
}
#[derive(Default)]
struct Sessions {
    choices: HashMap<Uuid, Choice>,
    active: HashMap<Uuid, Arc<std::sync::atomic::AtomicU8>>,
}
pub(crate) struct PrivateFixtures {
    directory: PathBuf,
    keys: Arc<Keys>,
    state: Mutex<Sessions>,
    readers: Arc<tokio::sync::Semaphore>,
    #[cfg(test)]
    faults: testing::Faults,
}
impl PrivateFixtures {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            keys: Arc::new(Keys::native()),
            state: Default::default(),
            readers: Arc::new(tokio::sync::Semaphore::new(2)),
            #[cfg(test)]
            faults: Default::default(),
        }
    }
    fn state(&self) -> Result<std::sync::MutexGuard<'_, Sessions>> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "The private fixture session stopped.")?;
        state
            .choices
            .retain(|_, c| c.opened.elapsed() < Duration::from_secs(1800));
        Ok(state)
    }
    fn store(&self) -> Result<Store> {
        Store::open(&self.directory)
    }
    async fn authorized_record(
        &self,
        w: &Workbench,
        p: &Profiles,
        session: &str,
        id: Uuid,
    ) -> Result<Record> {
        let session_id = parse(session)?;
        let r = self.store()?.get(id)?.ok_or(STALE)?;
        // The original session and run are a narrow capability to inspect this saved
        // output after disconnect. Reopening through a new session requires the same
        // profile revision, credential authority, database and role.
        if r.session == session {
            if !w.permits_fixture_receipt(session_id).await {
                return Err(STALE.into());
            }
        } else if Origin::capture(w, p, session).await?.scope()? != r.scope {
            return Err(STALE.into());
        }
        Ok(r)
    }
}

#[tauri::command]
pub(crate) async fn private_fixture_open(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
) -> Result<FixtureEntry> {
    let origin = Origin::capture(&w, &profiles, &session_id).await?;
    let scope = origin.scope()?;
    let profile = origin.target.connection_id.clone();
    let dir = fixtures.directory.clone();
    let vault = fixtures.keys.clone();
    let (keys, available, history, latest) = blocking(move || {
        let store = Store::open(&dir)?;
        let page = store.history(&scope, None)?;
        let latest = if page.receipts.is_empty() {
            store.latest(&scope)?
        } else {
            None
        };
        Ok((store.keys(&profile, None)?, vault.available(), page, latest))
    })
    .await?;
    origin.check(&w, &profiles).await?;
    let mut receipts = history.receipts.into_iter();
    Ok(FixtureEntry {
        source: origin.target,
        source_role: origin.native.role,
        keys: keys.keys,
        keys_next: keys.next,
        device_keys_available: available,
        recovery: receipts.next().or(latest),
        previous: receipts.collect(),
        history_next: history.next,
    })
}

#[tauri::command]
pub(crate) async fn private_fixture_history(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
    before: Option<String>,
) -> Result<FixtureHistoryPage> {
    let source = Origin::capture(&w, &profiles, &session_id).await?;
    let scope = source.scope()?;
    let dir = fixtures.directory.clone();
    let page = blocking(move || Store::open(&dir)?.history(&scope, before.as_deref())).await?;
    source.check(&w, &profiles).await?;
    Ok(page)
}

#[tauri::command]
pub(crate) async fn private_fixture_keys(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
    before: Option<String>,
) -> Result<FixtureKeyPage> {
    let origin = Origin::capture(&w, &profiles, &session_id).await?;
    let profile = origin.target.connection_id.clone();
    let dir = fixtures.directory.clone();
    let page = blocking(move || Store::open(&dir)?.keys(&profile, before.as_deref())).await?;
    origin.check(&w, &profiles).await?;
    Ok(page)
}
#[tauri::command]
pub(crate) async fn private_fixture_key(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
    label: String,
) -> Result<FixtureKey> {
    let origin = Origin::capture(&w, &profiles, &session_id).await?;
    let dir = fixtures.directory.clone();
    let keys = fixtures.keys.clone();
    let profile = origin.target.connection_id.clone();
    let key = blocking(move || keys.create(&Store::open(&dir)?, &profile, &label)).await?;
    origin.check(&w, &profiles).await?;
    Ok(key)
}

#[tauri::command]
pub(crate) async fn private_fixture_choose(
    window: tauri::WebviewWindow,
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
) -> Result<Option<FixtureDestination>> {
    let origin = Origin::capture(&w, &profiles, &session_id).await?;
    let Some(path) = crate::export_picker::choose_sqlite(window, SqliteFileIntent::Create).await?
    else {
        return Ok(None);
    };
    origin.check(&w, &profiles).await?;
    select(&fixtures, &w, &profiles, &session_id, path)
        .await
        .map(Some)
}
pub(crate) async fn select(
    fixtures: &PrivateFixtures,
    w: &Workbench,
    p: &Profiles,
    session_id: &str,
    path: PathBuf,
) -> Result<FixtureDestination> {
    let source = Origin::capture(w, p, session_id).await?;
    let dir = fixtures.directory.clone();
    let destination = Arc::new(
        blocking(move || {
            crate::private_state::private_dir(&dir)
                .map_err(|_| "The private fixture directory is unavailable.")?;
            sqlite::Destination::capture(&path, &dir).map_err(local_error)
        })
        .await?,
    );
    let path = destination.path();
    let name = path
        .file_name()
        .and_then(|f| f.to_str())
        .ok_or("Choose a filename which can be displayed in the fixture review.")?
        .to_owned();
    let folder = path
        .parent()
        .and_then(Path::to_str)
        .ok_or("Choose a directory which can be displayed in the fixture review.")?
        .to_owned();
    if name.len() + folder.len() > 32768 || name.chars().chain(folder.chars()).any(char::is_control)
    {
        return Err(
            "Choose a destination whose name can be displayed in the fixture review.".into(),
        );
    }
    source.check(w, p).await?;
    let id = Uuid::new_v4();
    let view = FixtureDestination {
        id: id.to_string(),
        name,
        folder,
    };
    let mut state = fixtures.state()?;
    if state.choices.len() >= 32 {
        return Err("Close an open fixture destination before choosing another.".into());
    }
    state.choices.insert(
        id,
        Choice {
            source,
            destination,
            view: view.clone(),
            generation: Uuid::new_v4(),
            review: None,
            opened: Instant::now(),
        },
    );
    Ok(view)
}
#[tauri::command]
pub(crate) async fn private_fixture_preview(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
    key_id: String,
    destination_id: String,
    preset: FixturePreset,
) -> Result<FixturePreview> {
    let _permit = fixtures
        .readers
        .clone()
        .try_acquire_owned()
        .map_err(|_| "Two fixture reads are already running.")?;
    let id = parse(&destination_id)?;
    let ticket = Uuid::new_v4();
    let (source, destination, view) = {
        let mut state = fixtures.state()?;
        let c = state
            .choices
            .get_mut(&id)
            .filter(|c| c.source.target.session_id == session_id)
            .ok_or(STALE)?;
        c.generation = ticket;
        c.review = None;
        (c.source.clone(), c.destination.clone(), c.view.clone())
    };
    source.check(&w, &profiles).await?;
    let profile = source.target.connection_id.clone();
    let key_id = parse(&key_id)?.to_string();
    let dir = fixtures.directory.clone();
    let keys = fixtures.keys.clone();
    let (key, secret) =
        blocking(move || keys.resolve(&Store::open(&dir)?, &profile, &key_id)).await?;
    let bytes = keys::key_bytes(&secret, &source.target.connection_id, &key.id)?;
    let live = source.live(&profiles).await?;
    let limit = match preset {
        FixturePreset::Small => 3,
        FixturePreset::Standard => 6,
    };
    let (observed, rows) = tokio::time::timeout(
        Duration::from_secs(35),
        datastratum_postgres::private_fixture::sample(live.session, bytes, limit),
    )
    .await
    .map_err(|_| "The PostgreSQL fixture read timed out.")?
    .map_err(source::error)?;
    if !source.matches_read(&observed) {
        return Err(STALE.into());
    }
    source.check(&w, &profiles).await?;
    let preview = FixturePreview {
        id: ticket.to_string(),
        key,
        destination: view,
        preset,
        rows,
    };
    let review = Review {
        view: preview.clone(),
        source,
        shape: observed.identity,
        key_stamp: keys::stamp(&secret),
        destination,
    };
    let mut state = fixtures.state()?;
    let c = state
        .choices
        .get_mut(&id)
        .filter(|c| c.generation == ticket)
        .ok_or(STALE)?;
    c.review = Some(Arc::new(review));
    Ok(preview)
}
#[tauri::command]
pub(crate) async fn private_fixture_discard(
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
    preview_id: String,
) -> Result<()> {
    let id = parse(&preview_id)?;
    let mut state = fixtures.state()?;
    if let Some(c) = state.choices.values_mut().find(|c| c.generation == id) {
        if c.source.target.session_id != session_id {
            return Err(STALE.into());
        }
        c.generation = Uuid::new_v4();
        c.review = None;
    }
    Ok(())
}
#[tauri::command]
pub(crate) async fn private_fixture_release(
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
    destination_id: String,
) -> Result<()> {
    let id = parse(&destination_id)?;
    let mut state = fixtures.state()?;
    if let Some(c) = state.choices.get(&id)
        && c.source.target.session_id != session_id
    {
        return Err(STALE.into());
    }
    state.choices.remove(&id);
    Ok(())
}

pub(crate) use writer::{
    private_fixture_cancel, private_fixture_create, private_fixture_status, private_fixture_verify,
};
// Tauri's generate_handler resolves the command macro from the same module path.
pub(crate) use writer::{
    __cmd__private_fixture_cancel, __cmd__private_fixture_create, __cmd__private_fixture_status,
    __cmd__private_fixture_verify,
};

pub(crate) use writer::{
    __tauri_command_name_private_fixture_cancel, __tauri_command_name_private_fixture_create,
    __tauri_command_name_private_fixture_status, __tauri_command_name_private_fixture_verify,
};
