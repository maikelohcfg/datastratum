use super::{Session, State, Workbench, audit_fault, ended, fault, stale};
use crate::workspaces::{Scoped, Workspace};
use datastratum_activity::Action;
use datastratum_core::{
    KeyBrowserError, KeyEditStatus, KeyErrorKind, KeyGridChange, KeyGridQuery, KeyGridReceipt,
    KeyGridReview, OperationState,
};
use datastratum_keyvalue::{Error, GridChange, GridOutcome, GridRequest};
use std::{collections::VecDeque, sync::Arc};
use uuid::Uuid;

const MAX_RECEIPTS: usize = 16;
const MAX_ITEMS: usize = 24;

pub(super) fn query(query: Option<KeyGridQuery>) -> Result<KeyGridQuery, KeyBrowserError> {
    let query = query.unwrap_or_default();
    if query.pattern.is_some() && query.exact.is_some()
        || query.pattern.as_ref().is_some_and(|p| p.len() > 4096)
        || query.exact.as_ref().is_some_and(|p| p.len() > 4096)
    {
        return Err(unavailable(
            "Choose one filter or exact key up to 4,096 bytes.",
        ));
    }
    Ok(query)
}

enum Scope {
    Keys {
        generation: u32,
        page_id: String,
    },
    Hash {
        hash_id: String,
        page_id: Option<String>,
    },
    Session,
}

impl Scope {
    fn current(&self, session: &Session) -> bool {
        match self {
            Self::Keys {
                generation,
                page_id,
            } => {
                session.generation == *generation
                    && session
                        .page
                        .as_ref()
                        .is_some_and(|page| &page.receipt.page_id == page_id)
            }
            Self::Hash {
                hash_id,
                page_id: Some(page_id),
            } => session.hash.grid_fields(hash_id, page_id).is_ok(),
            Self::Hash {
                hash_id,
                page_id: None,
            } => session.hash.grid_key(hash_id).is_ok(),
            Self::Session => true,
        }
    }
}

struct Review {
    wire: KeyGridReview,
    owner: (Uuid, u32),
    run_id: Option<String>,
    scope: Scope,
    change: GridChange,
}

struct Attempt {
    // The verification reply can also be lost. Retain only its bounded
    // observations alongside this receipt, never the resolved change.
    verification: Option<Vec<String>>,
    receipt: KeyGridReceipt,
    owner: (Uuid, u32),
    unresolved: Option<Review>,
}

#[derive(Default)]
pub(super) struct Reviews {
    pending: Option<Review>,
    attempts: VecDeque<Attempt>,
}

impl Reviews {
    pub(super) fn reopen(&mut self, owner: (Uuid, u32)) {
        self.pending = None;
        self.attempts
            .retain(|a| a.owner.0 != owner.0 || a.owner.1 == owner.1);
    }
}

fn unavailable(message: impl Into<String>) -> KeyBrowserError {
    fault(KeyErrorKind::Read, message)
}

fn request(
    session: &Session,
    proposed: KeyGridChange,
) -> Result<(Scope, GridRequest), KeyBrowserError> {
    let (scope, request) = match proposed {
        KeyGridChange::DeleteKeys {
            generation,
            page_id,
            indices,
        } => {
            let scope = Scope::Keys {
                generation,
                page_id,
            };
            if !scope.current(session) {
                return Err(stale());
            }
            if indices.is_empty() || indices.len() > MAX_ITEMS {
                return Err(unavailable(
                    "Select between 1 and 24 exact keys on the current batch.",
                ));
            }
            let available = &session.page.as_ref().ok_or_else(stale)?.receipt.keys;
            let keys = indices
                .into_iter()
                .map(|index| available.get(usize::from(index)).cloned().ok_or_else(stale))
                .collect::<Result<_, _>>()?;
            (scope, GridRequest::DeleteKeys(keys))
        }
        KeyGridChange::InsertString { key, value } => {
            (Scope::Session, GridRequest::InsertString { key, value })
        }
        KeyGridChange::EditHash {
            hash_id,
            page_id,
            fields,
        } => {
            if fields.is_empty() || fields.len() > MAX_ITEMS {
                return Err(unavailable(
                    "Select between 1 and 24 exact hash fields on the current batch.",
                ));
            }
            let key = session.hash.grid_key(&hash_id)?.to_vec();
            let available = session.hash.grid_fields(&hash_id, &page_id)?;
            let edits = fields
                .into_iter()
                .map(|field| {
                    Ok((
                        available
                            .get(usize::from(field.index))
                            .cloned()
                            .ok_or_else(stale)?,
                        field.value,
                    ))
                })
                .collect::<Result<_, KeyBrowserError>>()?;
            (
                Scope::Hash {
                    hash_id,
                    page_id: Some(page_id),
                },
                GridRequest::Hash {
                    key,
                    fields: edits,
                    insert: false,
                },
            )
        }
        KeyGridChange::InsertHashField {
            hash_id,
            field,
            value,
        } => {
            let key = session.hash.grid_key(&hash_id)?.to_vec();
            (
                Scope::Hash {
                    hash_id,
                    page_id: None,
                },
                GridRequest::Hash {
                    key,
                    fields: vec![(field, Some(value))],
                    insert: true,
                },
            )
        }
    };
    Ok((scope, request))
}

