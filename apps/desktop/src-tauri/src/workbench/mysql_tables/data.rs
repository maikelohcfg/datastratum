use super::*;
use datastratum_core::{MysqlTableField, MysqlTableOutcome, OperationState, Value};
use datastratum_mysql::{TablePage, TableReview};

pub(super) struct Data {
    pub snapshot: Snapshot,
    pub client: Option<MysqlConnection>,
    pub audit: ReadActivity,
    pub page: Option<TablePage>,
    pub review: Option<TableReview>,
    // Store starting keys only. The active page owns the only browsable row images.
    starts: Vec<Option<Value>>,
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
        if self.uncertain() {
            return Err(invalid(
                "Use a fresh session to verify the uncertain commit.",
            ));
        }
        let cursor = match direction {
            Direction::Refresh => self.starts.last().cloned().unwrap_or(None),
            Direction::Next => {
                if self.starts.len() >= 4096 {
                    return Err(invalid("The table page navigation limit was reached."));
                }
                Some(
                    self.page
                        .as_ref()
                        .and_then(|p| p.next.clone())
                        .ok_or_else(|| invalid("There is no next page."))?,
                )
            }
            Direction::Previous if self.starts.len() > 1 => {
                self.starts[self.starts.len() - 2].clone()
            }
            Direction::Previous => return Err(invalid("There is no previous page.")),
        };
        let client = self.client.as_mut().ok_or_else(closed)?;
        self.audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let read = client
            .table_page(obj, cursor.as_ref())
            .await
            .map_err(diagnostic);
        let read = read.and_then(|page| {
            if self.review.as_ref().is_some_and(|review| !page.matches_review(review)) {
                Err(error(Kind::Gone,"The table definition changed. Discard the captured edit and refresh the table."))
            } else { Ok(page) }
        });
        let state = if read.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let journal = self.audit.finish(state).await;
        self.snapshot.version += 1;
        let read = read.and_then(|page| journal.map(|_| page).map_err(|_| journal_error()));
        match read {
            Ok(page) => {
                match direction {
                    Direction::Next => self.starts.push(cursor),
                    Direction::Previous => {
                        self.starts.pop();
                    }
                    Direction::Refresh => {}
                }
                self.snapshot.key_column = page.key;
                self.snapshot.has_next = page.next.is_some() && self.starts.len() < 4096;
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
        self.snapshot.page = self.starts.len() as u32;
        Ok(())
    }
}
