use super::*;
use crate::workbench::DuckdbCount;
use datastratum_core::{
    DiagramObjectRef, DuckdbDataCommand, DuckdbDataPage, SqliteTableDirection as Direction,
    TableApplyState, TableDraft, TableQuery,
};
mod edit;

#[derive(Clone)]
enum Reader {
    Bound(Arc<Mutex<driver::data::Data>>),
    Writable(Writer, DiagramObjectRef),
}

impl Reader {
    fn run<T>(
        self,
        read: impl FnOnce(&driver::data::Data) -> std::result::Result<T, driver::Error>,
    ) -> Result<T> {
        match self {
            Reader::Bound(client) => read(&*client.lock().map_err(|_| worker())?).map_err(native),
            Reader::Writable(writer, scope) => {
                let session = writer.selection.open().map_err(native)?;
                let table = session
                    .data_tables()
                    .iter()
                    .chain(session.tables())
                    .find(|t| t.schema == scope.schema && t.name == scope.name)
                    .ok_or_else(stale)?;
                let data = session.open_data_for(Some(table), true).map_err(native)?;
                read(&data).map_err(native)
            }
        }
    }
}

pub(super) struct Tab {
    client: Reader,
    activity: ReadActivity,
    connection: Uuid,
    view: DuckdbDataPage,
    column_selection: Option<Vec<String>>,
    offsets: Vec<usize>,
    plan: Option<driver::data::write::Plan>,
    baseline: Option<String>,
}

impl Tab {
    async fn read(
        &mut self,
        query: TableQuery,
        offset: usize,
        columns: Option<Vec<String>>,
        keyed_seek: bool,
    ) -> Result<driver::data::Page> {
        self.activity
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let client = self.client.clone();
        let read = tokio::task::spawn_blocking(move || {
            let limit = usize::from(query.limit);
            let remaining = limit - offset.checked_rem(limit).unwrap_or(0);
            client.run(|data| {
                data.read_window(&query, offset, columns.as_deref(), remaining, keyed_seek)
            })
        })
        .await
        .map_err(|_| worker())
        .and_then(|result| result);
        let state = if read.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let logged = self.activity.finish(state).await;
        read.and_then(|page| logged.map(|()| page).map_err(|_| journal_error()))
    }

    async fn count(&mut self, cancel: Arc<AtomicBool>) -> Result<DuckdbDataPage> {
        if self
            .view
            .batch_receipt
            .as_ref()
            .is_some_and(|r| r.state == TableApplyState::CommitUnknown)
        {
            return Err(stale());
        }
        self.activity
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let client = self.client.clone();
        let query = self.view.query.clone();
        let columns = self.column_selection.clone();
        let signal = cancel.clone();
        let count = tokio::task::spawn_blocking(move || {
            client.run(|data| data.count(&query, columns.as_deref(), &signal))
        })
        .await
        .map_err(|_| worker())
        .and_then(|result| result);
        let cancelled = cancel.load(Ordering::Acquire)
            && count
                .as_ref()
                .is_err_and(|e| matches!(e.kind, Kind::Limit | Kind::Unavailable));
        let terminal = if cancelled {
            OperationState::Cancelled
        } else if count.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        self.activity
            .finish(terminal)
            .await
            .map_err(|_| journal_error())?;
        if !cancelled {
            self.view.row_count = Some(count?.to_string());
        }
        Ok(self.view.clone())
    }

    async fn page(
        &mut self,
        direction: Direction,
        replacement: Option<TableQuery>,
    ) -> Result<DuckdbDataPage> {
        self.page_projected(direction, replacement, None).await
    }

