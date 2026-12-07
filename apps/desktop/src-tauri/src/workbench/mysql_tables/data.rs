use super::*;
use datastratum_core::{MysqlTableField, MysqlTableOutcome, OperationState, TableQuery};
use datastratum_mysql::{
    TableGridBatch, TableGridCursor, TableGridEvidence, TablePage, TableReview,
};

pub(super) struct Data {
    pub snapshot: Snapshot,
    pub client: Option<MysqlConnection>,
    pub audit: ReadActivity,
    pub page: Option<TablePage>,
    pub review: Option<TableReview>,
    pub batch: Option<TableGridBatch>,
    pub evidence: Option<TableGridEvidence>,
    // Store starting keys only. The active page owns the only browsable row images.
    starts: Vec<Option<TableGridCursor>>,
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
            starts: vec![None],
            snapshot: Snapshot {
                source,
                data_id: id.to_string(),
                object_name: obj.name.clone(),
                version: 0,
                columns: vec![],
                rows: vec![],
                page: 1,
                has_next: false,
                has_previous: false,
                key_column: None,
                key_columns: vec![],
                can_insert: false,
                can_delete: false,
                query: TableQuery {
                    limit: 25,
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
        self.read_query(obj, direction, None).await
    }
    pub async fn read_query(
        &mut self,
        obj: &CatalogObject,
        direction: Direction,
        query: Option<TableQuery>,
    ) -> Result<()> {
        if self.uncertain() {
            return Err(invalid(
                "Use a fresh session to verify the uncertain commit.",
            ));
        }
        let cursor = if query.is_some() {
            None
        } else {
            match direction {
                Direction::Refresh => self.starts.last().cloned().unwrap_or(None),
                Direction::Next => {
                    if self.snapshot.page == u32::MAX {
                        return Err(invalid("The table page navigation limit was reached."));
                    }
                    Some(
                        self.page
                            .as_ref()
                            .and_then(|p| p.grid_next.clone())
                            .ok_or_else(|| invalid("There is no next page."))?,
                    )
                }
                Direction::Previous if self.starts.len() > 1 => {
                    self.starts[self.starts.len() - 2].clone()
                }
                Direction::Previous => return Err(invalid("There is no previous page.")),
            }
        };
        let requested = query.as_ref().unwrap_or(&self.snapshot.query);
        let client = self.client.as_mut().ok_or_else(closed)?;
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let read = client
            .table_grid_page(obj, requested, cursor.as_ref())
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
        if let Err(error) = &read
            && query.is_some()
            && error.kind == Kind::Read
        {
            return Err(error.clone());
        }
        self.snapshot.version += 1;
        match read {
            Ok(page) => {
                if let Some(query) = query {
                    self.starts = vec![None];
                    self.snapshot.query = query;
                    self.snapshot.page = 1;
                } else {
                    match direction {
                        Direction::Next => {
                            if self.starts.len() == 32 {
                                self.starts.remove(0);
                            }
                            self.starts.push(cursor);
                            self.snapshot.page += 1;
                        }
                        Direction::Previous => {
                            self.starts.pop();
                            self.snapshot.page -= 1;
                        }
                        Direction::Refresh => {}
                    }
                }
                self.snapshot.key_column = page.key;
                self.snapshot.key_columns = page.grid_keys().to_vec();
                self.snapshot.can_insert = page.grid_insertable();
                self.snapshot.can_delete = page.grid_deletable();
                self.snapshot.has_next = page.grid_next.is_some() && self.snapshot.page < u32::MAX;
                self.snapshot.read_only_reason = page.read_only.clone();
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
            Err(error) => {
                self.page = None;
                self.snapshot.rows.clear();
                self.snapshot.has_next = false;
                self.snapshot.read_only_reason = Some(error.message.clone());
                self.snapshot.read_error = Some(error);
            }
        }
        self.snapshot.has_previous = self.starts.len() > 1;
        Ok(())
    }
}
