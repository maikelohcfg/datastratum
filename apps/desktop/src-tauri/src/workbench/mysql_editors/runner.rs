use super::{
    Runtime, Tab, editor_range,
    results::{self, SavedSet},
};
use crate::query_export::UNCONFIRMED_OUTCOME;
use datastratum_core::{
    EditorScope, EditorState, EditorTransaction, MysqlEditorBatch, MysqlEditorSnapshot,
    MysqlEditorStatement, OperationState, QueryExportSink,
};
use datastratum_mysql::{EDITOR_BATCH_BYTES, EditorFailure, SessionState, StatementOutcome};
use datastratum_sql_text::Statement;
use std::sync::{Arc, MutexGuard, PoisonError, atomic::Ordering};
use uuid::Uuid;

pub(super) struct View {
    pub snapshot: MysqlEditorSnapshot,
    pub results: Vec<Vec<SavedSet>>,
    in_flight: Option<(usize, Uuid)>,
    remaining: usize,
}

impl View {
    pub(super) fn new(snapshot: MysqlEditorSnapshot) -> Self {
        Self {
            snapshot,
            results: vec![],
            in_flight: None,
            remaining: EDITOR_BATCH_BYTES,
        }
    }

    fn unavailable(&mut self) {
        self.snapshot.available = false;
        self.snapshot.autocommit = None;
        self.snapshot.sql_mode = None;
        self.snapshot.transaction = EditorTransaction::Unknown;
    }

    fn observed(&mut self, state: SessionState) {
        self.snapshot.sql_mode = datastratum_sql_text::mysql::validate_mode(&state.sql_mode)
            .is_ok()
            .then_some(state.sql_mode);
        self.snapshot.autocommit = Some(state.autocommit);
        self.snapshot.transaction = if state.in_transaction {
            EditorTransaction::Active
        } else {
            EditorTransaction::Idle
        };
    }

    fn end(&mut self) {
        self.in_flight = None;
        if let Some(batch) = &mut self.snapshot.batch {
            batch.active = false;
            for statement in &mut batch.statements {
                if statement.state == EditorState::Queued {
                    statement.state = EditorState::NotRun;
                }
            }
        }
    }

    fn stopped(&self) -> bool {
        !self.snapshot.available
            || self
                .snapshot
                .batch
                .as_ref()
                .is_none_or(|b| !b.active || b.cancel_requested)
    }

    fn message(&mut self, index: usize, state: EditorState, message: impl Into<String>) {
        if let Some(statement) = self
            .snapshot
            .batch
            .as_mut()
            .and_then(|b| b.statements.get_mut(index))
        {
            statement.state = state;
            statement.message = Some(message.into());
        }
    }
}

impl Tab {
    fn check_batch(&self, view: &View, mode: &str, previous: Option<&str>) -> Result<(), String> {
        if self.kept_for_export.load(Ordering::Acquire) {
            return Err(crate::query_export::KEPT_FOR_EXPORT.into());
        }
        if !view.snapshot.available
            || self.retiring.load(Ordering::Acquire)
            || view.snapshot.sql_mode.as_deref() != Some(mode)
        {
            return Err(
                "The editor session or SQL mode changed. Check the current session.".into(),
            );
        }
        if view.snapshot.batch.as_ref().is_some_and(|b| b.active)
            || view.snapshot.batch.as_ref().map(|b| b.id.as_str()) != previous
        {
            return Err(
                "This editor has a different or active run. Check its current status.".into(),
            );
        }
        Ok(())
    }

    pub(super) fn check_start(&self, mode: &str, previous: Option<&str>) -> Result<(), String> {
        self.check_batch(&self.view(), mode, previous)
    }

    fn start_batch(
        &self,
        statements: &[Statement],
        scope: EditorScope,
        mode: &str,
        previous: Option<&str>,
        run_id: String,
    ) -> Result<MysqlEditorSnapshot, String> {
        let mut view = self.view();
        self.check_batch(&view, mode, previous)?;
        let entries = statements
            .iter()
            .map(|s| MysqlEditorStatement {
                range: editor_range(s),
                state: EditorState::Queued,
                results: vec![],
                affected_rows: None,
                code: None,
                sqlstate: None,
                message: None,
                packet_too_large: false,
            })
            .collect();
        let batch = MysqlEditorBatch {
            id: run_id,
            scope,
            active: true,
            cancel_requested: false,
            cancel_message: None,
            statements: entries,
        };
        view.results = (0..statements.len()).map(|_| vec![]).collect();
        view.remaining = EDITOR_BATCH_BYTES;
        view.snapshot.batch = Some(batch);
        Ok(view.snapshot.clone())
    }

