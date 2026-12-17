use super::*;
use datastratum_core::{
    SqliteTableField, SqliteTableOutcome, SqliteTableRow, TableApplyState, TableQuery, Value,
};

// Only the current page and the staged original row own values. Previous-page
// bookmarks have a separate byte limit because composite TEXT keys can be wide.
const MAX_BOOKMARKS: usize = 4096;
const BOOKMARK_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct Data {
    pub(super) snapshot: Snapshot,
    pub(super) client: Arc<Mutex<Option<table::Table>>>,
    pub(super) audit: ReadActivity,
    pub(super) selection: Uuid,
    pub(super) page: Option<table::Page>,
    pub(super) review: Option<table::Review>,
    pub(super) batch_changes: Vec<table::Change>,
    pub(super) applied_keys: Vec<Option<Vec<Value>>>,
    starts: Vec<(usize, Option<table::Cursor>)>,
    bookmark_bytes: usize,
    closed: Option<Result<()>>,
}
impl Data {
    pub(super) fn new(
        snapshot: Snapshot,
        client: table::Table,
        audit: ReadActivity,
        selection: Uuid,
    ) -> Self {
        Self {
            snapshot,
            client: Arc::new(Mutex::new(Some(client))),
            audit,
            selection,
            page: None,
            review: None,
            batch_changes: Vec::new(),
            applied_keys: Vec::new(),
            starts: vec![(0, None)],
            bookmark_bytes: 0,
            closed: None,
        }
    }
    pub(super) fn check(&self, version: u32) -> Result<()> {
        if self.snapshot.version == version {
            Ok(())
        } else {
            Err(stale())
        }
    }
    pub(super) fn uncertain(&self) -> bool {
        self.snapshot
            .receipt
            .as_ref()
            .is_some_and(|r| r.state == SqliteTableOutcome::OutcomeUnknown)
            || self
                .snapshot
                .batch_receipt
                .as_ref()
                .is_some_and(|r| r.state == TableApplyState::CommitUnknown)
    }
    pub(super) async fn native<T: Send + 'static>(
        &self,
        op: impl FnOnce(&mut table::Table) -> std::result::Result<T, table::Error> + Send + 'static,
    ) -> Result<T> {
        let client = self.client.clone();
        tokio::task::spawn_blocking(move || {
            let mut handle = client.lock().map_err(|_| worker_error())?;
            op(handle.as_mut().ok_or_else(closed)?).map_err(native)
        })
        .await
        .map_err(|_| worker_error())?
    }
    pub(super) async fn validate(&mut self) {
        if !self.uncertain()
            && let Err(e) = self.native(|table| table.validate()).await
        {
            self.withdraw(e);
        }
    }
    pub(super) async fn current(&mut self) -> Result<()> {
        if self.uncertain() {
            return Err(error(
                Kind::Closed,
                "Check the uncertain commit on a fresh session.",
            ));
        }
        if let Err(e) = self.native(|table| table.validate()).await {
            self.withdraw(e.clone());
            return Err(e);
        }
        Ok(())
    }
    pub(super) fn withdraw(&mut self, e: Error) {
        if self.snapshot.read_error.as_ref() != Some(&e) || !self.snapshot.rows.is_empty() {
            self.snapshot.version += 1;
        }
        self.page = None;
        self.snapshot.rows.clear();
        self.snapshot.row_count = None;
        self.snapshot.has_next = false;
        self.snapshot.has_previous = false;
        self.snapshot.read_only_reason = Some(e.message.clone());
        self.snapshot.read_error = Some(e);
        if let Some(d) = self.snapshot.draft.as_mut() {
            d.review_id = None;
            d.sql = None;
            d.bindings.clear();
        }
        if !self.uncertain() {
            self.snapshot.batch_review = None;
        }
    }
    pub(super) async fn release(&mut self) -> Result<()> {
        let client = self.client.clone();
        let closed = tokio::task::spawn_blocking(move || {
            // A panicked worker poisons the lock, but its connection still needs release.
            let handle = client.lock().unwrap_or_else(|p| p.into_inner()).take();
            handle.map_or(Ok(()), |t| t.close().map_err(native))
        })
        .await
        .map_err(|_| worker_error())?;
        let lease = self.audit.close().await.map_err(|_| journal_error());
        closed.and(lease)
    }
    pub(super) async fn close(&mut self) -> Result<()> {
        if let Some(done) = &self.closed {
            return done.clone();
        }
        let done = self.release().await;
        self.closed = Some(done.clone());
        done
    }
    pub(super) async fn read(&mut self, direction: Direction) -> Result<()> {
        self.read_query(direction, None).await
    }
    pub(super) async fn count(&mut self, cancel: Arc<AtomicBool>) -> Result<()> {
        if self.uncertain() || self.page.is_none() {
            return Err(closed());
        }
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let query = self.snapshot.query.clone();
        let worker_cancel = cancel.clone();
        let result = self
            .native(move |table| table.count(&query, worker_cancel))
            .await;
        let cancelled = result
            .as_ref()
            .is_err_and(|e| e.code.is_some_and(|code| code & 255 == 9))
            && cancel.load(Ordering::Acquire);
        let terminal = if cancelled {
            OperationState::Cancelled
        } else if result.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        self.audit
            .finish(terminal)
            .await
            .map_err(|_| journal_error())?;
        if cancelled {
            return Ok(());
        }
        self.snapshot.row_count = Some(result?.to_string());
        Ok(())
    }
    pub(super) async fn read_query(
        &mut self,
        direction: Direction,
        replacement: Option<TableQuery>,
    ) -> Result<()> {
        self.read_projected(direction, replacement, None).await
    }
    pub(super) async fn read_columns(
        &mut self,
        query: TableQuery,
        columns: Vec<String>,
    ) -> Result<()> {
        if self.review.is_some() || self.snapshot.draft.is_some() || !self.batch_changes.is_empty()
        {
            return Err(error(
                Kind::Unavailable,
                "Discard or save staged changes before changing columns.",
            ));
        }
        self.read_projected(Direction::Refresh, Some(query), Some(columns))
            .await
    }
    async fn read_projected(
        &mut self,
        direction: Direction,
        replacement: Option<TableQuery>,
        columns: Option<Vec<String>>,
    ) -> Result<()> {
        if self.uncertain() {
            return Err(error(
                Kind::Closed,
                "Verify the uncertain commit on a fresh read-only session.",
            ));
        }
        if replacement.is_some() && !matches!(direction, Direction::Refresh) {
            return Err(stale());
        }
        let (offset, cursor) = if replacement.is_some() {
            (0, None)
        } else {
            let current = self.starts.last().cloned().ok_or_else(stale)?;
            match direction {
                Direction::Refresh => current,
                Direction::First => (0, None),
                Direction::Seek(start)
                    if start <= 500_000 && !self.snapshot.key_columns.is_empty() =>
                {
                    (start as usize, None)
                }
                Direction::Seek(_) => {
                    return Err(error(
                        Kind::Limit,
                        "This page requires a stable key and a starting position of at most 500,001.",
                    ));
                }
                Direction::Next if self.snapshot.has_next => (
                    current.0 + self.snapshot.rows.len(),
                    self.page.as_ref().and_then(|p| p.next.clone()),
                ),
                Direction::Previous if self.starts.len() > 1 => {
                    self.starts[self.starts.len() - 2].clone()
                }
                Direction::Previous if self.snapshot.has_previous => {
                    let limit = usize::from(self.snapshot.query.limit);
                    ((current.0 / limit).saturating_sub(1) * limit, None)
                }
                _ => return Err(stale()),
            }
        };
        let query = replacement.as_ref().unwrap_or(&self.snapshot.query).clone();
        let limit = usize::from(query.limit);
        let remaining = limit - offset.checked_rem(limit).unwrap_or(0);
        let start = cursor.clone();
        let seek = (offset > 0 && start.is_none()).then_some(offset);
        let projected = columns.is_some();
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let read = self
            .native(move |table| match columns {
                Some(columns) => table.preview_projection(&query, &columns),
                None => table.page_window(&query, start.as_ref(), seek, remaining),
            })
            .await;
        let terminal = if read.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let logged = self.audit.finish(terminal).await;
        let read = read.and_then(|page| logged.map(|_| page).map_err(|_| journal_error()));
        let read = match (projected, read) {
            (true, Ok(page)) => {
                self.native(move |table| {
                    table.use_projection(&page)?;
                    Ok(page)
                })
                .await
            }
            (_, read) => read,
        };
        let page = match read {
            Ok(page)
                if matches!(direction, Direction::Seek(_))
                    && offset != 0
                    && page.rows.is_empty() =>
            {
                return Err(error(
                    Kind::Unavailable,
                    "That page is outside the current table rows. Refresh to check its current size.",
                ));
            }
            Ok(page) => page,
            Err(e) => {
                if (replacement.is_some()
                    || matches!(direction, Direction::Seek(_) | Direction::First))
                    && !matches!(e.kind, Kind::Changed | Kind::Closed)
                {
                    return Err(e);
                }
                self.withdraw(e);
                return Ok(());
            }
        };
        if let Some(query) = replacement {
            self.starts = vec![(0, None)];
            self.bookmark_bytes = 0;
            self.snapshot.query = query;
        }
        match direction {
            Direction::Refresh => self.snapshot.row_count = None,
            Direction::Next => {
                self.bookmark_bytes += cursor.as_ref().map_or(0, table::Cursor::byte_len);
                self.starts.push((offset, cursor));
            }
            Direction::Previous if self.starts.len() > 1 => {
                if let Some((_, Some(old))) = self.starts.pop() {
                    self.bookmark_bytes -= old.byte_len();
                }
            }
            Direction::Previous | Direction::First | Direction::Seek(_) => {
                self.starts = vec![(offset, cursor)];
                self.bookmark_bytes = 0;
            }
            Direction::Count(_) | Direction::CancelCount(_) => unreachable!(),
        }
        let more = page.next.as_ref().is_some_and(|next| {
            self.starts.len() < MAX_BOOKMARKS
                && next.byte_len() <= BOOKMARK_BYTES - self.bookmark_bytes
        });
        let view = &mut self.snapshot;
        view.has_previous =
            self.starts.len() > 1 || (0 < offset && offset <= 500_000 && !page.key.is_empty());
        view.has_next = more;
        view.limited = page.limited || (page.next.is_some() && !more);
        view.key_columns = page.key.clone();
        view.column_options.clone_from(&page.column_options);
        view.columns = page
            .columns
            .iter()
            .map(|c| SqliteTableField {
                name: c.name.clone(),
                declared_type: c.declared_type.clone(),
                editable: c.editable,
                nullable: c.nullable,
                has_default: c.has_default,
                insertable: c.insertable && page.read_only.is_none(),
            })
            .collect();
        view.rows = page
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| SqliteTableRow {
                row_id: Uuid::new_v4().to_string(),
                values: row.clone(),
                read_only_reason: page.row_reason(i).map(str::to_owned),
            })
            .collect();
        view.page = (offset / usize::from(view.query.limit)) as u32 + 1;
        view.row_start = Some(offset as u32);
        let end = offset as u64 + page.rows.len() as u64;
        if view
            .row_count
            .as_deref()
            .and_then(|count| count.parse::<u64>().ok())
            .is_some_and(|count| {
                end > count || (end == count && more) || (end < count && !more && !view.limited)
            })
        {
            view.row_count = None;
        }
        view.can_delete = page.can_delete();
        view.read_only_reason = page.read_only.clone();
        view.read_error = None;
        view.version += 1;
        self.page = Some(page);
        Ok(())
    }
}
