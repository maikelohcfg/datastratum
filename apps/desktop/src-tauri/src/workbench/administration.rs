//! Live PostgreSQL administration reads are scoped to one Explorer connection.
use super::{Connected, EditorSource, State, Workbench};
use datastratum_activity::Action;
use datastratum_application::{Activity, read_activity::ReadActivity};
use datastratum_core::{
    AdminData, AdminError, AdminErrorKind as Kind, AdminObservation, AdminReadError, AdminSource,
    OperationState,
};
use datastratum_postgres::administration::{self, Identity};
use std::time::Duration;
use tokio::sync::MutexGuard;
use uuid::Uuid;

/// The connection retains only a refresh receipt. Session and privilege data stays transient.
pub(super) struct Receipt {
    id: String,
    identity: Identity,
}

fn error(kind: Kind, message: &str) -> AdminError {
    AdminError {
        kind,
        message: message.to_owned(),
        sqlstate: None,
    }
}

fn stale() -> AdminError {
    error(
        Kind::Stale,
        "The PostgreSQL connection or its authority changed. Reopen Administration from the current database.",
    )
}

fn unavailable() -> AdminError {
    error(
        Kind::Unavailable,
        "The administration observation is unavailable. Refresh to read it again.",
    )
}

fn read_error(e: AdminError, retain_for_observation: Option<String>) -> AdminReadError {
    AdminReadError {
        kind: e.kind,
        message: e.message,
        sqlstate: e.sqlstate,
        retain_for_observation,
    }
}

fn checked_connection<'a>(
    state: &'a mut State,
    source: &AdminSource,
) -> Result<&'a mut Connected, AdminError> {
    let State::Connected(c) = state else {
        return Err(stale());
    };
    if c.target.connection_id != source.connection_id
        || c.target.connection_revision != source.connection_revision
        || c.target.session_id != source.session_id
        || c.target.database != source.database
        || c.metadata.transaction_status() != datastratum_postgres::TransactionStatus::Idle
    {
        return Err(stale());
    }
    Ok(c)
}

async fn authority<'a>(
    workbench: &'a Workbench,
    source: &AdminSource,
) -> Result<(MutexGuard<'a, State>, Identity), AdminError> {
    let mut state = workbench.state.lock().await;
    workbench
        .check_saved_source(&mut state)
        .await
        .map_err(|_| stale())?;
    let c = checked_connection(&mut state, source)?;
    let identity = c.metadata.administration_identity().await?;
    if identity.database != source.database {
        return Err(stale());
    }
    // A profile can be edited while the identity query is running.
    workbench
        .check_saved_source(&mut state)
        .await
        .map_err(|_| stale())?;
    checked_connection(&mut state, source)?;
    Ok((state, identity))
}

struct Failure {
    error: AdminError,
    retainable: bool,
}

impl From<AdminError> for Failure {
    fn from(error: AdminError) -> Self {
        Self {
            error,
            retainable: false,
        }
    }
}

async fn read(connector: EditorSource, expected: &Identity) -> Result<AdminData, Failure> {
    let mut live = connector.open_with_diagnostic().await.map_err(|failure| {
        let code = failure.sqlstate.as_deref();
        let denied = code.is_some_and(|s| s == "42501" || s.starts_with("28"));
        // Resource exhaustion and temporarily unavailable PostgreSQL cannot yield a
        // newer observation. Credentials, TLS failures and unknown causes clear old data.
        let retainable = code.is_some_and(|s| s.starts_with("53") || s == "57P03");
        let problem = if denied {
            error(
                Kind::Denied,
                "PostgreSQL denied the administration connection.",
            )
        } else {
            unavailable()
        };
        Failure {
            error: AdminError {
                sqlstate: failure.sqlstate,
                ..problem
            },
            retainable,
        }
    })?;
    let observed = administration::observe(&mut live.session, expected).await;
    let closed = live.session.close().await;
    let data = observed?;
    closed.map_err(|_| unavailable())?;
    Ok(data)
}