#[tauri::command]
pub async fn key_grid_stage(
    workbench: Scoped<Workbench>,
    session_id: String,
    change: KeyGridChange,
) -> Result<KeyGridReview, KeyBrowserError> {
    let mut state = workbench.keys.lock().await;
    state.validate().await?;
    let State { session, grid, .. } = &mut *state;
    let session = session
        .as_mut()
        .filter(|s| s.target.session_id == session_id && !s.ended && !s.client.is_ended())
        .ok_or_else(ended)?;
    if grid.attempts.len() == MAX_RECEIPTS {
        let index = grid
            .attempts
            .iter()
            .position(|attempt| attempt.unresolved.is_none())
            .ok_or_else(|| {
                unavailable("Verify an earlier uncertain write before creating another review.")
            })?;
        grid.attempts.remove(index);
    }
    let (scope, request) = request(session, change)?;
    session
        .source
        .begin(&mut session.audit, Action::KeyInspect)
        .await?;
    let captured = session.client.grid_capture(request).await;
    let result = if captured.is_ok() {
        OperationState::Completed
    } else {
        OperationState::Failed
    };
    session.audit.finish(result).await.map_err(audit_fault)?;
    let change = captured.map_err(|e| session.native_error(e))?;
    session.source.verify().await?;
    let items = change.items();
    let owner = session.source.owner;
    if grid.attempts.iter().filter(|a| owner == a.owner).any(|a| {
        a.unresolved.as_ref().is_some_and(|r| {
            r.wire
                .items
                .iter()
                .any(|old| items.iter().any(|new| old.key == new.key))
        })
    }) {
        return Err(unavailable(
            "Verify the earlier uncertain write for this key first.",
        ));
    }
    let review = KeyGridReview {
        review_id: Uuid::new_v4().to_string(),
        target: session.target.clone(),
        items,
    };
    grid.pending = Some(Review {
        wire: review.clone(),
        owner,
        run_id: session.client.run_id().map(str::to_owned),
        scope,
        change,
    });
    Ok(review)
}

fn outcome(review_id: String, result: GridOutcome) -> KeyGridReceipt {
    let (status, affected, code) = match result {
        GridOutcome::Applied(count) => (KeyEditStatus::Applied, Some(count), None),
        GridOutcome::Conflict => (KeyEditStatus::Conflict, Some(0), None),
        GridOutcome::Rejected(Error::Server { code, .. })
            if matches!(code.as_str(), "NOPERM" | "READONLY") =>
        {
            (KeyEditStatus::Denied, Some(0), Some(code))
        }
        GridOutcome::Rejected(Error::Server { code, .. }) => {
            (KeyEditStatus::Rejected, Some(0), Some(code))
        }
        GridOutcome::Rejected(_) => (KeyEditStatus::Rejected, Some(0), None),
        GridOutcome::Unknown(cause) => (
            KeyEditStatus::Unknown,
            None,
            match cause {
                Error::Server { code, .. } => Some(code),
                _ => None,
            },
        ),
    };
    KeyGridReceipt {
        review_id,
        status,
        affected,
        code,
    }
}

