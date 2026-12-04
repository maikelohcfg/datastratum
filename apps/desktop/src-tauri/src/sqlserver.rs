//! Explicit native environment launcher. Each editor owns one TDS connection.
use datastratum_sqlserver::{
    CatalogColumn, Connect, Error, Limits, Objects, Session, SqlServerOpened,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tauri::State;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore, watch};
use uuid::Uuid;

const GONE: &str = "This SQL Server tab has closed. Open a new tab.";
const BUSY: &str = "The tab has a request in progress.";

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum Failure {
    Local(&'static str),
    Native(Error),
}
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self::Native(e)
    }
}
type Result<T> = std::result::Result<T, Failure>;

struct Editor {
    connection: Arc<AsyncMutex<Session>>,
    executing: Option<(Uuid, watch::Sender<bool>)>,
    last_sequence: u32,
    _permit: OwnedSemaphorePermit,
}
pub(crate) struct SqlServer {
    enabled: bool,
    opens: Arc<Semaphore>,
    editors: Mutex<HashMap<Uuid, Editor>>,
}
impl SqlServer {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            opens: Arc::new(Semaphore::new(8)),
            editors: Mutex::new(HashMap::new()),
        }
    }
    fn editors(&self) -> Result<std::sync::MutexGuard<'_, HashMap<Uuid, Editor>>> {
        self.editors.lock().map_err(|_| Failure::Local(GONE))
    }
    fn session(&self, id: Uuid) -> Result<OwnedMutexGuard<Session>> {
        let editors = self.editors()?;
        let tab = editors.get(&id).ok_or(Failure::Local(GONE))?;
        tab.connection
            .clone()
            .try_lock_owned()
            .map_err(|_| Failure::Local(BUSY))
    }
}

#[tauri::command]
pub(crate) fn sqlserver_format(sql: String) -> Result<String> {
    Ok(datastratum_sqlserver::format_sql(&sql)?)
}

#[tauri::command]
pub(crate) fn sqlserver_launcher(state: State<'_, SqlServer>) -> bool {
    state.enabled
}

#[tauri::command]
pub(crate) async fn sqlserver_open(state: State<'_, SqlServer>) -> Result<SqlServerOpened> {
    if !state.enabled {
        return Err(Failure::Local(
            "Launch with --connect-env --engine sqlserver to open this target.",
        ));
    }
    let permit = state
        .opens
        .clone()
        .try_acquire_owned()
        .map_err(|_| Failure::Local("Close a SQL Server tab before opening another."))?;
    let session = Session::connect(Connect::from_environment()?).await?;
    let id = Uuid::new_v4();
    let identity = session.identity().clone();
    state.editors()?.insert(
        id,
        Editor {
            connection: Arc::new(AsyncMutex::new(session)),
            executing: None,
            last_sequence: 0,
            _permit: permit,
        },
    );
    Ok(SqlServerOpened {
        session_id: id.to_string(),
        identity,
    })
}

#[tauri::command]
pub(crate) async fn sqlserver_objects(
    state: State<'_, SqlServer>,
    session_id: Uuid,
    after_id: i32,
    limit: u16,
    search: Option<String>,
    schema: Option<String>,
    exact: Option<bool>,
) -> Result<Objects> {
    let mut session = state.session(session_id)?;
    if search.is_none() && schema.is_none() {
        return Ok(session.objects(after_id, limit).await?);
    }
    Ok(session
        .objects_matching(
            after_id,
            limit,
            search.as_deref().unwrap_or_default(),
            schema.as_deref(),
            exact.unwrap_or(false),
        )
        .await?)
}

#[tauri::command]
pub(crate) async fn sqlserver_columns(
    state: State<'_, SqlServer>,
    session_id: Uuid,
    object_id: i32,
) -> Result<Vec<CatalogColumn>> {
    Ok(state.session(session_id)?.columns(object_id).await?)
}

#[tauri::command]
#[allow(
    clippy::too_many_arguments,
    reason = "The command accepts the existing editor range and a per-tab execution sequence."
)]
pub(crate) async fn sqlserver_execute(
    state: State<'_, SqlServer>,
    session_id: Uuid,
    request_id: Uuid,
    sequence: u32,
    sql: String,
    scope: String,
    start: u32,
    end: u32,
) -> Result<datastratum_sqlserver::Batch> {
    let selected = datastratum_sqlserver::scoped_sql(&sql, &scope, start, end)?;
    let (cancel, token) = watch::channel(false);
    let mut session = {
        let mut editors = state.editors()?;
        let tab = editors.get_mut(&session_id).ok_or(Failure::Local(GONE))?;
        let session = tab
            .connection
            .clone()
            .try_lock_owned()
            .map_err(|_| Failure::Local(BUSY))?;
        // Claim before dispatch. A duplicate delivery after a lost response must
        // never execute a T-SQL batch twice, even after later runs have finished.
        if sequence <= tab.last_sequence {
            return Err(Failure::Local(
                "This SQL Server run was already submitted. Verify its outcome from a fresh query.",
            ));
        }
        tab.last_sequence = sequence;
        tab.executing = Some((request_id, cancel));
        session
    };
    let result = session.execute(selected, Limits::default(), token).await;
    if let Some(tab) = state.editors()?.get_mut(&session_id) {
        tab.executing = None;
    }
    Ok(result?)
}

#[tauri::command]
pub(crate) fn sqlserver_cancel(
    state: State<'_, SqlServer>,
    session_id: Uuid,
    request_id: Uuid,
) -> Result<()> {
    let editors = state.editors()?;
    let tab = editors.get(&session_id).ok_or(Failure::Local(GONE))?;
    if let Some((actual, cancel)) = &tab.executing
        && *actual == request_id
    {
        cancel.send_replace(true);
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn sqlserver_close(
    state: State<'_, SqlServer>,
    session_id: Uuid,
    discard: Option<bool>,
) -> Result<()> {
    let mut editors = state.editors()?;
    if let Some(tab) = editors.get(&session_id) {
        let session = tab
            .connection
            .try_lock()
            .map_err(|_| Failure::Local(BUSY))?;
        if session.transaction().is_some_and(|t| t.depth > 0) && !discard.unwrap_or_default() {
            return Err(Failure::Local(
                "This tab has an open transaction. Confirm rollback and close or return to the tab.",
            ));
        }
    }
    editors.remove(&session_id);
    Ok(())
}