fn after_cleanup<T>(result: Result<T, Failure>, cleaned: bool) -> Result<T, Failure> {
    if cleaned {
        return result;
    }
    // Preserve a native error and its SQLSTATE. A housekeeping failure never
    // authorizes redisplay of a previous roster, including after a partial denial.
    match result {
        Err(failed) => Err(failed.error.into()),
        Ok(_) => Err(unavailable().into()),
    }
}

async fn observe_with_activity(
    connector: EditorSource,
    activity: Activity,
    connection: Uuid,
    revision: u32,
    request: Uuid,
    expected: &Identity,
) -> Result<AdminData, Failure> {
    let mut log = ReadActivity::open(activity, connection, revision)
        .await
        .map_err(|_| unavailable())?;
    let result = if log.begin_read(Action::Metadata, request).await.is_ok() {
        let observed = tokio::time::timeout(Duration::from_secs(30), read(connector, expected))
            .await
            .unwrap_or_else(|_| {
                Err(error(Kind::Timeout, "The administration observation timed out.").into())
            });
        let terminal = if observed.is_ok() {
            OperationState::Completed
        } else {
            OperationState::Failed
        };
        after_cleanup(observed, log.finish(terminal).await.is_ok())
    } else {
        Err(unavailable().into())
    };
    after_cleanup(result, log.close().await.is_ok())
}

#[tauri::command]
pub(crate) async fn pg_admin_observe(
    workbench: crate::workspaces::Scoped<Workbench>,
    source: AdminSource,
    previous_observation_id: Option<String>,
) -> Result<AdminObservation, AdminReadError> {
    let clear = |e| read_error(e, None);
    let (mut state, identity) = authority(&workbench, &source).await.map_err(clear)?;
    let c = checked_connection(&mut state, &source).map_err(clear)?;
    let mut receipt = c.administration.clone().try_lock_owned().map_err(|_| {
        clear(error(
            Kind::Busy,
            "An administration observation is already running.",
        ))
    })?;
    let connector = c.editors.source.clone();
    let activity = c.editors.activity.clone();
    drop(state);
    let connection = Uuid::parse_str(&source.connection_id).map_err(|_| clear(stale()))?;
    let request = Uuid::new_v4();
    let result = observe_with_activity(
        connector,
        activity,
        connection,
        source.connection_revision,
        request,
        &identity,
    )
    .await;
    // Verify the original Explorer again even on failure. A failed refresh may retain
    // data only for its exact prior receipt, same live authority and a transient failure.
    let (_catalog, current) = authority(&workbench, &source).await.map_err(clear)?;
    if current != identity {
        *receipt = None;
        return Err(clear(stale()));
    }
    match result {
        Ok(data) => {
            let observation_id = request.to_string();
            *receipt = Some(Receipt {
                id: observation_id.clone(),
                identity,
            });
            Ok(AdminObservation {
                source,
                observation_id,
                data,
            })
        }
        Err(e) => {
            let keep = e.retainable
                && receipt.as_ref().is_some_and(|r| {
                    Some(&r.id) == previous_observation_id.as_ref() && r.identity == current
                });
            if !keep {
                *receipt = None;
            }
            Err(read_error(
                e.error,
                previous_observation_id.filter(|_| keep),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_preserves_known_native_denials_and_revokes_retention() {
        let denied = AdminError {
            kind: Kind::Denied,
            sqlstate: Some("42501".into()),
            message: "Denied".into(),
        };
        let failed = after_cleanup::<()>(Err(denied.clone().into()), false)
            .err()
            .unwrap();
        assert_eq!(failed.error, denied);
        assert!(!failed.retainable);
        let partial = after_cleanup(Ok(()), false).err().unwrap();
        assert!(!partial.retainable);
        let prior = Failure {
            error: unavailable(),
            retainable: true,
        };
        assert!(
            !after_cleanup::<()>(Err(prior), false)
                .err()
                .unwrap()
                .retainable
        );
    }
}

#[cfg(all(test, feature = "fixtures"))]
#[path = "administration/tests.rs"]
mod profile_receipt_tests;
