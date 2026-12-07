use super::*;
use datastratum_core::{
    TableApplyReceipt, TableChangeReview, TableEditAction, TableEditRequest, TableObservation,
    TableStagedChange, TableVerification,
};
use driver::Value;
use driver::data::write::{Applied, Change, Plan};

impl Tab {
    pub(super) async fn edit(
        &mut self,
        profiles: &Profiles,
        command: DuckdbDataCommand,
    ) -> Result<()> {
        let Reader::Writable(writer, table) = self.client.clone() else {
            return Err(error(Kind::Permission, "This source was opened read-only."));
        };
        let state = self
            .view
            .batch_receipt
            .as_ref()
            .map(|receipt| receipt.state);
        let unknown = state == Some(TableApplyState::CommitUnknown);
        match command {
            DuckdbDataCommand::Apply { review_id } => {
                if self
                    .view
                    .batch_receipt
                    .as_ref()
                    .is_some_and(|receipt| receipt.review_id == review_id)
                {
                    return Ok(());
                }
                if unknown {
                    return Err(stale());
                }
                self.apply(writer, review_id).await
            }
            DuckdbDataCommand::Verify { review_id } if unknown => {
                self.verify(profiles, writer, review_id).await
            }
            DuckdbDataCommand::Stage { version, changes } if self.can_stage(version) => {
                self.stage(writer, table, changes).await
            }
            DuckdbDataCommand::Review { version } if self.can_stage(version) => {
                self.review(writer, table).await
            }
            DuckdbDataCommand::Discard { version, change_id }
                if self.view.version == version && !unknown =>
            {
                if let Some(change_id) = change_id {
                    let old_len = self.view.batch.changes.len();
                    self.view
                        .batch
                        .changes
                        .retain(|change| change.id != change_id);
                    if self.view.batch.changes.len() == old_len {
                        return Err(stale());
                    }
                } else {
                    self.view.batch.changes.clear();
                }
                self.invalidate_review();
                if state == Some(TableApplyState::Conflict) {
                    self.page(Direction::Refresh, None).await?;
                }
                Ok(())
            }
            _ => Err(stale()),
        }
    }

    fn can_stage(&self, version: u32) -> bool {
        self.view.can_write
            && self.view.version == version
            && self.baseline.is_some()
            && self.view.batch_receipt.as_ref().is_none_or(|r| {
                !matches!(
                    r.state,
                    TableApplyState::Conflict | TableApplyState::CommitUnknown
                )
            })
    }

    fn invalidate_review(&mut self) {
        self.view.version += 1;
        self.view.batch.version += 1;
        self.view.batch_review = None;
        self.view.batch_receipt = None;
        self.view.batch_verification = None;
        self.plan = None;
    }

    async fn stage(
        &mut self,
        writer: Writer,
        table: DiagramObjectRef,
        requests: Vec<TableEditRequest>,
    ) -> Result<()> {
        if requests.is_empty() || requests.len() > 32 {
            return Err(stale());
        }
        let mut changes = self.view.batch.changes.clone();
        for request in requests {
            let (action, id, row_id, mut fields) = match request {
                TableEditRequest::Insert {
                    change_id,
                    fields,
                    default_values: false,
                } => {
                    Uuid::parse_str(&change_id).map_err(|_| stale())?;
                    (TableEditAction::Insert, change_id, None, fields)
                }
                TableEditRequest::Insert {
                    default_values: true,
                    ..
                } => {
                    return Err(error(
                        Kind::Invalid,
                        "Supply every member of the declared primary key for a reviewed DuckDB insert.",
                    ));
                }
                TableEditRequest::Update { row_id, fields } => (
                    TableEditAction::Update,
                    Uuid::new_v4().to_string(),
                    Some(row_id),
                    fields,
                ),
                TableEditRequest::Delete { row_id } => (
                    TableEditAction::Delete,
                    Uuid::new_v4().to_string(),
                    Some(row_id),
                    vec![],
                ),
            };
            let original = row_id
                .map(|id| {
                    self.view
                        .row_ids
                        .iter()
                        .position(|row| *row == id)
                        .and_then(|i| self.view.rows.get(i))
                        .cloned()
                        .ok_or_else(stale)
                })
                .transpose()?;
            let existing = original.as_ref().and_then(|row| {
                changes.iter().position(|c| {
                    c.original.as_ref().is_some_and(|before| {
                        self.view
                            .key_columns
                            .iter()
                            .all(|&i| before[i as usize] == row[i as usize])
                    })
                })
            });
            for field in &fields {
                let col = self
                    .view
                    .columns
                    .iter()
                    .find(|col| col.number == field.column)
                    .ok_or_else(stale)?;
                if (action == TableEditAction::Insert && !col.insertable)
                    || (action == TableEditAction::Update && !col.updatable)
                    || (field.value.is_none() && !col.nullable)
                {
                    return Err(stale());
                }
            }
            if action == TableEditAction::Insert
                && self
                    .view
                    .key_columns
                    .iter()
                    .any(|key| !fields.iter().any(|f| f.column == *key && f.value.is_some()))
            {
                return Err(error(
                    Kind::Invalid,
                    "Supply every member of the declared primary key for a reviewed DuckDB insert.",
                ));
            }
            let id = if let Some(i) = existing {
                let capture = changes.remove(i);
                if capture.original != original
                    || (capture.action == TableEditAction::Delete
                        && action == TableEditAction::Update)
                {
                    return Err(error(
                        Kind::Stale,
                        "Discard the earlier capture before staging a different change for this row.",
                    ));
                }
                if action == TableEditAction::Update {
                    let mut merged = capture.fields;
                    for field in fields {
                        if let Some(index) =
                            merged.iter().position(|old| old.column == field.column)
                        {
                            merged[index] = field;
                        } else {
                            merged.push(field);
                        }
                    }
                    fields = merged;
                }
                capture.id
            } else {
                id
            };
            if changes.iter().any(|change| change.id == id) || changes.len() >= 32 {
                return Err(error(
                    Kind::Limit,
                    "The staged batch can hold up to 32 distinct changes.",
                ));
            }
            changes.push(TableStagedChange {
                id,
                action,
                fields,
                original,
                default_values: false,
            });
        }
        self.create_plan(writer, table, &changes).await?;
        self.invalidate_review();
        self.view.batch.changes = changes;
        Ok(())
    }

