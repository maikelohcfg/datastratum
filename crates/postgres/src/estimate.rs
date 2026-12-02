pub(crate) mod tree;

use crate::{Session, ToSql, TransactionStatus, Transport, cancel_backend};
use datastratum_core::EditorPlanNode;
use datastratum_sql_text::Statement;
use std::future::Future;
use std::time::Duration;
use tokio::sync::watch;
use tokio_postgres::{Client, Error as NativeError, types::Type};

#[derive(Debug, thiserror::Error)]
pub enum EstimateError {
    #[error("This statement cannot be estimated.")]
    Unsupported,
    #[error("Roll back the failed transaction before estimating a statement.")]
    Transaction,
    #[error("The PostgreSQL target could not be verified.")]
    Target,
    #[error("The estimate was cancelled.")]
    Cancelled(Option<String>),
    #[error("PostgreSQL rejected the estimate.")]
    Database(String),
    #[error("The physical session or its transaction could not be recovered. Open a fresh editor.")]
    Unavailable,
    #[error("The structural plan exceeds the supported size or depth.")]
    Limit,
    #[error("PostgreSQL returned an unsupported plan structure.")]
    Structure,
}

/// Contains unrestricted native plan details. Only the structural projection
/// enters the editor's ordinary snapshot. The raw document has no Debug/Serde.
pub struct EstimatedPlan {
    pub root: EditorPlanNode,
    pub native_json: String,
}

impl EstimateError {
    fn native(error: NativeError) -> Self {
        match error.as_db_error() {
            Some(db) if !db.code().code().starts_with("08") => {
                Self::Database(db.code().code().to_owned())
            }
            _ => Self::Unavailable,
        }
    }
}

// Use PG's millisecond setting, retaining any stricter user timeout. All of
// these local changes are undone by the private transaction or savepoint.
const TIME_LIMITS: &str =
    "SELECT pg_catalog.set_config(name, LEAST(
        CASE WHEN setting OPERATOR(pg_catalog.=) '0' THEN NULL ELSE setting::pg_catalog.int8 END,
        CASE WHEN name OPERATOR(pg_catalog.=) 'lock_timeout' THEN 5000 ELSE 8000 END
     )::pg_catalog.text, true)
     FROM pg_catalog.pg_settings
     WHERE name OPERATOR(pg_catalog.=) 'lock_timeout' OR name OPERATOR(pg_catalog.=) 'statement_timeout'";
const SAVE: &str = "SAVEPOINT datastratum_private_estimate";
const RESTORE: &str = "ROLLBACK TO SAVEPOINT datastratum_private_estimate; RELEASE SAVEPOINT datastratum_private_estimate";

struct PlanTransaction<'a> {
    session: &'a mut Session,
    restored: bool,
}

impl Drop for PlanTransaction<'_> {
    fn drop(&mut self) {
        if !self.restored {
            self.session.retire();
        }
    }
}

async fn control(client: &Client, sql: &str) -> Result<(), EstimateError> {
    tokio::time::timeout(Duration::from_secs(3), client.batch_execute(sql))
        .await
        .map_err(|_| EstimateError::Unavailable)?
        .map_err(EstimateError::native)
}

async fn permission<G, F>(
    guard: &G,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), EstimateError>
where
    G: Fn() -> F,
    F: Future<Output = bool>,
{
    if *cancel.borrow() {
        return Err(EstimateError::Cancelled(None));
    }
    tokio::select! {
        biased;
        _ = cancel.wait_for(|stop| *stop) => Err(EstimateError::Cancelled(None)),
        result = tokio::time::timeout(Duration::from_secs(5), guard()) => {
            if matches!(result, Ok(true)) { Ok(()) } else { Err(EstimateError::Target) }
        }
    }
}

/// Parse or execute just one server request. An independent native cancel may
/// address a backend PID after its current command has finished. Reuse that
/// backend only when it acknowledged the actual user-request interrupt.
async fn cancellable<T>(
    client: &Client,
    transport: &Transport,
    mut cancelled: watch::Receiver<bool>,
    future: impl Future<Output = Result<T, NativeError>>,
) -> Result<T, EstimateError> {
    if *cancelled.borrow() {
        return Err(EstimateError::Cancelled(None));
    }
    tokio::pin!(future);
    tokio::select! {
        biased;
        result = &mut future => return result.map_err(EstimateError::native),
        _ = cancelled.wait_for(|stop| *stop) => {},
        _ = tokio::time::sleep(Duration::from_secs(10)) => {},
    }
    let token = client.cancel_token();
    let (signal, reply) = tokio::join!(
        cancel_backend(&token, transport),
        tokio::time::timeout(Duration::from_secs(3), &mut future),
    );
    if signal.is_ok()
        && let Ok(Err(error)) = reply
        && let Some(db) = error.as_db_error()
        && db.code().code() == "57014"
        && db.routine() == Some("ProcessInterrupts")
        && db.message() == "canceling statement due to user request"
    {
        return Err(EstimateError::Cancelled(Some("57014".into())));
    }
    // A race with completion, a timeout with the same SQLSTATE, a localized
    // response we cannot distinguish, or a transport loss cannot fence that PID.
    Err(EstimateError::Unavailable)
}

impl Session {
    /// Only the offline grammar planner can supply the fixed native wrapper.
    /// Values travel through extended-protocol bindings, never through SQL.
    pub async fn estimate_plan<G, F>(
        &mut self,
        statement: &Statement,
        params: &[&(dyn ToSql + Sync)],
        mut cancel: watch::Receiver<bool>,
        guard: G,
    ) -> Result<EstimatedPlan, EstimateError>
    where
        G: Fn() -> F,
        F: Future<Output = bool>,
    {
        let sql = statement.estimate_sql().ok_or(EstimateError::Unsupported)?;
        let original = self.transaction_status();
        let (begin, restore) = match original {
            TransactionStatus::Idle => ("BEGIN READ ONLY", "ROLLBACK"),
            TransactionStatus::Active => (SAVE, RESTORE),
            TransactionStatus::Failed => return Err(EstimateError::Transaction),
            TransactionStatus::Unknown => return Err(EstimateError::Unavailable),
        };
        permission(&guard, &mut cancel).await?;
        let mut transaction = PlanTransaction {
            session: self,
            restored: false,
        };
        let client = transaction
            .session
            .client
            .as_ref()
            .ok_or(EstimateError::Unavailable)?;
        control(client, begin)
            .await
            .map_err(|_| EstimateError::Unavailable)?;
        let transport = &transaction.session.transport;
        let result = async {
            control(client, TIME_LIMITS).await?;
            permission(&guard, &mut cancel).await?;
            let prepared =
                cancellable(client, transport, cancel.clone(), client.prepare(sql)).await?;
            if prepared.columns().len() != 1
                || prepared.columns()[0].type_() != &Type::JSON
                || prepared.params().len() != params.len()
            {
                return Err(EstimateError::Structure);
            }
            permission(&guard, &mut cancel).await?;
            let row = cancellable(
                client,
                transport,
                cancel.clone(),
                client.query_one(&prepared, params),
            )
            .await?;
            let plan = tree::decode(&row)?;
            permission(&guard, &mut cancel).await?;
            Ok(plan)
        }
        .await;
        if matches!(result, Err(EstimateError::Unavailable)) {
            return result;
        }
        if control(client, restore).await.is_err()
            || transaction.session.transaction_status() != original
        {
            return Err(EstimateError::Unavailable);
        }
        transaction.restored = true;
        result
    }
}
