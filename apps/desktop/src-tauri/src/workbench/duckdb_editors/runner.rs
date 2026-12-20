use super::{BUSY, TAB_GONE, Tab};
use crate::query_export::UNCONFIRMED_OUTCOME;
use crate::workbench::local_query_export::BlockingRows;
use crate::workbench::row_pages::SavedSet;
use datastratum_core::{
    DuckdbEditorBatch, DuckdbEditorResult, DuckdbEditorSnapshot, DuckdbEditorState as State,
    DuckdbEditorStatement, EditorScope, OperationState, QueryExportSink,
};
use datastratum_duckdb::editor::{Cancel, Failure, QueryError, StreamEvent, StreamOutcome, Unit};
use std::sync::{Arc, atomic::Ordering};
use uuid::Uuid;

pub(super) struct View {
    pub(super) snapshot: DuckdbEditorSnapshot,
    pub(super) results: Vec<Option<Arc<SavedSet>>>,
    digest: Option<[u8; 32]>,
    interrupt: Cancel,
}

impl View {
    pub(super) fn new(snapshot: DuckdbEditorSnapshot) -> Self {
        Self {
            snapshot,
            results: vec![],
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

    fn retain(&mut self, index: usize, saved: SavedSet) {
        if !self.snapshot.available {
            return;
        }
        self.entries()[index].result = Some(DuckdbEditorResult {
            rows: saved.rows().to_string(),
            pages: saved.pages(),
            limited: saved.warning().is_some(),
        });
        self.results[index] = Some(Arc::new(saved));
    }

    fn finish(
        &mut self,
        index: usize,
        outcome: Option<Result<(StreamOutcome, Option<SavedSet>), QueryError>>,
    ) -> OperationState {
        match outcome {
            Some(Ok((outcome, saved))) => {
                if outcome.preview.is_some() {
                    if let Some(saved) = saved {
                        self.retain(index, saved);
                    }
                    self.entries()[index].state = State::Completed;
                    OperationState::Completed
                } else {
                    let entry = &mut self.entries()[index];
                    entry.state = State::NotSent;
                    entry.message = outcome.export_error;
                    OperationState::Failed
                }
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
        time_limit: Option<std::time::Duration>,
    ) -> Result<DuckdbEditorSnapshot, String> {
        let (snapshot, cancel) = self.begin(&units, scope, request, previous, digest)?;
        if let Some(cancel) = cancel {
            tokio::spawn(self.run(units, cancel, None, time_limit));
        }
        Ok(snapshot)
    }

    pub(super) async fn run_export(
        self: Arc<Self>,
        unit: Unit,
        scope: EditorScope,
        previous: Option<Uuid>,
        digest: [u8; 32],
        sink: QueryExportSink,
    ) -> Result<(), String> {
        if sink.is_cancelled() || sink.is_closed() {
            return Err("The export stopped before the statement was sent.".into());
        }
        let run_id = sink.run_id().to_owned();
        let units = vec![unit];
        let (_, cancel) = self.begin(&units, scope, super::id(&run_id)?, previous, digest)?;
        let cancel = cancel.ok_or("This export run has already been submitted.")?;
        tokio::spawn(async move {
            let signal = sink.clone();
            let execution = self.clone().run(units, cancel, Some(sink), None);
            tokio::pin!(execution);
            tokio::select! {
                biased;
                () = signal.cancelled() => {
                    let _ = self.cancel(&run_id);
                    execution.await
                },
                result = &mut execution => result,
            }
        })
        .await
        .map_err(|_| {
            format!("{UNCONFIRMED_OUTCOME}The DuckDB export worker did not return a receipt.")
        })?
    }

    fn begin(
        &self,
        units: &[Unit],
        scope: EditorScope,
        request: Uuid,
        previous: Option<Uuid>,
        digest: [u8; 32],
    ) -> Result<(DuckdbEditorSnapshot, Option<Cancel>), String> {
        let mut view = self.view();
        if let Some(snapshot) = view.admit(request, previous, digest)? {
            return Ok((snapshot, None));
        }
        if self.kept_for_export.load(Ordering::Acquire) {
            return Err(crate::query_export::KEPT_FOR_EXPORT.into());
        }
        if self.retiring.load(Ordering::Acquire) {
            return Err(TAB_GONE.into());
        }
        let cancel = Cancel::default();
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
        Ok((view.snapshot.clone(), Some(cancel)))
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

    async fn run(
        self: Arc<Self>,
        units: Vec<Unit>,
        cancel: Cancel,
        sink: Option<QueryExportSink>,
        time_limit: Option<std::time::Duration>,
    ) -> Result<(), String> {
        let mut audit = self.audit.lock().await;
        let mut export_receipt = Err("DuckDB did not send the export statement.".into());
        // A batch the replaced page started before a reload kept this editor for its
        // export sends no further statement; the export's own batch carries its sink.
        let kept = || sink.is_none() && self.kept_for_export.load(Ordering::Acquire);
        for (index, unit) in units.into_iter().enumerate() {
            if cancel.requested() || self.retiring.load(Ordering::Acquire) || kept() {
                break;
            }
            self.view().entries()[index].state = State::Checking;
            if audit.begin_sql(Uuid::new_v4()).await.is_err() {
                self.view().entries()[index].message =
                    Some("The local activity journal could not admit the statement.".into());
                break;
            }
            if cancel.requested() || self.retiring.load(Ordering::Acquire) || kept() {
                let _ = audit.finish(OperationState::Cancelled).await;
                break;
            }
            let tab = self.clone();
            let signal = cancel.clone();
            let capture = sink.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                let mut native = tab.native.lock().ok()?;
                let editor = native.as_mut()?;
                // An export has no time limit; the export job watches its progress.
                editor.set_time_limit(if capture.is_some() { None } else { time_limit });
                let dispatched = || {
                    tab.view().entries()[index].state = State::Running;
                };
                // A DuckDB tab admits only one read-only SELECT, run on the tab's
                // temporary projection: it cannot begin a transaction.
                if let Some(sink) = &capture {
                    sink.dispatching(datastratum_core::ExportTransaction::Idle);
                }
                let mut output = capture.map(BlockingRows::new);
                let mut saved = None;
                let mut file_error = None;
                let receipt = editor.run_captured(&unit, &signal, dispatched, |event| {
                    match event {
                        StreamEvent::Columns(columns) => {
                            if let Some(output) = &mut output {
                                output.columns(columns)?;
                            }
                            saved = Some(SavedSet::new(columns));
                        }
                        StreamEvent::Row(row) => {
                            if let Some(saved) = &mut saved {
                                saved.push(&tab.directory, &row);
                            }
                            if file_error.is_none()
                                && let Some(output) = &mut output
                            {
                                file_error = output.push(row).err();
                            }
                        }
                    }
                    Ok(())
                });
                Some(receipt.map(|mut result| {
                    if let Some(saved) = &mut saved {
                        saved.finish(result.export_error.as_deref());
                    }
                    result.export_error = result.export_error.or(file_error);
                    if let Some(output) = &mut output
                        && result.export_error.is_none()
                    {
                        result.export_error = output.flush().err();
                    }
                    (result, saved)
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
            if sink.is_some() {
                export_receipt = match &outcome {
                    Some(Ok((result, _))) => result.export_error.clone().map_or(Ok(()), Err),
                    Some(Err(error)) => Err(error.to_string()),
                    None => Err(format!(
                        "{UNCONFIRMED_OUTCOME}The DuckDB worker did not confirm the statement outcome."
                    )),
                };
            }
            let operation = self.view().finish(index, outcome);
            if audit.finish(operation).await.is_err() {
                if operation != OperationState::OutcomeUnknown {
                    export_receipt = Err(
                        "The local activity journal could not confirm DuckDB's receipt.".into(),
                    );
                }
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
        export_receipt
    }
}

impl crate::workbench::page_editors::PageEditor for Tab {
    /// Retiring interrupts the running statement at once.
    fn begin_close(&self) {
        self.retire();
    }

    fn close_rest(self: Arc<Self>) -> crate::workbench::page_editors::Closing {
        Box::pin(async move {
            let _ = self.close().await;
        })
    }

    /// Refuse new runs; the running export goes on.
    fn stop_new_runs(&self) {
        self.kept_for_export.store(true, Ordering::Release);
    }
}
