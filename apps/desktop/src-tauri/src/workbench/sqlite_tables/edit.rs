use super::*;
use datastratum_core::{
    SqliteTableDraft, SqliteTableObservation as Observation, SqliteTableOutcome as Outcome,
    SqliteTableReceipt as Receipt, Value,
};
use table::Apply;

impl Data {
    fn keep_draft(&mut self, review: table::Review) -> Result<()> {
        let column = review.column();
        let Some(Value::Int64(integer)) = review.proposed().get(column) else {
            return Err(stale());
        };
        self.snapshot.draft = Some(SqliteTableDraft {
            row: review.original().to_vec(),
            column,
            integer: integer.clone(),
            review_id: None,
            sql: None,
            bindings: vec![],
        });
        self.review = Some(review);
        self.snapshot.receipt = None;
        self.snapshot.version += 1;
        Ok(())
    }
    pub(super) async fn stage(&mut self, row_id: &str, column: usize, integer: &str) -> Result<()> {
        if integer.len() > 64 {
            return Err(error(
                Kind::Limit,
                "The proposed integer exceeds its input limit.",
            ));
        }
        self.current().await?;
        if !self.batch_changes.is_empty()
            || self
                .snapshot
                .receipt
                .as_ref()
                .is_some_and(|r| r.state == Outcome::Conflict)
        {
            return Err(stale());
        }
        let row = self
            .snapshot
            .rows
            .iter()
            .position(|r| r.row_id == row_id)
            .ok_or_else(stale)?;
        let new = self
            .page
            .as_ref()
            .ok_or_else(stale)?
            .review(row, column, integer)
            .map_err(native)?;
        if let Some(old) = &self.review
            && (old.column() != column || old.original() != new.original())
        {
            return Err(error(
                Kind::Stale,
                "Review or discard the existing captured edit first.",
            ));
        }
        self.keep_draft(new)
    }
    pub(super) async fn prepare(&mut self) -> Result<()> {
        self.current().await?;
        if self
            .snapshot
            .receipt
            .as_ref()
            .is_some_and(|r| r.state == Outcome::Conflict)
        {
            return Err(stale());
        }
        let review = self.review.as_ref().ok_or_else(stale)?;
        let draft = self.snapshot.draft.as_mut().ok_or_else(stale)?;
        if draft.review_id.is_none() {
            draft.review_id = Some(Uuid::new_v4().to_string());
            draft.sql = Some(review.sql().into());
            draft.bindings = review.bindings();
            self.snapshot.receipt = None;
            self.snapshot.version += 1;
        }
        Ok(())
    }
    fn reviewed(&self, id: Uuid) -> Result<table::Review> {
        if self
            .snapshot
            .draft
            .as_ref()
            .and_then(|d| d.review_id.as_ref())
            .is_none_or(|r| *r != id.to_string())
        {
            return Err(stale());
        }
        self.review.clone().ok_or_else(stale)
    }
    pub(super) async fn apply(&mut self, tab: &Tab, id: Uuid) -> Result<()> {
        if let Some(receipt) = &self.snapshot.receipt {
            return if receipt.review_id == id.to_string() {
                Ok(())
            } else {
                Err(stale())
            };
        }
        let review = self.reviewed(id)?;
        self.audit
            .begin_table_apply(id)
            .await
            .map_err(|_| journal_error())?;
        if let Err(e) = tab.active() {
            let _ = self.audit.finish(OperationState::Cancelled).await;
            return Err(e);
        }
        let client = self.client.clone();
        #[cfg(test)]
        let lose_commit = tab.lose_commit.swap(false, Ordering::AcqRel);
        let response = tokio::task::spawn_blocking(move || {
            let mut handle = client.lock().ok()?;
            let applied = handle.as_mut()?.apply(&review);
            #[cfg(test)]
            if lose_commit && matches!(applied, Ok(Apply::Committed)) {
                return None;
            }
            Some(applied)
        })
        .await
        .ok()
        .flatten();
        let mut receipt = Receipt {
            state: Outcome::Failed,
            review_id: id.to_string(),
            message: String::new(),
            code: None,
            current: None,
            verification: None,
            verification_session: None,
        };
        match response {
            Some(Ok(Apply::Committed)) => {
                receipt.state = Outcome::Committed;
                receipt.message = "SQLite confirmed the commit.".into();
            }
            Some(Ok(Apply::Conflict(row))) => {
                receipt.state = Outcome::Conflict;
                receipt.message = if row.is_some() {
                    "The captured row changed. The transaction rolled back."
                } else {
                    "The captured key no longer identifies a row. The transaction rolled back."
                }
                .into();
                receipt.current = row;
            }
            Some(Ok(Apply::RolledBack(e))) => {
                receipt.state = Outcome::RolledBack;
                receipt.code = e.code;
                receipt.message = format!("{e} SQLite confirmed rollback.");
                if matches!(e.kind, table::Failure::Changed | table::Failure::File) {
                    self.withdraw(native(e));
                } else {
                    receipt
                        .message
                        .push_str(" Review the change again to retry.");
                }
            }
            Some(Ok(Apply::Unknown(e))) => {
                receipt.state = Outcome::OutcomeUnknown;
                receipt.code = e.code;
                receipt.message = format!("{e} Verify the row on a fresh session.");
            }
            Some(Err(e)) => {
                receipt.code = e.code;
                receipt.message = e.to_string();
                if matches!(e.kind, table::Failure::Changed | table::Failure::File) {
                    self.withdraw(native(e));
                }
            }
            None => {
                receipt.state = Outcome::OutcomeUnknown;
                receipt.message = "The native worker did not confirm the write. Verify the row on a fresh session.".into();
            }
        }
        let (state, affected) = match receipt.state {
            Outcome::Committed => (OperationState::Completed, Some(1)),
            Outcome::OutcomeUnknown => (OperationState::OutcomeUnknown, None),
            Outcome::Conflict | Outcome::RolledBack => (OperationState::Failed, Some(0)),
            Outcome::Failed => (OperationState::Failed, None),
        };
        if self.audit.finish_counted(state, affected).await.is_err() {
            receipt
                .message
                .push_str(" The local journal could not confirm recording this receipt.");
        }
        let outcome = receipt.state;
        self.snapshot.receipt = Some(receipt);
        self.snapshot.version += 1;
        match outcome {
            Outcome::Committed => {
                self.review = None;
                self.snapshot.draft = None;
                if let Err(e) = self.read(Direction::Refresh).await {
                    self.snapshot.rows.clear();
                    self.page = None;
                    self.snapshot.has_previous = false;
                    self.snapshot.has_next = false;
                    self.snapshot.read_error = Some(e);
                }
            }
            Outcome::RolledBack | Outcome::Failed | Outcome::Conflict => {
                if let Some(draft) = self.snapshot.draft.as_mut() {
                    draft.review_id = None;
                    draft.sql = None;
                    draft.bindings.clear();
                }
            }
            Outcome::OutcomeUnknown => {
                self.page = None;
                self.snapshot.rows.clear();
                self.snapshot.has_next = false;
                self.snapshot.has_previous = false;
                self.snapshot.read_only_reason = Some(
                    "The write outcome is unknown. Verify it on a fresh read-only session.".into(),
                );
                let result = self.close().await;
                if let Err(e) = result
                    && let Some(r) = self.snapshot.receipt.as_mut()
                {
                    r.message.push(' ');
                    r.message.push_str(&e.message);
                }
            }
        }
        Ok(())
    }
    pub(super) async fn resolve(&mut self, resolution: Resolution) -> Result<()> {
        if self.uncertain() {
            return Err(stale());
        }
        let conflict = self
            .snapshot
            .receipt
            .as_ref()
            .is_some_and(|r| r.state == Outcome::Conflict);
        match resolution {
            Resolution::Discard => {
                self.review = None;
                self.snapshot.draft = None;
                self.snapshot.receipt = None;
                self.snapshot.version += 1;
            }
            Resolution::Rebase if conflict => {
                self.current().await?;
                let current = self
                    .snapshot
                    .receipt
                    .as_ref()
                    .and_then(|r| r.current.clone())
                    .ok_or_else(stale)?;
                let review = self
                    .review
                    .as_ref()
                    .ok_or_else(stale)?
                    .rebase(current)
                    .map_err(native)?;
                self.keep_draft(review)?;
            }
            _ => return Err(stale()),
        }
        if conflict {
            self.read(Direction::Refresh).await?;
        }
        Ok(())
    }
    pub(super) async fn verify(&mut self, profiles: &Profiles, file: File, id: Uuid) -> Result<()> {
        if !self.uncertain() {
            return Err(stale());
        }
        let review = self.reviewed(id)?;
        if self
            .snapshot
            .read_error
            .as_ref()
            .is_some_and(|e| matches!(e.kind, Kind::Changed | Kind::Closed))
        {
            return Ok(());
        }
        if self
            .snapshot
            .receipt
            .as_ref()
            .and_then(|r| r.verification)
            .is_some_and(|v| v != Observation::Unavailable)
        {
            return Ok(());
        }
        let activity = journal(profiles.directory())
            .await
            .map_err(|_| journal_error())?;
        let mut audit = ReadActivity::open(activity, self.selection, 1)
            .await
            .map_err(|_| journal_error())?;
        let verification_session = audit.session_id();
        let observed = async {
            audit
                .begin(Action::TableBrowse)
                .await
                .map_err(|_| journal_error())?;
            let read = tokio::task::spawn_blocking(move || {
                file.lock()
                    .map_err(|_| closed())?
                    .verify_table(&review)
                    .map_err(native)
            })
            .await
            .map_err(|_| worker_error())
            .and_then(|r| r);
            let state = if read.is_ok() {
                OperationState::Completed
            } else {
                OperationState::Failed
            };
            let logged = audit.finish(state).await;
            read.and_then(|o| logged.map(|_| o).map_err(|_| journal_error()))
        }
        .await;
        let closed = audit.close().await;
        let observed = observed.and_then(|o| closed.map(|_| o).map_err(|_| journal_error()));
        let review = self.review.as_ref().ok_or_else(stale)?;
        let receipt = self.snapshot.receipt.as_mut().ok_or_else(stale)?;
        receipt.verification_session = Some(verification_session.to_string());
        match observed {
            Ok(row) => {
                receipt.verification = Some(match row.as_deref() {
                    None => Observation::Missing,
                    Some(row) if row == review.original() => Observation::Original,
                    Some(row) if row == review.proposed() => Observation::Proposed,
                    _ => Observation::Different,
                });
                receipt.current = row;
                receipt.message = "The fresh read observed the current row. The original commit outcome remains unknown.".into();
            }
            Err(e) => {
                receipt.verification = Some(Observation::Unavailable);
                receipt.current = None;
                receipt.message = match e.code {
                    Some(n) => format!(
                        "Verification unavailable. {} (SQLite code {n}). The original commit outcome remains unknown.",
                        e.message
                    ),
                    None => format!(
                        "Verification unavailable. {} The original commit outcome remains unknown.",
                        e.message
                    ),
                };
                if matches!(e.kind, Kind::Changed | Kind::Closed) {
                    self.snapshot.read_error = Some(e);
                }
            }
        }
        self.snapshot.version += 1;
        Ok(())
    }
}
