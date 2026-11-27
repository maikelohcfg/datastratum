use super::*;
use datastratum_core::{SqliteTableField, SqliteTableOutcome, SqliteTableRow};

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
    }
    async fn native<T: Send + 'static>(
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
        if self.uncertain() {
            return Err(error(
                Kind::Closed,
                "Verify the uncertain commit on a fresh read-only session.",
            ));
        }
        let cursor = match direction {
            Direction::Refresh => self.starts.last().cloned().flatten(),
            Direction::Next if self.snapshot.has_next => {
                self.page.as_ref().and_then(|p| p.next.clone())
            }
            Direction::Previous if self.starts.len() > 1 => {
                self.starts[self.starts.len() - 2].clone()
            }
            _ => return Err(stale()),
        };
        let start = cursor.clone();
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let read = self.native(move |table| table.page(start.as_ref())).await;
        let terminal = if read.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let logged = self.audit.finish(terminal).await;
        let page = match read.and_then(|page| logged.map(|_| page).map_err(|_| journal_error())) {
            Ok(page) => page,
            Err(e) => {
                self.withdraw(e);
                return Ok(());
            }
        };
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
        view.columns = page
            .columns
            .iter()
            .map(|c| SqliteTableField {
                name: c.name.clone(),
                declared_type: c.declared_type.clone(),
                editable: c.editable,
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
        view.read_only_reason = page.read_only.clone();
        view.read_error = None;
        view.version += 1;
        self.page = Some(page);
        Ok(())
    }
}