    pub(super) fn start(
        self: Arc<Self>,
        statements: Vec<Statement>,
        scope: EditorScope,
        mode: String,
        previous: Option<&str>,
        time_limit: Option<std::time::Duration>,
    ) -> Result<MysqlEditorSnapshot, String> {
        let snapshot = self.start_batch(
            &statements,
            scope,
            &mode,
            previous,
            Uuid::new_v4().to_string(),
        )?;
        tokio::spawn(async move {
            let _ = self.run(statements, mode, None, time_limit).await;
        });
        Ok(snapshot)
    }

    pub(super) async fn run_export(
        self: Arc<Self>,
        statements: Vec<Statement>,
        scope: EditorScope,
        mode: String,
        previous: Option<&str>,
        sink: QueryExportSink,
    ) -> Result<(), String> {
        self.current_revision().await?;
        if sink.is_cancelled() {
            return Err("Cancellation requested before dispatch.".into());
        }
        if sink.is_closed() {
            return Err("The export writer is no longer available.".into());
        }
        self.start_batch(
            &statements,
            scope,
            &mode,
            previous,
            sink.run_id().to_string(),
        )?;
        // Keep settling and recording the database outcome if the export caller disconnects.
        tokio::spawn(async move { self.run(statements, mode, Some(sink), None).await })
            .await
            .map_err(|_| {
                format!("{UNCONFIRMED_OUTCOME}The native SQL editor did not return a receipt.")
            })?
    }

    /// The view for closing: a run that panicked while holding it must not stop
    /// its own close.
    fn closing_view(&self) -> MutexGuard<'_, View> {
        self.view.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn retire(&self) {
        self.retiring.store(true, Ordering::Release);
        let mut view = self.closing_view();
        if let Some(b) = &mut view.snapshot.batch
            && b.active
        {
            b.cancel_requested = true;
        }
    }

    pub(super) async fn close(&self) -> Result<(), String> {
        self.retire();
        let mut receipt = self.closed.lock().await;
        if let Some(done) = receipt.as_ref() {
            return done.clone();
        }
        let active = self.closing_view().in_flight;
        if let Some((_, op)) = active {
            let _ = self.cancel.request(op).await;
        }
        // A stopped statement gives the session back at once. One the KILL did not
        // reach, for example because its connection could not be opened, runs on
        // and holds it: the tab closes without it, and the run, which finds the tab
        // retired, closes the session when its statement ends.
        // Until then the statement keeps its tab's place among the eight.
        let Ok(mut runtime) = tokio::time::timeout(CLOSE_WAIT, self.runtime.lock()).await else {
            if !self.orphaned.swap(true, Ordering::AcqRel) {
                self.orphans.fetch_add(1, Ordering::AcqRel);
            }
            return Err(UNCONFIRMED_CLOSE.into());
        };
        let runtime = runtime.take();
        let result = if let Some(runtime) = runtime {
            release(runtime).await
        } else {
            Ok(())
        };
        if self.orphaned.swap(false, Ordering::AcqRel) {
            self.orphans.fetch_sub(1, Ordering::AcqRel);
        }
        *receipt = Some(result.clone());
        result
    }

    pub(super) async fn request_cancel(&self, run: &str) -> Result<(), String> {
        let active = {
            let mut view = self.view();
            let active = view.in_flight;
            let batch = view
                .snapshot
                .batch
                .as_mut()
                .filter(|b| b.id == run)
                .ok_or("That run is no longer current.")?;
            if !batch.active || batch.cancel_requested {
                return Ok(());
            }
            batch.cancel_requested = true;
            if let Some((index, _)) = active {
                batch.statements[index].state = EditorState::Cancelling;
            }
            active
        };
        if let Some((_, op)) = active
            && let Err(error) = self.cancel.request(op).await
        {
            let mut view = self.view();
            if let Some(batch) = &mut view.snapshot.batch
                && batch.id == run
            {
                let mut message = error.to_string();
                if let Some(code) = error.code {
                    message.push_str(&format!(" ({code})"));
                }
                if let Some(state) = error.sqlstate {
                    message.push_str(&format!(" · SQLSTATE {state}"));
                }
                batch.cancel_message = Some(message);
            }
        }
        Ok(())
    }

