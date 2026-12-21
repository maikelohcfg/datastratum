//! An opaque catalog grant opens a Data tab with its own SQLite connection.
#[cfg(test)]
mod big;
mod data;
mod edit;
mod grid;
#[cfg(test)]
mod reads;
pub(crate) use grid::{
    __cmd__sqlite_table_grid, __tauri_command_name_sqlite_table_grid, sqlite_table_grid,
};

use super::{
    State, Workbench,
    sqlite_files::{self, LocalSession},
    table_release::{Closing, Release, Settle},
};
use crate::{activity::journal, profiles::Profiles};
use data::Data;
use datastratum_activity::Action;
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    EditorCloseError, OperationState, SqliteCatalogError as Error, SqliteCatalogErrorKind as Kind,
    SqliteObjectKind, SqliteTableDirection as Direction, SqliteTableResolution as Resolution,
    SqliteTableSnapshot as Snapshot,
};
use datastratum_sqlite::{Session, catalog, table};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

type Result<T> = std::result::Result<T, Error>;
fn error(kind: Kind, message: impl Into<String>) -> Error {
    Error {
        kind,
        message: message.into(),
        code: None,
        symbol: None,
    }
}
fn stale() -> Error {
    error(
        Kind::Stale,
        "This Table Data snapshot has changed. Check its current state.",
    )
}
fn closed() -> Error {
    error(
        Kind::Closed,
        "This file or Data session has ended. Return to its connection receipt.",
    )
}
fn journal_error() -> Error {
    error(
        Kind::Unavailable,
        "The local Table Data activity journal is unavailable.",
    )
}
fn worker_error() -> Error {
    error(
        Kind::Unavailable,
        "The native Table Data worker could not complete the request.",
    )
}
fn native(e: table::Error) -> Error {
    use table::Failure;
    let kind = match e.kind {
        Failure::Invalid => Kind::Stale,
        Failure::Denied | Failure::Unavailable => Kind::Unavailable,
        Failure::Changed => Kind::Changed,
        Failure::Limit => Kind::Limit,
        Failure::Busy => Kind::Busy,
        Failure::File => Kind::Closed,
    };
    let symbol = e.code.and_then(|code| {
        Some(
            match code & 255 {
                5 => "SQLITE_BUSY",
                6 => "SQLITE_LOCKED",
                8 => "SQLITE_READONLY",
                19 => "SQLITE_CONSTRAINT",
                23 => "SQLITE_AUTH",
                _ => return None,
            }
            .into(),
        )
    });
    Error {
        kind,
        message: e.to_string(),
        code: e.code,
        symbol,
    }
}

