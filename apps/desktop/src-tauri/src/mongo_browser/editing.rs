use super::{
    Connected, MongoBrowser, MongoConnection, MongoDesktopError, MongoErrorKind, Slot, error,
    inspector, stale,
};
use datastratum_application::document_activity::DocumentOperation;
use datastratum_core::{
    MongoEditField, MongoEditObservation, MongoEditReceipt, MongoEditReview, MongoEditStatus,
    MongoObservedKind, OperationState,
};
use datastratum_mongodb::edit::{EditOutcome, Int64Capture, ObservedField, UpdatePermission};
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};
use uuid::Uuid;

// Only an explicitly staged value occupies the pending review. Keep recent receipts
// across fresh reads. An uncertain attempt is never displaced by another edit.
const MAX_RECEIPTS: usize = 64;

fn invalid(message: &'static str) -> MongoDesktopError {
    error(MongoErrorKind::Unavailable, message)
}

fn audit_error() -> MongoDesktopError {
    invalid("The local document operation journal is unavailable.")
}

fn parse_value(value: &str) -> Result<i64, MongoDesktopError> {
    let digits = value.strip_prefix(['-', '+']).unwrap_or(value);
    if value.len() > 32 || digits.is_empty() || !digits.bytes().all(|v| v.is_ascii_digit()) {
        return Err(invalid("Enter a signed 64-bit integer in decimal digits."));
    }
    value
        .parse()
        .map_err(|_| invalid("The value is outside the signed 64-bit range."))
}

#[derive(Clone)]
struct Capture {
    id: Uuid,
    lease: Uuid,
    generation: u32,
    page: String,
    collection: String,
    user: String,
    field: Int64Capture,
}

impl Capture {
    fn matches(&self, slot: &Slot) -> bool {
        slot.generation == self.generation
            && slot.active.as_ref().is_some_and(|read| {
                read.request.collection.as_ref() == Some(&self.collection)
                    && read
                        .page
                        .as_ref()
                        .is_some_and(|p| p.receipt.page_id == self.page)
            })
    }

    fn response(&self) -> MongoEditField {
        MongoEditField {
            capture_id: Some(self.id.to_string()),
            collection_session_id: self.lease.to_string(),
            document_id: self.field.object_id(),
            field: self.field.field().to_owned(),
            original: Some(self.field.original().to_string()),
            database_user: self.user.clone(),
            read_only: false,
            reason: None,
        }
    }
}

#[derive(Clone)]
struct Review {
    id: Uuid,
    source: Capture,
    value: i64,
}

struct Attempt {
    review: Review,
    receipt: MongoEditReceipt,
    pending: Option<DocumentOperation>,
}

struct Recoverable {
    owner: (Uuid, u32),
    review: Review,
    receipt: Option<MongoEditReceipt>,
}

/// Keep receipts for a saved revision when an IPC reply or connection is lost.
/// Under pressure a confirmed result can be evicted before an uncertain one.
#[derive(Default)]
pub(super) struct Recovery(VecDeque<Recoverable>);

impl Recovery {
    pub(super) fn retire_earlier_revisions(&mut self, owner: (Uuid, u32)) {
        self.0
            .retain(|record| record.owner.0 != owner.0 || record.owner.1 >= owner.1);
    }

    fn reserve(&mut self, owner: (Uuid, u32), review: &Review) -> Result<(), MongoDesktopError> {
        if self.0.len() >= MAX_RECEIPTS {
            let drop = self
                .0
                .iter()
                .position(|r| {
                    r.receipt
                        .as_ref()
                        .is_some_and(|s| s.status != MongoEditStatus::Unknown)
                })
                .ok_or_else(|| {
                    invalid("The app has reached its limit for unresolved document writes.")
                })?;
            self.0.remove(drop);
        }
        self.0.push_back(Recoverable {
            owner,
            review: review.clone(),
            receipt: None,
        });
        Ok(())
    }

    fn finish(&mut self, id: Uuid, receipt: &MongoEditReceipt) {
        if let Some(record) = self.0.iter_mut().find(|r| r.review.id == id) {
            record.receipt = Some(receipt.clone());
        }
    }

