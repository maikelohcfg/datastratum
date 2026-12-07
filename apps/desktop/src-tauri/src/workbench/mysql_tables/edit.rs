use super::*;
use datastratum_core::{
    MysqlTableDraft, MysqlTableObservation as Observation, MysqlTableOutcome as Outcome,
    MysqlTableReceipt as Receipt, OperationState, Value,
};
use datastratum_mysql::{TableApply, TableReview};

impl Data {
    fn stage_review(&mut self, review: TableReview) -> Result<()> {
        let column = review.column();
        self.snapshot.draft = Some(MysqlTableDraft {
            row: review.original().to_owned(),
            column,
            proposed: review.proposed_value().clone(),
            review_id: None,
            sql: None,
            bindings: vec![],
        });
        self.review = Some(review);
        self.snapshot.receipt = None;
        self.snapshot.version += 1;
        Ok(())
    }

    fn require_review(&self, id: Uuid) -> Result<&TableReview> {
        if self
            .snapshot
            .draft
            .as_ref()
            .and_then(|d| d.review_id.as_deref())
            .and_then(|r| Uuid::parse_str(r).ok())
            != Some(id)
        {
            return Err(invalid("This review is no longer current."));
        }
        self.review
            .as_ref()
            .ok_or_else(|| invalid("No change is staged."))
    }

    async fn apply(&mut self, tab: &Tab, id: Uuid) -> Result<()> {
        tab.owner.current().await?;
        if let Some(receipt) = &self.snapshot.receipt {
            if receipt.review_id == id.to_string() {
                return Ok(());
            }
            return Err(invalid("This review is no longer current."));
        }
        if self.batch.is_some() {
            return self.apply_batch(tab, id).await;
        }
        let review = self.require_review(id)?.clone();
        let client = self.client.as_mut().ok_or_else(closed)?;
        self.audit
            .begin_table_apply(id)
            .await
            .map_err(|_| journal_error())?;
        let applied = client.table_apply(&review, || tab.owner.current_ok()).await;
        let mut receipt = Receipt {
            state: Outcome::Failed,
            review_id: id.to_string(),
            message: String::new(),
            observed: false,
            current: None,
            code: None,
            sqlstate: None,
            verification: None,
            verification_session: None,
            affected_rows: None,
            change_id: None,
            observations: vec![],
        };
        let (state, affected) = match applied {
            Ok(TableApply::Committed) => {
                receipt.state = Outcome::Committed;
                receipt.message = "The server confirmed the commit.".into();
                (OperationState::Completed, Some(1))
            }
            Ok(TableApply::Conflict(current)) => {
                receipt.state = Outcome::Conflict;
                receipt.message = if current.is_some() {
                    "The row changed. The transaction rolled back."
                } else {
                    "The row is no longer visible. The transaction rolled back."
                }
                .into();
                receipt.current = current;
                receipt.observed = true;
                (OperationState::Failed, Some(0))
            }
            Ok(TableApply::ConflictUnreadable(error)) => {
                receipt.state = Outcome::Conflict;
                receipt.message = format!(
                    "The transaction rolled back. The current row could not be read. {error}"
                );
                receipt.code = error.code;
                receipt.sqlstate = error.sqlstate;
                (OperationState::Failed, Some(0))
            }
            Ok(TableApply::Unknown(error)) => {
                receipt.state = Outcome::OutcomeUnknown;
                receipt.message =
                    "The commit outcome is unknown. Verify the row on a fresh session.".into();
                receipt.code = error.code;
                receipt.sqlstate = error.sqlstate;
                (OperationState::OutcomeUnknown, None)
            }
            Err(error) => {
                if error.kind == TableFailure::Denied {
                    receipt.state = Outcome::Denied;
                }
                receipt.message = error.to_string();
                receipt.code = error.code;
                receipt.sqlstate = error.sqlstate;
                (OperationState::Failed, None)
            }
        };
        if self.audit.finish_counted(state, affected).await.is_err() {
            receipt
                .message
                .push_str(" The local journal could not record the terminal outcome.");
        }
        if state == OperationState::Completed && tab.owner.current().await.is_ok() {
            let observed = async {
                self.audit
                    .begin(Action::TableBrowse)
                    .await
                    .map_err(|_| journal_error())?;
                let row = client
                    .table_read_committed(&review)
                    .await
                    .map_err(diagnostic);
                let done = if row.is_ok() {
                    OperationState::Completed
                } else {
                    OperationState::Failed
                };
                let recorded = self.audit.finish(done).await;
                row.and_then(|row| recorded.map(|_| row).map_err(|_| journal_error()))
            }
            .await;
            match observed {
                Ok(row) => {
                    receipt.observed = true;
                    if row.as_deref().and_then(|row| review.observed_value(row))
                        != Some(review.proposed_value())
                    {
                        receipt.message.push_str(" The edited value now differs from the reviewed result or is no longer visible.");
                    }
                    receipt.current = row;
                }
                Err(error) => receipt.message.push_str(&format!(
                    " The committed row could not be reread. {}",
                    error.message
                )),
            }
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
            self.review = None;
            self.snapshot.draft = None;
            if tab.owner.current().await.is_ok()
                && let Err(e) = self.read_page(&tab.object, Direction::Refresh).await
            {
                self.page = None;
                self.snapshot.rows.clear();
                self.snapshot.read_error = Some(e);
            }
        }
        Ok(())
    }
}

