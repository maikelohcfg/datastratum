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
    configured: bool,
    starts: Vec<Option<table::Cursor>>,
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
            configured: false,
            starts: vec![None],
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
        let cursor = if replacement.is_some() {
            None
        } else {
            match direction {
                Direction::Refresh => self.starts.last().cloned().flatten(),
                Direction::Next if self.snapshot.has_next => {
                    self.page.as_ref().and_then(|p| p.next.clone())
                }
                Direction::Previous if self.starts.len() > 1 => {
                    self.starts[self.starts.len() - 2].clone()
                }
                _ => return Err(stale()),
            }
        };
        let query = replacement
            .clone()
            .or_else(|| self.configured.then(|| self.snapshot.query.clone()));
        let start = cursor.clone();
        let projected = columns.is_some();
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let read = self
            .native(move |table| match (query, columns) {
                (Some(query), Some(columns)) => table.preview_projection(&query, &columns),
                (Some(query), None) => table.page_with(&query, start.as_ref()),
                (None, _) => table.page(start.as_ref()),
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
            Ok(page) => page,
            Err(e) => {
                if replacement.is_some() && !matches!(e.kind, Kind::Changed | Kind::Closed) {
                    return Err(e);
                }
                self.withdraw(e);
                return Ok(());
            }
        };
        if let Some(query) = replacement {
            self.starts.truncate(1);
            self.bookmark_bytes = 0;
            self.configured = true;
            self.snapshot.query = query;
        }
        match direction {
            Direction::Refresh => {}
            Direction::Next => {
                self.bookmark_bytes += cursor.as_ref().map_or(0, table::Cursor::byte_len);
                self.starts.push(cursor);
            }
            Direction::Previous => {
                if let Some(Some(old)) = self.starts.pop() {
                    self.bookmark_bytes -= old.byte_len();
                }
            }
        }
        let more = page.next.as_ref().is_some_and(|next| {
            self.starts.len() < MAX_BOOKMARKS
                && next.byte_len() <= BOOKMARK_BYTES - self.bookmark_bytes
        });
        let view = &mut self.snapshot;
        view.has_previous = self.starts.len() > 1;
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
        view.page = self.starts.len() as u32;
        view.can_delete = page.can_delete();
        view.read_only_reason = page.read_only.clone();
        view.read_error = None;
        view.version += 1;
        self.page = Some(page);
        Ok(())
    }
}
