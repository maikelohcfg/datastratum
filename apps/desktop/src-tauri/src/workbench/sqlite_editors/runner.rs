use super::{Runtime, Tab, range};
use crate::query_export::UNCONFIRMED_OUTCOME;
use crate::workbench::local_query_export::BlockingRows;
use crate::workbench::row_pages::SavedSet;
use datastratum_core::{
    EditorScope, EditorState, EditorTransaction, OperationState, QueryExportSink,
    SqliteEditorBatch, SqliteEditorResult, SqliteEditorSnapshot, SqliteEditorStatement,
};
use datastratum_sqlite::editor::{Failure, Outcome, StreamEvent, Unit};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

pub(super) struct View {
    pub(super) snapshot: SqliteEditorSnapshot,
    pub(super) results: Vec<Option<Arc<SavedSet>>>,
    digest: Option<[u8; 32]>,
    cancelled: Arc<AtomicBool>,
}
impl View {
    pub(super) fn new(snapshot: SqliteEditorSnapshot) -> Self {
        Self {
            snapshot,
            results: vec![],
            digest: None,
            cancelled: Default::default(),
        }
    }
    fn unavailable(&mut self) {
        self.snapshot.available = false;
        self.results.clear();
        self.snapshot.autocommit = None;
        self.snapshot.transaction = EditorTransaction::Unknown;
    }
    fn entries(&mut self) -> &mut [SqliteEditorStatement] {
        &mut self
            .snapshot
            .batch
            .as_mut()
            .expect("active SQLite run")
            .statements
    }
    fn end(&mut self) {
        if let Some(batch) = self.snapshot.batch.as_mut() {
            batch.active = false;
            for entry in &mut batch.statements {
                if entry.state == EditorState::Queued {
                    entry.state = EditorState::NotRun;
                }
            }
        }
    }
    fn observe(&mut self, index: usize, out: Outcome, saved: Option<SavedSet>, state: EditorState) {
        if matches!(
            out.error.as_ref().map(|e| e.kind),
            Some(Failure::File | Failure::Unknown)
        ) {
            self.unavailable();
        } else {
            self.snapshot.autocommit = Some(out.autocommit);
            self.snapshot.transaction = if out.autocommit {
                EditorTransaction::Idle
            } else {
                EditorTransaction::Active
            };
        }
        let result = saved.filter(|_| self.snapshot.available).map(|saved| {
            let summary = SqliteEditorResult {
                rows: saved.rows().to_string(),
                pages: saved.pages(),
                limited: saved.warning().is_some(),
                retention_warning: saved.warning().map(str::to_owned),
            };
            self.results[index] = Some(Arc::new(saved));
            summary
        });
        let entry = &mut self.entries()[index];
        let unsent = if out.dispatched {
            None
        } else {
            out.export_error
        };
        entry.state = state;
        entry.code = out.error.as_ref().and_then(|e| e.code);
        entry.message = Some(
            out.error
                .map(|e| e.to_string())
                .or(unsent)
                .or(out.retention_warning)
                .unwrap_or_else(|| "SQLite completed the statement.".into()),
        );
        entry.affected_rows = out.affected_rows.map(|n| n.to_string());
        entry.result = result;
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
    ) -> Result<SqliteEditorSnapshot, String> {
        let (snapshot, started) = self.begin(&units, scope, request, previous, digest)?;
        if started {
            tokio::spawn(async move {
                let _ = self.run(units, None, time_limit).await;
            });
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
        let (_, started) = self.begin(&units, scope, super::id(&run_id)?, previous, digest)?;
        if !started {
            return Err("This export run has already been submitted.".into());
        }
        tokio::spawn(async move {
            let signal = sink.clone();
            let execution = self.run(units, Some(sink), None);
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
            format!("{UNCONFIRMED_OUTCOME}The SQLite export worker did not return a receipt.")
        })?
    }

    fn begin(
        &self,
        units: &[Unit],
        scope: EditorScope,
        request: Uuid,
        previous: Option<Uuid>,
        digest: [u8; 32],
    ) -> Result<(SqliteEditorSnapshot, bool), String> {
        let mut view = self.view();
        let current = view.snapshot.batch.as_ref();
        let request = request.to_string();
        if current.is_some_and(|b| b.id == request) {
            return if view.digest == Some(digest) {
                Ok((view.snapshot.clone(), false))
            } else {
                Err("This run ID already belongs to a different SQL request.".into())
            };
        }
        let previous = previous.map(|id| id.to_string());
        if self.kept_for_export.load(Ordering::Acquire) {
            return Err(crate::query_export::KEPT_FOR_EXPORT.into());
        }
        if !view.snapshot.available || self.retiring.load(Ordering::Acquire) {
            return Err(super::TAB_GONE.into());
        }
        if current.is_some_and(|b| b.active) || current.map(|b| &b.id) != previous.as_ref() {
            return Err(
                "This editor has a different or active run. Check its current status.".into(),
            );
        }
        view.cancelled = Arc::default();
        view.results = (0..units.len()).map(|_| None).collect();
        view.digest = Some(digest);
        view.snapshot.batch = Some(SqliteEditorBatch {
            id: request,
            scope,
            active: true,
            cancel_requested: false,
            statements: units
                .iter()
                .map(|unit| SqliteEditorStatement {
                    range: range(unit),
                    state: EditorState::Queued,
                    result: None,
                    affected_rows: None,
                    code: None,
                    message: None,
                })
                .collect(),
        });
        Ok((view.snapshot.clone(), true))
    }
    // Hold the view lock across interrupt so an old cancellation cannot reach a later run.
    fn interrupt_current(&self, view: &mut View) {
        if let Some(batch) = view.snapshot.batch.as_mut()
            && batch.active
        {
            batch.cancel_requested = true;
            view.cancelled.store(true, Ordering::Release);
            if let Some(entry) = batch
                .statements
                .iter_mut()
                .find(|e| e.state == EditorState::Running)
            {
                entry.state = EditorState::Cancelling;
                self.interrupt.interrupt();
            }
        }
    }
    pub(super) fn cancel(&self, id: &str) -> Result<SqliteEditorSnapshot, String> {
        let mut view = self.view();
        if view.snapshot.batch.as_ref().is_none_or(|b| b.id != id) {
            return Err("This cancellation belongs to another run.".into());
        }
        self.interrupt_current(&mut view);
        Ok(view.snapshot.clone())
    }
    pub(super) fn retire(&self) {
        self.retiring.store(true, Ordering::Release);
        let mut view = self.view();
        self.interrupt_current(&mut view);
        view.unavailable();
    }
    pub(super) async fn close(&self) -> Result<(), String> {
        self.retire();
        let mut receipt = self.closed.lock().await;
        if let Some(result) = receipt.as_ref() {
            return result.clone();
        }
        let result = if let Some(runtime) = self.runtime.lock().await.take() {
            release(runtime).await
        } else {
            Ok(())
        };
        *receipt = Some(result.clone());
        result
    }
    async fn run(
        &self,
        units: Vec<Unit>,
        sink: Option<QueryExportSink>,
        time_limit: Option<std::time::Duration>,
    ) -> Result<(), String> {
        let mut guard = self.runtime.lock().await;
        let Some(runtime) = guard.as_mut() else {
            self.view().end();
            return Err(super::TAB_GONE.into());
        };
        let mut export_receipt = Err("SQLite did not send the export statement.".into());
        let cancelled = self.view().cancelled.clone();
        // A batch the replaced page started before a reload kept this editor for its
        // export sends no further statement; the export's own batch carries its sink.
        let kept = || sink.is_none() && self.kept_for_export.load(Ordering::Acquire);
        for (index, unit) in units.into_iter().enumerate() {
            if cancelled.load(Ordering::Acquire) || self.retiring.load(Ordering::Acquire) || kept()
            {
                break;
            }
            if runtime.audit.begin_sql(Uuid::new_v4()).await.is_err() {
                self.view().entries()[index].message =
                    Some("The local activity journal could not admit this statement.".into());
                break;
            }
            let armed = {
                let mut view = self.view();
                if self.retiring.load(Ordering::Acquire)
                    || kept()
                    || cancelled.load(Ordering::Acquire)
                {
                    false
                } else {
                    view.entries()[index].state = EditorState::Running;
                    true
                }
            };
            if !armed {
                let _ = runtime.audit.finish(OperationState::Cancelled).await;
                break;
            }
            let editor = runtime.editor.clone();
            let flag = cancelled.clone();
            let capture = sink.clone();
            let directory = self.directory.clone();
            #[cfg(test)]
            let lose = self.lose_next_reply.swap(false, Ordering::AcqRel);
            let outcome = tokio::task::spawn_blocking(move || {
                let mut editor = editor.lock().ok()?;
                editor.set_time_limit(time_limit);
                // SQLite reports autocommit off exactly while a transaction is open on
                // this connection, which only the tab's own statements open or end.
                if let Some(sink) = &capture {
                    sink.dispatching(if editor.autocommit() {
                        datastratum_core::ExportTransaction::Idle
                    } else {
                        datastratum_core::ExportTransaction::Open
                    });
                }
                let mut output = capture.map(BlockingRows::new);
                let exporting = output.is_some();
                let mut saved = None;
                let mut file_error = None;
                let mut result = editor.execute_captured(&unit, flag, exporting, |event| {
                    match event {
                        StreamEvent::Columns(columns) => {
                            if let Some(output) = &mut output {
                                output.columns(columns)?;
                            }
                            saved = Some(SavedSet::new(columns));
                        }
                        StreamEvent::Row(row) => {
                            if let Some(saved) = &mut saved {
                                saved.push(&directory, &row);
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
                if let Some(saved) = &mut saved {
                    saved.finish(result.export_error.as_deref());
                }
                result.export_error = result.export_error.or(file_error);
                if let Some(output) = &mut output
                    && result.error.is_none()
                    && result.export_error.is_none()
                {
                    result.export_error = output.flush().err();
                }
                #[cfg(test)]
                if lose {
                    return None;
                }
                Some((result, saved))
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
            let receipt = outcome.as_ref().map(|(out, _)| out);
            let (state, operation) = match receipt {
                None => (EditorState::OutcomeUnknown, OperationState::OutcomeUnknown),
                Some(out) => match out.error.as_ref().map(|e| e.kind) {
                    None if out.export_error.is_some() && !out.dispatched => {
                        (EditorState::NotRun, OperationState::Failed)
                    }
                    None => (EditorState::Completed, OperationState::Completed),
                    Some(Failure::Interrupted) => {
                        (EditorState::Cancelled, OperationState::Cancelled)
                    }
                    Some(Failure::Unknown) => {
                        (EditorState::OutcomeUnknown, OperationState::OutcomeUnknown)
                    }
                    Some(_) => (EditorState::Failed, OperationState::Failed),
                },
            };
            let recorded = runtime
                .audit
                .finish_counted(operation, receipt.and_then(|o| o.affected_rows))
                .await;
            if sink.is_some() {
                export_receipt = if operation == OperationState::OutcomeUnknown {
                    Err(format!(
                        "{UNCONFIRMED_OUTCOME}SQLite did not confirm the statement outcome. Verify the database from a fresh query tab before retrying."
                    ))
                } else if recorded.is_err() {
                    Err("The local activity journal could not confirm SQLite's receipt.".into())
                } else if let Some(out) = receipt {
                    match (&out.error, &out.export_error) {
                        (Some(error), _) => Err(error.to_string()),
                        (None, Some(error)) => Err(error.clone()),
                        (None, None) => Ok(()),
                    }
                } else {
                    unreachable!("a missing receipt has an unconfirmed outcome")
                };
            }
            let mut view = self.view();
            if let Some((out, saved)) = outcome {
                view.observe(index, out, saved, state);
            } else {
                view.unavailable();
                let entry = &mut view.entries()[index];
                entry.state = state;
                entry.message = Some(
                    "The native worker did not confirm the outcome. Verify the database from a fresh query tab before retrying.".into(),
                );
            }
            if recorded.is_err() {
                view.unavailable();
                view.entries()[index]
                    .message
                    .get_or_insert_with(String::new)
                    .push_str(" The local activity journal could not confirm this receipt.");
            }
            if state != EditorState::Completed || !view.snapshot.available {
                break;
            }
        }
        let unavailable = {
            let mut view = self.view();
            view.end();
            !view.snapshot.available
        };
        drop(guard);
        if unavailable {
            let _ = self.close().await;
        }
        export_receipt
    }
}

async fn release(mut runtime: Runtime) -> Result<(), String> {
    let closed = tokio::task::spawn_blocking(move || {
        let editor = Arc::try_unwrap(runtime.editor)
            .map_err(|_| super::TAB_GONE)?
            .into_inner()
            .map_err(|_| super::TAB_GONE)?;
        editor
            .close()
            .map_err(|_e| "SQLite could not confirm closing the query connection.")
    })
    .await;
    let journal = runtime.audit.close().await;
    closed.map_err(|_| "SQLite editor shutdown was interrupted.")??;
    journal.map_err(|_| "The local activity journal could not close the query session.".into())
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