    async fn run(
        self: &Arc<Self>,
        statements: Vec<Statement>,
        mode: String,
        export: Option<QueryExportSink>,
        time_limit: Option<std::time::Duration>,
    ) -> Result<(), String> {
        // A close that gave up waiting leaves the session to this run. If the run
        // unwinds, or its task is dropped, the guard still ends the session and its
        // lease. It is declared first, so the runtime lock below is dropped before it.
        let tab = Arc::clone(self);
        let late_close = LateClose(Some(move || {
            tauri::async_runtime::spawn(async move {
                let _ = tab.close().await;
            });
        }));
        let mut handle = self.runtime.lock().await;
        let Some(runtime) = handle.as_mut() else {
            late_close.disarm();
            self.view().end();
            return Err("This SQL editor session is no longer available.".into());
        };
        let mut exported = Err("The SQL statement was not dispatched.".into());
        // A batch the replaced page started before a reload kept this editor for its
        // export sends no further statement; the export's own batch carries its sink.
        let kept = || export.is_none() && self.kept_for_export.load(Ordering::Acquire);
        for (index, statement) in statements.into_iter().enumerate() {
            if self.retiring.load(Ordering::Acquire)
                || kept()
                || self.view().stopped()
                || export.as_ref().is_some_and(QueryExportSink::is_cancelled)
            {
                break;
            }
            if self.current_revision().await.is_err() {
                let mut view = self.view();
                view.unavailable();
                view.message(
                    index,
                    EditorState::NotRun,
                    "The saved profile revision could not be confirmed before dispatch.",
                );
                break;
            }
            let op = Uuid::new_v4();
            if runtime.audit.begin_sql(op).await.is_err() {
                self.view().message(
                    index,
                    EditorState::NotRun,
                    "The local journal could not admit this statement.",
                );
                break;
            }
            // The journal admission can await I/O. Recheck ownership before arming the wire operation.
            let current = self.current_revision().await.is_ok();
            let armed = {
                let mut view = self.view();
                if !current {
                    view.unavailable();
                }
                if self.retiring.load(Ordering::Acquire)
                    || kept()
                    || view.stopped()
                    || export.as_ref().is_some_and(QueryExportSink::is_cancelled)
                {
                    false
                } else if self.cancel.arm(op).is_err() {
                    view.message(
                        index,
                        EditorState::NotRun,
                        "The statement could not acquire this editor session.",
                    );
                    false
                } else {
                    view.in_flight = Some((index, op));
                    view.message(
                        index,
                        EditorState::Running,
                        "Running on this editor session.",
                    );
                    true
                }
            };
            if !armed {
                let _ = runtime.audit.finish(OperationState::Cancelled).await;
                break;
            }
            let original = statement.sql();
            let sql = datastratum_sql_text::mysql::transaction_control(original, &mode)
                .unwrap_or(original);
            let budget = self.view().remaining;
            let directory = self.profiles.directory();
            runtime.editor.set_time_limit(time_limit);
            if let Some(sink) = &export {
                sink.dispatching(export_transaction(&self.view().snapshot));
            }
            let outcome = if let Some(sink) = &export {
                let execute = runtime
                    .editor
                    .execute_streaming(op, sql, budget, &directory, sink);
                tokio::pin!(execute);
                let (outcome, result) = tokio::select! {
                    biased;
                    _ = sink.cancelled() => {
                        tokio::join!(self.request_cancel(sink.run_id()), &mut execute).1
                    }
                    done = &mut execute => done,
                };
                exported = result;
                // A CALL can open a transaction and leave it open: the state the
                // reply reports after it counts too. Publication waits for this run.
                sink.after_statement(after_transaction(outcome.state.as_ref()));
                outcome
            } else {
                runtime
                    .editor
                    .execute_retaining(op, sql, budget, &directory)
                    .await
            };
            let state = terminal(&outcome);
            let recorded = runtime
                .audit
                .finish_counted(operation_state(state), outcome.affected_rows)
                .await;
            let current =
                self.current_revision().await.is_ok() && !self.retiring.load(Ordering::Acquire);
            let mut view = self.view();
            #[cfg(test)]
            if UNWIND_AFTER_RECORD.swap(false, Ordering::AcqRel) {
                panic!("test: the run unwinds after recording its outcome, holding its view");
            }
            view.in_flight = None;
            if export.is_some() {
                if let Some(error) = &outcome.error {
                    let mut diagnostic = if state == EditorState::OutcomeUnknown {
                        format!("{UNCONFIRMED_OUTCOME}{error}")
                    } else {
                        error.to_string()
                    };
                    if let Some(code) = error.code {
                        diagnostic.push_str(&format!(" ({code})"));
                    }
                    if let Some(sqlstate) = &error.sqlstate {
                        diagnostic.push_str(&format!(" · SQLSTATE {sqlstate}"));
                    }
                    exported = Err(diagnostic);
                } else if recorded.is_err() {
                    exported = Err(
                        "The local journal could not confirm recording this query outcome.".into(),
                    );
                } else if !current {
                    exported = Err("The SQL editor source is no longer current.".into());
                } else if view.stopped() {
                    exported = Err("Cancellation requested.".into());
                }
            }
            let same_mode = outcome.state.as_ref().is_some_and(|s| s.sql_mode == mode);
            let keep_running = current && same_mode && recorded.is_ok() && outcome.error.is_none();
            apply_outcome(&mut view, index, state, outcome, current);
            if recorded.is_err() {
                append_message(
                    &mut view,
                    index,
                    "The local journal could not confirm recording this outcome.",
                );
                view.unavailable();
            } else if current && !same_mode && view.snapshot.available {
                append_message(
                    &mut view,
                    index,
                    "The session SQL mode changed. Remaining statements were not dispatched.",
                );
            }
            if !keep_running || view.stopped() {
                break;
            }
        }
        late_close.disarm();
        let retired = {
            let mut view = self.view();
            view.end();
            !view.snapshot.available || self.retiring.load(Ordering::Acquire)
        };
        drop(handle);
        if retired {
            let _ = self.close().await;
        }
        if export.is_some() { exported } else { Ok(()) }
    }
}