    fn get(&self, connection: &Connected, id: Uuid) -> Option<(&Review, &MongoEditReceipt)> {
        let owner = connection.profile.as_ref()?.1;
        let record = self
            .0
            .iter()
            .find(|r| r.review.id == id && r.owner == owner)?;
        Some((&record.review, record.receipt.as_ref()?))
    }
}

impl Attempt {
    async fn persist(&mut self) -> bool {
        let Some(audit) = &self.pending else {
            return true;
        };
        use MongoEditStatus::*;
        let (state, affected) = match self.receipt.status {
            Applied => (OperationState::Completed, Some(1)),
            Conflict => (OperationState::Completed, Some(0)),
            Denied | Rejected => (OperationState::Failed, None),
            Unknown => (OperationState::OutcomeUnknown, None),
        };
        if audit.finish(state, affected).await.is_err() {
            return false;
        }
        self.pending = None;
        true
    }
}

#[derive(Default)]
pub(super) struct Edits {
    capture: Option<Capture>,
    staged: Option<Review>,
    attempts: VecDeque<Attempt>,
    used_page: String,
    used_documents: HashSet<String>,
    permission: Option<(String, UpdatePermission)>,
    denied: HashSet<String>,
    last_refusal: Option<(Uuid, MongoDesktopError)>,
}

impl Edits {
    fn refuse(&mut self, id: Uuid, mut fault: MongoDesktopError) -> MongoDesktopError {
        if fault.kind != MongoErrorKind::Stale {
            fault.kind = MongoErrorKind::NotDispatched;
        }
        self.last_refusal = Some((id, fault.clone()));
        fault
    }
    pub(super) async fn flush(&mut self) -> bool {
        for attempt in &mut self.attempts {
            if !attempt.persist().await {
                return false;
            }
        }
        true
    }

    async fn can_edit(&mut self, client: &MongoConnection, collection: &str) -> bool {
        if self.denied.contains(collection) {
            return false;
        }
        if !matches!(&self.permission, Some((name, _)) if name == collection) {
            self.permission = Some((
                collection.to_owned(),
                client.update_permission(collection).await,
            ));
        }
        match &self.permission {
            Some((_, UpdatePermission::Allowed)) => true,
            Some((_, UpdatePermission::Unknown)) => client.uses_credentials(),
            _ => false,
        }
    }

    fn reserve_receipt(&mut self) -> Result<(), MongoDesktopError> {
        if self.attempts.len() == MAX_RECEIPTS {
            let removable = self
                .attempts
                .iter()
                .position(|r| r.receipt.status != MongoEditStatus::Unknown && r.pending.is_none())
                .ok_or_else(|| {
                    invalid("The session has reached its limit for unresolved write attempts.")
                })?;
            self.attempts.remove(removable);
        }
        Ok(())
    }

    fn attempt(&self, id: Uuid, expected: MongoEditStatus) -> Result<Review, MongoDesktopError> {
        self.attempts
            .iter()
            .find(|r| r.review.id == id && r.receipt.status == expected)
            .map(|r| r.review.clone())
            .ok_or_else(stale)
    }
}

fn key(text: &str) -> Result<Uuid, MongoDesktopError> {
    Uuid::parse_str(text).map_err(|_| stale())
}

async fn current(connection: &Connected) -> Result<(), MongoDesktopError> {
    if !connection.current_revision().await? {
        return Err(stale());
    }
    connection.ensure_open()
}

