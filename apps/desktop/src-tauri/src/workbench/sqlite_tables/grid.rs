use super::*;
use datastratum_core::{
    SqliteGridCommand, TableApplyReceipt, TableApplyState, TableChangeReview, TableEditAction,
    TableEditRequest, TableObservation, TableStagedChange, TableVerification,
};
use table::BatchApply;

impl Data {
    fn blocked_batch(&self) -> bool {
        self.uncertain()
            || self.snapshot.draft.is_some()
            || self
                .snapshot
                .batch_receipt
                .as_ref()
                .is_some_and(|r| r.state == TableApplyState::Conflict)
    }

    fn reset_batch_review(&mut self) {
        self.snapshot.batch_review = None;
        self.snapshot.batch_receipt = None;
        self.snapshot.batch_verification = None;
        self.snapshot.version += 1;
        self.snapshot.batch.version += 1;
    }

    pub(super) async fn stage_batch(&mut self, requests: Vec<TableEditRequest>) -> Result<()> {
        if self.blocked_batch() || requests.is_empty() || requests.len() > 32 {
            return Err(stale());
        }
        self.current().await?;
        let page = self.page.as_ref().ok_or_else(stale)?;
        let mut changes = self.snapshot.batch.changes.clone();
        let mut native_changes = self.batch_changes.clone();
        for request in requests {
            let (action, row_id, change_id, mut fields, default_values) = match request {
                TableEditRequest::Insert {
                    change_id,
                    fields,
                    default_values,
                } => {
                    id(&change_id)?;
                    if default_values != fields.is_empty() {
                        return Err(stale());
                    }
                    (
                        TableEditAction::Insert,
                        None,
                        change_id,
                        fields,
                        default_values,
                    )
                }
                TableEditRequest::Update { row_id, fields } => (
                    TableEditAction::Update,
                    Some(row_id),
                    Uuid::new_v4().to_string(),
                    fields,
                    false,
                ),
                TableEditRequest::Delete { row_id } => (
                    TableEditAction::Delete,
                    Some(row_id),
                    Uuid::new_v4().to_string(),
                    vec![],
                    false,
                ),
            };
            let row = row_id
                .map(|row_id| {
                    self.snapshot
                        .rows
                        .iter()
                        .position(|row| row.row_id == row_id)
                        .ok_or_else(stale)
                })
                .transpose()?;
            let mut captured = page.change(row, action, &fields).map_err(native)?;
            let existing = native_changes
                .iter()
                .position(|c| c.same_identity(&captured));
            if let Some(index) = existing {
                let old = &changes[index];
                if captured.original() != old.original.as_deref()
                    || old.action == TableEditAction::Insert
                    || (old.action == TableEditAction::Delete && action == TableEditAction::Update)
                {
                    return Err(error(
                        Kind::Stale,
                        "Discard the existing change for this row before staging a different capture.",
                    ));
                }
                if action == TableEditAction::Update {
                    let mut merged = old.fields.clone();
                    for field in fields {
                        if let Some(i) = merged.iter().position(|v| v.column == field.column) {
                            merged[i] = field;
                        } else {
                            merged.push(field);
                        }
                    }
                    fields = merged;
                    captured = page.change(row, action, &fields).map_err(native)?;
                }
                changes[index] = TableStagedChange {
                    id: old.id.clone(),
                    action,
                    fields,
                    original: captured.original().map(<[_]>::to_vec),
                    default_values,
                };
                native_changes[index] = captured;
            } else {
                if changes.len() >= 32 || changes.iter().any(|c| c.id == change_id) {
                    return Err(error(
                        Kind::Limit,
                        "The staged batch can hold up to 32 distinct changes.",
                    ));
                }
                changes.push(TableStagedChange {
                    id: change_id,
                    action,
                    fields,
                    original: captured.original().map(<[_]>::to_vec),
                    default_values,
                });
                native_changes.push(captured);
            }
        }
        let bytes = serde_json::to_vec(&changes)
            .map_err(|_| worker_error())?
            .len();
        if bytes > 384 * 1024 {
            return Err(error(
                Kind::Limit,
                "The captured values exceed the staged batch limit.",
            ));
        }
        self.reset_batch_review();
        self.snapshot.batch.changes = changes;
        self.batch_changes = native_changes;
        Ok(())
    }

    async fn prepare_batch(&mut self) -> Result<()> {
        if self.blocked_batch() || self.batch_changes.is_empty() {
            return Err(stale());
        }
        self.current().await?;
        if self.snapshot.batch_review.is_none() {
            let statements = self
                .batch_changes
                .iter()
                .zip(&self.snapshot.batch.changes)
                .map(|(change, staged)| change.statement(staged.id.clone()))
                .collect();
            self.snapshot.batch_review = Some(TableChangeReview {
                id: Uuid::new_v4().to_string(),
                version: self.snapshot.batch.version,
                tab_id: self.snapshot.data_id.clone(),
                statements,
            });
            self.snapshot.batch_receipt = None;
            self.snapshot.version += 1;
        }
        Ok(())
    }

