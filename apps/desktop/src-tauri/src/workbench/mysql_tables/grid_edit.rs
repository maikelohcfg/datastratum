use super::*;
use datastratum_core::{
    MysqlGridBatch, MysqlGridEdit, MysqlTableObservation as Observation,
    MysqlTableOutcome as Outcome, MysqlTableReceipt as Receipt, OperationState,
};
use datastratum_mysql::{TableGridApply, TableGridBatch};

impl Data {
    fn publish_batch(&mut self, batch: TableGridBatch) {
        self.snapshot.receipt = None;
        self.snapshot.batch = (!batch.is_empty()).then(|| MysqlGridBatch {
            review_id: None,
            changes: batch.view(false),
        });
        self.batch = (!batch.is_empty()).then_some(batch);
        self.snapshot.version += 1;
    }

    pub(super) fn review_batch(&mut self) -> Result<()> {
        let batch = self
            .batch
            .as_ref()
            .ok_or_else(|| invalid("No changes are staged."))?;
        let view = self
            .snapshot
            .batch
            .as_mut()
            .ok_or_else(|| invalid("No changes are staged."))?;
        if view.review_id.is_none() {
            view.review_id = Some(Uuid::new_v4().to_string());
            view.changes = batch.view(true);
            self.snapshot.version += 1;
        }
        Ok(())
    }

    fn require_batch(&self, review: Uuid) -> Result<&TableGridBatch> {
        if self
            .snapshot
            .batch
            .as_ref()
            .and_then(|batch| batch.review_id.as_deref())
            .and_then(|id| Uuid::parse_str(id).ok())
            != Some(review)
        {
            return Err(invalid("This review is no longer current."));
        }
        self.batch
            .as_ref()
            .ok_or_else(|| invalid("No changes are staged."))
    }

    pub(super) async fn apply_batch(&mut self, tab: &Tab, id: Uuid) -> Result<()> {
        let batch = self.require_batch(id)?.clone();
        let client = self.client.as_mut().ok_or_else(closed)?;
        self.audit
            .begin_table_apply(id)
            .await
            .map_err(|_| journal_error())?;
        let mut receipt = Receipt {
            state: Outcome::Failed,
            review_id: id.to_string(),
            message: String::new(),
            code: None,
            sqlstate: None,
            current: None,
            observed: false,
            verification: None,
            verification_session: None,
            affected_rows: None,
            change_id: None,
            observations: vec![],
        };
        let state = match client
            .table_grid_apply(&batch, || async { tab.owner.current().await.is_ok() })
            .await
        {
            Ok(TableGridApply::Committed { affected_rows }) => {
                receipt.state = Outcome::Committed;
                receipt.affected_rows = Some(affected_rows);
                receipt.message = format!(
                    "Saved {affected_rows} {}.",
                    if affected_rows == 1 { "row" } else { "rows" }
                );
                OperationState::Completed
            }
            Ok(TableGridApply::Conflict { id, current }) => {
                receipt.state = Outcome::Conflict;
                receipt.change_id = Some(id.to_string());
                receipt.affected_rows = Some(0);
                receipt.message = "A captured row changed. The transaction rolled back.".into();
                match current {
                    Ok(row) => {
                        receipt.current = row;
                        receipt.observed = true;
                    }
                    Err(error) => {
                        receipt
                            .message
                            .push_str(" The current row could not be read.");
                        receipt.code = error.code;
                        receipt.sqlstate = error.sqlstate;
                    }
                }
                OperationState::Failed
            }
            Ok(TableGridApply::Unknown { error, evidence }) => {
                self.evidence = Some(evidence);
                receipt.state = Outcome::OutcomeUnknown;
                receipt.message =
                    "The commit outcome is unknown. Verify the reviewed rows on a fresh session."
                        .into();
                receipt.code = error.code;
                receipt.sqlstate = error.sqlstate;
                OperationState::OutcomeUnknown
            }
            Err(error) => {
                if error.kind == TableFailure::Denied {
                    receipt.state = Outcome::Denied;
                }
                receipt.message = error.to_string();
                receipt.code = error.code;
                receipt.sqlstate = error.sqlstate;
                OperationState::Failed
            }
        };
        if self
            .audit
            .finish_counted(state, receipt.affected_rows.map(|count| count as u64))
            .await
            .is_err()
        {
            receipt
                .message
                .push_str(" The local journal could not record the terminal outcome.");
        }
        self.snapshot.version += 1;
        self.snapshot.receipt = Some(receipt);
        if state == OperationState::OutcomeUnknown {
            self.page = None;
            self.snapshot.has_next = false;
            self.snapshot.has_previous = false;
            if let Some(client) = self.client.take() {
                let _ = client.close().await;
            }
            let _ = self.audit.close().await;
        } else if state == OperationState::Completed {
            self.snapshot.batch = None;
            self.batch = None;
            if tab.owner.current().await.is_ok()
                && let Err(error) = self.read_page(&tab.object, Direction::Refresh).await
            {
                self.page = None;
                self.snapshot.rows.clear();
                self.snapshot.read_error = Some(error);
            }
        }
        Ok(())
    }