#[tauri::command]
pub async fn mongo_edit_field(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    generation: u32,
    page_id: String,
    index: u16,
    field: String,
) -> Result<MongoEditField, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let slot = connection.collection.lock().await;
    let read = slot
        .active
        .as_ref()
        .filter(|_| slot.generation == generation)
        .ok_or_else(stale)?;
    let page = read
        .page
        .as_ref()
        .filter(|p| p.receipt.page_id == page_id)
        .ok_or_else(stale)?;
    let document = page.documents.get(usize::from(index)).ok_or_else(stale)?;
    let collection = read.request.collection.as_ref().ok_or_else(stale)?;
    let lease = read.reader.lease().id();
    let mut edits = connection.edits.lock().await;
    let client = connection.client.lock().await;
    let client = client.as_ref().ok_or_else(stale)?;
    let user = client.database_user().to_owned();
    let read_only = !edits.can_edit(client, collection).await;
    current(&connection).await?;
    let guarded = Int64Capture::from_document(document, &field).ok();
    let needs_reload = edits.used_page == page_id
        && guarded
            .as_ref()
            .is_some_and(|f| edits.used_documents.contains(&f.object_id()));
    if !read_only
        && !needs_reload
        && let Some(field) = guarded
    {
        let capture = Capture {
            id: Uuid::new_v4(),
            lease,
            generation,
            page: page_id,
            collection: collection.clone(),
            user,
            field,
        };
        let response = capture.response();
        edits.capture = Some(capture);
        return Ok(response);
    }
    edits.capture = None;
    let reason = if read_only && !client.uses_credentials() {
        "MongoDB did not confirm update permission for this collection."
    } else if read_only {
        "The current account has read-only access to this collection."
    } else if needs_reload {
        "Read this document again before staging another change."
    } else if field == "_id" {
        "The document ID is immutable."
    } else {
        "This field has no supported exact Int64 update guard."
    };
    Ok(MongoEditField {
        capture_id: None,
        collection_session_id: lease.to_string(),
        document_id: inspector::summary(document)
            .map_err(super::driver_error)?
            .id,
        field,
        original: guarded.map(|v| v.original().to_string()),
        database_user: user,
        read_only,
        reason: Some(reason.into()),
    })
}

#[tauri::command]
pub async fn mongo_edit_stage(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    capture_id: String,
    value: String,
) -> Result<MongoEditReview, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let id = key(&capture_id)?;
    let value = parse_value(&value)?;
    let slot = connection.collection.lock().await;
    let mut edits = connection.edits.lock().await;
    let source = edits
        .capture
        .as_ref()
        .filter(|c| c.id == id && c.matches(&slot))
        .filter(|c| !edits.denied.contains(&c.collection))
        .cloned()
        .ok_or_else(stale)?;
    current(&connection).await?;
    if value == source.field.original() {
        return Err(invalid("Enter a different Int64 value."));
    }
    let id = Uuid::new_v4();
    let result = MongoEditReview {
        review_id: id.to_string(),
        target: connection.target.clone(),
        collection_session_id: source.lease.to_string(),
        collection: source.collection.clone(),
        document_id: source.field.object_id(),
        field: source.field.field().into(),
        original: source.field.original().to_string(),
        proposed: value.to_string(),
        database_user: source.user.clone(),
    };
    edits.staged = Some(Review { id, source, value });
    Ok(result)
}

#[tauri::command]
pub async fn mongo_edit_discard(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    review_id: String,
) -> Result<(), MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let id = key(&review_id)?;
    let mut edits = connection.edits.lock().await;
    if edits.staged.as_ref().is_some_and(|r| r.id == id) {
        edits.staged = None;
    }
    Ok(())
}

#[tauri::command]
pub async fn mongo_edit_receipt(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    review_id: String,
) -> Result<Option<MongoEditReceipt>, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let id = key(&review_id)?;
    let mut edits = connection.edits.lock().await;
    let cached = if let Some(result) = edits.attempts.iter_mut().find(|r| r.review.id == id) {
        result.persist().await;
        Some(Ok(Some(result.receipt.clone())))
    } else {
        edits
            .last_refusal
            .as_ref()
            .filter(|(refused, _)| *refused == id)
            .map(|(_, e)| Err(e.clone()))
    };
    drop(edits);
    let reply = match cached {
        Some(result) => result,
        None => Ok(browser
            .recovery
            .lock()
            .await
            .get(&connection, id)
            .map(|(_, receipt)| receipt.clone())),
    };
    browser.validate(&connection).await?;
    reply
}