    async fn discard_batch(&mut self, change_id: Option<String>) -> Result<()> {
        if self.uncertain() {
            return Err(stale());
        }
        let conflict = self
            .snapshot
            .batch_receipt
            .as_ref()
            .is_some_and(|r| r.state == TableApplyState::Conflict);
        if let Some(change_id) = change_id {
            let position = self
                .snapshot
                .batch
                .changes
                .iter()
                .position(|c| c.id == change_id)
                .ok_or_else(stale)?;
            self.snapshot.batch.changes.remove(position);
            self.batch_changes.remove(position);
        } else {
            self.snapshot.batch.changes.clear();
            self.batch_changes.clear();
        }
        self.reset_batch_review();
        if conflict {
            self.read(Direction::Refresh).await?;
        }
        Ok(())
    }

    async fn apply_batch(&mut self, tab: &Tab, review_id: Uuid) -> Result<()> {
        if self
            .snapshot
            .batch_receipt
            .as_ref()
            .is_some_and(|r| r.review_id == review_id.to_string())
        {
            return Ok(());
        }
        if self.blocked_batch()
            || self
                .snapshot
                .batch_review
                .as_ref()
                .is_none_or(|r| r.id != review_id.to_string())
        {
            return Err(stale());
        }
        self.audit
            .begin_table_apply(review_id)
            .await
            .map_err(|_| journal_error())?;
        if let Err(error) = tab.active() {
            let _ = self.audit.finish(OperationState::Cancelled).await;
            return Err(error);
        }
        let changes = self.batch_changes.clone();
        let count = changes.len();
        let client = self.client.clone();
        #[cfg(test)]
        let lose_commit = tab.lose_commit.swap(false, Ordering::AcqRel);
        let response = tokio::task::spawn_blocking(move || {
            let mut held = client.lock().ok()?;
            let result = held.as_mut()?.apply_batch(&changes);
            #[cfg(test)]
            if lose_commit && matches!(result, Ok(BatchApply::Committed)) {
                return None;
            }
            Some(result)
        })
        .await
        .ok()
        .flatten();
        let mut receipt = TableApplyReceipt {
            review_id: review_id.to_string(),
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
            Some(Ok(BatchApply::Committed)) => {
                receipt.state = TableApplyState::Committed;
                receipt.affected_rows = vec!["1".into(); count];
                receipt.message = Some("SQLite committed the reviewed transaction.".into());
                OperationState::Completed
            }
            Some(Ok(BatchApply::Conflict(index, current))) => {
                receipt.state = TableApplyState::Conflict;
                receipt.change_id = Some(self.snapshot.batch.changes[index].id.clone());
                receipt.current_row = current;
                receipt.current_read = true;
                receipt.message = Some(
                    "A captured key or row changed. SQLite rolled back the transaction.".into(),
                );
                OperationState::Failed
            }
            Some(Ok(BatchApply::RolledBack(e))) | Some(Err(e)) => {
                let error = native(e);
                receipt.state = TableApplyState::RolledBack;
                receipt.sqlstate = error.code.map(|c| c.to_string());
                receipt.message = Some(format!("{} SQLite applied no changes.", error.message));
                if matches!(error.kind, Kind::Changed | Kind::Closed) {
                    self.withdraw(error);
                }
                OperationState::Failed
            }
            Some(Ok(BatchApply::Unknown(e, keys))) => {
                self.applied_keys = keys;
                receipt.state = TableApplyState::CommitUnknown;
                receipt.sqlstate = e.code.map(|c| c.to_string());
                receipt.message = Some(format!(
                    "{e} Verify the affected keys in a fresh read-only session."
                ));
                OperationState::OutcomeUnknown
            }
            None => {
                receipt.state = TableApplyState::CommitUnknown;
                receipt.message = Some("The worker did not confirm the transaction. Verify the affected keys in a fresh read-only session.".into());
                OperationState::OutcomeUnknown
            }
        };
        let affected = match operation {
            OperationState::Completed => Some(count as u64),
            OperationState::Failed => Some(0),
            _ => None,
        };
        receipt.audit_recorded = self.audit.finish_counted(operation, affected).await.is_ok();
        if !receipt.audit_recorded {
            receipt
                .message
                .get_or_insert_default()
                .push_str(" The activity journal did not confirm recording this receipt.");
        }
        self.snapshot.batch_receipt = Some(receipt.clone());
        self.snapshot.version += 1;
        match receipt.state {
            TableApplyState::Committed => {
                self.batch_changes.clear();
                self.snapshot.batch.changes.clear();
                self.snapshot.batch.version += 1;
                self.snapshot.batch_review = None;
                if let Err(error) = self.read(Direction::Refresh).await {
                    self.withdraw(error);
                }
            }
            TableApplyState::CommitUnknown => {
                self.page = None;
                self.snapshot.rows.clear();
                self.snapshot.has_next = false;
                self.snapshot.has_previous = false;
                let _ = self.close().await;
            }
            _ => {
                self.snapshot.batch_review = None;
            }
        }
        Ok(())
    }

