//! Only this worker may use its editor's PostgreSQL Session.
mod estimate;

use super::*;
use datastratum_activity::{Action, Actor, Journal};
use datastratum_core::{OperationState, QueryExportChunk};
use datastratum_postgres::{
    Completion, EditorParameter, Error as PgError, Event, PageLimits, ToSql,
};
use std::time::Duration;

#[derive(Clone, Copy)]
struct Terminal {
    id: Uuid,
    state: OperationState,
    affected: Option<u64>,
    cancelling: bool,
    streamed: bool,
    verified_not_dispatched: bool,
}

impl Terminal {
    fn record(self, journal: &mut Journal) -> Result<(), datastratum_activity::Error> {
        let mut current = journal
            .current(self.id)?
            .ok_or(datastratum_activity::Error::Conflict)?;
        if current == self.state {
            return Ok(());
        }
        if self.streamed && current == OperationState::Running {
            journal.transition(self.id, current, OperationState::Streaming, None)?;
            current = OperationState::Streaming;
        }
        if self.cancelling && matches!(current, OperationState::Running | OperationState::Streaming)
        {
            journal.transition(self.id, current, OperationState::Cancelling, None)?;
            current = OperationState::Cancelling;
        }
        if self.verified_not_dispatched {
            journal.finish_without_dispatch(self.id, current, self.state)
        } else {
            journal.transition(self.id, current, self.state, self.affected)
        }
    }
}

pub(super) async fn audit_cancelling(activity: &Activity, id: Uuid) -> Result<(), crate::Error> {
    activity
        .record(move |log| {
            if let Some(current @ (OperationState::Running | OperationState::Streaming)) =
                log.current(id)?
            {
                log.transition(id, current, OperationState::Cancelling, None)?;
            }
            Ok(())
        })
        .await
}

async fn journal_started(activity: &Activity, id: Uuid) -> Result<(), EditorError> {
    activity
        .record(move |log| {
            log.transition(id, OperationState::Queued, OperationState::Running, None)
        })
        .await
        .map_err(|_| EditorError::Audit)
}

async fn release_outputs(shared: &Shared, previous: Option<Batch>) {
    let Some(batch) = previous else { return };
    let _ = shared
        .results
        .access(move |store| {
            for output in batch.outputs {
                let _ = store.release(&output.context);
            }
            Ok(())
        })
        .await;
}

/// How long a statement may keep running after its tab asked to close and requested its
/// cancellation. On a route that stopped delivering, neither the cancel nor the
/// statement's end can arrive, and the close would otherwise wait for as long.
pub const CLOSE_STATEMENT_WAIT: Duration = Duration::from_secs(2);

/// Run `work` to its end, unless the tab asks to close and `work` has not ended within
/// [`CLOSE_STATEMENT_WAIT`] after that. Then `work` is dropped, which retires a session
/// with a statement in flight, so its close is reported as unconfirmed. Returns whether
/// `work` ended.
async fn until_close(work: impl Future<Output = ()>, closed: &mut watch::Receiver<bool>) -> bool {
    let abandon = async {
        if closed.wait_for(|closed| *closed).await.is_ok() {
            tokio::time::sleep(CLOSE_STATEMENT_WAIT).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        biased;
        () = work => true,
        () = abandon => false,
    }
}

pub(super) async fn serve(
    mut session: Session,
    shared: Arc<Shared>,
    mut requests: mpsc::Receiver<Request>,
    mut closed: watch::Receiver<bool>,
    done: watch::Sender<Option<Result<(), EditorError>>>,
) {
    let mut pending = Vec::new();
    loop {
        // A close seen while a statement ran is already marked as seen.
        if *closed.borrow() {
            break;
        }
        let request = tokio::select! {
            biased;
            _ = closed.changed() => break,
            request = requests.recv() => match request { Some(r) => r, None => break },
        };
        let (submission, fingerprint, response, export) = match request {
            Request::Run {
                submission,
                fingerprint,
                response,
                export,
            } => (submission, fingerprint, response, export),
            Request::Estimate {
                submission,
                fingerprint,
                response,
            } => {
                let estimate = estimate::process(
                    &mut session,
                    &shared,
                    submission,
                    fingerprint,
                    response,
                    &mut pending,
                );
                if !until_close(estimate, &mut closed).await {
                    break;
                }
                continue;
            }
        };
        let accepted = accept(&session, &shared, submission, fingerprint, export.is_some()).await;
        shared.lock().admitting = false;
        match accepted {
            Ok(Some((statements, bindings, time_limit))) => {
                let _ = response.send(Ok(shared.snapshot(&shared.lock())));
                let batch = execute_batch(
                    &mut session,
                    &shared,
                    &statements,
                    &bindings,
                    &mut pending,
                    export,
                    time_limit,
                );
                if !until_close(batch, &mut closed).await {
                    break;
                }
            }
            Ok(None) => {
                let _ = response.send(Ok(shared.snapshot(&shared.lock())));
            }
            Err(error) => {
                let _ = response.send(Err(error));
            }
        }
    }
    let network = session.close().await;
    let previous = {
        let mut state = shared.lock();
        state.closed = true;
        state.observe_transaction(EditorTransaction::Unknown);
        state.batch.take()
    };
    release_outputs(&shared, previous).await;
    let lease = shared.lease.clone();
    let audit = shared
        .activity
        .record(move |j| {
            for observed in pending {
                observed.record(j)?;
            }
            j.end_session(&lease)
        })
        .await;
    done.send_replace(Some(match (network, audit) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(_), Ok(())) => Err(EditorError::Disconnect),
        (Ok(()), Err(_)) => Err(EditorError::Audit),
        (Err(_), Err(_)) => Err(EditorError::DisconnectAndAudit),
    }));
}

