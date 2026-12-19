use super::*;
use datastratum_core::{
    SqliteTableField, SqliteTableOutcome, SqliteTableRow, TableApplyState, TableQuery, Value,
};

// Only the current page and the staged original row own values. The page's
// own cursors continue in both directions, so no earlier page is remembered.

pub(super) struct Data {
    pub(super) snapshot: Snapshot,
    pub(super) client: Arc<Mutex<Option<table::Table>>>,
    pub(super) audit: ReadActivity,
    pub(super) selection: Uuid,
    pub(super) page: Option<table::Page>,
    pub(super) review: Option<table::Review>,
    pub(super) batch_changes: Vec<table::Change>,
    pub(super) applied_keys: Vec<Option<Vec<Value>>>,
    origin: Origin,
    place: Place,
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
            origin: Origin::First,
            place: Place::Start(0),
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
    /// Drop the rows after the table changed. The window reads them again
    /// with a read token, at the same place, so the read has no step or time
    /// budget and Cancel reaches it.
    pub(super) fn needs_rows(&mut self) {
        self.page = None;
        self.snapshot.rows.clear();
        self.snapshot.row_count = None;
        self.snapshot.has_next = false;
        self.snapshot.has_previous = false;
        self.snapshot.needs_read = true;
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
    /// A read without a read token, for tests: it keeps the Data read budget.
    #[cfg(test)]
    pub(super) async fn read(&mut self, direction: Direction) -> Result<()> {
        self.read_query(direction, None, None).await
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
            .native(move |table| table.count(&query, Some(worker_cancel)))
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
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<()> {
        self.read_projected(direction, replacement, None, cancel)
            .await
    }
    pub(super) async fn read_columns(
        &mut self,
        query: TableQuery,
        columns: Vec<String>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<()> {
        if self.review.is_some() || self.snapshot.draft.is_some() || !self.batch_changes.is_empty()
        {
            return Err(error(
                Kind::Unavailable,
                "Discard or save staged changes before changing columns.",
            ));
        }
        self.read_projected(Direction::Refresh, Some(query), Some(columns), cancel)
            .await
    }
    async fn read_projected(
        &mut self,
        direction: Direction,
        replacement: Option<TableQuery>,
        columns: Option<Vec<String>>,
        cancel: Option<Arc<AtomicBool>>,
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
        let current_rows = self.snapshot.rows.len() as u64;
        let (origin, place) = if replacement.is_some() {
            (Origin::First, Place::Start(0))
        } else {
            match &direction {
                Direction::Refresh => (self.origin.clone(), self.place),
                Direction::First => (Origin::First, Place::Start(0)),
                Direction::Seek(start) => {
                    (Origin::Seek((*start).into()), Place::Start((*start).into()))
                }
                Direction::Next if self.snapshot.has_next => (
                    Origin::After(
                        self.page
                            .as_ref()
                            .and_then(|p| p.next.clone())
                            .ok_or_else(stale)?,
                    ),
                    self.place,
                ),
                Direction::Previous if self.snapshot.has_previous => (
                    Origin::Before(
                        self.page
                            .as_ref()
                            .and_then(|p| p.previous.clone())
                            .ok_or_else(stale)?,
                    ),
                    self.place,
                ),
                Direction::Last => (Origin::Last, Place::End(0)),
                Direction::GoToKey(values) => (Origin::Key(values.clone()), Place::Unknown),
                _ => return Err(stale()),
            }
        };
        let query = replacement.as_ref().unwrap_or(&self.snapshot.query).clone();
        let limit = u64::from(query.limit);
        let aligned = |place: Place| match place {
            Place::Start(start) => (limit - start % limit) as usize,
            _ => limit as usize,
        };
        let remaining = match (&origin, place) {
            (Origin::After(_), Place::Start(start)) => aligned(Place::Start(start + current_rows)),
            (Origin::Seek(_) | Origin::First, place) => aligned(place),
            _ => limit as usize,
        };
        let projected = columns.is_some();
        let refreshing = matches!(direction, Direction::Refresh);
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let estimate = if refreshing && query.filters.is_empty() {
            // sqlite_stat1 describes the whole table, so a filtered read has no estimate.
            self.native(|table| table.estimate()).await.ok().flatten()
        } else {
            None
        };
        let worker_cancel = cancel.clone();
        let planned = origin.clone();
        let read = self
            .native(move |table| {
                if let Some(columns) = columns {
                    return table.preview_projection(&query, &columns, worker_cancel);
                }
                let page = planned.read(table, &query, remaining, worker_cancel.clone())?;
                // A short page before the first page boundary is the first page.
                if matches!(planned, Origin::Before(_))
                    && page.previous.is_none()
                    && page.rows.len() < query.limit.into()
                {
                    return Origin::First.read(table, &query, query.limit.into(), worker_cancel);
                }
                Ok(page)
            })
            .await;
        let cancelled = read
            .as_ref()
            .is_err_and(|e| e.code.is_some_and(|code| code & 255 == 9))
            && cancel
                .as_ref()
                .is_some_and(|cancel| cancel.load(Ordering::Acquire));
        let terminal = if read.is_ok() {
            OperationState::Completed
        } else if cancelled {
            OperationState::Cancelled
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
            Ok(page) if page.rows.is_empty() && matches!(direction, Direction::GoToKey(_)) => {
                return Err(error(
                    Kind::Unavailable,
                    "No row with that key matches the current filters.",
                ));
            }
            Ok(page)
                if matches!(direction, Direction::Seek(_))
                    && !matches!(place, Place::Start(0))
                    && page.rows.is_empty() =>
            {
                return Err(error(
                    Kind::Unavailable,
                    "That page is outside the current table rows. Refresh to check its current size.",
                ));
            }
            Ok(page) => page,
            Err(_) if cancelled => {
                return Err(error(Kind::Unavailable, "The read was cancelled."));
            }
            Err(e) => {
                if (replacement.is_some()
                    || matches!(
                        direction,
                        Direction::Seek(_)
                            | Direction::First
                            | Direction::Last
                            | Direction::GoToKey(_)
                    ))
                    && !matches!(e.kind, Kind::Changed | Kind::Closed)
                {
                    return Err(e);
                }
                self.withdraw(e);
                return Ok(());
            }
        };
        // A Previous that reached the start was read again as the first page.
        let (origin, place) = if matches!(origin, Origin::Before(_)) && page.previous.is_none() {
            (Origin::First, Place::Start(0))
        } else {
            (origin, place)
        };
        let new_rows = page.rows.len() as u64;
        let place = match (&direction, place) {
            (Direction::Next, Place::Start(start)) => Place::Start(start + current_rows),
            (Direction::Next, Place::End(end)) => {
                end.checked_sub(new_rows).map_or(Place::Unknown, Place::End)
            }
            (Direction::Previous, Place::Start(start)) if !matches!(origin, Origin::First) => start
                .checked_sub(new_rows)
                .map_or(Place::Unknown, Place::Start),
            (Direction::Previous, Place::End(end)) => Place::End(end + current_rows),
            (_, place) => place,
        };
        if let Some(query) = replacement {
            self.snapshot.query = query;
        }
        if refreshing {
            self.snapshot.row_count = None;
            self.snapshot.estimate = estimate.map(|rows| rows.to_string());
        }
        let counted = self
            .snapshot
            .row_count
            .as_deref()
            .and_then(|count| count.parse::<u64>().ok());
        let place = match (place, counted) {
            (Place::End(end), Some(count)) => count
                .checked_sub(end + new_rows)
                .map_or(Place::Unknown, Place::Start),
            (place, _) => place,
        };
        self.origin = origin;
        self.place = place;
        let view = &mut self.snapshot;
        view.has_previous = page.previous.is_some();
        view.has_next = page.next.is_some();
        view.limited = page.limited;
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
        let start = match place {
            Place::Start(start) => u32::try_from(start).ok(),
            _ => None,
        };
        view.row_start = start;
        view.from_end = place == Place::End(0) && start.is_none();
        view.page = start.map_or(1, |start| start / u32::from(view.query.limit) + 1);
        if let (Some(count), Place::Start(start)) = (counted, place) {
            let end = start + new_rows;
            let more = view.has_next;
            if end > count || (end == count && more) || (end < count && !more && !view.limited) {
                view.row_count = None;
            }
        }
        view.can_delete = page.can_delete();
        view.read_only_reason = page.read_only.clone();
        view.read_error = None;
        view.needs_read = false;
        view.version += 1;
        self.page = Some(page);
        Ok(())
    }
}

/// How the current page was read, so Refresh can read it again.
#[derive(Clone)]
enum Origin {
    First,
    Seek(u64),
    After(table::Cursor),
    Before(table::Cursor),
    Last,
    Key(Vec<Value>),
}

impl Origin {
    fn read(
        &self,
        table: &mut table::Table,
        query: &TableQuery,
        remaining: usize,
        cancel: Option<Arc<AtomicBool>>,
    ) -> std::result::Result<table::Page, table::Error> {
        let read = match self {
            Origin::First => table::Read::First,
            Origin::Seek(start) => table::Read::Seek(
                usize::try_from(*start).map_err(|_| table::Error::from(table::Failure::Invalid))?,
            ),
            Origin::After(cursor) => table::Read::After(cursor),
            Origin::Before(cursor) => table::Read::Before(cursor),
            Origin::Last => table::Read::Last,
            Origin::Key(values) => table::Read::Key(values),
        };
        table.read(query, read, remaining, cancel)
    }
}

/// The current page's distance from the start or from the end of the filtered rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Start(u64),
    /// This many rows follow the page.
    End(u64),
    Unknown,
}