    async fn verify_batch(
        &mut self,
        profiles: &Profiles,
        file: File,
        review_id: Uuid,
    ) -> Result<()> {
        if self.snapshot.batch_receipt.as_ref().is_none_or(|r| {
            r.state != TableApplyState::CommitUnknown || r.review_id != review_id.to_string()
        }) {
            return Err(stale());
        }
        let activity = journal(profiles.directory())
            .await
            .map_err(|_| journal_error())?;
        let mut audit = ReadActivity::open(activity, self.selection, 1)
            .await
            .map_err(|_| journal_error())?;
        let session_id = audit.session_id().to_string();
        audit
            .begin(Action::TableBrowse)
            .await
            .map_err(|_| journal_error())?;
        let changes = self.batch_changes.clone();
        let keys = self.applied_keys.clone();
        let observations = tokio::task::spawn_blocking(move || {
            let file = file.lock().map_err(|_| closed())?;
            file.verify_changes(&changes, &keys).map_err(native)
        })
        .await
        .map_err(|_| worker_error());
        let completed = observations.as_ref().is_ok_and(Result::is_ok);
        let logged = audit
            .finish(if completed {
                OperationState::Completed
            } else {
                OperationState::Failed
            })
            .await;
        let closed = audit.close().await;
        logged.and(closed).map_err(|_| journal_error())?;
        let observations = observations
            .ok()
            .and_then(Result::ok)
            .unwrap_or_else(|| vec![None; self.snapshot.batch.changes.len()]);
        self.snapshot.batch_verification = Some(TableVerification {
            review_id: review_id.to_string(),
            session_id,
            observations: self
                .snapshot
                .batch
                .changes
                .iter()
                .zip(observations)
                .map(|(c, row)| TableObservation {
                    change_id: c.id.clone(),
                    key_description: "Declared primary key".into(),
                    checked: row.is_some(),
                    current: row.flatten(),
                })
                .collect(),
        });
        self.snapshot.version += 1;
        Ok(())
    }
}

#[tauri::command]
pub(crate) async fn sqlite_table_grid(
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: tauri::State<'_, Profiles>,
    session_id: String,
    data_id: String,
    version: u32,
    command: SqliteGridCommand,
    read_token: Option<String>,
) -> Result<Snapshot> {
    let tab = if matches!(command, SqliteGridCommand::Verify { .. }) {
        workbench.sqlite_verifier(&session_id, &data_id).await?
    } else {
        workbench.sqlite_data(&session_id, &data_id).await?
    };
    let profiles = profiles.inner().clone();
    tokio::spawn(async move {
        let mut data = tab.data.lock().await;
        tab.active()?;
        match command {
            SqliteGridCommand::Apply { review_id } => {
                data.apply_batch(&tab, id(&review_id)?).await?
            }
            SqliteGridCommand::Verify { review_id } => {
                let file = tab.file.upgrade().ok_or_else(closed)?;
                data.verify_batch(&profiles, file, id(&review_id)?).await?;
            }
            command => {
                data.check(version)?;
                match command {
                    SqliteGridCommand::Query { query } => {
                        let cancel = tab.cancellable(read_token.as_deref(), version)?;
                        let result = data
                            .read_query(Direction::Refresh, Some(query), cancel)
                            .await;
                        tab.settle(read_token.as_deref());
                        result?;
                    }
                    SqliteGridCommand::Columns { columns, query } => {
                        let cancel = tab.cancellable(read_token.as_deref(), version)?;
                        let result = data.read_columns(query, columns, cancel).await;
                        tab.settle(read_token.as_deref());
                        result?;
                    }
                    SqliteGridCommand::Stage { changes } => data.stage_batch(changes).await?,
                    SqliteGridCommand::Review => data.prepare_batch().await?,
                    SqliteGridCommand::Discard { change_id } => {
                        data.discard_batch(change_id).await?
                    }
                    _ => unreachable!(),
                }
            }
        }
        Ok(data.snapshot.clone())
    })
    .await
    .map_err(|_| worker_error())?
}