async fn accept(
    session: &Session,
    shared: &Shared,
    submission: Submission,
    fingerprint: [u8; 32],
    export: bool,
) -> Result<Option<(Vec<Statement>, Bindings, Option<Duration>)>, EditorError> {
    let Submission {
        previous,
        id,
        source,
        start,
        end,
        scope,
        bindings,
        time_limit,
    } = submission;
    if shared.check(&shared.lock(), previous, id, &fingerprint)? {
        return Ok(None);
    }
    if let Err(error) = validate_session(session, fixed_rollback(&source)) {
        shared
            .lock()
            .observe_transaction(transaction(session.transaction_status()));
        return Err(error);
    }
    let mode = match scope {
        EditorScope::Statement => Scope::Statement,
        EditorScope::Selection => Scope::Selection,
        EditorScope::All => Scope::All,
    };
    let (major, _, _) = session.editor_dialect().map_err(|_| EditorError::Dialect)?;
    let statements = tokio::task::spawn_blocking(move || {
        let statements = datastratum_sql_text::plan(&source, start, end, mode)?;
        datastratum_sql_text::validate_server_syntax(&statements, major)?;
        Ok::<_, datastratum_sql_text::Error>(statements)
    })
    .await
    .map_err(|_| EditorError::Worker)??;
    if export && statements.len() != 1 {
        return Err(EditorError::ExportStatement);
    }
    // Check the complete selected scope before reserving a receipt or dispatching
    // an earlier statement that could independently commit.
    bindings.check_scope(&statements)?;
    let mut batch = shared.batch(id, fingerprint, scope, &statements);
    let planned: Vec<_> = batch
        .outputs
        .iter()
        .map(|output| output.context.clone())
        .collect();
    // Audit admission is atomic. History is optional, even if its private file
    // cannot be read or written. Only parsed statements can reach the projector.
    let reserved = shared
        .activity
        .record(move |j| {
            let ticket = match j.begin_editor_batch(&planned) {
                Ok(ticket) => ticket,
                Err(datastratum_activity::Error::AlreadyRegistered) => return Ok(None),
                Err(error) => return Err(error),
            };
            let capture = j.history_capture(ticket, scope, || {
                statements
                    .iter()
                    .map(|statement| {
                        let (kind, template) = datastratum_sql_text::history_template(statement);
                        datastratum_activity::HistoryProjection { kind, template }
                    })
                    .collect()
            });
            Ok(Some((statements, capture.is_err())))
        })
        .await;
    let (statements, history_unavailable) = match reserved {
        Ok(Some(result)) => result,
        Ok(None) => return Err(EditorError::Stale),
        Err(_) => {
            shared.lock().audit_blocked = true;
            return Err(EditorError::Audit);
        }
    };
    if history_unavailable {
        batch.view.history_warning = Some("Local query history could not record this run.".into());
    }
    let old = {
        let mut state = shared.lock();
        if state.closed {
            batch.view.cancel_requested = true;
        }
        state.batch.replace(batch)
    };
    release_outputs(shared, old).await;
    Ok(Some((statements, bindings, time_limit)))
}