async fn apply(
    workspace: Arc<Workspace>,
    session_id: String,
    review_id: String,
) -> Result<KeyGridReceipt, KeyBrowserError> {
    if workspace.is_closing() {
        return Err(ended());
    }
    let mut state = workspace.workbench.keys.lock().await;
    state.validate().await?;
    let State { session, grid, .. } = &mut *state;
    let session = session
        .as_mut()
        .filter(|s| s.target.session_id == session_id)
        .ok_or_else(ended)?;
    let owner = session.source.owner;
    if let Some(attempt) = grid
        .attempts
        .iter()
        .find(|a| a.owner == owner && a.receipt.review_id == review_id)
    {
        return Ok(attempt.receipt.clone());
    }
    if !grid.pending.as_ref().is_some_and(|r| {
        r.owner == owner
            && r.wire.review_id == review_id
            && r.wire.target.session_id == session_id
            && r.scope.current(session)
    }) {
        return Err(stale());
    }
    let id = Uuid::parse_str(&review_id).map_err(|_| stale())?;
    let review = grid.pending.take().ok_or_else(stale)?;
    session
        .audit
        .begin_key_edit(id)
        .await
        .map_err(audit_fault)?;
    let source = &session.source;
    let result = if session.ended || source.verify().await.is_err() || workspace.is_closing() {
        GridOutcome::Rejected(Error::EditAdmission)
    } else {
        session
            .client
            .grid_apply(&review.change, || async {
                !workspace.is_closing() && source.verify().await.is_ok()
            })
            .await
    };
    let receipt = outcome(review_id, result);
    let status = match receipt.status {
        KeyEditStatus::Applied | KeyEditStatus::Conflict => OperationState::Completed,
        KeyEditStatus::Unknown => OperationState::OutcomeUnknown,
        _ => OperationState::Failed,
    };
    if session.client.is_ended() {
        session.retire();
    }
    grid.attempts.push_back(Attempt {
        verification: None,
        receipt: receipt.clone(),
        owner,
        unresolved: (status == OperationState::OutcomeUnknown).then_some(review),
    });
    let _ = session
        .audit
        .finish_counted(status, receipt.affected.map(u64::from))
        .await;
    Ok(receipt)
}

#[tauri::command]
pub async fn key_grid_apply(
    workbench: Scoped<Workbench>,
    session_id: String,
    review_id: String,
) -> Result<KeyGridReceipt, KeyBrowserError> {
    tauri::async_runtime::spawn(apply(workbench.workspace().clone(), session_id, review_id))
        .await
        .map_err(|_| {
            unavailable(
                "The key grid worker ended. Check the review before attempting another write.",
            )
        })?
}

#[tauri::command]
pub async fn key_grid_discard(
    workbench: Scoped<Workbench>,
    session_id: String,
    review_id: String,
) -> Result<(), KeyBrowserError> {
    let mut state = workbench.keys.lock().await;
    state.validate().await?;
    if state
        .grid
        .pending
        .as_ref()
        .is_some_and(|r| r.wire.target.session_id == session_id && r.wire.review_id == review_id)
    {
        state.grid.pending = None;
        return Ok(());
    }
    Err(stale())
}

// Read the original receipt after a missing IPC reply. Never consume or run
// a pending review here, even when no receipt has been recorded yet.
#[tauri::command]
pub async fn key_grid_receipt(
    workbench: Scoped<Workbench>,
    session_id: String,
    review_id: String,
) -> Result<Option<KeyGridReceipt>, KeyBrowserError> {
    let mut state = workbench.keys.lock().await;
    state.validate().await?;
    let session = state
        .session
        .as_ref()
        .filter(|s| s.target.session_id == session_id)
        .ok_or_else(ended)?;
    Ok(state
        .grid
        .attempts
        .iter()
        .find(|a| a.owner == session.source.owner && a.receipt.review_id == review_id)
        .map(|a| a.receipt.clone()))
}

#[tauri::command]
pub async fn key_grid_verify(
    workbench: Scoped<Workbench>,
    session_id: String,
    review_id: String,
) -> Result<Vec<String>, KeyBrowserError> {
    let mut state = workbench.keys.lock().await;
    state.validate().await?;
    let State { session, grid, .. } = &mut *state;
    let session = session
        .as_mut()
        .filter(|s| s.target.session_id == session_id)
        .ok_or_else(ended)?;
    let attempt = grid
        .attempts
        .iter_mut()
        .find(|a| a.owner == session.source.owner && a.receipt.review_id == review_id)
        .ok_or_else(stale)?;
    let Some(review) = attempt.unresolved.as_ref() else {
        return attempt.verification.clone().ok_or_else(stale);
    };
    session
        .source
        .begin(&mut session.audit, Action::KeyEditVerify)
        .await?;
    let result = async {
        let fresh = session
            .client
            .fresh_for_verification(review.run_id.as_deref())
            .await?;
        fresh.grid_verify(&review.change).await
    }
    .await;
    let status = if result.is_ok() {
        OperationState::Completed
    } else {
        OperationState::Failed
    };
    session.audit.finish(status).await.map_err(audit_fault)?;
    session.source.verify().await?;
    let result = result.map_err(|e| unavailable(e.to_string()))?;
    attempt.verification = Some(result.clone());
    attempt.unresolved = None;
    Ok(result)
}