/// Calls its function when dropped unless disarmed: a run that does not reach its
/// end, because it unwinds or its task is dropped, still closes its tab.
struct LateClose<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> LateClose<F> {
    fn disarm(mut self) {
        self.0 = None;
    }
}

impl<F: FnOnce()> Drop for LateClose<F> {
    fn drop(&mut self) {
        if let Some(close) = self.0.take() {
            close();
        }
    }
}

/// Tests: the next run that records an outcome then panics while holding its view.
#[cfg(test)]
pub(super) static UNWIND_AFTER_RECORD: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

async fn release(mut runtime: Runtime) -> Result<(), String> {
    let (closed, journal) = tokio::join!(runtime.editor.close(), runtime.audit.close());
    closed.map_err(|_| "The database did not confirm closing the editor session.")?;
    journal.map_err(|_| "Could not release the local editor lease.".into())
}

/// How long a close waits, after its KILL QUERY, for the running statement to
/// give the session back.
pub(super) const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// A close that ended its wait while the statement still held the session.
pub(super) const UNCONFIRMED_CLOSE: &str = "The SQL tab closed, but the server did not confirm that its running statement stopped. The statement may still be running, and its outcome is unknown until it ends. If DataStratum is still running when it ends, its outcome is then recorded in the activity journal and the session closes. Check the data before you run it again.";

/// The message on a statement stopped at the display limit. It is reported as
/// cancelled and the batch stops.
pub(crate) const STOPPED_AT_CAP: &str = "DataStratum stopped this statement on the server when its result reached the display limit, and did not run the statements after it. The rows shown are the start of the result. Changes the statement made through stored functions were rolled back where the storage engine can roll them back; changes to non-transactional tables such as MyISAM, and AUTO_INCREMENT or sequence values, remain.";

