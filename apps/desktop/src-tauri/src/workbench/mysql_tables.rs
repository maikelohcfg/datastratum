//! A catalog-authorized Data tab owns a native connection, its row images and one reviewed write.
#[cfg(test)]
mod big;
mod data;
pub(crate) mod edit;
pub(crate) mod grid_edit;
#[cfg(test)]
mod reads;
use super::{
    State, Workbench,
    catalog::source_matches,
    mysql::MysqlSession,
    table_release::{Closing, Release, Settle},
};
use crate::{activity::journal, profiles::Profiles};
use data::Data;
use datastratum_activity::Action;
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    MysqlCatalogError as Error, MysqlCatalogErrorKind as Kind, MysqlCatalogSource,
    MysqlTableDirection as Direction, MysqlTableResolution as Resolution,
    MysqlTableSnapshot as Snapshot, TableQuery,
};
use datastratum_mysql::{CatalogObject, MysqlConnection, TableCancel, TableError, TableFailure};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Mutex;
use uuid::Uuid;

type Result<T> = std::result::Result<T, Error>;

fn error(kind: Kind, message: impl Into<String>) -> Error {
    Error {
        kind,
        message: message.into(),
        code: None,
        sqlstate: None,
    }
}
fn invalid(message: &str) -> Error {
    error(Kind::Read, message)
}
fn stale() -> Error {
    error(
        Kind::Revised,
        "The saved Table Data source is no longer current.",
    )
}
fn closed() -> Error {
    error(Kind::Closed, "This Table Data session has closed.")
}
fn journal_error() -> Error {
    invalid("The local Table Data activity journal is unavailable.")
}
fn uuid(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| invalid("Invalid Table Data handle."))
}

fn diagnostic(e: TableError) -> Error {
    let kind = match e.kind {
        TableFailure::Denied => Kind::Denied,
        TableFailure::Changed => Kind::Gone,
        TableFailure::Limit => Kind::Limit,
        TableFailure::Connection => Kind::Closed,
        TableFailure::Invalid | TableFailure::Unavailable | TableFailure::Cancelled => Kind::Read,
    };
    Error {
        kind,
        message: e.to_string(),
        code: e.code,
        sqlstate: e.sqlstate,
    }
}

#[derive(Clone)]
struct Owner {
    profiles: Profiles,
    revision: (Uuid, u32),
    database: String,
    retired: Arc<AtomicBool>,
}
impl Owner {
    async fn current(&self) -> Result<()> {
        if self.retired.load(Ordering::Acquire) {
            return Err(closed());
        }
        let revision = self.revision;
        let current = self
            .profiles
            .run(move |r| r.current_revision(revision))
            .await
            .map_err(|_| invalid("The saved profile revision could not be checked."))?;
        if !current {
            return Err(stale());
        }
        if self.retired.load(Ordering::Acquire) {
            return Err(closed());
        }
        Ok(())
    }

    async fn connect(&self) -> Result<(MysqlConnection, ReadActivity)> {
        self.current().await?;
        let revision = self.revision;
        let database = self.database.clone();
        let material = self
            .profiles
            .run(move |r| {
                if database.is_empty() {
                    r.saved_material(revision)
                } else {
                    r.saved_material_for_database(revision, &database)
                }
            })
            .await
            .map_err(|message| error(Kind::Read, message))?;
        let client = material
            .connect_mysql_editor()
            .await
            .map_err(|check| Error {
                kind: Kind::Read,
                message: check.message,
                code: check.server_code.and_then(|n| u16::try_from(n).ok()),
                sqlstate: check.sqlstate,
            })?;
        let admission = async {
            self.current().await?;
            let journal = journal(self.profiles.directory())
                .await
                .map_err(|_| journal_error())?;
            ReadActivity::open(journal, revision.0, revision.1)
                .await
                .map_err(|_| journal_error())
        }
        .await;
        match admission {
            Ok(audit) => Ok((client, audit)),
            Err(error) => {
                let _ = client.close().await;
                Err(error)
            }
        }
    }
}

