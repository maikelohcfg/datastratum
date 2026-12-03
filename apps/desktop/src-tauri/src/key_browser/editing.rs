use super::{Session, State, audit_fault, ended, fault, stale};
use crate::{activity::journal, workbench::Workbench};
use datastratum_activity::Action;
use datastratum_application::read_activity::ReadActivity;
use datastratum_core::{
    KeyBrowserError, KeyEditIdentity, KeyEditObservation, KeyEditReceipt, KeyEditReview,
    KeyEditStatus, KeyErrorKind, KeyObservation, KeyStringPreview, OperationState,
};
use datastratum_keyvalue::{Error, Inspection, StringConflict, StringEditOutcome};
use std::{collections::VecDeque, sync::Arc};
use uuid::Uuid;

const MAX_RECEIPTS: usize = 64;
const MAX_VALUE: usize = 4096;

fn unavailable(message: impl Into<String>) -> KeyBrowserError {
    fault(KeyErrorKind::Read, message)
}

struct Capture {
    id: String,
    key: Vec<u8>,
    bytes: Vec<u8>,
}

#[derive(Default)]
pub(super) struct InspectionState {
    last: Option<Capture>,
    denied: VecDeque<Vec<u8>>,
    read_only: bool,
}

impl InspectionState {
    pub(super) fn clear_capture(&mut self) {
        self.last = None;
    }

    pub(super) fn capture(&mut self, key: &[u8], data: &Inspection) -> (Option<String>, bool) {
        self.clear_capture();
        let denied = self.read_only || self.denied.iter().any(|v| v == key);
        if !denied
            && matches!(&data.key_type, KeyObservation::Value { value } if value == "string")
            && !matches!(&data.ttl, KeyObservation::Value { value } if value == "-2")
            && let KeyStringPreview::Bytes { bytes, more: false } = &data.value
        {
            let id = Uuid::new_v4().to_string();
            self.last = Some(Capture {
                id: id.clone(),
                key: key.to_vec(),
                bytes: bytes.clone(),
            });
            return (Some(id), false);
        }
        (None, denied)
    }

    fn deny(&mut self, key: &[u8], code: Option<&str>) {
        if code == Some("READONLY") {
            self.read_only = true;
        } else if !self.denied.iter().any(|v| v == key) {
            if self.denied.len() == MAX_RECEIPTS {
                self.denied.pop_front();
            }
            self.denied.push_back(key.to_vec());
        }
    }
}

#[derive(Clone)]
struct Review {
    wire: KeyEditReview,
    owner: (Uuid, u32),
    run_id: Option<String>,
}

impl Review {
    fn receipt(&self, status: KeyEditStatus) -> KeyEditReceipt {
        KeyEditReceipt {
            review_id: self.wire.review_id.clone(),
            session_id: self.wire.session_id.clone(),
            status,
            command: None,
            code: None,
        }
    }
}

struct Attempt {
    independently_observed: bool,
    review: Review,
    receipt: KeyEditReceipt,
}

#[derive(Default)]
pub(super) struct Reviews {
    pending: Option<Review>,
    attempts: VecDeque<Attempt>,
}

impl Reviews {
    pub(super) fn prune_revisions(&mut self, owner: (Uuid, u32)) {
        let stale = |review: &Review| review.owner.0 == owner.0 && review.owner.1 != owner.1;
        self.attempts.retain(|item| !stale(&item.review));
        if self.pending.as_ref().is_some_and(stale) {
            self.pending = None;
        }
    }

    fn attempt(&self, owner: (Uuid, u32), id: &str) -> Option<&Attempt> {
        self.attempts
            .iter()
            .find(|a| a.review.owner == owner && a.review.wire.review_id == id)
    }

    fn pending(&self, owner: (Uuid, u32), id: &str) -> Result<&Review, KeyBrowserError> {
        self.pending
            .as_ref()
            .filter(|r| r.owner == owner && r.wire.review_id == id)
            .ok_or_else(stale)
    }

    fn make_room(&mut self) -> Result<(), KeyBrowserError> {
        if self.attempts.len() >= MAX_RECEIPTS {
            let confirmed = self
                .attempts
                .iter()
                .position(|a| a.receipt.status != KeyEditStatus::Unknown)
                .ok_or_else(|| {
                    unavailable("The local session has reached its limit for unconfirmed writes.")
                })?;
            self.attempts.remove(confirmed);
        }
        Ok(())
    }
}

