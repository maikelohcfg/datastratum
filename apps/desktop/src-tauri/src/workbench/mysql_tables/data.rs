use super::*;
use datastratum_core::{MysqlTableField, MysqlTableOutcome, OperationState, TableQuery, Value};
use datastratum_mysql::{
    TABLE_GRID_COLUMN_LIMIT, TableCancel, TableGridBatch, TableGridCursor, TableGridEvidence,
    TableGridRead, TablePage, TableReview,
};

pub(super) struct Data {
    pub snapshot: Snapshot,
    pub client: Option<MysqlConnection>,
    pub audit: ReadActivity,
    pub page: Option<TablePage>,
    pub review: Option<TableReview>,
    pub batch: Option<TableGridBatch>,
    pub evidence: Option<TableGridEvidence>,
    column_selection: Option<Vec<String>>,
    // The active page owns the only browsable row images; its cursors continue both ways.
    origin: Origin,
    place: Place,
    closed: Option<Result<()>>,
}

impl Data {
    pub fn new(
        source: MysqlCatalogSource,
        id: Uuid,
        obj: &CatalogObject,
        client: MysqlConnection,
        audit: ReadActivity,
    ) -> Self {
        Self {
            client: Some(client),
            audit,
            page: None,
            review: None,
            batch: None,
            evidence: None,
            column_selection: None,
            origin: Origin::First,
            place: Place::Start(0),
            closed: None,
            snapshot: Snapshot {
                source,
                data_id: id.to_string(),
                object_name: obj.name.clone(),
                version: 0,
                columns: vec![],
                column_options: vec![],
                column_limit: TABLE_GRID_COLUMN_LIMIT,
                rows: vec![],
                page: 1,
                row_start: Some(0),
                from_end: false,
                needs_read: true,
                estimate: None,
                row_count: None,
                has_next: false,
                has_previous: false,
                key_column: None,
                key_columns: vec![],
                can_insert: false,
                can_delete: false,
                query: TableQuery {
                    limit: 100,
                    ..Default::default()
                },
                batch: None,
                read_only_reason: None,
                draft: None,
                receipt: None,
                read_error: None,
            },
        }
    }
    pub fn check(&self, version: u32) -> Result<()> {
        if self.snapshot.version != version {
            return Err(invalid(
                "This Table Data snapshot has changed. Check its current state.",
            ));
        }
        Ok(())
    }
    pub fn uncertain(&self) -> bool {
        self.snapshot.receipt.as_ref().is_some_and(|r| {
            matches!(
                r.state,
                MysqlTableOutcome::OutcomeUnknown | MysqlTableOutcome::Archived
            )
        })
    }

    pub(super) fn read_replacement_available(&self) -> bool {
        self.client.is_none()
            && self
                .snapshot
                .read_error
                .as_ref()
                .is_some_and(|error| error.kind == Kind::Closed)
            && self.review.is_none()
            && self.batch.is_none()
            && self.snapshot.draft.is_none()
            && self
                .snapshot
                .receipt
                .as_ref()
                .is_none_or(|receipt| receipt.state == MysqlTableOutcome::Committed)
    }

    fn retire_read(&mut self, issue: Error) {
        drop(self.client.take());
        self.page = None;
        self.snapshot.row_count = None;
        self.snapshot.row_start = None;
        self.snapshot.rows.clear();
        self.snapshot.has_previous = false;
        self.snapshot.has_next = false;
        self.snapshot.read_only_reason = Some(issue.message.clone());
        self.snapshot.read_error = Some(issue);
    }
    /// Close the session once; a second close, such as the window's close after the
    /// page-load release, returns the first result.
    pub async fn close(&mut self) -> Result<()> {
        if let Some(done) = &self.closed {
            return done.clone();
        }
        let socket = if let Some(client) = self.client.take() {
            client
                .close()
                .await
                .map_err(|_| invalid("The database did not confirm closing the Data session."))
        } else {
            Ok(())
        };
        let lease = self.audit.close().await.map_err(|_| journal_error());
        let done = socket.and(lease);
        self.closed = Some(done.clone());
        done
    }
    /// Drop the rows after the table changed. The window reads them again
    /// with a read token, at the same place, so the read has no deadline and
    /// Cancel reaches it.
    pub(super) fn needs_rows(&mut self) {
        self.page = None;
        self.snapshot.rows.clear();
        self.snapshot.row_count = None;
        self.snapshot.has_next = false;
        self.snapshot.has_previous = false;
        self.snapshot.needs_read = true;
    }
    /// A read without a read token, for tests: it keeps the 10 second limit.
    #[cfg(test)]
    pub async fn read_page(&mut self, obj: &CatalogObject, direction: Direction) -> Result<()> {
        self.read_query(obj, direction, None, None, None).await
    }