type File = Arc<Mutex<Session>>;
struct Tab {
    opening: Uuid,
    origin: (String, String),
    file: Weak<Mutex<Session>>,
    retired: AtomicBool,
    data: AsyncMutex<Data>,
    count: Mutex<Option<(Uuid, u32, Arc<AtomicBool>)>>,
    /// A Cancel that arrived before its read was armed, such as while the read waited
    /// for the tab. Taken under the `count` lock, so the read sees it or Cancel sees the read.
    early: Mutex<Option<Uuid>>,
    #[cfg(test)]
    lose_commit: AtomicBool,
}
impl Tab {
    /// Register a cancel flag for a read the frontend can cancel with this
    /// token. A read without a token gets no flag, and keeps the Data read
    /// budget, because nothing could stop it.
    fn cancellable(&self, token: Option<&str>, version: u32) -> Result<Option<Arc<AtomicBool>>> {
        let Some(token) = token else {
            return Ok(None);
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let token = Uuid::parse_str(token).map_err(|_| stale())?;
        self.arm(token, version, &cancel)?;
        Ok(Some(cancel))
    }
    /// List a running read or count for Cancel and the page-load release.
    fn arm(&self, token: Uuid, version: u32, cancel: &Arc<AtomicBool>) -> Result<()> {
        let mut running = self.count.lock().map_err(|_| worker_error())?;
        *running = Some((token, version, cancel.clone()));
        // A release that retired the tab before the flag was listed did not see it.
        if self.retired.load(Ordering::Acquire) {
            *running = None;
            return Err(closed());
        }
        // A Cancel that came while this read waited for the tab stops it at once.
        if self
            .early
            .lock()
            .map_err(|_| worker_error())?
            .take_if(|early| *early == token)
            .is_some()
        {
            cancel.store(true, Ordering::Release);
        }
        Ok(())
    }
    /// Retire the tab and stop its running read or count, before this returns.
    fn retire(&self) {
        self.retired.store(true, Ordering::Release);
        if let Some((_, _, cancel)) = &*self.count.lock().unwrap_or_else(|e| e.into_inner()) {
            cancel.store(true, Ordering::Release);
        }
    }
    /// Close the tab's session once its running request has ended.
    async fn close(&self) -> Result<()> {
        self.data.lock().await.close().await
    }
    fn settle(&self, token: Option<&str>) {
        if token.is_some()
            && let Ok(mut running) = self.count.lock()
        {
            *running = None;
        }
    }
    fn active(&self) -> Result<()> {
        if self.retired.load(Ordering::Acquire) {
            Err(closed())
        } else {
            Ok(())
        }
    }
    async fn snapshot(&self) -> Result<Snapshot> {
        let mut data = self.data.lock().await;
        self.active()?;
        data.validate().await;
        Ok(data.snapshot.clone())
    }
}

impl Release for Tab {
    fn release(self: Arc<Self>, id: Uuid) -> Closing {
        self.retire();
        Box::pin(async move {
            let result = self.close().await;
            Box::new(move |state: &mut State| {
                if let State::Sqlite(session) = state {
                    session.tables.released(id, &self, result);
                }
            }) as Settle
        })
    }
}

#[derive(Default)]
pub(super) struct Tables {
    open: HashMap<Uuid, Arc<Tab>>,
    closed: VecDeque<ClosedTab>,
}
struct ClosedTab {
    id: Uuid,
    opening: Uuid,
    result: Result<()>,
}
impl Tables {
    /// Record a tab closed outside the state lock, as the window's close records it.
    fn released(&mut self, id: Uuid, tab: &Arc<Tab>, result: Result<()>) {
        if !self
            .open
            .get(&id)
            .is_some_and(|open| Arc::ptr_eq(open, tab))
        {
            return;
        }
        self.open.remove(&id);
        if self.closed.len() == 512 {
            self.closed.pop_front();
        }
        self.closed.push_back(ClosedTab {
            id,
            opening: tab.opening,
            result,
        });
    }
    /// Retire every tab and stop its running read or count, as the session closes.
    pub(super) fn retire(&self) {
        for tab in self.open.values() {
            tab.retire();
        }
    }
    pub(super) async fn close_all(self) -> std::result::Result<(), String> {
        let mut result = Ok(());
        for tab in self.open.into_values() {
            if let Err(e) = tab.data.lock().await.close().await {
                result = Err(e.message);
            }
        }
        result
    }
}

async fn source<'a>(state: &'a mut State, session_id: &str) -> Result<&'a mut LocalSession> {
    if matches!(&*state, State::Sqlite(s) if s.receipt.session_id == session_id) {
        sqlite_files::context(state).await;
        if let State::Sqlite(s) = state {
            return Ok(s);
        }
    }
    Err(closed())
}
fn id(text: &str) -> Result<Uuid> {
    Uuid::parse_str(text).map_err(|_| stale())
}