fn active<'a>(
    session: &'a mut Option<Session>,
    id: &str,
) -> Result<&'a mut Session, KeyBrowserError> {
    session
        .as_mut()
        .filter(|s| s.target.session_id == id)
        .ok_or_else(ended)
}

#[tauri::command]
pub async fn key_edit_stage(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    capture_id: String,
    proposed: Vec<u8>,
) -> Result<KeyEditReview, KeyBrowserError> {
    if proposed.len() > MAX_VALUE {
        return Err(unavailable("The proposed string exceeds 4,096 bytes."));
    }
    let mut state = workbench.keys.lock().await;
    state.validate().await?;
    let State { session, edits, .. } = &mut *state;
    let session = active(session, &session_id)?;
    if session.ended || session.client.is_ended() {
        return Err(ended());
    }
    let capture = session
        .edits
        .last
        .as_ref()
        .filter(|c| c.id == capture_id)
        .ok_or_else(stale)?;
    if proposed == capture.bytes {
        return Err(unavailable("The proposed bytes match the original."));
    }
    if edits.attempts.iter().any(|a| {
        a.review.owner == session.source.owner
            && a.review.wire.key == capture.key
            && a.receipt.status == KeyEditStatus::Unknown
            && !a.independently_observed
    }) {
        return Err(unavailable(
            "Verify the earlier uncertain write before staging another edit for this key.",
        ));
    }
    // Only one stage can own the next slot, even across reconnects.
    edits.make_room()?;
    let wire = KeyEditReview {
        review_id: Uuid::new_v4().to_string(),
        capture_id,
        session_id,
        key: capture.key.clone(),
        original: capture.bytes.clone(),
        proposed,
        target: session.target.clone(),
        verified_tls: session.client.verified_tls(),
    };
    edits.pending = Some(Review {
        wire: wire.clone(),
        owner: session.source.owner,
        run_id: session.client.run_id().map(str::to_owned),
    });
    Ok(wire)
}

#[tauri::command]
pub async fn key_edit_discard(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    review_id: String,
) -> Result<(), KeyBrowserError> {
    let mut state = workbench.keys.lock().await;
    state.validate().await?;
    let owner = active(&mut state.session, &session_id)?.source.owner;
    state.edits.pending(owner, &review_id)?;
    state.edits.pending = None;
    Ok(())
}

fn error_receipt(review: &Review, cause: &Error, uncertain: bool) -> KeyEditReceipt {
    let status = if uncertain {
        KeyEditStatus::Unknown
    } else if matches!(cause, Error::Server {code,..} if matches!(code.as_str(),"NOPERM"|"READONLY"))
    {
        KeyEditStatus::Denied
    } else if cause.session_lost() {
        KeyEditStatus::SessionLost
    } else {
        KeyEditStatus::Rejected
    };
    let mut receipt = review.receipt(status);
    if let Error::Server { command, code } = cause {
        receipt.command = Some((*command).to_owned());
        receipt.code = Some(code.clone());
    } else if uncertain {
        receipt.command = Some("EXEC".into());
    }
    receipt
}

fn outcome(review: &Review, result: StringEditOutcome) -> KeyEditReceipt {
    use KeyEditStatus as S;
    match result {
        StringEditOutcome::Applied => review.receipt(S::Applied),
        StringEditOutcome::Rejected(e) => error_receipt(review, &e, false),
        StringEditOutcome::Unconfirmed(e) => error_receipt(review, &e, true),
        StringEditOutcome::Conflict(reason) => review.receipt(match reason {
            StringConflict::Missing => S::Missing,
            StringConflict::TypeChanged => S::TypeChanged,
            StringConflict::OriginalChanged | StringConflict::OriginalTooLarge => S::Conflict,
            StringConflict::Watched => S::Watched,
        }),
    }
}