    pub(super) async fn count(
        &mut self,
        obj: &CatalogObject,
        cancel: &TableCancel,
        token: Uuid,
    ) -> Result<()> {
        if self.uncertain() || self.page.is_none() {
            return Err(closed());
        }
        let client = self.client.as_mut().ok_or_else(closed)?;
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let count = client
            .table_grid_count(
                obj,
                &self.snapshot.query,
                self.column_selection.as_deref(),
                Some((cancel, token)),
            )
            .await;
        let cancelled = count
            .as_ref()
            .is_err_and(|err| err.kind == TableFailure::Cancelled);
        let state = if count.is_ok() {
            OperationState::Completed
        } else if cancelled {
            OperationState::Cancelled
        } else {
            OperationState::Failed
        };
        let logged = self.audit.finish(state).await;
        if count
            .as_ref()
            .is_err_and(|err| err.kind == TableFailure::Connection)
        {
            let mut issue = diagnostic(count.expect_err("count returned a connection failure"));
            issue.message = "The row count could not confirm the database response. The Table Data session ended.".into();
            self.retire_read(issue);
            self.snapshot.version += 1;
            return logged.map_err(|_| journal_error());
        }
        logged.map_err(|_| journal_error())?;
        if !cancelled {
            self.snapshot.row_count = Some(count.map_err(diagnostic)?.to_string());
        }
        Ok(())
    }
    pub async fn read_query(
        &mut self,
        obj: &CatalogObject,
        direction: Direction,
        query: Option<TableQuery>,
        columns: Option<Vec<String>>,
        cancel: Option<(&TableCancel, Uuid)>,
    ) -> Result<()> {
        if self.uncertain() {
            return Err(invalid(
                "Use a fresh session to verify the uncertain commit.",
            ));
        }
        let replacement = query.is_some() || columns.is_some();
        if replacement && !matches!(direction, Direction::Refresh) {
            return Err(invalid("A changed table query starts on the first page."));
        }
        if columns.is_some() && (self.review.is_some() || self.batch.is_some()) {
            return Err(invalid(
                "Discard or save staged changes before changing columns.",
            ));
        }
        if self.client.is_none() {
            return Err(closed());
        }
        let current_rows = self.snapshot.rows.len() as u64;
        let (origin, place) = if replacement {
            (Origin::First, Place::Start(0))
        } else {
            match &direction {
                Direction::Refresh => (self.origin.clone(), self.place),
                Direction::First => (Origin::First, Place::Start(0)),
                Direction::Seek(start) => {
                    (Origin::Seek((*start).into()), Place::Start((*start).into()))
                }
                Direction::Next => (
                    Origin::After(
                        self.page
                            .as_ref()
                            .and_then(|p| p.grid_next.clone())
                            .ok_or_else(|| invalid("There is no next page."))?,
                    ),
                    self.place,
                ),
                Direction::Previous => (
                    Origin::Before(
                        self.page
                            .as_ref()
                            .and_then(|p| p.grid_previous.clone())
                            .ok_or_else(|| invalid("There is no previous page."))?,
                    ),
                    self.place,
                ),
                Direction::Last => (Origin::Last, Place::End(0)),
                Direction::GoToKey(values) => {
                    if self.snapshot.key_columns.is_empty() {
                        return Err(invalid("This table has no key to go to."));
                    }
                    (Origin::Key(values.clone()), Place::Unknown)
                }
                Direction::Count(_) | Direction::CancelCount(_) => {
                    return Err(invalid("No row count is running."));
                }
            }
        };
        let query = query.or_else(|| {
            columns.is_some().then(|| TableQuery {
                limit: self.snapshot.query.limit,
                ..Default::default()
            })
        });
        let requested = query.as_ref().unwrap_or(&self.snapshot.query).clone();
        let selection = columns.clone().or_else(|| self.column_selection.clone());
        let limit = u64::from(requested.limit);
        // A byte-limited short page continues to the next page boundary.
        let aligned = |place: Place| match place {
            Place::Start(start) => (limit - start % limit) as usize,
            _ => limit as usize,
        };
        let remaining = match (&origin, place) {
            (Origin::After(_), Place::Start(start)) => aligned(Place::Start(start + current_rows)),
            (Origin::Seek(_) | Origin::First, place) => aligned(place),
            _ => limit as usize,
        };
        let refreshing = matches!(direction, Direction::Refresh);
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let client = self.client.as_mut().ok_or_else(closed)?;
        let estimate = if refreshing && requested.filters.is_empty() {
            // Statistics only describe the whole table, so a filtered read has
            // no estimate. A failed read leaves no estimate.
            client.table_grid_estimate(obj).await.ok().flatten()
        } else {
            None
        };
        let mut read = Self::window(
            client,
            obj,
            &requested,
            &origin,
            selection.as_deref(),
            remaining,
            cancel,
        )
        .await;
        // A short page before the first page boundary is the first page.
        let mut origin = origin;
        let mut place = place;
        if let (Origin::Before(_), Ok(page)) = (&origin, &read)
            && page.grid_previous.is_none()
            && page.rows.len() < limit as usize
        {
            origin = Origin::First;
            place = Place::Start(0);
            // The first read settled its cancel slot. Arm it again with the same
            // token, so Cancel still reaches this read and its marker exists. A
            // Cancel that arrived between the two reads stops here; one that
            // arrives later is refused when the read is dispatched.
            let stopped = cancel.is_some_and(|(handle, token)| handle.was_requested(token));
            let rearmed =
                !stopped && cancel.is_none_or(|(handle, token)| handle.arm(token).is_ok());
            read = if stopped {
                Err(TableFailure::Cancelled.into())
            } else if rearmed {
                Self::window(
                    client,
                    obj,
                    &requested,
                    &origin,
                    selection.as_deref(),
                    aligned(place),
                    cancel,
                )
                .await
            } else {
                Err(TableFailure::Invalid.into())
            };
        }
        let cancelled = read
            .as_ref()
            .is_err_and(|e| e.kind == TableFailure::Cancelled);
        // A Cancel can stop the read on the server or before it is sent, so the
        // message names neither.
        let read = read.map_err(|e| {
            if e.kind == TableFailure::Cancelled {
                error(Kind::Read, "The read was cancelled.")
            } else {
                diagnostic(e)
            }
        });
        let read = read.and_then(|page| {
            if self.review.as_ref().is_some_and(|review| !page.matches_review(review))
                || self.batch.as_ref().is_some_and(|batch| !batch.matches_page(&page))
            {
                Err(error(Kind::Gone,"The table definition changed. Discard the captured edit and refresh the table."))
            } else { Ok(page) }
        });
        let state = if read.is_ok() {
            OperationState::Completed
        } else if cancelled {
            OperationState::Cancelled
        } else {
            OperationState::Failed
        };
        let journal = self.audit.finish(state).await;
        let read = read.and_then(|page| journal.map(|_| page).map_err(|_| journal_error()));
        match (&direction, &read) {
            (Direction::Seek(start), Ok(page)) if *start != 0 && page.rows.is_empty() => {
                return Err(error(
                    Kind::Read,
                    "That page is outside the current table rows. Refresh the table to check its current size.",
                ));
            }
            (Direction::GoToKey(_), Ok(page)) if page.rows.is_empty() => {
                return Err(error(
                    Kind::Read,
                    "No row with that key matches the current filters.",
                ));
            }
            _ => {}
        }
        if let Err(error) = &read
            && self.page.is_some()
            && matches!(error.kind, Kind::Read | Kind::Limit | Kind::Denied)
        {
            return Err(error.clone());
        }
        if refreshing {
            self.snapshot.row_count = None;
            self.snapshot.estimate = estimate.map(|rows| rows.to_string());
        }
        self.snapshot.version += 1;
        match read {
            Ok(page) => {
                let new_rows = page.rows.len() as u64;
                let place = match (&direction, place) {
                    (Direction::Next, Place::Start(start)) => Place::Start(start + current_rows),
                    (Direction::Next, Place::End(end)) => {
                        end.checked_sub(new_rows).map_or(Place::Unknown, Place::End)
                    }
                    // A Previous that reached the start was read again as the first page.
                    (Direction::Previous, Place::Start(start))
                        if !matches!(origin, Origin::First) =>
                    {
                        start
                            .checked_sub(new_rows)
                            .map_or(Place::Unknown, Place::Start)
                    }
                    (Direction::Previous, Place::End(end)) => Place::End(end + current_rows),
                    (_, place) => place,
                };
                // An exact count turns a position from the end into one from the start.
                let counted = self
                    .snapshot
                    .row_count
                    .as_deref()
                    .and_then(|value| value.parse::<u64>().ok());
                let place = match (place, counted) {
                    (Place::End(end), Some(count)) => count
                        .checked_sub(end + new_rows)
                        .map_or(Place::Unknown, Place::Start),
                    (place, _) => place,
                };
                if let Some(query) = query {
                    self.snapshot.query = query;
                    if let Some(columns) = columns {
                        self.column_selection = Some(columns);
                    }
                }
                self.origin = origin;
                self.place = place;
                let start = match place {
                    Place::Start(start) => u32::try_from(start).ok(),
                    _ => None,
                };
                self.snapshot.row_start = start;
                self.snapshot.from_end = place == Place::End(0) && start.is_none();
                self.snapshot.page =
                    start.map_or(1, |start| start / u32::from(self.snapshot.query.limit) + 1);
                self.snapshot.key_column = page.key;
                self.snapshot.key_columns = page.grid_keys().to_vec();
                self.snapshot.can_insert = page.grid_insertable();
                self.snapshot.can_delete = page.grid_deletable();
                self.snapshot.has_next = page.grid_next.is_some();
                self.snapshot.has_previous = page.grid_previous.is_some();
                if let (Some(count), Place::Start(start)) = (counted, place) {
                    let end = start + new_rows;
                    if end > count
                        || (end == count && self.snapshot.has_next)
                        || (end < count
                            && !self.snapshot.has_next
                            && !self.snapshot.key_columns.is_empty())
                    {
                        self.snapshot.row_count = None;
                    }
                }
                self.snapshot.read_only_reason = page.read_only.clone();
                self.snapshot
                    .column_options
                    .clone_from(&page.column_options);
                self.snapshot.columns = page
                    .columns
                    .iter()
                    .map(|c| MysqlTableField {
                        name: c.name.clone(),
                        native_type: c.native_type.clone(),
                        editable: c.editable,
                        nullable: c.nullable,
                        edit_kind: c.edit_kind,
                        comparable: c.comparable,
                        insertable: c.insertable,
                        has_default: c.has_default,
                        options: c.options.clone(),
                    })
                    .collect();
                self.snapshot.rows = page.rows.clone();
                self.snapshot.read_error = None;
                self.snapshot.needs_read = false;
                self.page = Some(page);
            }
            Err(error) if error.kind == Kind::Closed => {
                self.retire_read(error);
                return Ok(());
            }
            Err(error) => {
                self.page = None;
                self.snapshot.row_count = None;
                self.snapshot.row_start = None;
                self.snapshot.rows.clear();
                self.snapshot.has_next = false;
                self.snapshot.has_previous = false;
                self.snapshot.read_only_reason = Some(error.message.clone());
                self.snapshot.read_error = Some(error);
            }
        }
        Ok(())
    }

    async fn window(
        client: &mut MysqlConnection,
        obj: &CatalogObject,
        query: &TableQuery,
        origin: &Origin,
        columns: Option<&[String]>,
        remaining: usize,
        cancel: Option<(&TableCancel, Uuid)>,
    ) -> std::result::Result<TablePage, TableError> {
        let read = match origin {
            Origin::First => TableGridRead::First,
            Origin::Seek(start) => {
                TableGridRead::Seek(usize::try_from(*start).map_err(|_| TableFailure::Invalid)?)
            }
            Origin::After(cursor) => TableGridRead::After(cursor),
            Origin::Before(cursor) => TableGridRead::Before(cursor),
            Origin::Last => TableGridRead::Last,
            Origin::Key(values) => TableGridRead::Key(values),
        };
        client
            .table_grid_read(obj, query, read, columns, remaining, cancel)
            .await
    }
}

/// How the current page was read, so Refresh can read it again.
#[derive(Clone)]
enum Origin {
    First,
    Seek(u64),
    After(TableGridCursor),
    Before(TableGridCursor),
    Last,
    Key(Vec<Value>),
}

/// The current page's distance from the start or from the end of the filtered rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Start(u64),
    /// This many rows follow the page.
    End(u64),
    Unknown,
}