impl Owner {
    async fn current_ok(&self) -> bool {
        self.current().await.is_ok()
    }
}

#[tauri::command]
pub(crate) async fn mysql_table_stage(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    data_id: String,
    version: u32,
    row_index: Option<usize>,
    column_index: usize,
    proposed: Value,
) -> Result<Snapshot> {
    let tab = workbench.mysql_data_tab(&source, &data_id).await?;
    let mut data = tab.data.lock().await;
    tab.owner.current().await?;
    data.check(version)?;
    if data.batch.is_some()
        || data.uncertain()
        || data
            .snapshot
            .receipt
            .as_ref()
            .is_some_and(|r| r.state == Outcome::Conflict)
    {
        return Err(invalid("Resolve the existing change before editing."));
    }
    let review = match (data.review.as_ref(), row_index) {
        (Some(old), None) if old.column() == column_index && data.snapshot.receipt.is_none() => {
            old.with_value(&proposed)
        }
        (None, Some(row)) => data
            .page
            .as_ref()
            .ok_or_else(|| invalid("Read the current row page first."))?
            .review_value(row, column_index, &proposed),
        _ => {
            return Err(invalid(
                "Discard the current draft before staging a different cell.",
            ));
        }
    }
    .map_err(diagnostic)?;
    data.stage_review(review)?;
    Ok(data.snapshot.clone())
}
#[tauri::command]
pub(crate) async fn mysql_table_review(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    data_id: String,
    version: u32,
) -> Result<Snapshot> {
    let tab = workbench.mysql_data_tab(&source, &data_id).await?;
    let mut data = tab.data.lock().await;
    tab.owner.current().await?;
    data.check(version)?;
    if data.snapshot.receipt.is_some() {
        return Err(invalid("Resolve the existing receipt first."));
    }
    if data.batch.is_some() {
        data.review_batch()?;
        return Ok(data.snapshot.clone());
    }
    let review = data
        .review
        .as_ref()
        .ok_or_else(|| invalid("No change is staged."))?;
    let sql = review.sql().to_owned();
    let bindings = review.bindings();
    let draft = data
        .snapshot
        .draft
        .as_mut()
        .ok_or_else(|| invalid("No change is staged."))?;
    if draft.review_id.is_none() {
        draft.review_id = Some(Uuid::new_v4().to_string());
        draft.sql = Some(sql);
        draft.bindings = bindings;
        data.snapshot.version += 1;
    }
    Ok(data.snapshot.clone())
}

