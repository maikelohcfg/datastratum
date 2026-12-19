use super::*;
use crate::workbench::DuckdbCount;
use datastratum_core::{
    DiagramObjectRef, DuckdbDataCommand, DuckdbDataDirection as Direction, DuckdbDataPage,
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

/// Unfiltered tables up to this many estimated rows are counted exactly on opening.
const AUTO_COUNT_ROWS: u64 = 100_000;
/// Cancels kept for reads that have not arrived yet.
const EARLY_CANCELS: usize = 8;

/// Removes a read from the cancel registry when it ends, however it ends.
struct Registered {
    reads: Arc<std::sync::Mutex<Vec<DuckdbCount>>>,
    read: Option<(Uuid, Uuid)>,
}

impl Drop for Registered {
    fn drop(&mut self) {
        if let (Some((tab, token)), Ok(mut reads)) = (self.read, self.reads.lock()) {
            reads.retain(|r| !(r.waiting && r.tab == tab && r.token == token));
        }
    }
}

pub(super) struct Tab {
    client: Reader,
    /// The window page that opened this tab; see `Workbench::release_duckdb_tables`.
    page: u64,
    activity: ReadActivity,
    connection: Uuid,
    view: DuckdbDataPage,
    column_selection: Option<Vec<String>>,
    /// Zero-based position of the current page, when known.
    start: Option<u64>,
    /// Order values of the current page's first and last rows, for keyed paging.
    first: Option<Vec<driver::Value>>,
    last: Option<Vec<driver::Value>>,
    plan: Option<driver::data::write::Plan>,
    baseline: Option<String>,
}

/// The flag of a read a person can cancel. A read without one cannot be cancelled and
/// stops after `driver::data::UNCANCELLABLE_READ`, as reads did before Cancel existed.
type Cancel = Option<Arc<AtomicBool>>;

fn stop(cancel: &Cancel) -> driver::data::Stop<'_> {
    match cancel {
        Some(flag) => driver::data::Stop::Cancel(flag),
        None => driver::data::Stop::After(driver::data::UNCANCELLABLE_READ),
    }
}

fn cancelled(error: &Error, cancel: &Cancel) -> bool {
    cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Acquire))
        && matches!(error.kind, Kind::Limit | Kind::Unavailable)
}

impl Tab {
    async fn read(
        &mut self,
        query: TableQuery,
        window: driver::data::Window,
        columns: Option<Vec<String>>,
        cancel: Cancel,
    ) -> Result<driver::data::Page> {
        self.activity
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let client = self.client.clone();
        let signal = cancel.clone();
        let read = tokio::task::spawn_blocking(move || {
            client.run(|data| {
                data.read_page_until(&query, &window, columns.as_deref(), stop(&signal))
            })
        })
        .await
        .map_err(|_| worker())
        .and_then(|result| result);
        let state = match &read {
            Ok(_) => OperationState::Completed,
            Err(e) if cancelled(e, &cancel) => OperationState::Cancelled,
            Err(_) => OperationState::Failed,
        };
        let logged = self.activity.finish(state).await;
        read.and_then(|page| logged.map(|()| page).map_err(|_| journal_error()))
    }

    /// Reads the estimate, and counts exactly when the table is small.
    async fn measure(&mut self, cancel: Cancel) -> Result<()> {
        let client = self.client.clone();
        let estimate = tokio::task::spawn_blocking(move || {
            client.run(|data| Ok((data.estimate()?, data.estimate_is_exact())))
        })
        .await
        .map_err(|_| worker())
        .and_then(|result| result);
        // The estimate is a hint: a failure leaves it absent rather than failing the page.
        let Ok((Some(estimate), exact)) = estimate else {
            self.view.estimate = None;
            return Ok(());
        };
        let unfiltered = self.view.query.filters.is_empty();
        self.view.estimate = unfiltered.then(|| estimate.to_string());
        if unfiltered && exact {
            self.view.row_count = Some(estimate.to_string());
        } else if estimate <= AUTO_COUNT_ROWS && self.view.row_count.is_none() {
            self.count(cancel).await?;
        }
        self.place();
        Ok(())
    }