fn stopped(shared: &Shared) -> bool {
    let state = shared.lock();
    state.closed
        || state.audit_blocked
        || state.batch.as_ref().is_none_or(|b| b.view.cancel_requested)
}

async fn flush(shared: &Shared, observations: &mut Vec<Terminal>) -> bool {
    if observations.is_empty() {
        return true;
    }
    let copy = observations.clone();
    let result = shared
        .activity
        .record(move |j| {
            for observed in copy {
                observed.record(j)?;
            }
            Ok(())
        })
        .await;
    if result.is_ok() {
        observations.clear();
        true
    } else {
        shared.lock().audit_blocked = true;
        false
    }
}

pub(super) async fn verify_guard(shared: &Shared) -> Result<(), EditorError> {
    if let Some(guard) = &shared.guard
        && !matches!(
            tokio::time::timeout(Duration::from_secs(5), guard()).await,
            Ok(Ok(()))
        )
    {
        return Err(EditorError::Target);
    }
    Ok(())
}

async fn execute_batch(
    session: &mut Session,
    shared: &Arc<Shared>,
    input: &[Statement],
    bindings: &Bindings,
    pending: &mut Vec<Terminal>,
    export: Option<QueryExportSink>,
    time_limit: Option<Duration>,
) {
    let mut next = 0;
    for (index, statement) in input.iter().enumerate() {
        if stopped(shared) {
            break;
        }
        let context = shared.lock().batch.as_ref().expect("owned batch").outputs[index]
            .context
            .clone();
        let id = Uuid::parse_str(&context.operation_id).expect("native operation id");
        if validate_session(session, input.len() == 1 && fixed_rollback(statement.sql())).is_err() {
            shared.lock().batch.as_mut().expect("owned batch").view.statements[index].message =
                Some("PostgreSQL session or lexical settings changed. Open a fresh editor before running more SQL.".into());
            break;
        }
        // Do not send even Parse/Describe text to a saved target whose revision has changed.
        if let Err(error) = verify_guard(shared).await {
            shared
                .lock()
                .batch
                .as_mut()
                .expect("owned batch")
                .view
                .statements[index]
                .message = Some(error.to_string());
            break;
        }
        if stopped(shared) {
            break;
        }
        let owner = context.clone();
        let retained = shared
            .results
            .access(move |store| store.open_paged(owner, PageLimits::default().max_bytes()))
            .await
            .is_ok();
        if !retained && export.is_none() {
            shared
                .lock()
                .batch
                .as_mut()
                .expect("owned batch")
                .view
                .statements[index]
                .message =
                Some("Result storage is unavailable. The statement was not dispatched.".into());
            break;
        }
        if stopped(shared) {
            break;
        }
        if journal_started(&shared.activity, id).await.is_err() {
            let mut state = shared.lock();
            state.audit_blocked = true;
            state.batch.as_mut().expect("owned batch").view.statements[index].message = Some(
                "The operation journal is unavailable. The statement was not dispatched.".into(),
            );
            break;
        }

        let preview = Arc::new(std::sync::atomic::AtomicBool::new(retained));
        // A plain read outside an open transaction is stopped on the server once
        // its result reaches the display cap. Cancelling inside a transaction block
        // would abort the operator's transaction, so such a result is still read to
        // its end and the rows past the cap are discarded.
        let stoppable = export.is_none()
            && session.transaction_status() == TransactionStatus::Idle
            && datastratum_core::stoppable_read(statement.sql());
        let capped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // The tab owns its session, so only the run's own statements change this
        // state between this read and the statement's dispatch.
        if let Some(sink) = &export {
            sink.dispatching(match session.transaction_status() {
                TransactionStatus::Idle => datastratum_core::ExportTransaction::Idle,
                TransactionStatus::Active | TransactionStatus::Failed => {
                    datastratum_core::ExportTransaction::Open
                }
                TransactionStatus::Unknown => datastratum_core::ExportTransaction::Unknown,
            });
        }
        let (result, delivery_failure) = match session.operation() {
            Err(error) => (Err(error), None),
            Ok(operation) => {
                let cancelled = {
                    let mut state = shared.lock();
                    let cancelled = state.closed
                        || state
                            .batch
                            .as_ref()
                            .expect("owned batch")
                            .view
                            .cancel_requested;
                    if !cancelled {
                        state.native_cancel = Some((id, operation.cancellation()));
                        state.batch.as_mut().expect("owned batch").view.statements[index].state =
                            EditorState::Running;
                    }
                    cancelled
                };
                if cancelled {
                    (Err(PgError::CancelledBeforeDispatch), None)
                } else {
                    let failure = Arc::new(Mutex::new(None));
                    let owner = context.clone();
                    let values: Vec<_> = statement
                        .parameters()
                        .iter()
                        .map(|key| EditorParameter::new(bindings.0[key].as_deref()))
                        .collect();
                    let params: Vec<&(dyn ToSql + Sync)> =
                        values.iter().map(|value| value as _).collect();
                    // A file export writes text. Refuse binary-only columns
                    // after Describe and before the statement runs.
                    let operation = if export.is_some() {
                        operation.require_text_values()
                    } else {
                        operation
                    };
                    let stop = stoppable.then(|| operation.cancellation());
                    let result = operation
                        .run_within(
                            statement.sql(),
                            &params,
                            // An export sends rows that arrive slowly without
                            // waiting for a full page, so its stall check sees them.
                            if export.is_some() {
                                PageLimits::default()
                                    .sending_after(datastratum_core::EXPORT_PAGE_WAIT)
                            } else {
                                PageLimits::default()
                            },
                            time_limit,
                            |event| {
                                let shared = shared.clone();
                                let owner = owner.clone();
                                let failure = failure.clone();
                                let export = export.clone();
                                let preview = preview.clone();
                                let stop = stop.clone();
                                let capped = capped.clone();
                                async move {
                                    let cap = Cap { stop, capped };
                                    receive_event(
                                        &shared, index, id, owner, event, export, preview, cap,
                                    )
                                    .await
                                    .map_err(|error| {
                                        *failure.lock().expect("delivery observation") =
                                            Some(error);
                                        PgError::ConsumerClosed
                                    })
                                }
                            },
                        )
                        .await;
                    let observed = failure.lock().expect("delivery observation").take();
                    let result = if matches!(observed, Some(EditorError::Stopped))
                        && matches!(result, Err(PgError::ConsumerClosedBeforeDispatch))
                    {
                        Err(PgError::CancelledBeforeDispatch)
                    } else {
                        result
                    };
                    (result, observed)
                }
            }
        };
        let state = result
            .as_ref()
            .map_or_else(|e| e.operation_state(), |_| OperationState::Completed);
        let stopped_at_cap = capped.load(std::sync::atomic::Ordering::Acquire)
            && matches!(&result, Err(PgError::Database { sqlstate, .. }) if sqlstate == "57014");
        let should_stop = result.is_err();
        let (affected, cancelling, streamed, verified_not_dispatched) = {
            let mut live = shared.lock();
            live.native_cancel = None;
            live.observe_transaction(transaction(session.transaction_status()));
            let batch = live.batch.as_mut().expect("owned batch");
            let retained_rows = batch.outputs[index].retained_rows;
            let view = &mut batch.view.statements[index];
            let affected = if stopped_at_cap {
                // The server ended the statement because DataStratum asked it to,
                // once the retained result reached the display cap. It is reported
                // as cancelled, as in the journal, with the rows that were kept, and
                // the batch stops: the statement did not run to its end, so the
                // statements after it might depend on work it did not do.
                view.state = EditorState::Cancelled;
                view.rows = retained_rows.to_string();
                view.retained_rows = Some(view.rows.clone());
                view.message = Some(STOPPED_AT_CAP.into());
                None
            } else {
                render(view, result, statement, delivery_failure)
            };
            if export.is_some()
                && !preview.load(std::sync::atomic::Ordering::Relaxed)
                && view.retained_rows.is_none()
            {
                let note = "The editor could not retain the full preview. See the export job for file status.";
                if let Some(message) = &mut view.message {
                    message.push(' ');
                    message.push_str(note);
                } else {
                    view.message = Some(note.into());
                }
            }
            (
                affected,
                batch.view.cancel_requested,
                view.pages > 0,
                view.state == EditorState::NotRun,
            )
        };
        pending.push(Terminal {
            id,
            state,
            affected,
            cancelling,
            streamed,
            verified_not_dispatched,
        });
        let owner = context;
        let _ = shared
            .results
            .access(move |store| store.finish(&owner, state))
            .await;
        let audited = flush(shared, pending).await;
        next = index + 1;
        if !audited {
            let mut s = shared.lock();
            let statement = &mut s.batch.as_mut().expect("owned batch").view.statements[index];
            let message = statement.message.get_or_insert_with(String::new);
            message
                .push_str(" The terminal audit write is pending. No further statements will run.");
        }
        if !audited || should_stop {
            break;
        }
    }
    {
        let mut state = shared.lock();
        state.observe_transaction(transaction(session.transaction_status()));
        let batch = state.batch.as_mut().expect("owned batch");
        for (view, output) in batch
            .view
            .statements
            .iter_mut()
            .zip(&batch.outputs)
            .skip(next)
        {
            view.state = EditorState::NotRun;
            pending.push(Terminal {
                id: Uuid::parse_str(&output.context.operation_id).expect("native operation id"),
                state: OperationState::Cancelled,
                affected: None,
                cancelling: false,
                streamed: false,
                verified_not_dispatched: true,
            });
        }
    }
    let _ = flush(shared, pending).await;
    shared
        .lock()
        .batch
        .as_mut()
        .expect("owned batch")
        .view
        .active = false;
}

