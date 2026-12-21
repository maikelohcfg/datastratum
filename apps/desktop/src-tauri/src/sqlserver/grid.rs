use super::{BUSY, Failure, GONE, Result, SavedSqlServer, SqlServer, saved_workspace, tab};
use datastratum_activity::Action;
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    OperationState, Row, TableApplyState, TableChangeReview, TableDataRow, TableEditRequest,
    TableQuery,
};
use datastratum_sqlserver::{
    Connect, Identity, Kind, Session,
    grid::{
        GRID_COLUMN_LIMIT, GridCursor, GridDirection, GridOpened, GridPage, GridPlan, GridReceipt,
        GridTable, GridVerification, VerificationPlan,
    },
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};
use tauri::{Manager, State, WebviewWindow};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, OwnedSemaphorePermit, watch};
use uuid::Uuid;

const STALE: Failure = Failure::Local("The SQL Server page or change review is no longer current.");
const JOURNAL: Failure = Failure::Local("The local SQL Server activity receipt is unavailable.");
const CURSOR_LIMIT: usize = 4 * 1024 * 1024;

pub(super) type Grids = Arc<Mutex<HashMap<Uuid, Entry>>>;

pub(super) struct Entry {
    pub owner: String,
    saved: Option<SavedSqlServer>,
    data: Arc<AsyncMutex<GridTab>>,
    count: CountSlot,
}

impl Entry {
    pub(super) fn cancel_count(&self) {
        if let Ok(slot) = self.count.lock()
            && let CountState::Running(_, signal) = &*slot
        {
            signal.send_replace(true);
        }
    }
}

type CountSlot = Arc<Mutex<CountState>>;

#[derive(Default)]
enum CountState {
    #[default]
    Idle,
    Cancelled(Uuid),
    Running(Uuid, watch::Sender<bool>),
}

struct Counting(CountSlot, Uuid);

impl Drop for Counting {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.0.lock()
            && matches!(&*slot, CountState::Running(token, _) if *token == self.1)
        {
            *slot = CountState::Idle;
        }
    }
}

/// How the current page was read, so Refresh reads it again.
#[derive(Clone)]
enum PageStart {
    First,
    Cursor(GridCursor),
    Seek(usize),
    Last,
    Key(Row),
}

struct GridTab {
    id: Uuid,
    source: Uuid,
    saved: Option<SavedSqlServer>,
    session: Session,
    table: GridTable,
    audit: ReadActivity,
    query: TableQuery,
    version: u32,
    rows: HashMap<String, Row>,
    current: PageStart,
    previous: Option<GridCursor>,
    next: Option<GridCursor>,
    /// The page last returned, shown again when a read is cancelled.
    shown: Option<GridPage>,
    /// The pages since the last jump were reached from the end of the table.
    from_end: bool,
    estimate: Option<u64>,
    review: Option<(Uuid, GridPlan)>,
    receipt: Option<GridReceipt>,
    verification: Option<VerificationPlan>,
    needs_refresh: bool,
    _permit: OwnedSemaphorePermit,
}