struct Tab {
    owner: Owner,
    request: Uuid,
    origin: OpenOrigin,
    object: CatalogObject,
    data: Mutex<Data>,
    /// The running count or read that Cancel can stop: its token, version and handle.
    count: std::sync::Mutex<Option<(Uuid, u32, TableCancel)>>,
    /// A Cancel that arrived before its read was armed, such as while the read waited
    /// for the tab. Taken under the `count` lock, so the read sees it or Cancel sees the read.
    early: std::sync::Mutex<Option<Uuid>>,
}
#[derive(PartialEq, Eq)]
enum OpenOrigin {
    Catalog(String, String),
    Fresh(Uuid),
}

#[derive(Default)]
pub(super) struct Tables {
    open: HashMap<Uuid, Arc<Tab>>,
    closed: VecDeque<(Uuid, Uuid, Result<()>)>,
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
        self.closed.push_back((id, tab.request, result));
    }
    /// Retire every tab and tell its running read or count to stop, as the session closes.
    pub(super) fn retire_all(&self) {
        for tab in self.open.values() {
            if let Some(stop) = tab.retire() {
                tokio::spawn(stop);
            }
        }
    }
    pub(super) async fn close_all(self) -> std::result::Result<(), String> {
        let mut error = None;
        for tab in self.open.into_values() {
            if let Err(e) = tab.data.lock().await.close().await {
                error = Some(e.message);
            }
        }
        error.map_or(Ok(()), Err)
    }
}

impl Workbench {
    async fn table_source<'a>(
        &self,
        state: &'a mut State,
        source: &MysqlCatalogSource,
    ) -> Result<&'a mut MysqlSession> {
        self.check_saved_source(state)
            .await
            .map_err(|message| error(Kind::Read, message))?;
        match state {
            State::Mysql(session) if source_matches(source, &session.target) => Ok(session),
            State::ProfileClosed { changed: true } => Err(stale()),
            _ => Err(closed()),
        }
    }

    async fn mysql_data_tab(&self, source: &MysqlCatalogSource, data_id: &str) -> Result<Arc<Tab>> {
        let id = uuid(data_id)?;
        let mut state = self.state.lock().await;
        self.table_source(&mut state, source)
            .await?
            .tables
            .open
            .get(&id)
            .cloned()
            .ok_or_else(closed)
    }

    async fn open_mysql_data(
        &self,
        source: MysqlCatalogSource,
        request: Uuid,
        origin: OpenOrigin,
    ) -> Result<Snapshot> {
        // Read before the state lock: a page replaced while this open waits or connects
        // cannot address the tab it makes.
        let page = self.releases.page();
        let mut state = self.state.lock().await;
        let session = self.table_source(&mut state, &source).await?;
        if let Some(tab) = session.tables.open.values().find(|t| t.request == request) {
            if tab.origin != origin {
                return Err(invalid("This open request has a different table."));
            }
            return tab.snapshot().await;
        }
        if session.tables.closed.iter().any(|(_, r, _)| *r == request) {
            return Err(closed());
        }
        if session.tables.open.len() >= 8 {
            return Err(invalid("Close a Table Data tab before opening another."));
        }
        let object = match &origin {
            OpenOrigin::Catalog(page, name) => {
                let obj = session.listed_object(page, name)?;
                CatalogObject {
                    name: obj.name,
                    object_type: obj.object_type,
                    engine: obj.engine,
                }
            }
            OpenOrigin::Fresh(id) => {
                let old = session.tables.open.get(id).ok_or_else(closed)?;
                let data = old.data.lock().await;
                if !data.uncertain() && !data.read_replacement_available() {
                    return Err(invalid(
                        "This Table Data session is unavailable for replacement.",
                    ));
                }
                old.object.clone()
            }
        };
        let owner = Owner {
            profiles: session.profiles.clone(),
            revision: session.owner,
            database: session.target.database.clone(),
            retired: Default::default(),
        };
        let (client, audit) = owner.connect().await?;
        let id = audit.session_id();
        let mut data = Data::new(source, id, &object, client, audit);
        // The open reads no rows: the window reads them with a read token, so
        // the first read has no deadline and Cancel reaches it.
        let opened = owner.current().await;
        if let Err(e) = opened {
            let _ = data.close().await;
            return Err(e);
        }
        let snapshot = data.snapshot.clone();
        let tab = Arc::new(Tab {
            owner,
            request,
            origin,
            object,
            data: Mutex::new(data),
            count: std::sync::Mutex::new(None),
            early: std::sync::Mutex::new(None),
        });
        if !self.releases.list(
            page,
            id,
            Arc::downgrade(&tab) as std::sync::Weak<dyn Release>,
        ) {
            tab.owner.retired.store(true, Ordering::Release);
            let _ = tab.data.lock().await.close().await;
            return Err(closed());
        }
        session.tables.open.insert(id, tab);
        Ok(snapshot)
    }
}