/// The message on a result whose statement DataStratum stopped at the display cap.
pub const STOPPED_AT_CAP: &str = "DataStratum stopped this statement on the server when its result reached the display limit, and did not run the statements after it. The rows shown are the start of the result. Changes the statement made through functions were rolled back; effects PostgreSQL cannot roll back, such as sequence values, remain.";

/// What to do when a result reaches the display cap.
struct Cap {
    /// Present for a plain read outside a transaction block: ask the server to stop.
    stop: Option<datastratum_postgres::Cancellation>,
    /// Set once the stop was sent.
    capped: Arc<std::sync::atomic::AtomicBool>,
}

#[allow(clippy::too_many_arguments)]
async fn receive_event(
    shared: &Shared,
    index: usize,
    id: Uuid,
    context: OperationContext,
    event: Event,
    export: Option<QueryExportSink>,
    preview: Arc<std::sync::atomic::AtomicBool>,
    cap: Cap,
) -> Result<(), EditorError> {
    use std::sync::atomic::Ordering;
    match event {
        Event::Columns(columns) => {
            let Some(sink) = export else {
                return receive(shared, index, id, context, Event::Columns(columns)).await;
            };
            receive(shared, index, id, context, Event::Columns(columns.clone())).await?;
            if !columns.is_empty() && !sink.is_closed() {
                let _ = sink.send(QueryExportChunk::Columns(columns)).await;
            }
        }
        Event::Page(page) => {
            if let Some(sink) = &export
                && !sink.is_closed()
            {
                let _ = sink.send(QueryExportChunk::Rows(page.rows.clone())).await;
            }
            if preview.load(Ordering::Relaxed)
                && let Err(error) = receive(shared, index, id, context, Event::Page(page)).await
            {
                // A preview quota or storage error ends retention. For a plain read
                // the server is asked to stop; otherwise the driver reads the rest of
                // the result and discards it, so its outcome is still confirmed.
                if export.is_none()
                    && !matches!(error, EditorError::RetentionQuota | EditorError::Storage)
                {
                    return Err(error);
                }
                preview.store(false, Ordering::Relaxed);
                // A stop that failed after it may have been sent stays marked:
                // a cancellation error that follows can only be this stop.
                if matches!(error, EditorError::RetentionQuota)
                    && let Some(stop) = &cap.stop
                    && !cap.capped.swap(true, Ordering::AcqRel)
                    && matches!(
                        stop.request_stop().await,
                        Ok(dispatch) if dispatch != datastratum_postgres::CancelDispatch::Requested
                    )
                {
                    cap.capped.store(false, Ordering::Release);
                }
            }
        }
    }
    Ok(())
}

