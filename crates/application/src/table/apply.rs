use super::*;
use datastratum_postgres::table::changes::{ApplyOutcome, MutationErrorKind};

impl TableTab {
    /// Admission consumes the exact reviewed batch. Its worker survives loss of the IPC reply.
    pub async fn apply(self: &Arc<Self>, id: Uuid) -> Result<TableApplyReceipt, TableDataError> {
        if let Some(receipt) = self.receipt(id) {
            return Ok(receipt);
        }
        let mut inner = self.inner.lock().await;
        if let Some(receipt) = self.receipt(id) {
            return Ok(receipt);
        }
        if inner.review.as_ref().is_none_or(|review| review.id != id) {
            return Err(TableDataError::Stale);
        }
        if inner
            .native
            .as_ref()
            .is_none_or(|s| s.transaction_status() != TransactionStatus::Idle)
        {
            inner.review = None;
            return Err(TableDataError::Closed);
        }
        self.flush(&mut inner).await?;
        let active = Active::begin(&self.progress, id)?;
        let review = inner.review.take().ok_or(TableDataError::Stale)?;
        let receipt = TableApplyReceipt {
            review_id: id.to_string(),
            state: TableApplyState::Applying,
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
        self.progress
            .lock()
            .expect("table progress")
            .record(receipt.clone());
        let me = self.clone();
        // There is no await between consuming the review and scheduling the owner of the transaction.
        let worker = tokio::spawn(async move { me.execute(active, review, receipt).await });
        drop(inner);
        worker.await.map_err(|_| TableDataError::Worker)
    }

    async fn execute(
        &self,
        active: Active,
        review: Review,
        mut receipt: TableApplyReceipt,
    ) -> TableApplyReceipt {
        let mut inner = self.inner.lock().await;
        if self
            .audit_start(active.id, Action::TableApply)
            .await
            .is_err()
        {
            receipt.state = TableApplyState::Rejected;
            receipt.message = Some(TableDataError::Audit.to_string());
        } else {
            let native = inner.native.as_mut().expect("prepared on open session");
            let guard = |_| async {
                !*active.stop.borrow() && self.owner.check().await.is_ok() && !*active.stop.borrow()
            };
            let result = changes::apply(native, review.prepared, guard).await;
            let mut affected_total = None;
            let (state, error) = match result {
                ApplyOutcome::Committed { affected } => {
                    receipt.state = TableApplyState::Committed;
                    affected_total = Some(affected.iter().sum());
                    receipt.affected_rows = affected.iter().map(ToString::to_string).collect();
                    (OperationState::Completed, None)
                }
                ApplyOutcome::Rejected(e) => {
                    receipt.state = TableApplyState::Rejected;
                    (OperationState::Failed, Some(e))
                }
                ApplyOutcome::RolledBack(e) => {
                    receipt.state = if e.is_conflict() {
                        TableApplyState::Conflict
                    } else {
                        TableApplyState::RolledBack
                    };
                    (OperationState::Failed, Some(e))
                }
                ApplyOutcome::Aborted(e) => {
                    receipt.state = TableApplyState::Aborted;
                    (OperationState::Failed, Some(e))
                }
                ApplyOutcome::CommitUnknown(e) => {
                    receipt.state = TableApplyState::CommitUnknown;
                    (OperationState::OutcomeUnknown, Some(e))
                }
            };
            let issue = error.as_ref().and_then(|e| e.index);
            let stopped = error
                .as_ref()
                .is_some_and(|e| e.kind == MutationErrorKind::GuardRejected)
                && *active.stop.borrow();
            inner.pending = Some(ObservedTerminal {
                id: active.id,
                state: if stopped {
                    OperationState::Cancelled
                } else {
                    state
                },
                affected: affected_total,
            });
            receipt.audit_recorded = self.flush(&mut inner).await.is_ok();
            if let Some(error) = error {
                receipt.change_id = issue
                    .and_then(|i| inner.entries.get(i))
                    .map(|e| e.id.to_string());
                receipt.message = Some(error.to_string());
                receipt.matched_rows = error.affected.map(|n| n.to_string());
                receipt.original_version = issue
                    .and_then(|i| inner.entries.get(i))
                    .and_then(|e| e.original.as_ref())
                    .and_then(|r| r.identity.as_ref())
                    .map(|i| i.xmin.clone());
                receipt.sqlstate = error.sqlstate;
            }
            if receipt.state == TableApplyState::Conflict
                && !*active.stop.borrow()
                && self.owner.check().await.is_ok()
                && let Some(id) = issue
                    .and_then(|i| inner.entries.get(i))
                    .and_then(|e| e.original.as_ref())
                    .and_then(|r| r.identity.clone())
                && let Some(native) = inner.native.as_mut()
                && let Ok(Ok(current)) = tokio::time::timeout(
                    Duration::from_secs(5),
                    self.table.current_row(native, &id),
                )
                .await
                && self.owner.check().await.is_ok()
            {
                receipt.current_read = true;
                receipt.current_row = current.as_ref().map(|r| r.values.clone());
                receipt.current_version = current
                    .as_ref()
                    .and_then(|r| r.identity.as_ref())
                    .map(|i| i.xmin.clone());
                if let (Some(current), Some(change)) = (
                    current,
                    issue.and_then(|i| inner.entries.get(i)).map(|e| e.id),
                ) {
                    inner.conflict = Some((active.id, change, Arc::new(current)));
                }
            }
            inner.rows.clear();
            inner.cursors.clear();
            if receipt.state == TableApplyState::Committed {
                inner.entries.clear();
                inner.conflict = None;
                inner.version = inner.version.saturating_add(1);
            }
            if matches!(
                receipt.state,
                TableApplyState::Aborted | TableApplyState::CommitUnknown
            ) || inner
                .native
                .as_ref()
                .is_some_and(|s| s.transaction_status() != TransactionStatus::Idle)
            {
                inner.retire_native(self.closing());
            }
            inner.uncertain_write = receipt.state == TableApplyState::CommitUnknown;
        }
        self.progress
            .lock()
            .expect("table progress")
            .record(receipt.clone());
        receipt
    }
}