impl Workbench {
    // A verifier must retain the historical receipt long enough to report a
    // changed file. The new native handle independently validates the grant.
    async fn sqlite_verifier(&self, session_id: &str, data_id: &str) -> Result<Arc<Tab>> {
        let key = id(data_id)?;
        let state = self.state.lock().await;
        match &*state {
            State::Sqlite(s) if s.receipt.session_id == session_id => {
                s.tables.open.get(&key).cloned().ok_or_else(closed)
            }
            _ => Err(closed()),
        }
    }
    async fn sqlite_data(&self, session_id: &str, data_id: &str) -> Result<Arc<Tab>> {
        let key = id(data_id)?;
        let mut state = self.state.lock().await;
        source(&mut state, session_id)
            .await?
            .tables
            .open
            .get(&key)
            .cloned()
            .ok_or_else(closed)
    }
    async fn open_sqlite_data(
        &self,
        profiles: &Profiles,
        session_id: String,
        origin: (String, String),
        request: Uuid,
    ) -> Result<Snapshot> {
        // Read before the state lock: a page replaced while this open waits or opens the
        // table cannot address the tab it makes.
        let page = self.releases.page();
        let mut state = self.state.lock().await;
        let session = source(&mut state, &session_id).await?;
        if let Some(tab) = session.tables.open.values().find(|t| t.opening == request) {
            if tab.origin != origin {
                return Err(stale());
            }
            return tab.snapshot().await;
        }
        if session.tables.closed.iter().any(|r| r.opening == request) {
            return Err(closed());
        }
        if session.tables.open.len() >= 8 {
            return Err(error(
                Kind::Limit,
                "Close a Data tab before opening another.",
            ));
        }
        let listed = session
            .catalog
            .iter()
            .chain(session.explorer_catalog.iter())
            .find_map(|listed| listed.page(&origin.0))
            .ok_or_else(stale)?;
        let object = listed
            .objects
            .iter()
            .find(|o| o.object_id == origin.1)
            .ok_or_else(stale)?;
        if object.kind == SqliteObjectKind::Virtual {
            return Err(error(
                Kind::Unavailable,
                "Virtual tables are available in the catalog.",
            ));
        }
        let version = listed.schema_version;
        let native_object = catalog::Object {
            name: object.name.clone(),
            strict: object.strict,
            without_rowid: object.without_rowid,
            column_count: object.column_count,
            kind: match object.kind {
                SqliteObjectKind::Table => catalog::ObjectKind::Table,
                SqliteObjectKind::View => catalog::ObjectKind::View,
                SqliteObjectKind::Virtual => unreachable!(),
            },
        };
        let file = session.file.clone();
        let client = tokio::task::spawn_blocking(move || {
            file.lock()
                .map_err(|_| closed())?
                .open_table(version, &native_object)
                .map_err(native)
        })
        .await
        .map_err(|_| worker_error())??;
        let activity = journal(profiles.directory())
            .await
            .map_err(|_| journal_error())?;
        let selection = id(&session.receipt.selection_id)?;
        let audit = ReadActivity::open(activity, selection, 1)
            .await
            .map_err(|_| journal_error())?;
        let data_id = audit.session_id();
        let snapshot = Snapshot {
            session_id: session_id.clone(),
            request_id: request.to_string(),
            data_id: data_id.to_string(),
            object_name: object.name.clone(),
            object_kind: object.kind,
            schema_version: version,
            access: session.receipt.access,
            version: 0,
            columns: vec![],
            column_options: vec![],
            column_limit: table::TABLE_GRID_COLUMN_LIMIT,
            key_columns: vec![],
            rows: vec![],
            page: 1,
            row_start: Some(0),
            from_end: false,
            needs_read: true,
            estimate: None,
            row_count: None,
            has_next: false,
            has_previous: false,
            limited: false,
            read_only_reason: None,
            draft: None,
            receipt: None,
            read_error: None,
            query: datastratum_core::TableQuery {
                limit: 100,
                ..Default::default()
            },
            can_delete: false,
            batch: datastratum_core::TableDraft {
                version: 0,
                changes: vec![],
            },
            batch_review: None,
            batch_receipt: None,
            batch_verification: None,
        };
        // The open reads no rows: the window reads them with a read token, so
        // the first read has no budget and Cancel reaches it.
        let mut data = Data::new(snapshot, client, audit, selection);
        let file = Arc::downgrade(&session.file);
        let snapshot = data.snapshot.clone();
        match source(&mut state, &session_id).await {
            Ok(session) => {
                let tab = Arc::new(Tab {
                    opening: request,
                    origin,
                    file,
                    retired: Default::default(),
                    data: AsyncMutex::new(data),
                    count: Mutex::new(None),
                    early: Mutex::new(None),
                    #[cfg(test)]
                    lose_commit: Default::default(),
                });
                if !self
                    .releases
                    .list(page, data_id, Arc::downgrade(&tab) as Weak<dyn Release>)
                {
                    tab.retired.store(true, Ordering::Release);
                    let _ = tab.data.lock().await.close().await;
                    return Err(closed());
                }
                session.tables.open.insert(data_id, tab);
                Ok(snapshot)
            }
            Err(e) => {
                let _ = data.close().await;
                Err(e)
            }
        }
    }
    #[cfg(test)]
    pub(crate) async fn lose_table_commit_reply(&self, session: &str, data: &str) {
        self.sqlite_data(session, data)
            .await
            .unwrap()
            .lose_commit
            .store(true, Ordering::Release);
    }
}