async fn receive(
    shared: &Shared,
    index: usize,
    id: Uuid,
    context: OperationContext,
    event: Event,
) -> Result<(), EditorError> {
    match event {
        Event::Columns(columns) => {
            // Parse/Describe can wait on a table lock. Authorize the captured
            // target after that wait, directly before the driver's Bind/Execute.
            verify_guard(shared).await?;
            if stopped(shared) {
                return Err(EditorError::Stopped);
            }
            let mut state = shared.lock();
            let output = &mut state.batch.as_mut().expect("owned batch").outputs[index];
            output.columns = columns;
            output.described = true;
        }
        Event::Page(page) => {
            let count = page.rows.len() as u64;
            let result = shared
                .results
                .access(move |store| store.append(&context, page))
                .await;
            if matches!(
                result,
                Err(EditorError::RetentionQuota | EditorError::Storage)
            ) {
                let mut state = shared.lock();
                let batch = state.batch.as_mut().expect("owned batch");
                batch.view.statements[index].retained_rows =
                    Some(batch.outputs[index].retained_rows.to_string());
            }
            result?;
            let first = {
                let mut state = shared.lock();
                let batch = state.batch.as_mut().expect("owned batch");
                let view = &mut batch.view.statements[index];
                let output = &mut batch.outputs[index];
                let first = output.first_rows.is_empty();
                output.first_rows.push(output.retained_rows + 1);
                output.retained_rows += count;
                view.pages = output.first_rows.len() as u32;
                view.rows = output.retained_rows.to_string();
                if view.state == EditorState::Running {
                    view.state = EditorState::Streaming;
                }
                first
            };
            if first {
                shared
                    .activity
                    .record(move |j| {
                        if j.current(id)? == Some(OperationState::Running) {
                            j.transition(
                                id,
                                OperationState::Running,
                                OperationState::Streaming,
                                None,
                            )?;
                        }
                        Ok(())
                    })
                    .await
                    .map_err(|_| EditorError::Audit)?;
            }
        }
    }
    Ok(())
}

