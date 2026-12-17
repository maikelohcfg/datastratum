use super::*;
use datastratum_core::{McpAccessOptions, McpAccessScope, RestrictedReadCaps};
use datastratum_mcp_bridge::DraftRequest;

pub(super) fn fixtures(clock: &Clock, now: Now) -> (McpAccessGrant, Pending) {
    let scope = McpAccessScope {
        id: "scope".into(),
        client_id: "client".into(),
        workspace_id: new_id(),
        session_id: new_id(),
        connection_name: "Disposable SQLite".into(),
        connection_id: new_id(),
        connection_revision: 7,
        database: "main".into(),
        engine: "sqlite".into(),
        environment: "local".into(),
        role: "read-only main file".into(),
        capabilities: vec!["navigate".into()],
        warnings: vec![],
        production_enabled: false,
    };
    let deadline = clock.deadline(now, REVIEW_LIFE);
    let content = Content {
        object: None,
        sql: Some("SELECT 'synthetic'".into()),
        reason: "Review a draft".into(),
        proof: vec![],
    };
    let view = McpRequestReview {
        request: McpAssistantRequest {
            id: new_id(),
            client_id: "client".into(),
            grant_id: new_id(),
            operation: "open_in_editor".into(),
            preflight: false,
            automatic: false,
            connection_name: scope.connection_name.clone(),
            database: scope.database.clone(),
            expires_at: deadline.expires().unwrap(),
        },
        scope: scope.clone(),
        object: None,
        sql: content.sql.clone(),
        reason: content.reason.clone(),
        digest: String::new(),
    };
    let grant = McpAccessGrant {
        id: view.request.grant_id.clone(),
        client_id: view.request.client_id.clone(),
        scope,
        options: McpAccessOptions {
            permissions: None,
            capabilities: vec!["navigate".into()],
            objects: None,
            minutes: 15.into(),
            caps: RestrictedReadCaps::default(),
            automatic_release: false,
        },
        operations: vec![view.request.operation.clone()],
        expires_at: Some(view.request.expires_at.clone()),
        sql_grant_id: None,
    };
    let pending = Pending {
        tool: AssistantTool::OpenInEditor(DraftRequest {
            connection: grant.id.clone(),
            sql: content.sql.clone().unwrap(),
            reason: content.reason.clone(),
        }),
        bridge: "authorized bridge".into(),
        deadline,
        epoch: 0,
        content,
        audit: Audit {
            client: grant.client_id.clone(),
            grant: grant.id.clone(),
            profile: grant.scope.connection_id.clone(),
            revision: 7,
            operation: Some(view.request.id.clone()),
            tool: Some("open_in_editor"),
        },
        view,
    };
    (grant, pending)
}

#[test]
fn digest_binds_the_draft_bytes_socket_and_native_scope() {
    let clock = Clock::new();
    let (mut grant, pending) = fixtures(&clock, clock.now().unwrap());
    let digest = review_digest(&pending.view, &pending.content, &pending.bridge, &grant).unwrap();
    assert_eq!(digest.len(), 64);
    let mut edited = pending.content.clone();
    edited.sql.as_mut().unwrap().push(' ');
    assert_ne!(
        digest,
        review_digest(&pending.view, &edited, &pending.bridge, &grant).unwrap()
    );
    assert_ne!(
        digest,
        review_digest(&pending.view, &pending.content, "different bridge", &grant).unwrap()
    );
    grant.scope.session_id = new_id();
    assert_ne!(
        digest,
        review_digest(&pending.view, &pending.content, &pending.bridge, &grant).unwrap()
    );
}

#[test]
fn a_terminal_receipt_drops_the_pending_draft_and_cannot_be_replayed() {
    let clock = Clock::new();
    let now = clock.now().unwrap();
    let (_, pending) = fixtures(&clock, now);
    let pending = Arc::new(pending);
    let id = &pending.view.request.id;
    let mut queue = Requests::default();
    queue.enqueue(pending.clone()).unwrap();
    assert!(queue.enqueue(pending.clone()).is_err());
    queue
        .finish(&pending, "accepted", &clock, now, None)
        .unwrap();
    assert!(queue.entry(&pending).is_err());
    assert!(
        queue
            .finish(&pending, "accepted", &clock, now, None)
            .is_err()
    );
    assert!(queue.enqueue(pending.clone()).is_err());
    assert_eq!(Arc::strong_count(&pending), 1);
    assert_eq!(queue.receipts[id].status, "accepted");
    assert!(
        queue
            .approved_handoff(id, &pending.view.digest, &clock, now)
            .is_err()
    );
}

#[test]
fn sibling_handoff_matches_the_digest_and_uses_the_original_deadline_once() {
    let clock = Clock::new();
    let now = clock.now().unwrap();
    let (grant, mut pending) = fixtures(&clock, now);
    pending.view.digest =
        review_digest(&pending.view, &pending.content, &pending.bridge, &grant).unwrap();
    let pending = Arc::new(pending);
    let id = &pending.view.request.id;
    let digest = &pending.view.digest;
    let reviewed = Now {
        wall: now.wall + 200_000,
        ticks: now.ticks + 200_000,
    };
    let expired = Now {
        wall: now.wall + 300_000,
        ticks: now.ticks + 300_000,
    };
    let mut queue = Requests::default();
    queue.enqueue(pending.clone()).unwrap();
    queue
        .finish(
            &pending,
            "accepted",
            &clock,
            reviewed,
            Some(Handoff::for_request(&pending, Some("set".into()))),
        )
        .unwrap();
    assert_eq!(Arc::strong_count(&pending), 1);
    assert!(
        queue
            .approved_handoff(id, "different digest", &clock, reviewed)
            .is_err()
    );
    let (receipt, handoff) = queue
        .approved_handoff(id, digest, &clock, reviewed)
        .unwrap();
    assert_eq!(handoff.set.as_deref(), Some("set"));
    assert!(clock.remaining(&receipt.deadline, expired) > 0);
    assert!(queue.approved_handoff(id, digest, &clock, expired).is_err());
    queue.consume_handoff(id, digest, &clock, reviewed).unwrap();
    assert!(queue.consume_handoff(id, digest, &clock, reviewed).is_err());
    assert_eq!(queue.receipts[id].status, "accepted");
    assert!(!queue.receipts[id].forwarded);
}

#[test]
fn a_declined_request_has_no_local_handoff() {
    let clock = Clock::new();
    let now = clock.now().unwrap();
    let (_, pending) = fixtures(&clock, now);
    let pending = Arc::new(pending);
    let id = &pending.view.request.id;
    let mut queue = Requests::default();
    queue.enqueue(pending.clone()).unwrap();
    queue
        .finish(
            &pending,
            "declined",
            &clock,
            now,
            Some(Handoff::for_request(&pending, None)),
        )
        .unwrap();
    assert_eq!(queue.receipts[id].status, "declined");
    assert!(queue.receipts[id].handoff.is_none());
}

#[test]
fn status_only_contains_opaque_request_id_and_state() {
    let id = new_id();
    let mut payload = String::new();
    forward_status(&id, "awaiting_review", &mut |wire| {
        payload.push_str(wire);
        true
    })
    .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&payload).unwrap(),
        json!({"requestId":id,"status":"awaiting_review"})
    );
}