    async fn page_projected(
        &mut self,
        direction: Direction,
        replacement: Option<TableQuery>,
        columns: Option<Vec<String>>,
    ) -> Result<DuckdbDataPage> {
        let query = replacement.as_ref().unwrap_or(&self.view.query).clone();
        if self
            .view
            .batch_receipt
            .as_ref()
            .is_some_and(|r| r.state == TableApplyState::CommitUnknown)
        {
            return Err(error(
                Kind::Stale,
                "Verify the uncertain transaction using a fresh read.",
            ));
        }
        let reset = replacement.is_some() || direction == Direction::First;
        let offset = if reset {
            0
        } else {
            let current = self.offsets[self.offsets.len() - 1];
            match direction {
                Direction::Refresh => current,
                Direction::Seek(start) if start <= 500_000 && !self.view.key_columns.is_empty() => {
                    start as usize
                }
                Direction::Seek(_) => {
                    return Err(error(
                        Kind::Limit,
                        "This page requires a stable key and a starting position of at most 500,001.",
                    ));
                }
                Direction::Previous if self.offsets.len() > 1 => {
                    self.offsets[self.offsets.len() - 2]
                }
                Direction::Previous if self.view.has_previous => {
                    let limit = usize::from(query.limit);
                    ((current / limit).saturating_sub(1)) * limit
                }
                Direction::Next if self.view.has_next => current + self.view.rows.len(),
                _ => return Err(stale()),
            }
        };
        let page = self
            .read(
                query.clone(),
                offset,
                columns.clone().or_else(|| self.column_selection.clone()),
                matches!(direction, Direction::Seek(_)),
            )
            .await?;
        if matches!(direction, Direction::Seek(_)) && offset > 0 && page.rows.is_empty() {
            return Err(error(
                Kind::Limit,
                "That page is outside the current table rows. Refresh to check its current size.",
            ));
        }
        if !self.view.batch.changes.is_empty() && self.baseline != page.definition {
            return Err(error(
                Kind::Stale,
                "The captured table definition changed. Discard the staged changes and reopen Table Data.",
            ));
        }
        if reset {
            self.offsets = vec![0];
        } else if matches!(direction, Direction::Seek(_))
            || direction == Direction::Previous && self.offsets.len() == 1
        {
            self.offsets = vec![offset];
        } else if direction == Direction::Previous {
            self.offsets.pop();
        } else if direction == Direction::Next {
            self.offsets.push(offset);
        }
        self.view.version += 1;
        self.view.page = (offset / usize::from(query.limit)) as u32 + 1;
        self.view.row_start = Some(offset as u32);
        if replacement.is_some() || direction == Direction::Refresh {
            self.view.row_count = None;
        }
        self.view.query = query;
        if columns.is_some() {
            self.column_selection = columns;
        }
        self.view.columns = page.columns;
        self.view.column_options = page.column_options;
        self.view.key_columns = page.key_columns;
        self.view.rows = page.rows;
        self.view.row_ids = (0..self.view.rows.len())
            .map(|_| Uuid::new_v4().to_string())
            .collect();
        self.view.can_write = page.can_write;
        self.baseline = page.definition;
        self.view.has_previous =
            self.offsets.len() > 1 || (offset > 0 && !self.view.key_columns.is_empty());
        self.view.has_next =
            page.has_next && self.offsets.len() < 4096 && offset + self.view.rows.len() <= 500_000;
        self.view.limited = page.limited || (page.has_next && !self.view.has_next);
        let end = offset as u64 + self.view.rows.len() as u64;
        if self
            .view
            .row_count
            .as_deref()
            .and_then(|count| count.parse::<u64>().ok())
            .is_some_and(|count| {
                end > count
                    || (end == count && page.has_next)
                    || (end < count && !page.has_next && !page.limited)
            })
        {
            self.view.row_count = None;
        }
        Ok(self.view.clone())
    }

    pub(super) async fn close(mut self) -> Result<()> {
        tokio::task::spawn_blocking(move || drop(self.client))
            .await
            .map_err(|_| worker())?;
        self.activity.close().await.map_err(|_| journal_error())
    }
}

