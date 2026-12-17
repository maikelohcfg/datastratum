use super::*;
use datastratum_core::{MysqlTableField, MysqlTableOutcome, OperationState, TableQuery};
use datastratum_mysql::{
    TABLE_GRID_COLUMN_LIMIT, TABLE_GRID_SEEK_LIMIT, TableGridBatch, TableGridCursor,
    TableGridEvidence, TablePage, TableReview,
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
    // Store starting keys only. The active page owns the only browsable row images.
    starts: Vec<(u32, Option<TableGridCursor>)>,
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
            starts: vec![(0, None)],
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
    pub async fn close(&mut self) -> Result<()> {
        let socket = if let Some(client) = self.client.take() {
            client
                .close()
                .await
                .map_err(|_| invalid("The database did not confirm closing the Data session."))
        } else {
            Ok(())
        };
        let lease = self.audit.close().await.map_err(|_| journal_error());
        socket.and(lease)
    }
    pub async fn read_page(&mut self, obj: &CatalogObject, direction: Direction) -> Result<()> {
        self.read_query(obj, direction, None, None).await
    }

    pub(super) async fn count(
        &mut self,
        obj: &CatalogObject,
        cancel: &EditorCancel,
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
        let (start, cursor) = if replacement {
            (0, None)
        } else {
            let current = self.starts.last().cloned().ok_or_else(closed)?;
            match direction {
                Direction::Refresh => current,
                Direction::First => (0, None),
                Direction::Seek(start) => {
                    if start as usize > TABLE_GRID_SEEK_LIMIT
                        || self.snapshot.key_columns.is_empty()
                    {
                        return Err(invalid(
                            "This page requires a stable key and a starting position of at most 500,001.",
                        ));
                    }
                    (start, None)
                }
                Direction::Next => (
                    current
                        .0
                        .checked_add(self.snapshot.rows.len() as u32)
                        .ok_or_else(|| invalid("The table page navigation limit was reached."))?,
                    Some(
                        self.page
                            .as_ref()
                            .and_then(|p| p.grid_next.clone())
                            .ok_or_else(|| invalid("There is no next page."))?,
                    ),
                ),
                Direction::Previous if self.starts.len() > 1 => {
                    self.starts[self.starts.len() - 2].clone()
                }
                Direction::Previous if self.snapshot.has_previous => {
                    let limit = u32::from(self.snapshot.query.limit);
                    ((current.0 / limit).saturating_sub(1) * limit, None)
                }
                Direction::Previous => return Err(invalid("There is no previous page.")),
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
        let requested = query.as_ref().unwrap_or(&self.snapshot.query);
        let selection = columns.as_deref().or(self.column_selection.as_deref());
        let limit = usize::from(requested.limit);
        let remaining = limit - (start as usize).checked_rem(limit).unwrap_or(0);
        let seek = (start > 0 && cursor.is_none()).then_some(start as usize);
        let client = self.client.as_mut().ok_or_else(closed)?;
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let read = client
            .table_grid_window(obj, requested, cursor.as_ref(), seek, selection, remaining)
            .await
            .map_err(diagnostic);
        let read = read.and_then(|page| {
            if self.review.as_ref().is_some_and(|review| !page.matches_review(review))
                || self.batch.as_ref().is_some_and(|batch| !batch.matches_page(&page))
            {
                Err(error(Kind::Gone,"The table definition changed. Discard the captured edit and refresh the table."))
            } else { Ok(page) }
        });
        let state = if read.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let journal = self.audit.finish(state).await;
        let read = read.and_then(|page| journal.map(|_| page).map_err(|_| journal_error()));
        if matches!(direction, Direction::Seek(_))
            && start != 0
            && read.as_ref().is_ok_and(|page| page.rows.is_empty())
        {
            return Err(error(
                Kind::Read,
                "That page is outside the current table rows. Refresh the table to check its current size.",
            ));
        }
        if let Err(error) = &read
            && self.page.is_some()
            && matches!(error.kind, Kind::Read | Kind::Limit | Kind::Denied)
        {
            return Err(error.clone());
        }
        if matches!(direction, Direction::Refresh) {
            self.snapshot.row_count = None;
        }
        self.snapshot.version += 1;
        match read {
            Ok(page) => {
                if let Some(query) = query {
                    self.starts = vec![(0, None)];
                    self.snapshot.query = query;
                    if let Some(columns) = columns {
                        self.column_selection = Some(columns);
                    }
                } else {
                    match direction {
                        Direction::Next => {
                            if self.starts.len() == 32 {
                                self.starts.remove(0);
                            }
                            self.starts.push((start, cursor));
                        }
                        Direction::Previous if self.starts.len() > 1 => {
                            self.starts.pop();
                        }
                        Direction::Previous | Direction::First | Direction::Seek(_) => {
                            self.starts = vec![(start, cursor)]
                        }
                        Direction::Refresh => {}
                        Direction::Count(_) | Direction::CancelCount(_) => unreachable!(),
                    }
                }
                self.snapshot.page = start / u32::from(self.snapshot.query.limit) + 1;
                self.snapshot.row_start = Some(start);
                self.snapshot.key_column = page.key;
                self.snapshot.key_columns = page.grid_keys().to_vec();
                self.snapshot.can_insert = page.grid_insertable();
                self.snapshot.can_delete = page.grid_deletable();
                self.snapshot.has_next = page.grid_next.is_some() && self.snapshot.page < u32::MAX;
                let end = u64::from(start) + page.rows.len() as u64;
                if self
                    .snapshot
                    .row_count
                    .as_deref()
                    .and_then(|value| value.parse::<u64>().ok())
                    .is_some_and(|count| {
                        end > count
                            || (end == count && self.snapshot.has_next)
                            || (end < count
                                && !self.snapshot.has_next
                                && !self.snapshot.key_columns.is_empty())
                    })
                {
                    self.snapshot.row_count = None;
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
                self.snapshot.read_only_reason = Some(error.message.clone());
                self.snapshot.read_error = Some(error);
            }
        }
        self.snapshot.has_previous = self.starts.len() > 1
            || (start > 0
                && start as usize <= TABLE_GRID_SEEK_LIMIT
                && !self.snapshot.key_columns.is_empty());
        Ok(())
    }
}
