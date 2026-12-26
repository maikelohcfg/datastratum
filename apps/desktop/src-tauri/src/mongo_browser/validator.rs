use super::{
    Connected, MongoBrowser, MongoDesktopError, MongoErrorKind, driver_error, error, read_error,
    stale,
};
use crate::workspaces::Scoped;
use datastratum_activity::Action;
use datastratum_application::{document_activity::DocumentOperation, read_activity::ReadActivity};
use datastratum_core::{
    MongoEditStatus, MongoValidatorCapture, MongoValidatorReceipt, MongoValidatorReview,
    OperationState,
};
use datastratum_mongodb::{Error, validator};
use std::{collections::VecDeque, sync::Arc};
use uuid::Uuid;

const MAX_ATTEMPTS: usize = 8;
const JOURNAL: &str = "The local validator journal is unavailable.";

#[derive(Clone)]
struct Capture {
    wire: MongoValidatorCapture,
    native: validator::Capture,
}

struct Review {
    wire: MongoValidatorReview,
    capture: Capture,
    proposed: validator::Proposal,
}

struct Attempt {
    // The verification reply can also be lost. Retain only its bounded
    // observations alongside this receipt, never the resolved change.
    verification: Option<Vec<String>>,
    receipt: MongoValidatorReceipt,
    unresolved: Option<Review>,
    pending: Option<(DocumentOperation, OperationState)>,
}

#[derive(Default)]
pub(super) struct Validator {
    capture: Option<Capture>,
    staged: Option<Review>,
    attempts: VecDeque<Attempt>,
}

impl Validator {
    pub(super) async fn flush(&mut self) -> Result<(), MongoDesktopError> {
        for attempt in &mut self.attempts {
            if let Some((audit, outcome)) = &attempt.pending {
                audit
                    .finish(*outcome, None)
                    .await
                    .map_err(|_| unavailable(JOURNAL))?;
                attempt.pending = None;
            }
        }
        Ok(())
    }
}

fn unavailable(message: impl Into<String>) -> MongoDesktopError {
    error(MongoErrorKind::Unavailable, message)
}

fn owner(connection: &Connected) -> Result<Uuid, MongoDesktopError> {
    Uuid::parse_str(&connection.target.connection_id).map_err(|_| stale())
}

async fn journal(connection: &Connected) -> Result<ReadActivity, MongoDesktopError> {
    let mut activity = ReadActivity::open(
        connection.activity.clone(),
        owner(connection)?,
        connection.target.connection_revision,
    )
    .await
    .map_err(|_| unavailable(JOURNAL))?;
    activity
        .begin(Action::Metadata)
        .await
        .map_err(|_| unavailable(JOURNAL))?;
    Ok(activity)
}

async fn settle(mut activity: ReadActivity, success: bool) -> Result<(), MongoDesktopError> {
    let outcome = if success {
        OperationState::Completed
    } else {
        OperationState::Failed
    };
    activity
        .finish(outcome)
        .await
        .map_err(|_| unavailable(JOURNAL))?;
    activity.close().await.map_err(|_| unavailable(JOURNAL))?;
    Ok(())
}

#[tauri::command]
pub async fn mongo_validator_read(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    collection: String,
) -> Result<MongoValidatorCapture, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let mut state = connection.validators.lock().await;
    let client = connection.client.lock().await;
    connection.ensure_open()?;
    let client = client.as_ref().ok_or_else(stale)?;
    let activity = journal(&connection).await?;
    let native = client.validator(&collection).await;
    settle(activity, native.is_ok()).await?;
    let native = native.map_err(driver_error)?;
    let editable = native.editable();
    let text = native.text().map_err(driver_error)?;
    let wire = MongoValidatorCapture {
        capture_id: Uuid::new_v4().to_string(),
        collection,
        validator: text,
        validation_level: native.level().to_owned(),
        validation_action: native.action().to_owned(),
        editable,
    };
    if !connection.current_revision().await? {
        return Err(stale());
    }
    state.capture = Some(Capture {
        native,
        wire: wire.clone(),
    });
    Ok(wire)
}

#[tauri::command]
pub async fn mongo_validator_stage(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    capture_id: String,
    proposed: String,
) -> Result<MongoValidatorReview, MongoDesktopError> {
    let parsed = validator::proposed(&proposed).map_err(driver_error)?;
    let proposed = parsed.text();
    let connection = browser.connection(&session_id).await?;
    let mut state = connection.validators.lock().await;
    state.flush().await?;
    let source = state
        .capture
        .as_ref()
        .filter(|capture| capture.wire.capture_id == capture_id)
        .ok_or_else(stale)?
        .clone();
    if !source.wire.editable || source.wire.validator == proposed {
        return Err(unavailable("Choose a changed JSON Schema validator."));
    }
    if state.attempts.iter().any(|attempt| {
        attempt
            .unresolved
            .as_ref()
            .is_some_and(|r| r.capture.wire.collection == source.wire.collection)
    }) {
        return Err(unavailable(
            "Verify the collection’s earlier uncertain validator change first.",
        ));
    }
    if state.attempts.len() == MAX_ATTEMPTS {
        let old = state
            .attempts
            .iter()
            .position(|attempt| attempt.unresolved.is_none())
            .ok_or_else(|| {
                unavailable("Verify an uncertain validator write before staging a new one.")
            })?;
        state.attempts.remove(old);
    }
    let client = connection.client.lock().await;
    connection.ensure_open()?;
    let client = client.as_ref().ok_or_else(stale)?;
    let activity = journal(&connection).await?;
    let report = async {
        let current = client
            .validator(&source.wire.collection)
            .await
            .map_err(driver_error)?;
        if current != source.native {
            return Err(unavailable(
                "The collection's validator changed. Reload it before reviewing.",
            ));
        }
        match client
            .preview_validator(&source.wire.collection, &parsed)
            .await
        {
            Ok(found) => Ok(Some(found)),
            Err(Error::Server(13 | 50) | Error::TimedOut) => Ok(None),
            Err(cause) => Err(driver_error(cause)),
        }
    }
    .await;
    settle(activity, report.is_ok()).await?;
    let existing_invalid_document = report?;
    if !connection.current_revision().await? {
        return Err(stale());
    }
    let wire = MongoValidatorReview {
        review_id: Uuid::new_v4().to_string(),
        target: connection.target.clone(),
        original: source.wire.clone(),
        proposed,
        existing_invalid_document,
    };
    state.staged = Some(Review {
        wire: wire.clone(),
        capture: source,
        proposed: parsed,
    });
    Ok(wire)
}