impl SqlServer {
    fn grids(&self) -> Result<MutexGuard<'_, HashMap<Uuid, Entry>>> {
        self.grids.lock().map_err(|_| Failure::Local(GONE))
    }

    fn grid_tab(&self, id: Uuid, window: &str) -> Result<OwnedMutexGuard<GridTab>> {
        let grids = self.grids()?;
        let entry = grids
            .get(&id)
            .filter(|grid| grid.owner == window)
            .ok_or(Failure::Local(GONE))?;
        if let Some(source) = &entry.saved {
            source.check().map_err(Failure::Source)?;
        }
        entry
            .data
            .clone()
            .try_lock_owned()
            .map_err(|_| Failure::Local(BUSY))
    }

    /// The page of `owner` was replaced and its Data tab ids went with it. Each tab is
    /// retired and its running read or count told to stop before this returns; the
    /// future ends each tab's session once its request has ended.
    pub(super) fn release_page_grids(
        &self,
        owner: &str,
    ) -> impl std::future::Future<Output = ()> + Send + use<> {
        let grids = self
            .grids
            .lock()
            .map(|mut grids| {
                grids
                    .extract_if(|_, entry| entry.owner == owner)
                    .map(|(_, entry)| entry)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for entry in &grids {
            entry.cancel_count();
        }
        async move {
            for entry in grids {
                let mut grid = entry.data.lock().await;
                let _ = grid.session.shutdown().await;
                let _ = grid.audit.close().await;
            }
        }
    }

    pub(super) async fn release_saved_grids(&self, catalog: Uuid) -> Result<()> {
        let grids = self
            .grids()?
            .extract_if(|_, entry| {
                entry
                    .saved
                    .as_ref()
                    .is_some_and(|source| source.catalog == catalog)
            })
            .map(|(_, entry)| entry)
            .collect::<Vec<_>>();
        for entry in &grids {
            entry.cancel_count();
        }
        let mut unconfirmed = false;
        for entry in grids {
            let mut grid = entry.data.lock().await;
            unconfirmed |= grid.session.shutdown().await.is_err();
            unconfirmed |= grid.audit.close().await.is_err();
        }
        if unconfirmed {
            Err(Failure::Local(
                "A SQL Server Table Data session did not confirm closure.",
            ))
        } else {
            Ok(())
        }
    }
}

impl GridTab {
    async fn page(
        &mut self,
        direction: GridDirection,
        changed: Option<TableQuery>,
        columns: Option<Vec<String>>,
        offset: Option<usize>,
        key: Option<Row>,
        cancel: watch::Receiver<bool>,
    ) -> Result<GridPage> {
        if !self.session.is_open() || self.verification.is_some() {
            return Err(Failure::Local(GONE));
        }
        if (changed.is_some() || columns.is_some()) && !matches!(direction, GridDirection::First) {
            return Err(STALE);
        }
        if offset.is_some() != matches!(direction, GridDirection::Seek)
            || key.is_some() != matches!(direction, GridDirection::Key)
        {
            return Err(STALE);
        }
        let cursor = |cursor: &Option<GridCursor>| {
            let cursor = cursor.as_ref().ok_or(STALE)?;
            if cursor.byte_len() > CURSOR_LIMIT {
                return Err(Failure::Local(
                    "This row position is too large to continue from. Return to the first page.",
                ));
            }
            Ok(PageStart::Cursor(cursor.clone()))
        };
        let pending = match direction {
            GridDirection::First => PageStart::First,
            GridDirection::Refresh => self.current.clone(),
            GridDirection::Seek if !self.needs_refresh => PageStart::Seek(offset.ok_or(STALE)?),
            GridDirection::Previous if !self.needs_refresh => cursor(&self.previous)?,
            GridDirection::Next if !self.needs_refresh => cursor(&self.next)?,
            GridDirection::Last if !self.needs_refresh && self.table.keyed() => PageStart::Last,
            GridDirection::Key if !self.needs_refresh && self.table.keyed() => {
                PageStart::Key(key.ok_or(STALE)?)
            }
            _ => return Err(STALE),
        };
        let version = self.version.checked_add(1).ok_or(STALE)?;
        let query = changed.as_ref().unwrap_or(&self.query);
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| JOURNAL)?;
        let result = async {
            let projected = if let Some(columns) = columns.as_deref() {
                let table = self
                    .session
                    .grid_table_projected(self.table.object_id, Some(columns))
                    .await?;
                if !self.table.same_catalog(&table) {
                    return Err(STALE);
                }
                Some(table)
            } else {
                None
            };
            let table = projected.as_ref().unwrap_or(&self.table);
            let session = &mut self.session;
            let mut rows = match &pending {
                PageStart::First => {
                    session
                        .grid_page(table, query, None, cancel.clone())
                        .await?
                }
                PageStart::Cursor(cursor) => {
                    session
                        .grid_page(table, query, Some(cursor), cancel.clone())
                        .await?
                }
                PageStart::Seek(offset) => {
                    session
                        .grid_seek(table, query, *offset, cancel.clone())
                        .await?
                }
                PageStart::Last => session.grid_last(table, query, cancel.clone()).await?,
                PageStart::Key(key) => session
                    .grid_key(table, query, key, cancel.clone())
                    .await?
                    .ok_or(Failure::Local(
                    "No row with that key matches the current filters.",
                ))?,
            };
            // Previous past the first row shows the first page instead of an empty one.
            if matches!(direction, GridDirection::Previous) && rows.rows.is_empty() {
                rows = session
                    .grid_page(table, query, None, cancel.clone())
                    .await?;
            }
            if !matches!(direction, GridDirection::Refresh)
                && matches!(&pending, PageStart::Seek(offset) if *offset > 0)
                && rows.rows.is_empty()
            {
                return Err(Failure::Local(
                    "No rows remain at that position. Select First to return to the beginning.",
                ));
            }
            if matches!(direction, GridDirection::First | GridDirection::Refresh) {
                self.estimate = session.grid_estimate(table).await;
            }
            Ok::<_, Failure>((rows, projected))
        }
        .await;
        let cancelled = matches!(&result, Err(Failure::Native(error))
            if error.kind == Kind::Cancelled && !error.connection_retired);
        self.audit
            .finish(if result.is_ok() {
                OperationState::Completed
            } else if cancelled {
                OperationState::Cancelled
            } else {
                OperationState::Failed
            })
            .await
            .map_err(|_| JOURNAL)?;
        if cancelled && let Some(shown) = &self.shown {
            // The read stopped on the server; the page already shown stays current.
            return Ok(GridPage {
                table: None,
                value_types: None,
                ..shown.clone()
            });
        }
        let (result, projected) = result?;
        let (projected_info, value_types) = if let Some(table) = projected {
            let mut info = table.info(
                self.id.to_string(),
                self.source.to_string(),
                self.session.identity().database_user.clone(),
            );
            info.connection_revision = self.saved.as_ref().map_or(0, |source| source.owner.1);
            let value_types = table.value_types();
            self.table = table;
            (Some(info), Some(value_types))
        } else {
            (None, None)
        };
        if let Some(query) = changed {
            self.query = query;
        }
        match &pending {
            PageStart::Last => self.from_end = true,
            PageStart::First | PageStart::Seek(_) | PageStart::Key(_) => self.from_end = false,
            PageStart::Cursor(_) => {}
        }
        self.current = pending;
        self.version = version;
        self.next = result.next;
        self.previous = result.previous;
        self.rows.clear();
        self.review = None;
        self.needs_refresh = false;
        let info = self.table.info(String::new(), String::new(), String::new());
        let rows = result
            .rows
            .into_iter()
            .map(|values| {
                let row_id = Uuid::new_v4().to_string();
                self.rows.insert(row_id.clone(), values.clone());
                TableDataRow {
                    row_id,
                    values,
                    has_edit_identity: info.can_update || info.can_delete,
                }
            })
            .collect();
        let page = GridPage {
            version,
            rows,
            has_next: self.next.is_some(),
            has_previous: result.has_previous,
            limited: result.limited,
            row_start: result.row_start,
            from_end: result.row_start.is_none() && self.from_end,
            estimate: self
                .estimate
                .filter(|_| self.query.filters.is_empty())
                .map(|estimate| estimate.to_string()),
            seek_limit: self.table.seek_limit(),
            table: projected_info,
            value_types,
        };
        self.shown = Some(GridPage {
            table: None,
            value_types: None,
            ..page.clone()
        });
        Ok(page)
    }

    async fn count(&mut self, cancel: watch::Receiver<bool>) -> Result<Option<String>> {
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| JOURNAL)?;
        let result = self
            .session
            .grid_count(&self.table, &self.query, cancel)
            .await;
        self.audit
            .finish(match &result {
                Ok(_) => OperationState::Completed,
                Err(error) if error.kind == Kind::Cancelled => OperationState::Cancelled,
                Err(error) if error.kind == Kind::OutcomeUnknown => OperationState::OutcomeUnknown,
                Err(_) => OperationState::Failed,
            })
            .await
            .map_err(|_| JOURNAL)?;
        match result {
            Ok(count) => Ok(Some(count)),
            Err(error) if error.kind == Kind::Cancelled && !error.connection_retired => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn review(&mut self, version: u32, changes: &[TableEditRequest]) -> Result<TableChangeReview> {
        if !self.session.is_open() || self.needs_refresh || self.version != version {
            return Err(STALE);
        }
        let plan = GridPlan::new(&self.table, &self.rows, changes)?;
        let id = Uuid::new_v4();
        let statements = plan.statements();
        self.review = Some((id, plan));
        Ok(TableChangeReview {
            id: id.to_string(),
            tab_id: self.id.to_string(),
            version,
            statements,
        })
    }

    async fn apply(&mut self, id: Uuid) -> Result<GridReceipt> {
        if let Some(receipt) = &self.receipt
            && receipt.review_id == id.to_string()
        {
            return Ok(receipt.clone());
        }
        if !self.session.is_open() || self.review.as_ref().is_none_or(|(review, _)| *review != id) {
            return Err(STALE);
        }
        self.audit
            .begin_table_apply(id)
            .await
            .map_err(|_| JOURNAL)?;
        let (_, plan) = self
            .review
            .take()
            .expect("the reviewed batch was validated");
        self.needs_refresh = true;
        let result = self.session.grid_apply(&plan).await;
        let (state, count) = match result.state {
            TableApplyState::Committed => (
                OperationState::Completed,
                Some(u64::from(result.affected_rows)),
            ),
            TableApplyState::CommitUnknown => (OperationState::OutcomeUnknown, None),
            _ => (OperationState::Failed, Some(0)),
        };
        let journal_error = self.audit.finish_counted(state, count).await.is_err();
        let receipt = GridReceipt {
            review_id: id.to_string(),
            state: result.state,
            affected_rows: result.affected_rows,
            error: result.error,
            connection_retired: !self.session.is_open(),
            can_verify: result.verification.is_some(),
            journal_error,
        };
        self.verification = result.verification;
        self.receipt = Some(receipt.clone());
        Ok(receipt)
    }
}

pub(super) fn same_target(source: &Identity, actual: &Identity) -> bool {
    source.database == actual.database
        && source.login == actual.login
        && source.database_user == actual.database_user
        && source.version == actual.version
        && source.edition == actual.edition
}

#[tauri::command]
pub(crate) async fn sqlserver_grid_open<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    object_id: i32,
    workspace_key: Option<Uuid>,
) -> Result<GridOpened> {
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::TableData,
        datastratum_core::UsageEngine::Sqlserver,
    );
    let saved = if let Some(key) = workspace_key {
        let workspace = saved_workspace(&window, key)?;
        Some(
            workspace
                .workbench
                .sqlserver_source(session_id, &state)
                .await
                .map_err(Failure::Source)?,
        )
    } else {
        state.saved_source(session_id, window.label())?
    };
    let source_identity = if let Some(source) = &saved {
        source.identity.clone()
    } else {
        let source = state.session(session_id, window.label())?;
        if !source.is_open() {
            return Err(Failure::Local(GONE));
        }
        source.identity().clone()
    };
    let permit = state
        .opens
        .clone()
        .try_acquire_owned()
        .map_err(|_| Failure::Local("Close a SQL Server tab before opening another."))?;
    let mut session = match &saved {
        Some(source) => source.open().await.map_err(Failure::Source)?,
        None => state.open_fresh(session_id, window.label()).await?,
    };
    let identity = session.identity().clone();
    if !same_target(&source_identity, &identity) || source_identity.spid == identity.spid {
        return Err(Failure::Local(
            "The new SQL Server session did not match the Explorer target.",
        ));
    }
    let directory = std::env::var_os("DATASTRATUM_STATE_DIR")
        .map(std::path::PathBuf::from)
        .map_or_else(|| window.app_handle().path().app_local_data_dir(), Ok)
        .map_err(|_| JOURNAL)?;
    let activity = crate::activity::journal(directory)
        .await
        .map_err(|_| JOURNAL)?;
    let (profile_id, revision) = saved
        .as_ref()
        .map_or((session_id, 0), |source| source.owner);
    let mut audit = ReadActivity::open(activity, profile_id, revision)
        .await
        .map_err(|_| JOURNAL)?;
    audit
        .begin(Action::TableBrowse)
        .await
        .map_err(|_| JOURNAL)?;
    let table = session.grid_table(object_id).await;
    audit
        .finish(if table.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        })
        .await
        .map_err(|_| JOURNAL)?;
    let table = table?;
    let id = audit.session_id();
    let mut info = table.info(
        id.to_string(),
        session_id.to_string(),
        identity.database_user.clone(),
    );
    info.connection_revision = revision;
    let value_types = table.value_types();
    let column_options = table.column_options().to_vec();
    let mut data = GridTab {
        id,
        source: session_id,
        saved: saved.clone(),
        session,
        table,
        audit,
        query: TableQuery::default(),
        version: 0,
        rows: HashMap::new(),
        current: PageStart::First,
        previous: None,
        next: None,
        shown: None,
        from_end: false,
        estimate: None,
        review: None,
        receipt: None,
        verification: None,
        needs_refresh: false,
        _permit: permit,
    };
    let page = data
        .page(
            GridDirection::First,
            None,
            None,
            None,
            None,
            watch::channel(false).1,
        )
        .await?;
    let editors = saved.is_none().then(|| state.editors()).transpose()?;
    let mut grids = state.grids()?;
    if let Some(source) = &saved {
        source.check().map_err(Failure::Source)?;
    } else if let Some(editors) = &editors {
        tab(editors, session_id, window.label())?;
    }
    if window
        .app_handle()
        .get_webview_window(window.label())
        .is_none()
    {
        return Err(Failure::Local(GONE));
    }
    grids.insert(
        id,
        Entry {
            owner: window.label().into(),
            saved,
            data: Arc::new(AsyncMutex::new(data)),
            count: CountSlot::default(),
        },
    );
    Ok(GridOpened {
        table: info,
        identity,
        page,
        value_types,
        column_options,
        column_limit: GRID_COLUMN_LIMIT,
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn sqlserver_grid_page<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    version: u32,
    direction: GridDirection,
    query: Option<TableQuery>,
    columns: Option<Vec<String>>,
    offset: Option<usize>,
    key: Option<Row>,
    request_id: Option<Uuid>,
) -> Result<GridPage> {
    // A page read registers like a count, so Cancel reaches it without the tab lock.
    let (mut grid, cancel, registered) = {
        let grids = state.grids()?;
        let entry = grids
            .get(&session_id)
            .filter(|entry| entry.owner == window.label())
            .ok_or(Failure::Local(GONE))?;
        if let Some(saved) = &entry.saved {
            saved.check().map_err(Failure::Source)?;
        }
        let grid = entry
            .data
            .clone()
            .try_lock_owned()
            .map_err(|_| Failure::Local(BUSY))?;
        if grid.version != version {
            return Err(STALE);
        }
        let request_id = request_id.unwrap_or_else(Uuid::new_v4);
        let mut slot = entry.count.lock().map_err(|_| Failure::Local(GONE))?;
        let already_cancelled =
            matches!(*slot, CountState::Cancelled(token) if token == request_id);
        let (signal, cancel) = watch::channel(already_cancelled);
        *slot = CountState::Running(request_id, signal);
        (grid, cancel, Counting(entry.count.clone(), request_id))
    };
    tokio::spawn(async move {
        let result = grid
            .page(direction, query, columns, offset, key, cancel)
            .await;
        drop(registered);
        result
    })
    .await
    .map_err(|_| Failure::Local("The page read could not be completed."))?
}

#[tauri::command]
pub(crate) async fn sqlserver_grid_count<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    version: u32,
    request_id: Uuid,
) -> Result<Option<String>> {
    let (mut grid, cancel, registered) = {
        let grids = state.grids()?;
        let entry = grids
            .get(&session_id)
            .filter(|entry| entry.owner == window.label())
            .ok_or(Failure::Local(GONE))?;
        if let Some(saved) = &entry.saved {
            saved.check().map_err(Failure::Source)?;
        }
        let grid = entry
            .data
            .clone()
            .try_lock_owned()
            .map_err(|_| Failure::Local(BUSY))?;
        if grid.version != version || grid.needs_refresh || !grid.session.is_open() {
            return Err(STALE);
        }
        let mut slot = entry.count.lock().map_err(|_| Failure::Local(GONE))?;
        let already_cancelled =
            matches!(*slot, CountState::Cancelled(token) if token == request_id);
        let (signal, cancel) = watch::channel(already_cancelled);
        *slot = CountState::Running(request_id, signal);
        (grid, cancel, Counting(entry.count.clone(), request_id))
    };
    tokio::spawn(async move {
        let result = grid.count(cancel).await;
        drop(registered);
        result
    })
    .await
    .map_err(|_| Failure::Local("The row count could not be completed."))?
}

