use super::{Connected, MongoBrowser, driver_error, error, read_error, stale};
use datastratum_application::document_activity::DocumentOperation;
use datastratum_core::{
    MongoAggregateEnd, MongoAggregateRun, MongoAggregateSpec, MongoAggregateStatus,
    MongoDesktopData, MongoDesktopError, MongoErrorKind, OperationState,
};
use datastratum_mongodb::Error as DriverError;
use datastratum_mongodb::aggregation::{self, Aggregation, AggregationOutcome};
use std::{collections::VecDeque, sync::Arc};
use tokio::sync::watch;
use uuid::Uuid;

fn unavailable(message: &'static str) -> MongoDesktopError {
    error(MongoErrorKind::Unavailable, message)
}

fn run_error(cause: DriverError) -> MongoDesktopError {
    let mut fault = driver_error(cause);
    // This cursor is private to one execution. Its loss says nothing about
    // the lifetime of the catalog or the underlying workbench target.
    if fault.kind == MongoErrorKind::Stale {
        fault.kind = MongoErrorKind::Read;
    }
    fault
}

fn run_key(text: &str) -> Result<Uuid, MongoDesktopError> {
    Uuid::parse_str(text).map_err(|_| unavailable("The aggregation run identifier is invalid."))
}

struct Active {
    id: Uuid,
    handle: Aggregation,
    finished: watch::Receiver<bool>,
}

struct Terminal {
    operation: DocumentOperation,
    state: OperationState,
}

#[derive(Default)]
pub(super) struct Runs {
    active: Option<Active>,
    pending: Option<Terminal>,
    // A cancel command can arrive before the native Run command gets its slot.
    early_cancels: VecDeque<Uuid>,
}

impl Runs {
    async fn flush(&mut self) -> Result<(), MongoDesktopError> {
        if let Some(last) = &self.pending {
            last.operation.finish(last.state, None).await.map_err(|_| {
                unavailable("The local journal could not record the aggregation outcome.")
            })?;
            self.pending = None;
        }
        Ok(())
    }
}

pub(super) async fn finish_on_close(connection: &Connected) -> Result<(), String> {
    let wait = {
        let runs = connection.aggregations.lock().await;
        runs.active.as_ref().map(|active| {
            active.handle.request_cancel();
            active.finished.clone()
        })
    };
    if let Some(mut finished) = wait {
        let _ = finished.wait_for(|done| *done).await;
    }
    connection
        .aggregations
        .lock()
        .await
        .flush()
        .await
        .map_err(|e| e.message)
}

#[tauri::command]
pub fn mongo_aggregate_preview(spec: MongoAggregateSpec) -> Result<String, MongoDesktopError> {
    aggregation::preview(&spec).map_err(driver_error)
}

async fn visible(connection: &Connected, name: &str) -> bool {
    if connection
        .collection
        .lock()
        .await
        .active
        .as_ref()
        .is_some_and(|r| r.request.collection.as_deref() == Some(name))
    {
        return true;
    }
    let catalog = connection.catalog.lock().await;
    let page = catalog.active.as_ref().and_then(|read| read.page.as_ref());
    matches!(page.map(|page| &page.receipt.data), Some(MongoDesktopData::Catalog { collections, .. })
        if collections.iter().any(|collection| collection == name))
}

async fn execute(
    connection: &Connected,
    id: Uuid,
    handle: Aggregation,
    pipeline: String,
) -> Result<MongoAggregateRun, MongoDesktopError> {
    // The journal registers a unique run ID before a database read can start.
    let operation = DocumentOperation::begin_aggregation(
        &connection.activity,
        run_key(&connection.target.connection_id)?,
        connection.target.connection_revision,
        id,
    )
    .await
    .map_err(|_| unavailable("This run could not be registered in the local journal."))?;
    let session_id = operation.session_id().to_string();
    let observed = match connection.current_revision().await {
        Ok(true) => match tokio::spawn(async move { handle.run().await }).await {
            Ok(outcome) => outcome.map_err(run_error),
            Err(_) => Err(unavailable("The native aggregation worker stopped.")),
        },
        Ok(false) => Err(stale()),
        Err(fault) => Err(fault),
    };
    let state = match &observed {
        Ok(AggregationOutcome::Completed(page)) if page.end == MongoAggregateEnd::Complete => {
            OperationState::Completed
        }
        Ok(AggregationOutcome::Cancelled) => OperationState::Cancelled,
        _ => OperationState::Failed,
    };
    let mut runs = connection.aggregations.lock().await;
    runs.pending = Some(Terminal { operation, state });
    runs.flush().await?;
    let (status, result) = match observed? {
        AggregationOutcome::Completed(page) => (MongoAggregateStatus::Completed, Some(page)),
        AggregationOutcome::Cancelled => (MongoAggregateStatus::Cancelled, None),
    };
    Ok(MongoAggregateRun {
        run_id: id.to_string(),
        session_id,
        pipeline,
        status,
        result,
    })
}

#[tauri::command]
pub async fn mongo_aggregate_run(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    workbench: crate::workspaces::Scoped<crate::workbench::Workbench>,
    session_id: String,
    collection: String,
    run_id: String,
    spec: MongoAggregateSpec,
) -> Result<MongoAggregateRun, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let id = run_key(&run_id)?;
    let pipeline = mongo_aggregate_preview(spec.clone())?;
    if !visible(&connection, &collection).await {
        return Err(stale());
    }
    let handle = connection
        .client
        .lock()
        .await
        .as_ref()
        .ok_or_else(stale)?
        .aggregation(&collection, &spec)
        .map_err(read_error)?;
    let (done, finished) = watch::channel(false);
    let permit = {
        let mut runs = connection.aggregations.lock().await;
        connection.ensure_open()?;
        if runs.active.is_some() {
            return Err(unavailable(
                "An aggregation is already running on this connection.",
            ));
        }
        runs.flush().await?;
        let permit = workbench.jobs.admit().map_err(unavailable)?;
        if let Some(pos) = runs.early_cancels.iter().position(|key| *key == id) {
            runs.early_cancels.remove(pos);
            handle.request_cancel();
        }
        runs.active = Some(Active {
            id,
            handle: handle.clone(),
            finished,
        });
        permit
    };
    let owner = Arc::clone(&connection);
    // The owner records the native outcome even if the requesting view is closed.
    let worker = tauri::async_runtime::spawn(async move {
        let _permit = permit;
        let result = execute(&owner, id, handle, pipeline).await;
        owner.aggregations.lock().await.active.take();
        done.send_replace(true);
        result
    });
    let result = worker
        .await
        .map_err(|_| unavailable("The aggregation worker stopped."))?;
    browser.validate(&connection).await?;
    result
}

#[tauri::command]
pub async fn mongo_aggregate_cancel(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    run_id: String,
) -> Result<(), MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let id = run_key(&run_id)?;
    let mut runs = connection.aggregations.lock().await;
    if let Some(active) = &runs.active
        && active.id == id
    {
        active.handle.request_cancel();
    } else if !runs.early_cancels.contains(&id) {
        if runs.early_cancels.len() == 64 {
            runs.early_cancels.pop_front();
        }
        runs.early_cancels.push_back(id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_aggregation_cursor_keeps_its_code_and_leaves_the_source_available() {
        let fault = run_error(DriverError::Server(43));
        assert_eq!((fault.kind, fault.code), (MongoErrorKind::Read, Some(43)));
    }
}
