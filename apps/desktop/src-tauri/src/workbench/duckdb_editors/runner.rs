use super::{BUSY, TAB_GONE, Tab};
use crate::workbench::row_pages::{self, SavedSet};
use datastratum_core::{
    DuckdbEditorBatch, DuckdbEditorResult, DuckdbEditorSnapshot, DuckdbEditorState as State,
    DuckdbEditorStatement, EditorScope, OperationState,
};
use datastratum_duckdb::{
    Preview,
    editor::{Cancel, Failure, QueryError, Unit},
};
use std::sync::{Arc, atomic::Ordering};
use uuid::Uuid;

pub(super) struct View {
    pub(super) snapshot: DuckdbEditorSnapshot,
    pub(super) results: Vec<Option<SavedSet>>,
    remaining: usize,
    digest: Option<[u8; 32]>,
    interrupt: Cancel,
}

impl View {
    pub(super) fn new(snapshot: DuckdbEditorSnapshot) -> Self {
        Self {
            snapshot,
            results: vec![],
            remaining: 0,
            digest: None,
            interrupt: Cancel::default(),
        }
    }

    pub(super) fn admit(
        &self,
        request: Uuid,
        previous: Option<Uuid>,
        digest: [u8; 32],
    ) -> Result<Option<DuckdbEditorSnapshot>, String> {
        let current = self.snapshot.batch.as_ref();
        if !self.snapshot.available {
            return Err(TAB_GONE.into());
        }
        if current.is_some_and(|b| b.id == request.to_string()) {
            return if self.digest == Some(digest) {
                Ok(Some(self.snapshot.clone()))
            } else {
                Err("This run ID belongs to a different SQL request.".into())
            };
        }
        if current.is_some_and(|b| b.active)
            || current.map(|b| b.id.as_str()) != previous.map(|v| v.to_string()).as_deref()
        {
            return Err(BUSY.into());
        }
        Ok(None)
    }

    fn entries(&mut self) -> &mut [DuckdbEditorStatement] {
        &mut self
            .snapshot
            .batch
            .as_mut()
            .expect("active DuckDB batch")
            .statements
    }

    fn withdraw(&mut self) {
        self.snapshot.available = false;
        self.results.clear();
        if let Some(batch) = self.snapshot.batch.as_mut() {
            for statement in &mut batch.statements {
                statement.result = None;
            }
        }
    }

    fn end(&mut self) {
        let batch = self.snapshot.batch.as_mut().expect("active DuckDB batch");
        batch.active = false;
        for statement in &mut batch.statements {
            if matches!(statement.state, State::Queued | State::Checking) {
                statement.state = State::NotSent;
            }
        }
    }

    fn cancel(&mut self) {
        if let Some(batch) = self.snapshot.batch.as_mut()
            && batch.active
        {
            batch.cancel_requested = true;
            self.interrupt.request();
        }
    }

    fn retain(&mut self, index: usize, sample: Preview) {
        if !self.snapshot.available {
            return;
        }
        let (saved, summary) = row_pages::retain(
            sample.columns,
            sample.rows,
            sample.limited,
            &mut self.remaining,
        );
        self.results[index] = Some(saved);
        self.entries()[index].result = Some(DuckdbEditorResult {
            rows: summary.rows,
            pages: summary.pages,
            limited: summary.limited,
        });
    }

    fn finish(
        &mut self,
        index: usize,
        outcome: Option<Result<Preview, QueryError>>,
    ) -> OperationState {
        match outcome {
            Some(Ok(preview)) => {
                self.retain(index, preview);
                self.entries()[index].state = State::Completed;
                OperationState::Completed
            }
            Some(Err(e)) => {
                if matches!(e.kind, Failure::Source) {
                    self.withdraw();
                }
                let entry = &mut self.entries()[index];
                let (state, operation) = match e.kind {
                    Failure::Scope => (State::Refused, OperationState::Failed),
                    Failure::Interrupted if entry.state != State::Running => {
                        (State::NotSent, OperationState::Cancelled)
                    }
                    Failure::Interrupted => (State::Interrupted, OperationState::Cancelled),
                    _ => (State::Failed, OperationState::Failed),
                };
                entry.state = state;
                entry.message = Some(e.message);
                entry.native_type = e.native_type;
                operation
            }
            None => {
                self.withdraw();
                let entry = &mut self.entries()[index];
                entry.state = State::Failed;
                entry.message = Some(
                    "The DuckDB worker did not return a statement receipt. Open a new query tab."
                        .into(),
                );
                OperationState::OutcomeUnknown
            }
        }
    }
}