async fn apply(
    connection: Arc<Connected>,
    review_id: Uuid,
) -> Result<MongoValidatorReceipt, MongoDesktopError> {
    let id = review_id.to_string();
    let mut state = connection.validators.lock().await;
    if let Some(attempt) = state
        .attempts
        .iter()
        .find(|attempt| attempt.receipt.review_id == id)
    {
        return Ok(attempt.receipt.clone());
    }
    state.flush().await?;
    let pending = state
        .staged
        .as_ref()
        .filter(|pending| pending.wire.review_id == id)
        .ok_or_else(stale)?;
    let client = connection.client.lock().await;
    connection.ensure_open()?;
    let client = client.as_ref().ok_or_else(stale)?;
    if !connection.current_revision().await? {
        return Err(stale());
    }
    let audit = DocumentOperation::begin_validator(
        &connection.activity,
        owner(&connection)?,
        connection.target.connection_revision,
        review_id,
    )
    .await
    .map_err(|_| unavailable(JOURNAL))?;
    let result = client
        .apply_validator(
            &pending.capture.wire.collection,
            &pending.capture.native,
            &pending.proposed,
            async || connection.current_revision().await.unwrap_or(false),
        )
        .await;
    let pending = state.staged.take().ok_or_else(stale)?;
    let (status, code) = super::grid::outcome(result);
    let observed = match status {
        MongoEditStatus::Applied | MongoEditStatus::Conflict => OperationState::Completed,
        MongoEditStatus::Unknown => OperationState::OutcomeUnknown,
        _ => OperationState::Failed,
    };
    let receipt = MongoValidatorReceipt {
        review_id: id,
        status,
        code,
    };
    state.attempts.push_back(Attempt {
        verification: None,
        receipt: receipt.clone(),
        unresolved: (observed == OperationState::OutcomeUnknown).then_some(pending),
        pending: Some((audit, observed)),
    });
    let _ = state.flush().await;
    Ok(receipt)
}

#[tauri::command]
pub async fn mongo_validator_apply(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    review_id: Uuid,
) -> Result<MongoValidatorReceipt, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    tauri::async_runtime::spawn(apply(connection, review_id))
        .await
        .map_err(|_| {
            unavailable(
                "The validator worker ended. Retrieve the receipt before attempting another apply.",
            )
        })?
}

#[tauri::command]
pub async fn mongo_validator_discard(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    review_id: Uuid,
) -> Result<(), MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let mut state = connection.validators.lock().await;
    if state
        .staged
        .as_ref()
        .is_some_and(|review| review.wire.review_id == review_id.to_string())
    {
        state.staged = None;
        return Ok(());
    }
    Err(stale())
}

// Read the original receipt after a missing IPC reply. Never consume or run
// a pending review here, even when no receipt has been recorded yet.
#[tauri::command]
pub async fn mongo_validator_receipt(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    review_id: Uuid,
) -> Result<Option<MongoValidatorReceipt>, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let state = connection.validators.lock().await;
    let id = review_id.to_string();
    Ok(state
        .attempts
        .iter()
        .find(|a| a.receipt.review_id == id)
        .map(|a| a.receipt.clone()))
}

#[tauri::command]
pub async fn mongo_validator_verify(
    browser: Scoped<MongoBrowser>,
    session_id: String,
    review_id: Uuid,
) -> Result<Vec<String>, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let mut state = connection.validators.lock().await;
    state.flush().await?;
    let attempt = state
        .attempts
        .iter_mut()
        .find(|attempt| attempt.receipt.review_id == review_id.to_string())
        .ok_or_else(stale)?;
    let Some(review) = attempt.unresolved.as_ref() else {
        return attempt.verification.clone().ok_or_else(stale);
    };
    let client = connection.client.lock().await;
    connection.ensure_open()?;
    let client = client.as_ref().ok_or_else(stale)?;
    let activity = journal(&connection).await?;
    let result = client
        .verify_validator(
            &review.capture.wire.collection,
            &review.capture.native,
            &review.proposed,
        )
        .await;
    settle(activity, result.is_ok()).await?;
    let result = result.map_err(read_error)?;
    if !connection.current_revision().await? {
        return Err(stale());
    }
    let result = vec![result];
    attempt.verification = Some(result.clone());
    attempt.unresolved = None;
    Ok(result)
}
