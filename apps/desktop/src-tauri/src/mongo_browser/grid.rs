use super::{
    Connected, MongoBrowser, MongoDesktopError, MongoErrorKind, driver_error, error, read_error,
    stale,
};
use crate::workspaces::Scoped;
use datastratum_application::document_activity::DocumentOperation;
use datastratum_core::{
    MongoEditStatus, MongoGridChange, MongoGridReceipt, MongoGridResult, MongoGridReview,
    OperationState,
};
use datastratum_mongodb::{edit::EditOutcome, grid::Change};
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;

const MAX_ITEMS: usize = 24;
const MAX_RECEIPTS: usize = 16;

struct Pending {
    id: Uuid,
    generation: u32,
    page_id: String,
    collection: String,
    changes: Vec<Change>,
}

struct Attempt {
    // The verification reply can also be lost. Retain only its bounded
    // observations alongside this receipt, never the resolved change.
    verification: Option<Vec<String>>,
    receipt: MongoGridReceipt,
    pending_audit: Option<(DocumentOperation, OperationState, Option<u64>)>,
    collection: String,
    unresolved: Vec<Change>,
}

#[derive(Default)]
pub(super) struct Reviews {
    pending: Option<Pending>,
    attempts: VecDeque<Attempt>,
}

impl Reviews {
    pub(super) async fn flush(&mut self) -> bool {
        for attempt in &mut self.attempts {
            if let Some((audit, state, count)) = &attempt.pending_audit {
                if audit.finish(*state, *count).await.is_err() {
                    return false;
                }
                attempt.pending_audit = None;
            }
        }
        true
    }

    fn make_room(&mut self) -> Result<(), MongoDesktopError> {
        if self.attempts.len() == MAX_RECEIPTS {
            let disposable = self
                .attempts
                .iter()
                .position(|a| a.unresolved.is_empty() && a.pending_audit.is_none())
                .ok_or_else(|| {
                    unavailable("Verify an uncertain document write before making another change.")
                })?;
            self.attempts.remove(disposable);
        }
        Ok(())
    }
}

fn unavailable(message: impl Into<String>) -> MongoDesktopError {
    error(MongoErrorKind::Unavailable, message)
}

fn connection_id(connection: &Connected) -> Result<Uuid, MongoDesktopError> {
    Uuid::parse_str(&connection.target.connection_id).map_err(|_| stale())
}

#[tauri::command]
pub async fn mongo_grid_stage(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    generation: u32,
    page_id: String,
    change: MongoGridChange,
) -> Result<MongoGridReview, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let slot = connection.collection.lock().await;
    if slot.generation != generation {
        return Err(stale());
    }
    let read = slot.active.as_ref().ok_or_else(stale)?;
    let collection = read.request.collection.as_ref().ok_or_else(stale)?;
    let page = read
        .page
        .as_ref()
        .filter(|p| p.receipt.page_id == page_id)
        .ok_or_else(stale)?;
    let document = |index| page.documents.get(usize::from(index)).ok_or_else(stale);
    let changes = match change {
        MongoGridChange::Update { index, fields } => {
            vec![Change::update(collection, document(index)?, fields).map_err(driver_error)?]
        }
        MongoGridChange::Insert { fields } => {
            vec![Change::insert(collection, fields).map_err(driver_error)?]
        }
        MongoGridChange::Delete { indices } => {
            if indices.is_empty()
                || indices.len() > MAX_ITEMS
                || indices.iter().collect::<HashSet<_>>().len() != indices.len()
            {
                return Err(unavailable(
                    "Select between 1 and 24 distinct documents on the current page.",
                ));
            }
            indices
                .into_iter()
                .map(|i| Change::delete(collection, document(i)?).map_err(driver_error))
                .collect::<Result<_, _>>()?
        }
    };
    let mut grid = connection.grid.lock().await;
    if !grid.flush().await {
        return Err(unavailable(
            "The last document write could not be recorded.",
        ));
    }
    if grid.attempts.iter().any(|attempt| {
        attempt.collection == *collection
            && attempt.unresolved.iter().any(|unresolved| {
                changes
                    .iter()
                    .any(|change| change.review().identity == unresolved.review().identity)
            })
    }) {
        return Err(unavailable(
            "Verify the earlier uncertain write for this document first.",
        ));
    }
    grid.make_room()?;
    connection.ensure_open()?;
    let id = Uuid::new_v4();
    let review = MongoGridReview {
        review_id: id.to_string(),
        target: connection.target.clone(),
        collection: collection.clone(),
        items: changes
            .iter()
            .map(|change| change.review().clone())
            .collect(),
    };
    grid.pending = Some(Pending {
        id,
        generation,
        page_id,
        collection: collection.clone(),
        changes,
    });
    Ok(review)
}

pub(super) fn outcome(outcome: EditOutcome) -> (MongoEditStatus, Option<i32>) {
    match outcome {
        EditOutcome::Applied => (MongoEditStatus::Applied, None),
        EditOutcome::Conflict => (MongoEditStatus::Conflict, None),
        EditOutcome::Denied { code } => (MongoEditStatus::Denied, Some(code)),
        EditOutcome::Rejected { code } => (MongoEditStatus::Rejected, code),
        EditOutcome::Unknown { code } => (MongoEditStatus::Unknown, code),
    }
}