    pub(super) async fn resolve_batch(&mut self, tab: &Tab, action: Resolution) -> Result<()> {
        let mut batch = self
            .batch
            .clone()
            .ok_or_else(|| invalid("No changes are staged."))?;
        match action {
            Resolution::DiscardConflict => {
                let receipt = self
                    .snapshot
                    .receipt
                    .as_ref()
                    .filter(|receipt| receipt.state == Outcome::Conflict)
                    .ok_or_else(|| invalid("No conflict can be discarded."))?;
                let id = uuid(
                    receipt
                        .change_id
                        .as_deref()
                        .ok_or_else(|| invalid("The conflicting row is unavailable."))?,
                )?;
                batch.discard(id, false).map_err(diagnostic)?;
                self.publish_batch(batch);
                self.read_page(&tab.object, Direction::Refresh).await?;
            }
            Resolution::Rebase => {
                let receipt = self
                    .snapshot
                    .receipt
                    .as_ref()
                    .filter(|receipt| receipt.state == Outcome::Conflict && receipt.observed)
                    .ok_or_else(|| invalid("The conflicting row is unavailable."))?;
                let id = uuid(
                    receipt
                        .change_id
                        .as_deref()
                        .ok_or_else(|| invalid("The conflicting row is unavailable."))?,
                )?;
                let row = receipt
                    .current
                    .clone()
                    .ok_or_else(|| invalid("The conflicting row no longer exists."))?;
                batch.rebase(id, row).map_err(diagnostic)?;
                self.publish_batch(batch);
                self.read_page(&tab.object, Direction::Refresh).await?;
            }
            Resolution::Discard if !self.uncertain() => {
                let refresh = self
                    .snapshot
                    .receipt
                    .as_ref()
                    .is_some_and(|receipt| receipt.state == Outcome::Conflict);
                self.snapshot.batch = None;
                self.snapshot.receipt = None;
                self.batch = None;
                self.snapshot.version += 1;
                if refresh {
                    self.read_page(&tab.object, Direction::Refresh).await?;
                }
            }
            Resolution::Resume
                if self.snapshot.receipt.as_ref().is_some_and(|receipt| {
                    matches!(receipt.state, Outcome::Denied | Outcome::Failed)
                }) =>
            {
                self.publish_batch(batch)
            }
            Resolution::Archive if self.uncertain() => {
                let receipt = self.snapshot.receipt.as_mut().expect("uncertain receipt");
                if !receipt.observed {
                    return Err(invalid("Verify the reviewed rows before archiving."));
                }
                receipt.state = Outcome::Archived;
                receipt.message =
                    "The observations were archived. The original commit outcome remains unknown."
                        .into();
                self.snapshot.batch = None;
                self.batch = None;
                self.evidence = None;
                self.snapshot.version += 1;
            }
            _ => {
                return Err(invalid(
                    "This resolution is unavailable for the current receipt.",
                ));
            }
        }
        tab.owner.current().await
    }

    pub(super) async fn verify_batch(&mut self, tab: &Tab, id: Uuid) -> Result<()> {
        let batch = self.require_batch(id)?;
        let evidence = self
            .evidence
            .as_ref()
            .ok_or_else(|| invalid("No uncertain grid batch is available."))?;
        let mut session = None;
        let verified = async {
            let (mut client, mut audit) = tab.owner.connect().await?;
            session = Some(audit.session_id().to_string());
            let read = async {
                tab.owner.current().await?;
                audit
                    .begin(Action::TableBrowse)
                    .await
                    .map_err(|_| journal_error())?;
                let observations = client
                    .table_grid_verify(batch, evidence)
                    .await
                    .map_err(diagnostic);
                let state = if observations.is_ok() {
                    OperationState::Completed
                } else {
                    OperationState::Failed
                };
                let recorded = audit.finish(state).await;
                observations.and_then(|rows| recorded.map(|_| rows).map_err(|_| journal_error()))
            }
            .await;
            let (socket, lease) = tokio::join!(client.close(), audit.close());
            read.and_then(|rows| {
                socket
                    .map_err(|_| invalid("The verification connection did not confirm closure."))?;
                lease.map_err(|_| journal_error())?;
                Ok(rows)
            })
        }
        .await;
        tab.owner.current().await?;
        let receipt = self.snapshot.receipt.as_mut().expect("uncertain receipt");
        receipt.verification_session = session;
        match verified {
            Ok(observations) => {
                receipt.observed = true;
                receipt.verification = observations.first().map(|row| row.state);
                receipt.observations = observations;
                receipt.message = "Fresh-session observations recorded. The original commit outcome remains unknown.".into();
            }
            Err(error) => {
                receipt.observed = false;
                receipt.verification = Some(Observation::Unavailable);
                receipt.observations.clear();
                receipt.message = format!(
                    "Verification unavailable. {} The original commit outcome remains unknown.",
                    error.message
                );
            }
        }
        self.snapshot.version += 1;
        Ok(())
    }
}

#[tauri::command]
pub(crate) async fn mysql_table_grid_stage(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    data_id: String,
    version: u32,
    edit: MysqlGridEdit,
) -> Result<Snapshot> {
    let tab = workbench.mysql_data_tab(&source, &data_id).await?;
    let mut data = tab.data.lock().await;
    tab.owner.current().await?;
    data.check(version)?;
    if data.review.is_some()
        || data
            .snapshot
            .receipt
            .as_ref()
            .is_some_and(|receipt| receipt.state != Outcome::Committed)
    {
        return Err(invalid(
            "Resolve the reviewed change before staging another edit.",
        ));
    }
    let page = data.page.as_ref();
    let need_page = || page.ok_or_else(|| invalid("Read the current row page first."));
    let mut batch = match &data.batch {
        Some(batch) => batch.clone(),
        None => need_page()?.grid_batch().map_err(diagnostic)?,
    };
    match edit {
        MysqlGridEdit::Update { row, field } => batch.update(need_page()?, row, field),
        MysqlGridEdit::Insert { fields } => batch.insert(fields),
        MysqlGridEdit::Delete { rows } => batch.delete(need_page()?, rows),
        MysqlGridEdit::Discard { change_id } => batch.discard(uuid(&change_id)?, false),
        MysqlGridEdit::UndoDelete { change_id } => batch.discard(uuid(&change_id)?, true),
    }
    .map_err(diagnostic)?;
    data.publish_batch(batch);
    Ok(data.snapshot.clone())
}