#[tauri::command]
pub(crate) async fn sqlite_table_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    session_id: String,
    page_id: String,
    object_id: String,
    request_id: String,
) -> Result<Snapshot> {
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::TableData,
        datastratum_core::UsageEngine::Sqlite,
    );
    workbench
        .open_sqlite_data(
            &profiles,
            session_id,
            (page_id, object_id),
            id(&request_id)?,
        )
        .await
}
#[tauri::command]
pub(crate) async fn sqlite_table_status(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    data_id: String,
) -> Result<Snapshot> {
    workbench
        .sqlite_data(&session_id, &data_id)
        .await?
        .snapshot()
        .await
}
#[tauri::command]
pub(crate) async fn sqlite_table_page(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    data_id: String,
    version: u32,
    direction: Direction,
    read_token: Option<String>,
) -> Result<Snapshot> {
    let tab = workbench.sqlite_data(&session_id, &data_id).await?;
    if let Direction::CancelCount(token) = &direction {
        // Cancels the running count or read with this token.
        tab.active()?;
        let token = Uuid::parse_str(token).map_err(|_| stale())?;
        let running = tab.count.lock().map_err(|_| worker_error())?;
        if let Some((_, _, cancel)) = running
            .as_ref()
            .filter(|(id, active_version, _)| *id == token && *active_version == version)
        {
            cancel.store(true, Ordering::Release);
        } else {
            // The read has not been armed yet: it may still wait for the tab.
            *tab.early.lock().map_err(|_| worker_error())? = Some(token);
        }
    }
    let mut data = tab.data.lock().await;
    tab.active()?;
    data.check(version)?;
    match direction {
        Direction::Count(token) => {
            let token = Uuid::parse_str(&token).map_err(|_| stale())?;
            let cancel = Arc::new(AtomicBool::new(false));
            tab.arm(token, version, &cancel)?;
            let result = data.count(cancel).await;
            *tab.count.lock().map_err(|_| worker_error())? = None;
            result?;
        }
        Direction::CancelCount(_) => {}
        direction => {
            let cancel = tab.cancellable(read_token.as_deref(), version)?;
            let result = data.read_query(direction, None, cancel).await;
            tab.settle(read_token.as_deref());
            result?
        }
    }
    Ok(data.snapshot.clone())
}
#[tauri::command]
pub(crate) async fn sqlite_table_stage(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    data_id: String,
    version: u32,
    row_id: String,
    column: usize,
    integer: String,
) -> Result<Snapshot> {
    let tab = workbench.sqlite_data(&session_id, &data_id).await?;
    let mut data = tab.data.lock().await;
    tab.active()?;
    data.check(version)?;
    data.stage(&row_id, column, &integer).await?;
    Ok(data.snapshot.clone())
}
#[tauri::command]
pub(crate) async fn sqlite_table_review(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    data_id: String,
    version: u32,
) -> Result<Snapshot> {
    let tab = workbench.sqlite_data(&session_id, &data_id).await?;
    let mut data = tab.data.lock().await;
    tab.active()?;
    data.check(version)?;
    data.prepare().await?;
    Ok(data.snapshot.clone())
}

#[tauri::command]
pub(crate) async fn sqlite_table_apply(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    data_id: String,
    review_id: String,
) -> Result<Snapshot> {
    let review_id = id(&review_id)?;
    let tab = workbench.sqlite_data(&session_id, &data_id).await?;
    // Once admitted, the worker owns completion even if the invoke reply disappears.
    tokio::spawn(async move {
        let mut data = tab.data.lock().await;
        tab.active()?;
        data.apply(&tab, review_id).await?;
        Ok(data.snapshot.clone())
    })
    .await
    .map_err(|_| worker_error())?
}
#[tauri::command]
pub(crate) async fn sqlite_table_resolve(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    data_id: String,
    version: u32,
    resolution: Resolution,
) -> Result<Snapshot> {
    let tab = workbench.sqlite_data(&session_id, &data_id).await?;
    let mut data = tab.data.lock().await;
    tab.active()?;
    data.check(version)?;
    data.resolve(resolution).await?;
    Ok(data.snapshot.clone())
}
#[tauri::command]
pub(crate) async fn sqlite_table_verify(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    session_id: String,
    data_id: String,
    review_id: String,
) -> Result<Snapshot> {
    let tab = workbench.sqlite_verifier(&session_id, &data_id).await?;
    let review = id(&review_id)?;
    let profiles = profiles.inner().clone();
    tokio::spawn(async move {
        let mut data = tab.data.lock().await;
        tab.active()?;
        let file = tab.file.upgrade().ok_or_else(closed)?;
        data.verify(&profiles, file, review).await?;
        Ok(data.snapshot.clone())
    })
    .await
    .map_err(|_| worker_error())?
}

#[tauri::command]
pub(crate) async fn sqlite_table_close(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    data_id: String,
) -> std::result::Result<(), EditorCloseError> {
    let unconfirmed = |e: Error| EditorCloseError::Unconfirmed { message: e.message };
    let released = |e: Error| EditorCloseError::Released { message: e.message };
    let key = id(&data_id).map_err(unconfirmed)?;
    let tab = {
        let mut state = workbench.state.lock().await;
        let file = source(&mut state, &session_id).await.map_err(unconfirmed)?;
        if let Some(r) = file.tables.closed.iter().find(|r| r.id == key) {
            return r.result.clone().map_err(released);
        }
        let tab = file
            .tables
            .open
            .get(&key)
            .cloned()
            .ok_or_else(closed)
            .map_err(unconfirmed)?;
        // Stop a running read or count before waiting for the tab.
        tab.retire();
        tab
    };
    // The state lock is free while the tab's request ends, so other commands, and the
    // Cancel of another tab, are not held behind it.
    let result = tab.close().await;
    let mut state = workbench.state.lock().await;
    if let Ok(file) = source(&mut state, &session_id).await {
        file.tables.released(key, &tab, result.clone());
    }
    result.map_err(released)
}