    async fn create_plan(
        &self,
        writer: Writer,
        table: DiagramObjectRef,
        changes: &[TableStagedChange],
    ) -> Result<(Plan, Vec<datastratum_core::TableReviewStatement>)> {
        let changes = changes
            .iter()
            .map(|change| Change {
                id: change.id.clone(),
                action: change.action,
                fields: change.fields.clone(),
                original: change.original.clone(),
            })
            .collect::<Vec<_>>();
        let baseline = self.baseline.clone().ok_or_else(stale)?;
        tokio::task::spawn_blocking(move || {
            let native_session = writer.selection.open().map_err(native)?;
            let (plan, statements) = native_session
                .review_grid_relation(&table.schema, &table.name, &changes)
                .map_err(|source| {
                    let mut error = native(source);
                    if error.kind == Kind::Invalid {
                        error.message =
                            "One or more values do not fit the selected columns’ native types."
                                .into();
                    }
                    error
                })?;
            if plan.definition != baseline {
                return Err(error(
                    Kind::Stale,
                    "The table definition changed. Reopen Table Data.",
                ));
            }
            Ok((plan, statements))
        })
        .await
        .map_err(|_| worker())?
    }

    async fn review(&mut self, writer: Writer, table: DiagramObjectRef) -> Result<()> {
        if self.view.batch_review.is_some() {
            return Ok(());
        }
        let (plan, statements) = self
            .create_plan(writer, table, &self.view.batch.changes)
            .await?;
        self.plan = Some(plan);
        self.view.batch_review = Some(TableChangeReview {
            id: Uuid::new_v4().to_string(),
            version: self.view.batch.version,
            tab_id: self.view.data_id.clone(),
            statements,
        });
        self.view.batch_receipt = None;
        self.view.version += 1;
        Ok(())
    }