async fn apply(
    workspace: Arc<crate::workspaces::Workspace>,
    session_id: String,
    review_id: String,
) -> Result<KeyEditReceipt, KeyBrowserError> {
    // Released through the browser's guard, so a session that validation retires is no
    // longer reported as held.
    let mut guard = workspace.workbench.keys.lock().await;
    let owner = active(&mut guard.session, &session_id)?.source.owner;
    if let Some(previous) = guard.edits.attempt(owner, &review_id) {
        let receipt = previous.receipt.clone();
        guard.validate().await?;
        active(&mut guard.session, &session_id)?;
        return Ok(receipt);
    }
    // Pin ownership in memory first. If reading the private profile store
    // fails, consume this exact Apply without ever contacting the server.
    let State { session, edits, .. } = &mut *guard;
    let session = active(session, &session_id)?;
    let review = edits.pending(owner, &review_id)?.clone();
    if review.wire.session_id != session_id {
        return Err(stale());
    }
    let valid = session
        .edits
        .last
        .as_ref()
        .is_some_and(|capture| capture.id == review.wire.capture_id);
    let review_uuid = Uuid::parse_str(&review_id).map_err(|_| stale())?;
    // Consume before admission: a failed local journal write must never turn
    // a duplicate delivery of this Apply into a later database write.
    edits.pending = None;
    if session.audit.begin_key_edit(review_uuid).await.is_err() {
        let mut receipt = review.receipt(KeyEditStatus::Rejected);
        receipt.code = Some("ACTIVITY_UNAVAILABLE".into());
        if valid {
            session.edits.clear_capture();
        }
        edits.attempts.push_back(Attempt {
            independently_observed: false,
            review,
            receipt: receipt.clone(),
        });
        return Ok(receipt);
    }
    let receipt = if session.ended || session.client.is_ended() {
        review.receipt(KeyEditStatus::SessionLost)
    } else if !valid || session.source.verify().await.is_err() {
        review.receipt(KeyEditStatus::Rejected)
    } else {
        let source = &session.source;
        outcome(
            &review,
            session
                .client
                .guarded_replace(
                    &review.wire.key,
                    &review.wire.original,
                    &review.wire.proposed,
                    || async { source.verify().await.is_ok() },
                )
                .await,
        )
    };
    if valid {
        session.edits.clear_capture();
    }
    if receipt.status == KeyEditStatus::Denied {
        session
            .edits
            .deny(&review.wire.key, receipt.code.as_deref());
    }
    if session.client.is_ended() {
        session.retire();
    }
    let (state, affected) = match receipt.status {
        KeyEditStatus::Applied => (OperationState::Completed, Some(1)),
        KeyEditStatus::Unknown => (OperationState::OutcomeUnknown, None),
        KeyEditStatus::Missing
        | KeyEditStatus::TypeChanged
        | KeyEditStatus::Conflict
        | KeyEditStatus::Watched => (OperationState::Completed, Some(0)),
        _ => (OperationState::Failed, Some(0)),
    };
    edits.attempts.push_back(Attempt {
        independently_observed: false,
        review,
        receipt: receipt.clone(),
    });
    // ReadActivity retains the observed terminal result until SQLite accepts it.
    // A storage failure cannot change the outcome that the key server returned.
    let _ = session.audit.finish_counted(state, affected).await;
    Ok(receipt)
}

#[tauri::command]
pub async fn key_edit_apply(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    review_id: String,
) -> Result<KeyEditReceipt, KeyBrowserError> {
    // Native dispatch and settlement outlive the WebView invocation.
    tauri::async_runtime::spawn(apply(workbench.workspace().clone(), session_id, review_id))
        .await
        .map_err(|_| {
            unavailable("The native worker stopped. Check the review receipt before continuing.")
        })?
}

#[tauri::command]
pub async fn key_edit_status(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    review_id: String,
) -> Result<KeyEditReceipt, KeyBrowserError> {
    let mut state = workbench.keys.lock().await;
    state.validate().await?;
    let session = active(&mut state.session, &session_id)?;
    let owner = session.source.owner;
    let _ = session.audit.flush().await;
    state
        .edits
        .attempt(owner, &review_id)
        .map(|a| a.receipt.clone())
        .ok_or_else(stale)
}

fn read_fault(e: Error) -> KeyBrowserError {
    let kind = if matches!(&e, Error::Server {code,..} if code == "NOPERM") {
        KeyErrorKind::Denied
    } else {
        KeyErrorKind::Read
    };
    let mut report = fault(kind, e.to_string());
    report.code = match e {
        Error::IdentityChanged | Error::EngineMismatch => Some("IDENTITY_CHANGED".into()),
        Error::Server { code, .. } => Some(code),
        _ => None,
    };
    report
}

fn identity(review: &Review) -> KeyEditIdentity {
    if review.run_id.is_some() {
        KeyEditIdentity::Matched
    } else {
        KeyEditIdentity::ConfiguredOnly
    }
}