impl LocalSource {
    async fn data_command(
        &mut self,
        profiles: &Profiles,
        id: Uuid,
        command: DuckdbDataCommand,
    ) -> Result<Option<DuckdbDataPage>> {
        match command {
            DuckdbDataCommand::Open { table_id } => {
                if let Some(tab) = self.data.get(&id) {
                    return if tab.view.table_id == table_id {
                        Ok(Some(tab.view.clone()))
                    } else {
                        Err(stale())
                    };
                }
                if self.data.len() >= 8 {
                    return Err(error(
                        Kind::Limit,
                        "Up to eight Table Data tabs can be open for this source.",
                    ));
                }
                let table = self.data_table(table_id.as_deref())?;
                let client = if let Some(writer) = &self.writer {
                    let table = table.ok_or_else(stale)?;
                    Reader::Writable(
                        writer.clone(),
                        DiagramObjectRef {
                            schema: table.schema,
                            name: table.name,
                        },
                    )
                } else {
                    let data = self
                        .run(move |session| session.open_data(table.as_ref()))
                        .await?;
                    Reader::Bound(Arc::new(Mutex::new(data)))
                };
                let connection =
                    Uuid::parse_str(&self.receipt.selection_id).map_err(|_| stale())?;
                let log = journal(profiles.directory())
                    .await
                    .map_err(|_| journal_error())?;
                let activity = ReadActivity::open(log, connection, 1)
                    .await
                    .map_err(|_| journal_error())?;
                let mut tab = Tab {
                    client,
                    activity,
                    connection,
                    offsets: vec![0],
                    column_selection: None,
                    plan: None,
                    baseline: None,
                    view: DuckdbDataPage {
                        session_id: self.receipt.session_id.clone(),
                        table_id,
                        data_id: id.to_string(),
                        version: 0,
                        page: 1,
                        row_start: Some(0),
                        row_count: None,
                        query: TableQuery::default(),
                        columns: vec![],
                        column_options: vec![],
                        column_limit: driver::data::COLUMN_LIMIT,
                        key_columns: vec![],
                        rows: vec![],
                        row_ids: vec![],
                        has_next: false,
                        has_previous: false,
                        limited: false,
                        can_write: false,
                        batch: TableDraft {
                            version: 0,
                            changes: vec![],
                        },
                        batch_review: None,
                        batch_receipt: None,
                        batch_verification: None,
                    },
                };
                match tab.page(Direction::Refresh, None).await {
                    Ok(page) => {
                        self.data.insert(id, tab);
                        Ok(Some(page))
                    }
                    Err(error) => {
                        let _ = tab.close().await;
                        Err(error)
                    }
                }
            }
            DuckdbDataCommand::Close => {
                if let Some(tab) = self.data.remove(&id) {
                    tab.close().await?;
                }
                Ok(None)
            }
            DuckdbDataCommand::Page { version, direction } => {
                let tab = self
                    .data
                    .get_mut(&id)
                    .filter(|t| t.view.version == version)
                    .ok_or_else(stale)?;
                tab.page(direction, None).await.map(Some)
            }
            DuckdbDataCommand::Query { version, query } => {
                let tab = self
                    .data
                    .get_mut(&id)
                    .filter(|t| t.view.version == version)
                    .ok_or_else(stale)?;
                tab.page(Direction::Refresh, Some(query)).await.map(Some)
            }
            DuckdbDataCommand::Columns {
                version,
                columns,
                query,
            } => {
                let tab = self
                    .data
                    .get_mut(&id)
                    .filter(|tab| tab.view.version == version)
                    .ok_or_else(stale)?;
                if !tab.view.batch.changes.is_empty() {
                    return Err(error(
                        Kind::Invalid,
                        "Discard or save staged changes before changing columns.",
                    ));
                }
                tab.page_projected(Direction::Refresh, Some(query), Some(columns))
                    .await
                    .map(Some)
            }
            command => {
                let tab = self.data.get_mut(&id).ok_or_else(stale)?;
                tab.edit(profiles, command).await?;
                Ok(Some(tab.view.clone()))
            }
        }
    }
}

#[tauri::command]
pub(crate) async fn duckdb_source_data(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    session_id: String,
    data_id: String,
    command: DuckdbDataCommand,
) -> Result<Option<DuckdbDataPage>> {
    let id = Uuid::parse_str(&data_id).map_err(|_| stale())?;
    let counts = workbench.duckdb_count.clone();
    if let DuckdbDataCommand::Page {
        version,
        direction: Direction::CancelCount(token),
    } = &command
    {
        let token = Uuid::parse_str(token).map_err(|_| stale())?;
        let running = counts.lock().map_err(|_| worker())?;
        if let Some(count) = running.as_ref().filter(|c| {
            c.session == session_id && c.tab == id && c.version == *version && c.token == token
        }) {
            count.cancel.store(true, Ordering::Release);
        }
        return Ok(None);
    }
    let state = workbench.state.clone();
    let profiles = profiles.inner().clone();
    tokio::spawn(async move {
        let mut state = state.lock().await;
        let State::Duckdb(source) = &mut *state else {
            return Err(stale());
        };
        if source.receipt.session_id != session_id || source.revoked.load(Ordering::Acquire) {
            return Err(stale());
        }
        let result = if let DuckdbDataCommand::Page {
            version,
            direction: Direction::Count(token),
        } = command
        {
            let token = Uuid::parse_str(&token).map_err(|_| stale())?;
            let tab = source
                .data
                .get_mut(&id)
                .filter(|tab| tab.view.version == version)
                .ok_or_else(stale)?;
            let cancel = Arc::new(AtomicBool::new(false));
            *counts.lock().map_err(|_| worker())? = Some(DuckdbCount {
                session: session_id,
                tab: id,
                version,
                token,
                cancel: cancel.clone(),
            });
            let result = tab.count(cancel).await.map(Some);
            *counts.lock().map_err(|_| worker())? = None;
            result
        } else {
            source.data_command(&profiles, id, command).await
        };
        if let Err(e) = &result
            && matches!(e.kind, Kind::Missing | Kind::Replaced | Kind::Protected)
        {
            retire(&mut state, e.clone()).await;
        }
        result
    })
    .await
    .map_err(|_| worker())?
}