fn completed(view: &mut EditorStatement, result: Completion) -> Option<u64> {
    view.state = EditorState::Completed;
    view.rows = result.returned_rows.to_string();
    view.command_tag = result.command_tag;
    view.affected_rows = result.affected_rows.map(|n| n.to_string());
    result.affected_rows
}

fn render(
    view: &mut EditorStatement,
    result: Result<Completion, PgError>,
    stmt: &Statement,
    delivery_failure: Option<EditorError>,
) -> Option<u64> {
    let error = match result {
        Ok(result) => return completed(view, result),
        Err(error) => error,
    };
    if matches!(delivery_failure, Some(EditorError::Target))
        && matches!(error, PgError::ConsumerClosedBeforeDispatch)
    {
        view.state = EditorState::NotRun;
        view.message = Some(EditorError::Target.to_string());
        return None;
    }
    if matches!(error, PgError::NoTextForm(_)) {
        view.state = EditorState::NotRun;
        view.message = Some(error.to_string());
        return None;
    }
    match error {
        PgError::Delivery { completion, .. } => {
            let affected = completed(view, completion);
            view.message = Some("PostgreSQL confirmed completion. Delivery of the final result page failed. Earlier stored pages remain available.".into());
            return affected;
        }
        PgError::TransactionRolledBack { .. } => {
            view.state = EditorState::Failed;
            view.command_tag = Some("ROLLBACK".into());
            view.message = Some("PostgreSQL rolled back the requested commit.".into());
        }
        other => {
            view.state = match other.operation_state() {
                OperationState::Cancelled => EditorState::Cancelled,
                OperationState::OutcomeUnknown => EditorState::OutcomeUnknown,
                _ => EditorState::Failed,
            };
            let message = match other {
                PgError::Database {
                    sqlstate, position, ..
                } => {
                    let message = match position.and_then(|p| stmt.error_offset(p)) {
                        Some(offset) => format!(
                            "PostgreSQL reported SQLSTATE {sqlstate} at UTF-16 offset {offset} in the captured document."
                        ),
                        None => format!("PostgreSQL reported SQLSTATE {sqlstate}."),
                    };
                    view.sqlstate = Some(sqlstate);
                    message
                }
                _ if delivery_failure.is_some() => {
                    "Result delivery failed. Verify the database outcome before retrying the SQL."
                        .into()
                }
                _ => other.to_string(),
            };
            view.message = Some(message);
        }
    }
    None
}