async fn fresh_field(
    connection: &Connected,
    client: &MongoConnection,
    review: &Review,
) -> Result<(MongoEditObservation, Option<Int64Capture>), MongoDesktopError> {
    current(connection).await?;
    let audit = DocumentOperation::begin_verification(
        &connection.activity,
        client.identity(),
        connection.target.connection_revision,
    )
    .await
    .map_err(|_| audit_error())?;
    let result = client
        .observe_int64_fresh(&review.source.collection, &review.source.field)
        .await;
    let state = if result.is_ok() {
        OperationState::Completed
    } else {
        OperationState::Failed
    };
    audit.finish(state, None).await.map_err(|_| audit_error())?;
    current(connection).await?;
    let (kind, native_type, value, capture) = match result {
        Ok(ObservedField::Int64(f)) => (
            MongoObservedKind::Value,
            Some("Int64".into()),
            Some(f.original().to_string()),
            Some(f),
        ),
        Ok(ObservedField::Other {
            native_type,
            display,
        }) => (MongoObservedKind::Value, Some(native_type), display, None),
        Ok(ObservedField::MissingField) => (MongoObservedKind::MissingField, None, None, None),
        Ok(ObservedField::MissingDocument) => {
            (MongoObservedKind::MissingDocument, None, None, None)
        }
        Err(_) => (MongoObservedKind::Unavailable, None, None, None),
    };
    Ok((
        MongoEditObservation {
            session_id: audit.session_id().to_string(),
            kind,
            native_type,
            value,
        },
        capture,
    ))
}

async fn apply(
    connection: Arc<Connected>,
    id: Uuid,
    recovery: Arc<tokio::sync::Mutex<Recovery>>,
) -> Result<MongoEditReceipt, MongoDesktopError> {
    // The collection lock keeps the issuing cursor and its lease alive from the
    // last page check through the recorded update. Closing waits for this owner.
    let slot = connection.collection.lock().await;
    let mut edits = connection.edits.lock().await;
    if let Some(done) = edits.attempts.iter_mut().find(|r| r.review.id == id) {
        done.persist().await;
        current(&connection).await?;
        return Ok(done.receipt.clone());
    }
    let review = edits
        .staged
        .as_ref()
        .filter(|r| r.id == id && r.source.matches(&slot))
        .filter(|r| !edits.denied.contains(&r.source.collection))
        .cloned()
        .ok_or_else(stale)?;
    edits.staged = None;
    edits.reserve_receipt().map_err(|e| edits.refuse(id, e))?;
    let client = connection.client.lock().await;
    let client = client.as_ref().ok_or_else(stale)?;
    current(&connection)
        .await
        .map_err(|e| edits.refuse(id, e))?;
    let lease = slot.active.as_ref().ok_or_else(stale)?.reader.lease();
    let audit = DocumentOperation::begin_edit(
        &connection.activity,
        client.identity(),
        connection.target.connection_revision,
        id,
        lease,
    )
    .await
    .map_err(|_| edits.refuse(id, audit_error()))?;
    // Consume before dispatch. If the caller loses its IPC reply, it can only
    // retrieve this receipt. Process termination leaves a running journal entry
    // which startup recovery classifies as an unknown outcome.
    if let Err(fault) = current(&connection).await {
        audit
            .finish(OperationState::Failed, None)
            .await
            .map_err(|_| edits.refuse(id, audit_error()))?;
        return Err(edits.refuse(id, fault));
    }
    if let Some((_, owner)) = &connection.profile {
        let reserved = recovery.lock().await.reserve(*owner, &review);
        if let Err(fault) = reserved {
            audit
                .finish(OperationState::Failed, None)
                .await
                .map_err(|_| edits.refuse(id, audit_error()))?;
            return Err(edits.refuse(id, fault));
        }
    }
    if edits.used_page != review.source.page {
        edits.used_documents.clear();
        edits.used_page.clone_from(&review.source.page);
    }
    edits.used_documents.insert(review.source.field.object_id());
    edits.capture = None;
    edits.attempts.push_back(Attempt {
        review: review.clone(),
        receipt: MongoEditReceipt {
            review_id: id.to_string(),
            status: MongoEditStatus::Unknown,
            code: None,
            observation: None,
        },
        pending: Some(audit),
    });
    let outcome = client
        .apply_int64(
            &review.source.collection,
            &review.source.field,
            review.value,
        )
        .await;
    let (status, code) = match outcome {
        EditOutcome::Applied => (MongoEditStatus::Applied, None),
        EditOutcome::Conflict => (MongoEditStatus::Conflict, None),
        EditOutcome::Denied { code } => {
            edits.denied.insert(review.source.collection.clone());
            (MongoEditStatus::Denied, Some(code))
        }
        EditOutcome::Rejected { code } => (MongoEditStatus::Rejected, code),
        EditOutcome::Unknown { code } => (MongoEditStatus::Unknown, code),
    };
    // A separate observation must never overwrite the result MongoDB returned.
    let attempt = edits
        .attempts
        .back_mut()
        .expect("registered native document attempt");
    attempt.receipt.status = status;
    attempt.receipt.code = code;
    attempt.persist().await;
    if status == MongoEditStatus::Conflict {
        attempt.receipt.observation = fresh_field(&connection, client, &attempt.review)
            .await
            .ok()
            .map(|(observation, _)| observation);
    }
    if connection.profile.is_some() {
        recovery.lock().await.finish(id, &attempt.receipt);
    }
    Ok(attempt.receipt.clone())
}