#[tauri::command]
pub(crate) fn sqlserver_grid_cancel_count<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    request_id: Uuid,
) -> Result<()> {
    let grids = state.grids()?;
    let entry = grids
        .get(&session_id)
        .filter(|entry| entry.owner == window.label())
        .ok_or(Failure::Local(GONE))?;
    let mut slot = entry.count.lock().map_err(|_| Failure::Local(GONE))?;
    match &*slot {
        CountState::Running(token, signal) if *token == request_id => {
            signal.send_replace(true);
        }
        CountState::Running(..) => {}
        _ => *slot = CountState::Cancelled(request_id),
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn sqlserver_grid_review(
    window: WebviewWindow,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    version: u32,
    changes: Vec<TableEditRequest>,
) -> Result<TableChangeReview> {
    state
        .grid_tab(session_id, window.label())?
        .review(version, &changes)
}

#[tauri::command]
pub(crate) async fn sqlserver_grid_apply(
    window: WebviewWindow,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    review_id: Uuid,
) -> Result<GridReceipt> {
    let mut grid = state.grid_tab(session_id, window.label())?;
    tokio::spawn(async move { grid.apply(review_id).await })
        .await
        .map_err(|_| {
            Failure::Local(
                "The apply worker stopped. Check the receipt before taking further action.",
            )
        })?
}

#[tauri::command]
pub(crate) fn sqlserver_grid_receipt(
    window: WebviewWindow,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    review_id: Uuid,
) -> Result<Option<GridReceipt>> {
    let grid = state.grid_tab(session_id, window.label())?;
    Ok(grid
        .receipt
        .clone()
        .filter(|receipt| receipt.review_id == review_id.to_string()))
}

#[tauri::command]
pub(crate) async fn sqlserver_grid_verify(
    window: WebviewWindow,
    state: State<'_, SqlServer>,
    session_id: Uuid,
    review_id: Uuid,
) -> Result<GridVerification> {
    let grid = state.grid_tab(session_id, window.label())?;
    if grid.receipt.as_ref().is_none_or(|receipt| {
        receipt.review_id != review_id.to_string()
            || receipt.state != TableApplyState::CommitUnknown
    }) {
        return Err(STALE);
    }
    let expected = grid.verification.as_ref().ok_or(STALE)?;
    let _permit = state.opens.clone().try_acquire_owned().map_err(|_| {
        Failure::Local("Close another SQL Server tab to open a fresh verification connection.")
    })?;
    let mut fresh = match &grid.saved {
        Some(source) => source.open().await.map_err(Failure::Source)?,
        None => Session::connect(Connect::from_environment()?).await?,
    };
    if !same_target(grid.session.identity(), fresh.identity()) {
        return Err(Failure::Local(
            "The verification session did not match the reviewed target.",
        ));
    }
    let directory = std::env::var_os("DATASTRATUM_STATE_DIR")
        .map(std::path::PathBuf::from)
        .map_or_else(|| window.app_handle().path().app_local_data_dir(), Ok)
        .map_err(|_| JOURNAL)?;
    let activity = crate::activity::journal(directory)
        .await
        .map_err(|_| JOURNAL)?;
    let (profile_id, revision) = grid
        .saved
        .as_ref()
        .map_or((grid.source, 0), |source| source.owner);
    let mut audit = ReadActivity::open(activity, profile_id, revision)
        .await
        .map_err(|_| JOURNAL)?;
    audit
        .begin(Action::TableBrowse)
        .await
        .map_err(|_| JOURNAL)?;
    let read = fresh.grid_verify(expected).await;
    audit
        .finish(if read.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        })
        .await
        .map_err(|_| JOURNAL)?;
    audit.close().await.map_err(|_| JOURNAL)?;
    Ok(read?)
}

#[tauri::command]
pub(crate) async fn sqlserver_grid_close<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, SqlServer>,
    session_id: Uuid,
) -> Result<()> {
    let mut grid = {
        let mut grids = state.grids()?;
        let Some(entry) = grids.get(&session_id) else {
            return Ok(());
        };
        if entry.owner != window.label() {
            return Err(Failure::Local(GONE));
        }
        let data = entry
            .data
            .clone()
            .try_lock_owned()
            .map_err(|_| Failure::Local(BUSY))?;
        grids.remove(&session_id);
        data
    };
    grid.audit.close().await.map_err(|_| JOURNAL)
}