impl Release for Tab {
    fn release(self: Arc<Self>, id: Uuid) -> Closing {
        let stop = self.retire();
        Box::pin(async move {
            if let Some(stop) = stop {
                tokio::spawn(stop);
            }
            let result = self.close().await;
            Box::new(move |state: &mut State| {
                if let State::Mysql(session) = state {
                    session.tables.released(id, &self, result);
                }
            }) as Settle
        })
    }
}

impl Tab {
    /// Retire the tab and record the stop of its running read or count before this
    /// returns. The future asks the server to stop the statement.
    fn retire(&self) -> Option<impl std::future::Future<Output = ()> + Send + use<>> {
        self.owner.retired.store(true, Ordering::Release);
        let stop = self
            .count
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(token, _, cancel)| cancel.stop(*token))?;
        Some(async move {
            let _ = stop.await;
        })
    }
    /// Close the tab's session once its running request has ended.
    async fn close(&self) -> Result<()> {
        self.data.lock().await.close().await
    }
    async fn snapshot(&self) -> Result<Snapshot> {
        let data = self.data.lock().await;
        self.owner.current().await?;
        Ok(data.snapshot.clone())
    }
}

#[tauri::command]
pub(crate) async fn mysql_table_open(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    page_id: String,
    object_name: String,
    request_id: String,
) -> Result<Snapshot> {
    let opened = workbench
        .open_mysql_data(
            source,
            uuid(&request_id)?,
            OpenOrigin::Catalog(page_id, object_name),
        )
        .await;
    if opened.is_ok() && crate::usage_statistics::enabled() {
        crate::usage_statistics::feature(
            datastratum_core::UsageFeature::TableData,
            workbench.mysql_usage_engine().await,
        );
    }
    opened
}
#[tauri::command]
pub(crate) async fn mysql_table_fresh(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    data_id: String,
    request_id: String,
) -> Result<Snapshot> {
    workbench
        .open_mysql_data(
            source,
            uuid(&request_id)?,
            OpenOrigin::Fresh(uuid(&data_id)?),
        )
        .await
}
#[tauri::command]
pub(crate) async fn mysql_table_status(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    data_id: String,
) -> Result<Snapshot> {
    workbench
        .mysql_data_tab(&source, &data_id)
        .await?
        .snapshot()
        .await
}
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn mysql_table_page(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    data_id: String,
    version: u32,
    direction: Direction,
    query: Option<TableQuery>,
    columns: Option<Vec<String>>,
    read_token: Option<String>,
) -> Result<Snapshot> {
    let tab = workbench.mysql_data_tab(&source, &data_id).await?;
    if let Direction::CancelCount(token) = &direction {
        // Cancels the running count or read with this token.
        tab.owner.current().await?;
        let token = uuid(token)?;
        let cancel = {
            let running = tab.count.lock().map_err(|_| closed())?;
            let cancel = running
                .as_ref()
                .filter(|(id, active_version, _)| *id == token && *active_version == version)
                .map(|(_, _, cancel)| cancel.clone());
            if cancel.is_none() {
                // The read has not been armed yet: it may still wait for the tab.
                *tab.early.lock().map_err(|_| closed())? = Some(token);
            }
            cancel
        };
        if let Some(cancel) = cancel {
            cancel.request(token).await.map_err(|e| Error {
                kind: Kind::Read,
                message: format!(
                    "{e} The read could not be stopped on the server, so its session ended."
                ),
                code: e.code,
                sqlstate: e.sqlstate,
            })?;
        }
    }
    let mut data = tab.data.lock().await;
    tab.owner.current().await?;
    data.check(version)?;
    let armed = |data: &Data, token: Uuid| -> Result<TableCancel> {
        let cancel = data
            .client
            .as_ref()
            .ok_or_else(closed)?
            .table_cancel_handle();
        cancel
            .arm(token)
            .map_err(|_| invalid("The database operation could not be started."))?;
        let mut running = tab.count.lock().map_err(|_| closed())?;
        *running = Some((token, version, cancel.clone()));
        // A release that retired the tab before the handle was listed did not see it.
        if tab.owner.retired.load(Ordering::Acquire) {
            *running = None;
            return Err(closed());
        }
        // A Cancel that came while this read waited for the tab stops it before it is sent.
        if tab
            .early
            .lock()
            .map_err(|_| closed())?
            .take_if(|early| *early == token)
            .is_some()
        {
            tokio::spawn(cancel.stop(token));
        }
        Ok(cancel)
    };
    match direction {
        Direction::Count(token) if query.is_none() && columns.is_none() => {
            let token = uuid(&token)?;
            let cancel = armed(&data, token)?;
            let result = data.count(&tab.object, &cancel, token).await;
            *tab.count.lock().map_err(|_| closed())? = None;
            result?;
        }
        Direction::CancelCount(_) => {}
        direction => {
            let token = read_token.as_deref().map(uuid).transpose()?;
            let cancel = token.map(|token| armed(&data, token)).transpose()?;
            let result = data
                .read_query(
                    &tab.object,
                    direction,
                    query,
                    columns,
                    cancel.as_ref().zip(token),
                )
                .await;
            if cancel.is_some() {
                *tab.count.lock().map_err(|_| closed())? = None;
            }
            result?
        }
    }
    tab.owner.current().await?;
    Ok(data.snapshot.clone())
}
#[tauri::command]
pub(crate) async fn mysql_table_close(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    data_id: String,
) -> std::result::Result<(), datastratum_core::EditorCloseError> {
    use datastratum_core::EditorCloseError;
    let unconfirmed = |e: Error| EditorCloseError::Unconfirmed { message: e.message };
    let released = |e: Error| EditorCloseError::Released { message: e.message };
    let id = uuid(&data_id).map_err(unconfirmed)?;
    let tab = {
        let mut state = workbench.state.lock().await;
        let tables = &mut workbench
            .table_source(&mut state, &source)
            .await
            .map_err(unconfirmed)?
            .tables;
        if let Some((_, _, result)) = tables.closed.iter().find(|(done, _, _)| *done == id) {
            return result.clone().map_err(released);
        }
        let tab = tables
            .open
            .get(&id)
            .cloned()
            .ok_or_else(closed)
            .map_err(unconfirmed)?;
        // Stop a running read or count; the server is asked off the state lock.
        if let Some(stop) = tab.retire() {
            tokio::spawn(stop);
        }
        tab
    };
    // The state lock is free while the tab's request ends, so other commands, and the
    // Cancel of another tab, are not held behind it.
    let result = tab.close().await;
    let mut state = workbench.state.lock().await;
    if let Ok(session) = workbench.table_source(&mut state, &source).await {
        session.tables.released(id, &tab, result.clone());
    }
    result.map_err(released)
}