#[tauri::command]
pub(crate) async fn mysql_table_apply(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    data_id: String,
    review_id: String,
) -> Result<Snapshot> {
    let id = uuid(&review_id)?;
    let tab = workbench.mysql_data_tab(&source, &data_id).await?;
    // The task owns the transaction until the server replies even if the requesting WebView goes away.
    tokio::spawn(async move {
        let mut data = tab.data.lock().await;
        data.apply(&tab, id).await?;
        tab.owner.current().await?;
        Ok(data.snapshot.clone())
    })
    .await
    .map_err(|_| invalid("Check the native receipt for this review."))?
}
#[tauri::command]
pub(crate) async fn mysql_table_resolve(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    data_id: String,
    version: u32,
    action: Resolution,
) -> Result<Snapshot> {
    let tab = workbench.mysql_data_tab(&source, &data_id).await?;
    let mut data = tab.data.lock().await;
    tab.owner.current().await?;
    data.check(version)?;
    if data.batch.is_some() {
        data.resolve_batch(&tab, action).await?;
        return Ok(data.snapshot.clone());
    }
    match action {
        Resolution::Rebase => {
            let current = data
                .snapshot
                .receipt
                .as_ref()
                .filter(|r| r.state == Outcome::Conflict && r.observed)
                .and_then(|r| r.current.clone())
                .ok_or_else(|| invalid("The current edited value is unavailable."))?;
            let review = data
                .review
                .as_ref()
                .ok_or_else(|| invalid("No captured change is available."))?
                .rebase(current)
                .map_err(diagnostic)?;
            // Reuse the observed row only on its own retained page and key.
            if let Some(page) = data.page.as_mut()
                && page.matches_review(&review)
            {
                let key = review.key();
                if let Some(index) = page
                    .rows
                    .iter()
                    .position(|row| row[key] == review.original()[key])
                {
                    let observed = review.original().to_vec();
                    page.rows[index] = observed.clone();
                    data.snapshot.rows[index] = observed;
                }
            }
            data.stage_review(review)?;
        }
        Resolution::Discard if !data.uncertain() => {
            let refresh = data
                .snapshot
                .receipt
                .as_ref()
                .is_some_and(|r| r.state == Outcome::Conflict);
            data.review = None;
            data.snapshot.draft = None;
            data.snapshot.receipt = None;
            data.snapshot.version += 1;
            if refresh {
                data.read_page(&tab.object, Direction::Refresh).await?;
                tab.owner.current().await?;
            }
        }
        Resolution::Archive if data.uncertain() => {
            let receipt = data.snapshot.receipt.as_mut().unwrap();
            if !receipt.observed {
                return Err(invalid(
                    "Verify the row on a fresh session before archiving.",
                ));
            }
            receipt.state = Outcome::Archived;
            receipt.message =
                "The observation was archived. The original commit outcome remains unknown.".into();
            data.review = None;
            data.snapshot.draft = None;
            data.snapshot.version += 1;
        }
        _ => {
            return Err(invalid(
                "This resolution is unavailable for the current receipt.",
            ));
        }
    }
    Ok(data.snapshot.clone())
}

#[tauri::command]
pub(crate) async fn mysql_table_verify(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: MysqlCatalogSource,
    data_id: String,
    review_id: String,
) -> Result<Snapshot> {
    let id = uuid(&review_id)?;
    let tab = workbench.mysql_data_tab(&source, &data_id).await?;
    let mut data = tab.data.lock().await;
    tab.owner.current().await?;
    if data
        .snapshot
        .receipt
        .as_ref()
        .is_none_or(|r| r.state != Outcome::OutcomeUnknown)
    {
        return Err(invalid("This change does not have an uncertain commit."));
    }
    if data.batch.is_some() {
        data.verify_batch(&tab, id).await?;
        return Ok(data.snapshot.clone());
    }
    let review = data.require_review(id)?.clone();
    let mut session = None;
    let observed = async {
        let (mut client, mut audit) = tab.owner.connect().await?;
        session = Some(audit.session_id().to_string());
        let read = async {
            tab.owner.current().await?;
            audit
                .begin(Action::TableBrowse)
                .await
                .map_err(|_| journal_error())?;
            let result = client.table_verify(&review).await.map_err(diagnostic);
            let state = if result.is_ok() {
                OperationState::Completed
            } else {
                OperationState::Failed
            };
            let recorded = audit.finish(state).await;
            result.and_then(|row| recorded.map(|_| row).map_err(|_| journal_error()))
        }
        .await;
        let (socket, lease) = tokio::join!(client.close(), audit.close());
        read.and_then(|row| {
            socket.map_err(|_| invalid("The verification connection did not confirm closure."))?;
            lease.map_err(|_| journal_error())?;
            Ok(row)
        })
    }
    .await;
    tab.owner.current().await?;
    let receipt = data.snapshot.receipt.as_mut().unwrap();
    receipt.verification_session = session;
    match observed {
        Ok(row) => {
            receipt.observed = true;
            receipt.verification = Some(match row.as_deref() {
                None => Observation::Missing,
                Some(row) => match review.observed_value(row) {
                    Some(value) if value == review.proposed_value() => Observation::Proposed,
                    Some(value) if value == review.original_value() => Observation::Original,
                    Some(_) => Observation::Different,
                    None => Observation::Unavailable,
                },
            });
            receipt.current = row;
            receipt.message =
                "Fresh-session observation recorded. The original commit outcome remains unknown."
                    .into();
        }
        Err(e) => {
            receipt.observed = false;
            receipt.verification = Some(Observation::Unavailable);
            receipt.current = None;
            receipt.message = format!(
                "Verification unavailable. {} The original commit outcome remains unknown.",
                e.message
            );
            if let Some(code) = e.code {
                receipt.message.push_str(&format!(" ({code}"));
                if let Some(state) = e.sqlstate {
                    receipt.message.push_str(&format!(" · SQLSTATE {state}"));
                }
                receipt.message.push(')');
            }
        }
    }
    data.snapshot.version += 1;
    Ok(data.snapshot.clone())
}