    async fn apply(&mut self, writer: Writer, review_id: String) -> Result<()> {
        if self
            .view
            .batch_review
            .as_ref()
            .is_none_or(|r| r.id != review_id)
        {
            return Err(stale());
        }
        let plan = self.plan.clone().ok_or_else(stale)?;
        let id = Uuid::parse_str(&review_id).map_err(|_| stale())?;
        let count = plan.changes.len();
        self.activity
            .begin_table_apply(id)
            .await
            .map_err(|_| journal_error())?;
        let response = tokio::task::spawn_blocking(move || writer.apply(plan)).await;
        let mut receipt = TableApplyReceipt {
            review_id,
            state: TableApplyState::Rejected,
            affected_rows: vec![],
            change_id: None,
            sqlstate: None,
            message: None,
            current_row: None,
            current_read: false,
            current_version: None,
            original_version: None,
            matched_rows: None,
            audit_recorded: false,
        };
        let operation = match response {
            Ok(Ok(Applied::Committed)) => {
                receipt.state = TableApplyState::Committed;
                receipt.message = Some("DuckDB committed the reviewed transaction.".into());
                receipt.affected_rows = vec!["1".into(); count];
                OperationState::Completed
            }
            Ok(Ok(Applied::Conflict { index, current })) => {
                receipt.state = TableApplyState::Conflict;
                receipt.change_id = self.view.batch.changes.get(index).map(|c| c.id.clone());
                receipt.current_row = current;
                receipt.current_read = true;
                receipt.message = Some(
                    "A captured key or row changed. DuckDB rolled back the transaction.".into(),
                );
                OperationState::Failed
            }
            Ok(Ok(Applied::RolledBack {
                native_type,
                message,
            })) => {
                receipt.state = TableApplyState::RolledBack;
                receipt.sqlstate = native_type;
                receipt.message = Some(format!("{message} DuckDB confirmed rollback."));
                OperationState::Failed
            }
            Ok(Ok(Applied::Unknown {
                native_type,
                message,
            })) => {
                receipt.state = TableApplyState::CommitUnknown;
                receipt.sqlstate = native_type;
                receipt.message = Some(message);
                OperationState::OutcomeUnknown
            }
            Ok(Err(error)) => {
                receipt.sqlstate = error.native_type;
                receipt.message = Some(if error.kind == Kind::Busy {
                    "The database is locked. Close other DuckDB readers or writers and review these changes again.".into()
                } else {
                    error.message
                });
                OperationState::Failed
            }
            Err(_) => {
                receipt.state = TableApplyState::CommitUnknown;
                receipt.message = Some("The write worker did not confirm the transaction.".into());
                OperationState::OutcomeUnknown
            }
        };
        let affected = match operation {
            OperationState::Completed => Some(count as u64),
            OperationState::Failed => Some(0),
            _ => None,
        };
        receipt.audit_recorded = self
            .activity
            .finish_counted(operation, affected)
            .await
            .is_ok();
        if !receipt.audit_recorded {
            receipt
                .message
                .get_or_insert_default()
                .push_str(" The activity journal did not confirm recording this receipt.");
        }
        let state = receipt.state;
        self.view.batch_receipt = Some(receipt);
        self.view.version += 1;
        if state == TableApplyState::CommitUnknown {
            self.view.rows.clear();
            self.view.row_ids.clear();
            self.view.has_next = false;
            self.view.has_previous = false;
        } else {
            self.view.batch_review = None;
            self.plan = None;
            if state == TableApplyState::Committed {
                self.invalidate_after_commit();
                if self.page(Direction::Refresh, None).await.is_err() {
                    self.view.rows.clear();
                    self.view.row_ids.clear();
                    self.view.has_next = false;
                    self.view.has_previous = false;
                }
            }
        }
        Ok(())
    }

    fn invalidate_after_commit(&mut self) {
        self.view.batch.changes.clear();
        self.view.batch.version += 1;
    }

    async fn verify(
        &mut self,
        profiles: &Profiles,
        writer: Writer,
        review_id: String,
    ) -> Result<()> {
        if self
            .view
            .batch_receipt
            .as_ref()
            .is_none_or(|r| r.review_id != review_id)
        {
            return Err(stale());
        }
        let plan = self.plan.clone().ok_or_else(stale)?;
        let journal = journal(profiles.directory())
            .await
            .map_err(|_| journal_error())?;
        let mut activity = ReadActivity::open(journal, self.connection, 1)
            .await
            .map_err(|_| journal_error())?;
        let session_id = activity.session_id().to_string();
        activity
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let result = tokio::task::spawn_blocking(move || writer.verify(plan))
            .await
            .map_err(|_| worker())
            .and_then(|result| result);
        let state = if result.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        let ended = activity.finish(state).await;
        let closed = activity.close().await;
        ended.and(closed).map_err(|_| journal_error())?;
        let observed: Option<Vec<Option<Vec<Value>>>> = result.ok();
        self.view.batch_verification = Some(TableVerification {
            review_id,
            session_id,
            observations: self
                .view
                .batch
                .changes
                .iter()
                .enumerate()
                .map(|(i, change)| TableObservation {
                    change_id: change.id.clone(),
                    key_description: "Declared primary key".into(),
                    checked: observed.is_some(),
                    current: observed
                        .as_ref()
                        .and_then(|rows| rows.get(i))
                        .cloned()
                        .flatten(),
                })
                .collect(),
        });
        self.view.version += 1;
        Ok(())
    }
}