#[tauri::command]
pub async fn mongo_edit_apply(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    review_id: String,
) -> Result<MongoEditReceipt, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let id = key(&review_id)?;
    // The owned task completes the journal entry even if the WebView goes away.
    tauri::async_runtime::spawn(apply(connection, id, browser.recovery.clone()))
        .await
        .map_err(|_| {
            invalid("The write worker stopped. Check the reviewed attempt before continuing.")
        })?
}

#[tauri::command]
pub async fn mongo_edit_verify(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    review_id: String,
) -> Result<MongoEditObservation, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let id = key(&review_id)?;
    let original = connection
        .edits
        .lock()
        .await
        .attempt(id, MongoEditStatus::Unknown);
    let review = match original {
        Ok(review) => review,
        Err(_) => browser
            .recovery
            .lock()
            .await
            .get(&connection, id)
            .filter(|(_, receipt)| receipt.status == MongoEditStatus::Unknown)
            .map(|(review, _)| review.clone())
            .ok_or_else(stale)?,
    };
    let client = connection.client.lock().await;
    let (observation, _) =
        fresh_field(&connection, client.as_ref().ok_or_else(stale)?, &review).await?;
    Ok(observation)
}

#[tauri::command]
pub async fn mongo_edit_rebase(
    browser: crate::workspaces::Scoped<MongoBrowser>,
    session_id: String,
    review_id: String,
) -> Result<MongoEditField, MongoDesktopError> {
    let connection = browser.connection(&session_id).await?;
    let id = key(&review_id)?;
    let slot = connection.collection.lock().await;
    let mut edits = connection.edits.lock().await;
    let review = edits.attempt(id, MongoEditStatus::Conflict)?;
    if !review.source.matches(&slot) || edits.denied.contains(&review.source.collection) {
        return Err(stale());
    }
    let client = connection.client.lock().await;
    let (observation, field) =
        fresh_field(&connection, client.as_ref().ok_or_else(stale)?, &review).await?;
    if let Some(field) = field {
        let capture = Capture {
            id: Uuid::new_v4(),
            field,
            ..review.source
        };
        let result = capture.response();
        edits.capture = Some(capture);
        return Ok(result);
    }
    let reason = match observation.kind {
        MongoObservedKind::MissingDocument => "The selected document no longer exists.",
        MongoObservedKind::MissingField => "The selected field no longer exists.",
        MongoObservedKind::Value => "The selected field no longer has a supported Int64 guard.",
        MongoObservedKind::Unavailable => "The fresh read could not verify the selected field.",
    };
    edits.capture = None;
    Ok(MongoEditField {
        capture_id: None,
        collection_session_id: review.source.lease.to_string(),
        document_id: review.source.field.object_id(),
        field: review.source.field.field().into(),
        original: None,
        database_user: review.source.user,
        read_only: false,
        reason: Some(reason.into()),
    })
}