fn observation(
    review: &Review,
    lease: String,
    data: Inspection,
    capture_id: Option<String>,
) -> KeyEditObservation {
    KeyEditObservation {
        review_id: review.wire.review_id.clone(),
        session_id: lease,
        key: review.wire.key.clone(),
        identity: identity(review),
        key_type: data.key_type,
        ttl: data.ttl,
        value: data.value,
        capture_id,
    }
}

fn read_state(data: &Result<Inspection, Error>) -> OperationState {
    if let Ok(data) = data
        && !matches!(data.key_type, KeyObservation::Error { .. })
        && !matches!(data.ttl, KeyObservation::Error { .. })
        && !matches!(data.value, KeyStringPreview::Error { .. })
    {
        OperationState::Completed
    } else {
        OperationState::Failed
    }
}

#[tauri::command]
pub async fn key_edit_verify(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    review_id: String,
) -> Result<KeyEditObservation, KeyBrowserError> {
    let mut guard = workbench.keys.lock().await;
    guard.validate().await?;
    let State { session, edits, .. } = &mut *guard;
    let session = active(session, &session_id)?;
    let attempt = edits
        .attempts
        .iter_mut()
        .find(|a| {
            a.review.owner == session.source.owner
                && a.review.wire.review_id == review_id
                && a.receipt.status == KeyEditStatus::Unknown
        })
        .ok_or_else(stale)?;
    let review = &attempt.review;
    let (connection, revision) = session.source.owner;
    let journal = journal(session.source.directory.clone())
        .await
        .map_err(unavailable)?;
    let mut audit = ReadActivity::open(journal, connection, revision)
        .await
        .map_err(audit_fault)?;
    let observation_id = audit.session_id().to_string();
    let result: Result<KeyEditObservation, KeyBrowserError> = async {
        session
            .source
            .begin(&mut audit, Action::KeyEditVerify)
            .await?;
        let data = async {
            let mut fresh = session
                .client
                .fresh_for_verification(review.run_id.as_deref())
                .await?;
            fresh.inspect_for_edit(&review.wire.key).await
        }
        .await;
        audit.finish(read_state(&data)).await.map_err(audit_fault)?;
        session.source.verify().await?;
        Ok(observation(
            review,
            observation_id,
            data.map_err(read_fault)?,
            None,
        ))
    }
    .await;
    audit.close().await.map_err(audit_fault)?;
    let result: KeyEditObservation = result?;
    let complete = match &result.key_type {
        KeyObservation::Value { value } if value == "string" => {
            matches!(result.value, KeyStringPreview::Bytes { more: false, .. })
        }
        KeyObservation::Value { .. } => true,
        KeyObservation::Error { .. } => false,
    };
    if complete && !attempt.independently_observed {
        attempt.independently_observed = true;
        if session
            .edits
            .last
            .as_ref()
            .is_some_and(|c| c.key == review.wire.key)
        {
            session.edits.clear_capture();
        }
    }
    Ok(result)
}

#[tauri::command]
pub async fn key_edit_refresh(
    workbench: crate::workspaces::Scoped<Workbench>,
    session_id: String,
    review_id: String,
) -> Result<KeyEditObservation, KeyBrowserError> {
    let mut guard = workbench.keys.lock().await;
    guard.validate().await?;
    let State { session, edits, .. } = &mut *guard;
    let session = active(session, &session_id)?;
    if session.client.is_ended() || session.ended {
        return Err(ended());
    }
    let owner = session.source.owner;
    let review = if let Some(a) = edits.attempt(owner, &review_id) {
        if a.receipt.status == KeyEditStatus::Unknown {
            return Err(stale());
        }
        &a.review
    } else {
        let pending = edits.pending(owner, &review_id)?;
        if pending.wire.session_id == session_id {
            return Err(stale());
        }
        pending
    };
    if review.run_id.is_some() && session.client.run_id() != review.run_id.as_deref() {
        return Err(read_fault(Error::IdentityChanged));
    }
    session.edits.clear_capture();
    session
        .source
        .begin(&mut session.audit, Action::KeyInspect)
        .await?;
    let data = session.client.inspect_for_edit(&review.wire.key).await;
    session
        .audit
        .finish(read_state(&data))
        .await
        .map_err(audit_fault)?;
    session.source.verify().await?;
    let data = data.map_err(|e| session.native_error(e))?;
    let (capture_id, _) = session.edits.capture(&review.wire.key, &data);
    Ok(observation(review, session_id, data, capture_id))
}
