use super::*;
use datastratum_postgres::EstimateError;

struct Accepted {
    statement: Statement,
    bindings: Bindings,
    cancel: watch::Receiver<bool>,
    snapshot: EditorPlanSnapshot,
}

async fn admit(
    session: &Session,
    shared: &Shared,
    submission: Submission,
    fingerprint: [u8; 32],
) -> Result<Accepted, EditorError> {
    shared.check_plan(&shared.lock(), &submission, &fingerprint)?;
    if let Err(error) = validate_session(session, false) {
        shared
            .lock()
            .observe_transaction(transaction(session.transaction_status()));
        return Err(error);
    }
    let Submission {
        id,
        source,
        start,
        end,
        scope,
        bindings,
        ..
    } = submission;
    let mode = match scope {
        EditorScope::Statement => Scope::Statement,
        EditorScope::Selection => Scope::Selection,
        EditorScope::All => Scope::All,
    };
    let statement = tokio::task::spawn_blocking(move || {
        datastratum_sql_text::plan_estimate(&source, start, end, mode)
    })
    .await
    .map_err(|_| EditorError::Worker)??;
    bindings.check_scope(std::slice::from_ref(&statement))?;
    verify_guard(shared).await?;
    let context = shared.context(id);
    let lease = shared.lease.clone();
    let reserved = shared
        .activity
        .record(move |j| {
            if j.current(id)?.is_some() {
                return Ok(false);
            }
            j.begin_running(&lease, &context, Actor::Desktop, Action::Estimate)?;
            Ok(true)
        })
        .await;
    match reserved {
        Ok(true) => {}
        Ok(false) => return Err(EditorError::Stale),
        Err(_) => {
            shared.lock().audit_blocked = true;
            return Err(EditorError::Audit);
        }
    }
    let mut state = shared.lock();
    let (sender, cancel) = watch::channel(state.closed);
    let snapshot = EditorPlanSnapshot {
        id: id.to_string(),
        editor_id: shared.lease.id().to_string(),
        connection_id: shared.connection.profile.to_string(),
        connection_revision: shared.revision,
        scope,
        range: EditorRange {
            from: statement.from,
            to: statement.to,
            start_line: statement.start_line,
            end_line: statement.end_line,
        },
        transaction: state.transaction,
        state: if state.closed {
            EditorPlanState::Cancelling
        } else {
            EditorPlanState::Planning
        },
        root: None,
        sqlstate: None,
        message: None,
    };
    state.plan = Some(PlanReceipt {
        id,
        fingerprint,
        snapshot: snapshot.clone(),
        cancel: sender,
        native_json: None,
    });
    Ok(Accepted {
        statement,
        bindings,
        cancel,
        snapshot,
    })
}

pub(super) async fn process(
    session: &mut Session,
    shared: &Arc<Shared>,
    submission: Submission,
    fingerprint: [u8; 32],
    response: oneshot::Sender<Result<EditorPlanSnapshot, EditorError>>,
    pending: &mut Vec<Terminal>,
) {
    let id = submission.id;
    let accepted = admit(session, shared, submission, fingerprint).await;
    shared.lock().admitting = false;
    let accepted = match accepted {
        Ok(accepted) => accepted,
        Err(error) => {
            let _ = response.send(Err(error));
            return;
        }
    };
    let Accepted {
        statement,
        bindings,
        cancel,
        mut snapshot,
    } = accepted;
    let _ = response.send(Ok(snapshot.clone()));
    let values: Vec<_> = statement
        .parameters()
        .iter()
        .map(|key| EditorParameter::new(bindings.0[key].as_deref()))
        .collect();
    let params: Vec<&(dyn ToSql + Sync)> = values.iter().map(|v| v as _).collect();
    let result = session
        .estimate_plan(&statement, &params, cancel, || async {
            verify_guard(shared).await.is_ok()
        })
        .await;
    let mut native_json = None;
    let terminal = match result {
        Ok(plan) => {
            snapshot.root = Some(plan.root);
            native_json = Some(plan.native_json);
            snapshot.state = EditorPlanState::Completed;
            OperationState::Completed
        }
        Err(error) => {
            let (view, state, sqlstate, message) = match error {
                EstimateError::Cancelled(code) => (
                    EditorPlanState::Cancelled,
                    OperationState::Cancelled,
                    code,
                    "The estimate was cancelled.".into(),
                ),
                EstimateError::Unavailable => (
                    EditorPlanState::Unavailable,
                    OperationState::OutcomeUnknown,
                    None,
                    error.to_string(),
                ),
                EstimateError::Database(code) => {
                    let message = match code.as_str() {
                        "42P18" => {
                            "PostgreSQL could not determine a parameter type. Add an explicit cast."
                        }
                        "22P02" => "A supplied value is invalid for its PostgreSQL type.",
                        "42501" => "The current PostgreSQL role lacks the required privilege.",
                        "55P03" => "The estimate reached the PostgreSQL lock timeout.",
                        "57014" => "PostgreSQL stopped planning before returning an estimate.",
                        _ => "PostgreSQL could not produce an estimate.",
                    };
                    (
                        EditorPlanState::Failed,
                        OperationState::Failed,
                        Some(code),
                        message.into(),
                    )
                }
                _ => (
                    EditorPlanState::Failed,
                    OperationState::Failed,
                    None,
                    error.to_string(),
                ),
            };
            snapshot.state = view;
            snapshot.sqlstate = sqlstate;
            snapshot.message = Some(message);
            state
        }
    };
    snapshot.transaction = transaction(session.transaction_status());
    let cancelling = shared
        .lock()
        .plan
        .as_ref()
        .is_some_and(|p| *p.cancel.borrow());
    pending.push(Terminal {
        id,
        state: terminal,
        affected: None,
        cancelling,
        streamed: false,
        verified_not_dispatched: false,
    });
    if !flush(shared, pending).await {
        snapshot
            .message
            .get_or_insert_default()
            .push_str(" The terminal audit write is pending.");
    }
    let mut state = shared.lock();
    state.observe_transaction(snapshot.transaction);
    let retain_native_json = !state.closed && state.transaction != EditorTransaction::Unknown;
    let plan = state.plan.as_mut().expect("worker owns plan");
    plan.snapshot = snapshot;
    plan.native_json = native_json.filter(|_| retain_native_json);
}