async fn apply(
    connection: Arc<Connected>,
    id: Uuid,
) -> Result<MongoGridReceipt, MongoDesktopError> {
    let slot = connection.collection.lock().await;
    let mut grid = connection.grid.lock().await;
    if let Some(attempt) = grid
        .attempts
        .iter()
        .find(|a| a.receipt.review_id == id.to_string())
    {
        return Ok(attempt.receipt.clone());
    }
    if !grid.flush().await {
        return Err(unavailable(
            "The last document write could not be recorded.",
        ));
    }
    let pending = grid
        .pending
        .as_ref()
        .filter(|r| {
            r.id == id
                && r.generation == slot.generation
                && slot
                    .active
                    .as_ref()
                    .and_then(|r| r.page.as_ref())
                    .is_some_and(|p| p.receipt.page_id == r.page_id)
        })
        .ok_or_else(stale)?;
    if !connection.current_revision().await? {
        return Err(stale());
    }
    let client = connection.client.lock().await;
    let client = client.as_ref().ok_or_else(stale)?;
    let audit = DocumentOperation::begin_grid(
        &connection.activity,
        connection_id(&connection)?,
        connection.target.connection_revision,
        pending.id,
    )
    .await
    .map_err(|_| unavailable("The local document operation journal is unavailable."))?;
    let pending = grid.pending.take().ok_or_else(stale)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut receipt = MongoGridReceipt {
        review_id: id.to_string(),
        results: Vec::new(),
    };
    let mut unresolved = Vec::new();
    let mut applied = 0;
    let mut stop = false;
    for change in pending.changes {
        let identity = change.review().identity.clone();
        if stop
            || tokio::time::Instant::now() >= deadline
            || !connection.current_revision().await.unwrap_or(false)
        {
            receipt.results.push(MongoGridResult {
                identity,
                status: None,
                code: None,
            });
            stop = true;
            continue;
        }
        let (status, code) = outcome(client.apply_grid_change(&pending.collection, &change).await);
        if status == MongoEditStatus::Applied {
            applied += 1;
        }
        if status == MongoEditStatus::Unknown {
            unresolved.push(change);
            stop = true;
        }
        receipt.results.push(MongoGridResult {
            identity,
            status: Some(status),
            code,
        });
    }
    let state = if !unresolved.is_empty() {
        OperationState::OutcomeUnknown
    } else if applied > 0
        || receipt
            .results
            .iter()
            .any(|r| r.status == Some(MongoEditStatus::Conflict))
    {
        OperationState::Completed
    } else {
        OperationState::Failed
    };
    let count = (state == OperationState::Completed).then_some(applied);
    grid.attempts.push_back(Attempt {
        verification: None,
        receipt: receipt.clone(),
        pending_audit: Some((audit, state, count)),
        collection: pending.collection,
        unresolved,
    });
    let _ = grid.flush().await;
    Ok(receipt)
}

#[tauri::command]
pub async fn mongo_grid_apply(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    review_id: Uuid,
) -> Result<MongoGridReceipt, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    tauri::async_runtime::spawn(apply(connection, review_id))
        .await
        .map_err(|_| {
            unavailable(
                "The document grid worker ended. Check the review before attempting another write.",
            )
        })?
}

#[tauri::command]
pub async fn mongo_grid_discard(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    review_id: Uuid,
) -> Result<(), MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let mut grid = connection.grid.lock().await;
    if grid.pending.as_ref().is_some_and(|r| r.id == review_id) {
        grid.pending = None;
        return Ok(());
    }
    Err(stale())
}

// Read the original receipt after a missing IPC reply. Never consume or run
// a pending review here, even when no receipt has been recorded yet.
#[tauri::command]
pub async fn mongo_grid_receipt(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    review_id: Uuid,
) -> Result<Option<MongoGridReceipt>, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let state = connection.grid.lock().await;
    let id = review_id.to_string();
    Ok(state
        .attempts
        .iter()
        .find(|a| a.receipt.review_id == id)
        .map(|a| a.receipt.clone()))
}

#[tauri::command]
pub async fn mongo_grid_verify(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    review_id: Uuid,
) -> Result<Vec<String>, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let mut grid = connection.grid.lock().await;
    if !grid.flush().await {
        return Err(unavailable(
            "The last document write could not be recorded.",
        ));
    }
    let attempt = grid
        .attempts
        .iter_mut()
        .find(|a| a.receipt.review_id == review_id.to_string())
        .ok_or_else(stale)?;
    if attempt.unresolved.is_empty() {
        return attempt.verification.clone().ok_or_else(stale);
    }
    let client = connection.client.lock().await;
    let client = client.as_ref().ok_or_else(stale)?;
    let audit = DocumentOperation::begin_verification(
        &connection.activity,
        connection_id(&connection)?,
        connection.target.connection_revision,
    )
    .await
    .map_err(|_| unavailable("The local document operation journal is unavailable."))?;
    let mut observations = Vec::with_capacity(attempt.unresolved.len());
    let result = async {
        for change in &attempt.unresolved {
            use datastratum_mongodb::grid::Observation::*;
            let state = match client
                .verify_grid_change(&attempt.collection, change)
                .await
                .map_err(read_error)?
            {
                Original => "Original document",
                Proposed => "Proposed document",
                Missing => "Document absent",
                Different => "Different document",
            };
            observations.push(format!("{} · {state}", change.review().identity));
        }
        Ok::<_, MongoDesktopError>(())
    }
    .await;
    audit
        .finish(
            if result.is_ok() {
                OperationState::Completed
            } else {
                OperationState::Failed
            },
            None,
        )
        .await
        .map_err(|_| unavailable("The local document operation journal is unavailable."))?;
    result?;
    attempt.verification = Some(observations.clone());
    attempt.unresolved.clear();
    Ok(observations)
}