    async fn count(&mut self, cancel: Cancel) -> Result<DuckdbDataPage> {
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
            client.run(|data| data.count_until(&query, columns.as_deref(), stop(&signal)))
        })
        .await
        .map_err(|_| worker())
        .and_then(|result| result);
        let stopped = count.as_ref().is_err_and(|e| cancelled(e, &cancel));
        let terminal = if stopped {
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
        if stopped {
            return Ok(DuckdbDataPage {
                stopped: true,
                ..self.view.clone()
            });
        }
        self.view.row_count = Some(count?.to_string());
        self.place();
        Ok(self.view.clone())
    }

    /// A page read backwards from the end gets its position once the count is known.
    fn place(&mut self) {
        let Some(count) = self
            .view
            .row_count
            .as_deref()
            .and_then(|c| c.parse::<u64>().ok())
        else {
            return;
        };
        if self.view.from_end && !self.view.has_next {
            let start = count.saturating_sub(self.view.rows.len() as u64);
            self.start = Some(start);
            self.number(start);
        }
    }

    fn number(&mut self, start: u64) {
        let limit = u64::from(self.view.query.limit.max(1));
        self.view.from_end = false;
        self.view.row_start = u32::try_from(start).ok();
        self.view.page = u32::try_from(start / limit + 1).unwrap_or(u32::MAX);
    }

    /// After a save or discard that took effect: the refresh is a read nobody can cancel,
    /// so it stops after 5 s. If it fails, the page shows no rows and says why.
    async fn refresh_after_change(&mut self) {
        if self.page(Direction::Refresh, None).await.is_err() {
            self.view.rows.clear();
            self.view.row_ids.clear();
            self.view.has_next = false;
            self.view.has_previous = false;
            self.view.rows_unread = true;
        }
    }

    /// A read nobody can cancel, such as the refresh after a save: it stops after 5 s.
    async fn page(
        &mut self,
        direction: Direction,
        replacement: Option<TableQuery>,
    ) -> Result<DuckdbDataPage> {
        self.page_projected(direction, replacement, None, None)
            .await
    }

    async fn page_projected(
        &mut self,
        direction: Direction,
        replacement: Option<TableQuery>,
        columns: Option<Vec<String>>,
        cancel: Cancel,
    ) -> Result<DuckdbDataPage> {
        use driver::data::Window;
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
        let keyed = self.view.keyed_paging && !reset;
        let limit = u64::from(query.limit.max(1));
        let count = self
            .view
            .row_count
            .as_deref()
            .and_then(|c| c.parse::<u64>().ok());
        let rows = self.view.rows.len() as u64;
        // The new page's position: Some(start), or None when it is not known.
        let (window, start) = match &direction {
            _ if reset => (Window::Offset(0), Some(0)),
            Direction::Refresh => match (&self.first, self.start) {
                (Some(first), start) if keyed => (Window::From(first.clone()), start),
                (_, Some(start)) => (Window::Offset(start), Some(start)),
                _ if self.view.from_end && keyed => (Window::Last, None),
                _ => (Window::Offset(0), Some(0)),
            },
            // Deep positions are slow reads that can be cancelled, not refused.
            Direction::Seek(start) => (Window::Offset(u64::from(*start)), Some(u64::from(*start))),
            Direction::Next if self.view.has_next => match (&self.last, self.start) {
                (Some(last), start) if keyed => {
                    (Window::After(last.clone()), start.map(|s| s + rows))
                }
                (_, Some(start)) => (Window::Offset(start + rows), Some(start + rows)),
                _ => return Err(stale()),
            },
            Direction::Previous if self.view.has_previous => match (&self.first, self.start) {
                (Some(first), start) if keyed => (Window::Before(first.clone()), start),
                (_, Some(start)) => {
                    let from = start.saturating_sub(limit);
                    (Window::Offset(from), Some(from))
                }
                _ => return Err(stale()),
            },
            Direction::Last if keyed => (Window::Last, None),
            Direction::Last => match count {
                Some(count) => {
                    let from = count.saturating_sub(1) / limit * limit;
                    (Window::Offset(from), Some(from))
                }
                None => {
                    return Err(error(
                        Kind::Limit,
                        "Count the matching rows first: this table has no key to read from the end.",
                    ));
                }
            },
            Direction::Key(values) if keyed && !self.view.key_columns.is_empty() => {
                (Window::Key(values.clone()), None)
            }
            Direction::Key(_) => {
                return Err(error(
                    Kind::Invalid,
                    "Going to a key value requires a primary key.",
                ));
            }
            _ => return Err(stale()),
        };
        let backwards = matches!(window, Window::Before(_) | Window::Last);
        let page = match self
            .read(
                query.clone(),
                window,
                columns.clone().or_else(|| self.column_selection.clone()),
                cancel.clone(),
            )
            .await
        {
            Ok(page) => {
                self.view.rows_unread = false;
                page
            }
            // A cancelled read leaves the current page as it was.
            Err(e) if cancelled(&e, &cancel) => {
                return Ok(DuckdbDataPage {
                    stopped: true,
                    ..self.view.clone()
                });
            }
            Err(e) if e.native_type.as_deref() == Some(driver::data::KEY_NOT_FOUND) => {
                return Err(error(
                    Kind::Invalid,
                    "No row with that key matches the current filter.",
                ));
            }
            Err(e) => return Err(e),
        };
        if matches!(direction, Direction::Seek(_))
            && start.is_some_and(|s| s > 0)
            && page.rows.is_empty()
        {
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
        // Reading backwards from a known position: the page ends where the old one began.
        let start = match (&direction, start) {
            (Direction::Previous, Some(old)) if backwards => {
                Some(old.saturating_sub(page.rows.len() as u64))
            }
            _ if backwards && !page.has_previous => Some(0),
            (_, start) => start,
        };
        // Previous past the first row: show the first page instead of an empty one.
        if backwards && page.rows.is_empty() && direction == Direction::Previous {
            return Box::pin(self.page_projected(Direction::First, None, columns, cancel)).await;
        }
        self.view.version += 1;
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
        self.view.keyed_paging = page.keyset;
        self.baseline = page.definition;
        self.first = page.first;
        self.last = page.last;
        self.view.has_previous = page.has_previous;
        self.view.has_next = page.has_next;
        self.view.limited = page.limited;
        self.start = start;
        match start {
            Some(start) => self.number(start),
            None => {
                self.view.row_start = None;
                self.view.from_end = matches!(direction, Direction::Last);
                if !self.view.from_end {
                    self.view.page = 1;
                }
            }
        }
        if let (Some(start), Some(count)) = (
            self.start,
            self.view
                .row_count
                .as_deref()
                .and_then(|count| count.parse::<u64>().ok()),
        ) {
            let end = start + self.view.rows.len() as u64;
            if end > count
                || (end == count && self.view.has_next)
                || (end < count && !self.view.has_next && !self.view.limited)
            {
                self.view.row_count = None;
            }
        }
        if reset || direction == Direction::Refresh {
            self.measure(cancel).await?;
        } else {
            self.place();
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
        cancel: Cancel,
        page: u64,
    ) -> Result<Option<DuckdbDataPage>> {
        match command {
            DuckdbDataCommand::Open { table_id, .. } => {
                if let Some(tab) = self.data.get(&id) {
                    return if tab.view.table_id == table_id {
                        Ok(Some(tab.view.clone()))
                    } else {
                        Err(stale())
                    };
                }
                // A reload's release can reach the source after the new page's first
                // open, so an open retires the earlier pages' tabs itself, as the release
                // would; they no longer count, and no ninth tab is ever open. A close
                // error is dropped here as the release drops it; the tab is gone either way.
                if self.data.values().any(|tab| tab.page < page) {
                    let _ = self.release_tabs(page).await;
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
                    page,
                    activity,
                    connection,
                    start: Some(0),
                    first: None,
                    last: None,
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
                        estimate: None,
                        from_end: false,
                        stopped: false,
                        rows_unread: false,
                        keyed_paging: false,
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
                // A cancelled first read opens no tab: the person can open it again.
                let opened = match tab
                    .page_projected(Direction::Refresh, None, None, cancel)
                    .await
                {
                    Ok(page) if page.stopped => Err(error(
                        Kind::Unavailable,
                        "Opening Table Data was cancelled. Open the table again to retry.",
                    )),
                    opened => opened,
                };
                match opened {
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
            DuckdbDataCommand::Page {
                version, direction, ..
            } => {
                let tab = self
                    .data
                    .get_mut(&id)
                    .filter(|t| t.view.version == version)
                    .ok_or_else(stale)?;
                if direction == Direction::Count {
                    return tab.count(cancel).await.map(Some);
                }
                tab.page_projected(direction, None, None, cancel)
                    .await
                    .map(Some)
            }
            DuckdbDataCommand::Query { version, query, .. } => {
                let tab = self
                    .data
                    .get_mut(&id)
                    .filter(|t| t.view.version == version)
                    .ok_or_else(stale)?;
                tab.page_projected(Direction::Refresh, Some(query), None, cancel)
                    .await
                    .map(Some)
            }
            DuckdbDataCommand::Cancel { .. } => Ok(None),
            DuckdbDataCommand::Columns {
                version,
                columns,
                query,
                ..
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
                tab.page_projected(Direction::Refresh, Some(query), Some(columns), cancel)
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

    /// Close every Table Data tab opened by a page before `page`, as Close would.
    pub(in crate::workbench) async fn release_tabs(
        &mut self,
        page: u64,
    ) -> std::result::Result<(), String> {
        let replaced: Vec<Uuid> = self
            .data
            .iter()
            .filter(|(_, tab)| tab.page < page)
            .map(|(id, _)| *id)
            .collect();
        let mut errors = vec![];
        for id in replaced {
            if let Some(tab) = self.data.remove(&id)
                && let Err(e) = tab.close().await
            {
                errors.push(e.message);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(" "))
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
    // The window page this command belongs to, read before anything can wait.
    let page = workbench.duckdb_page.load(Ordering::SeqCst);
    let reads = workbench.duckdb_count.clone();
    if let DuckdbDataCommand::Cancel { token } = &command {
        // Cancel reaches the read without waiting for the source lock, whether the read
        // is running or still waiting for the lock. A cancel that arrives first is kept.
        let token = Uuid::parse_str(token).map_err(|_| stale())?;
        let mut reads = reads.lock().map_err(|_| worker())?;
        match reads
            .iter()
            .find(|r| r.session == session_id && r.tab == id && r.token == token)
        {
            Some(read) => read.cancel.store(true, Ordering::Release),
            None => {
                // Keep only the latest few early cancels; a finished read never claims one.
                let early = reads.iter().filter(|r| !r.waiting).count();
                if early >= EARLY_CANCELS
                    && let Some(oldest) = reads.iter().position(|r| !r.waiting)
                {
                    reads.remove(oldest);
                }
                reads.push(DuckdbCount {
                    session: session_id,
                    tab: id,
                    token,
                    cancel: Arc::new(AtomicBool::new(true)),
                    waiting: false,
                });
            }
        }
        return Ok(None);
    }
    let token = match &command {
        DuckdbDataCommand::Page { token, .. }
        | DuckdbDataCommand::Query { token, .. }
        | DuckdbDataCommand::Open { token, .. }
        | DuckdbDataCommand::Columns { token, .. } => token
            .as_deref()
            .map(|t| Uuid::parse_str(t).map_err(|_| stale()))
            .transpose()?,
        _ => None,
    };
    // Registered before the source lock, so a Cancel while this read waits is not lost.
    let cancel = match token {
        Some(token) => Some({
            let mut reads = reads.lock().map_err(|_| worker())?;
            let early = reads.iter().position(|r| {
                !r.waiting && r.session == session_id && r.tab == id && r.token == token
            });
            let cancel = match early {
                Some(index) => {
                    reads[index].waiting = true;
                    reads[index].cancel.clone()
                }
                None => {
                    let cancel = Arc::new(AtomicBool::new(false));
                    reads.push(DuckdbCount {
                        session: session_id.clone(),
                        tab: id,
                        token,
                        cancel: cancel.clone(),
                        waiting: true,
                    });
                    cancel
                }
            };
            // The window's page was replaced after this command was sent.
            if workbench.duckdb_page.load(Ordering::SeqCst) != page {
                cancel.store(true, Ordering::Release);
            }
            cancel
        }),
        None => None,
    };
    // Close does not wait behind a read of this tab: it cancels the reads first.
    if matches!(command, DuckdbDataCommand::Close) {
        cancel_reads(&reads, |read| read.session == session_id && read.tab == id)?;
    }
    let state = workbench.state.clone();
    let profiles = profiles.inner().clone();
    let registered = Registered {
        reads: reads.clone(),
        read: token.map(|token| (id, token)),
    };
    tokio::spawn(async move {
        let _registered = registered;
        let mut state = state.lock().await;
        let State::Duckdb(source) = &mut *state else {
            return Err(stale());
        };
        if source.receipt.session_id != session_id || source.revoked.load(Ordering::Acquire) {
            return Err(stale());
        }
        let result = source
            .data_command(&profiles, id, command, cancel, page)
            .await;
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

/// Cancels every registered read that `matches`, so Close or disconnect, which take the
/// source lock, do not wait behind a read until it ends.
pub(crate) fn cancel_reads(
    reads: &std::sync::Mutex<Vec<DuckdbCount>>,
    matches: impl Fn(&DuckdbCount) -> bool,
) -> Result<()> {
    let reads = reads.lock().map_err(|_| worker())?;
    for read in reads.iter().filter(|read| read.waiting && matches(read)) {
        read.cancel.store(true, Ordering::Release);
    }
    Ok(())
}