impl Tab {
    pub(super) fn start(
        self: Arc<Self>,
        units: Vec<Unit>,
        scope: EditorScope,
        request: Uuid,
        previous: Option<Uuid>,
        digest: [u8; 32],
    ) -> Result<DuckdbEditorSnapshot, String> {
        let (snapshot, cancel) = {
            let mut view = self.view();
            if let Some(snapshot) = view.admit(request, previous, digest)? {
                return Ok(snapshot);
            }
            if self.retiring.load(Ordering::Acquire) {
                return Err(TAB_GONE.into());
            }
            let cancel = Cancel::default();
            view.remaining = row_pages::BATCH_BYTES;
            view.results = (0..units.len()).map(|_| None).collect();
            view.digest = Some(digest);
            view.interrupt = cancel.clone();
            view.snapshot.batch = Some(DuckdbEditorBatch {
                id: request.to_string(),
                scope,
                active: true,
                cancel_requested: false,
                statements: units
                    .iter()
                    .map(|unit| DuckdbEditorStatement {
                        range: unit.range,
                        state: State::Queued,
                        result: None,
                        native_type: None,
                        message: None,
                    })
                    .collect(),
            });
            (view.snapshot.clone(), cancel)
        };
        tokio::spawn(self.run(units, cancel));
        Ok(snapshot)
    }

    pub(super) fn cancel(&self, run_id: &str) -> Result<DuckdbEditorSnapshot, String> {
        let mut view = self.view();
        if view.snapshot.batch.as_ref().is_none_or(|b| b.id != run_id) {
            return Err("The cancellation belongs to another run.".into());
        }
        view.cancel();
        Ok(view.snapshot.clone())
    }

    pub(super) fn retire(&self) {
        self.retiring.store(true, Ordering::Release);
        let mut view = self.view();
        view.withdraw();
        view.cancel();
    }

    pub(super) async fn close(&self) -> Result<(), String> {
        self.retire();
        let mut receipt = self.closed.lock().await;
        if let Some(result) = receipt.as_ref() {
            return result.clone();
        }
        let mut audit = self.audit.lock().await;
        let native = self.native.clone();
        let closed = tokio::task::spawn_blocking(move || {
            drop(native.lock().unwrap_or_else(|p| p.into_inner()).take());
        })
        .await;
        let journal = audit.close().await;
        let result = closed
            .map_err(|_| "DuckDB could not confirm closing the editor connection.".to_owned())
            .and_then(|()| {
                journal.map_err(|_| {
                    "The local activity journal could not close the query session.".into()
                })
            });
        *receipt = Some(result.clone());
        result
    }

    async fn run(self: Arc<Self>, units: Vec<Unit>, cancel: Cancel) {
        let mut audit = self.audit.lock().await;
        for (index, unit) in units.into_iter().enumerate() {
            if cancel.requested() || self.retiring.load(Ordering::Acquire) {
                break;
            }
            self.view().entries()[index].state = State::Checking;
            if audit.begin_sql(Uuid::new_v4()).await.is_err() {
                self.view().entries()[index].message =
                    Some("The local activity journal could not admit the statement.".into());
                break;
            }
            if cancel.requested() || self.retiring.load(Ordering::Acquire) {
                let _ = audit.finish(OperationState::Cancelled).await;
                break;
            }
            let tab = self.clone();
            let signal = cancel.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                let mut native = tab.native.lock().ok()?;
                let editor = native.as_mut()?;
                Some(editor.run(&unit, &signal, || {
                    tab.view().entries()[index].state = State::Running;
                }))
            })
            .await
            .ok()
            .flatten();
            #[cfg(test)]
            {
                let gate = self.pause_receipt.lock().unwrap().take();
                if let Some(gate) = gate {
                    let _ = gate.observed.send(());
                    let _ = gate.release.await;
                }
            }
            if matches!(&outcome, Some(Err(error)) if matches!(error.kind,Failure::Source)) {
                self.revoked.store(true, Ordering::Release);
            }
            let operation = self.view().finish(index, outcome);
            if audit.finish(operation).await.is_err() {
                let mut view = self.view();
                view.withdraw();
                view.entries()[index]
                    .message
                    .get_or_insert_with(String::new)
                    .push_str(" The local activity journal could not confirm this receipt.");
                break;
            }
            if operation != OperationState::Completed {
                break;
            }
        }
        self.view().end();
        drop(audit);
        if self.revoked.load(Ordering::Acquire) {
            self.retire_owner().await;
        }
    }
}