fn terminal(out: &StatementOutcome) -> EditorState {
    match out.error.as_ref().map(|e| e.kind) {
        None | Some(EditorFailure::StateUnavailable) => EditorState::Completed,
        Some(EditorFailure::Unknown | EditorFailure::ResultPacketTooLarge) => {
            EditorState::OutcomeUnknown
        }
        Some(EditorFailure::Interrupted) => EditorState::Cancelled,
        Some(
            EditorFailure::Rejected
            | EditorFailure::Database
            | EditorFailure::Control
            | EditorFailure::TimeLimit,
        ) => EditorState::Failed,
    }
}
fn operation_state(state: EditorState) -> OperationState {
    match state {
        EditorState::Completed => OperationState::Completed,
        EditorState::Cancelled => OperationState::Cancelled,
        EditorState::OutcomeUnknown => OperationState::OutcomeUnknown,
        _ => OperationState::Failed,
    }
}
fn append_message(view: &mut View, index: usize, text: &str) {
    if let Some(statement) = view
        .snapshot
        .batch
        .as_mut()
        .and_then(|b| b.statements.get_mut(index))
    {
        let message = statement.message.get_or_insert_with(String::new);
        if !message.is_empty() {
            message.push(' ');
        }
        message.push_str(text);
    }
}
fn apply_outcome(
    view: &mut View,
    index: usize,
    state: EditorState,
    out: StatementOutcome,
    current: bool,
) {
    if current {
        if let Some(observed) = out.state {
            view.observed(observed);
        } else {
            view.unavailable();
        }
    } else {
        view.unavailable();
        for sets in &mut view.results {
            sets.clear();
        }
        for s in &mut view.snapshot.batch.as_mut().unwrap().statements {
            s.results.clear();
        }
    }
    let statement = &mut view.snapshot.batch.as_mut().unwrap().statements[index];
    statement.state = state;
    statement.affected_rows = out.affected_rows.map(|n| n.to_string());
    statement.message = Some(match &out.error {
        _ if out.stopped_at_cap => STOPPED_AT_CAP.into(),
        Some(error) if error.kind == EditorFailure::StateUnavailable => {
            "The server acknowledged the statement. Its subsequent session state could not be verified.".into()
        }
        Some(error) => error.to_string(),
        None => "The server acknowledged the statement.".into(),
    });
    if let Some(error) = out.error {
        statement.packet_too_large = error.kind == EditorFailure::ResultPacketTooLarge;
        statement.code = error.code;
        statement.sqlstate = error.sqlstate;
    }
    let mut limited = out.limited;
    let stopped_at_cap = out.stopped_at_cap;
    if current {
        view.remaining = view.remaining.saturating_sub(out.retained_bytes);
        let mut storage_unavailable = false;
        for set in out.sets {
            let summary = results::summary(&set);
            storage_unavailable |= set.storage_unavailable;
            limited |= summary.limited;
            view.results[index].push(Arc::new(set));
            statement.results.push(summary);
        }
        if storage_unavailable {
            append_message(
                view,
                index,
                "Temporary result storage was unavailable. Earlier retained rows are still available.",
            );
        } else if limited && !stopped_at_cap {
            append_message(
                view,
                index,
                "The result retention limit was reached. Additional rows were not kept.",
            );
        }
    } else {
        append_message(
            view,
            index,
            "This source is no longer current. Its result data was withdrawn.",
        );
    }
}

impl crate::workbench::page_editors::PageEditor for Tab {
    /// Retire the tab: its batch stops before its next statement.
    fn begin_close(&self) {
        self.retire();
    }

    /// The close sends the running statement's KILL QUERY, then ends the session.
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

/// The session's transaction state for a statement about to be sent, from the
/// server status the editor read after its last reply. A statement that commits
/// implicitly (DDL, for example) ends the transaction, and the state read after it
/// says so. With autocommit off the statement itself starts a transaction that
/// stays open after it, so it counts as open.
fn export_transaction(snapshot: &MysqlEditorSnapshot) -> datastratum_core::ExportTransaction {
    use datastratum_core::ExportTransaction as Export;
    if !snapshot.available {
        return Export::Unknown;
    }
    match (snapshot.autocommit, snapshot.transaction) {
        (_, EditorTransaction::Active | EditorTransaction::Failed) | (Some(false), _) => {
            Export::Open
        }
        (Some(true), EditorTransaction::Idle) => Export::Idle,
        _ => Export::Unknown,
    }
}

/// The session's transaction state as the exported statement's reply left it:
/// unknown when the editor could not read it.
fn after_transaction(state: Option<&SessionState>) -> datastratum_core::ExportTransaction {
    use datastratum_core::ExportTransaction as Export;
    match state {
        None => Export::Unknown,
        Some(state) if state.in_transaction || !state.autocommit => Export::Open,
        Some(_) => Export::Idle,
    }
}

#[cfg(test)]
mod late_close_tests {
    use super::LateClose;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_run_that_does_not_reach_its_end_closes_its_tab() {
        let closes = AtomicUsize::new(0);
        let close = || {
            closes.fetch_add(1, Ordering::SeqCst);
        };
        // The run's end disarms it.
        LateClose(Some(close)).disarm();
        assert_eq!(closes.load(Ordering::SeqCst), 0);
        // A dropped run, as when its task is dropped.
        drop(LateClose(Some(close)));
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        // A run that unwinds.
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = LateClose(Some(close));
            panic!("unwind");
        }));
        assert!(unwound.is_err());
        assert_eq!(closes.load(Ordering::SeqCst), 2);
    }
}
