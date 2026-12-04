use super::*;
use crate::workbench_windows::WindowOwner;
use datastratum_core::{McpComparisonOpen, SnapshotReceiptPage};
use sha2::{Digest, Sha256};
use tauri::State;

#[tauri::command]
pub(crate) async fn mcp_comparison_captures(
    clients: State<'_, McpClients>,
    snapshots: State<'_, Snapshots>,
    profiles: State<'_, Profiles>,
    client_id: String,
    offset: Option<u32>,
) -> Result<SnapshotReceiptPage> {
    let session = clients.access(|r, _| r.comparison_session(&client_id))?;
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other catalog checks are in progress.")?;
    let list = timeout(
        CHECK_LIMIT,
        external::eligible(&snapshots, &profiles, offset.unwrap_or(0)),
    )
    .await
    .map_err(|_| "Checking the saved sources timed out.")??;
    clients.access(|r, _| {
        if r.comparison_session(&client_id)? != session {
            return Err(CHANGED.into());
        }
        Ok(list)
    })
}

#[tauri::command]
pub(crate) async fn mcp_comparison_review<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    client_id: String,
    reference_id: String,
    target_id: String,
) -> Result<McpComparisonReview> {
    let clients = app.state::<McpClients>();
    let id = new_id();
    let session = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let slot = r.comparisons.entry(session.clone()).or_default();
        if slot.grant.is_some() {
            return Err("Revoke the current comparison grant before changing its scope.".into());
        }
        slot.review = None;
        slot.review_id = Some(id.clone());
        Ok(session)
    })?;
    let pair = read_pair(&app, &reference_id, &target_id).await?;
    let view = McpComparisonReview {
        id: id.clone(),
        reference: pair.reference.clone(),
        target: pair.target.clone(),
        result_json: pair.result_json.clone(),
        can_propose: pair.plan_fingerprint.is_some(),
    };
    let review = Arc::new(Review {
        view: view.clone(),
        pair,
        window_owner: caller.into_label(),
        started: Instant::now(),
    });
    review.pair.with_authority(&app.state::<Profiles>(), || {
        clients.access(|r, _| {
            if r.comparison_session(&client_id)? != session {
                return Err(CHANGED.into());
            }
            let slot = r
                .comparisons
                .get_mut(&session)
                .filter(|s| s.review_id.as_deref() == Some(&id))
                .ok_or(CHANGED)?;
            slot.review = Some(review.clone());
            Ok(view)
        })
    })
}

#[tauri::command]
pub(crate) async fn mcp_comparison_grant<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    client_id: String,
    review_id: String,
    minutes: u32,
    allow_proposal: bool,
    consent: bool,
) -> Result<McpClientsState> {
    if !consent || !matches!(minutes, 15 | 60) {
        return Err("Review the duration and allow this comparison disclosure.".into());
    }
    let clients = app.state::<McpClients>();
    let (session, review) = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let review = r
            .comparisons
            .get(&session)
            .and_then(|slot| slot.review.clone())
            .filter(|r| {
                r.view.id == review_id
                    && r.window_owner == caller.label()
                    && (!allow_proposal || r.view.can_propose)
            })
            .ok_or(CHANGED)?;
        Ok((session, review))
    })?;
    recheck(&app, &review).await?;
    review.pair.with_authority(&app.state::<Profiles>(), || {
        clients.access(|r, now| {
            if r.comparison_session(&client_id)? != session {
                return Err(CHANGED.into());
            }
            let slot = r.comparisons.get_mut(&session).ok_or(CHANGED)?;
            if slot.grant.is_some()
                || slot
                    .review
                    .as_ref()
                    .is_none_or(|v| !Arc::ptr_eq(v, &review))
                || review.started.elapsed() >= REVIEW_LIFE
            {
                return Err(CHANGED.into());
            }
            let deadline = clients
                .clock
                .deadline(now, Duration::from_secs(u64::from(minutes) * 60));
            let grant = ComparisonGrant {
                view: McpComparisonGrant {
                    id: new_id(),
                    review: review.view.clone(),
                    expires_at: deadline.expires()?,
                    allow_proposal,
                    delivered: false,
                    opened: false,
                },
                identity: format!("{:x}", Sha256::digest(review.pair.result_json.as_bytes())),
                review: review.clone(),
                deadline,
            };
            r.store
                .scoped(&grant.audit(&client_id, None), "Comparison grant issued", 0)?;
            slot.grant = Some(grant);
            slot.review = None;
            slot.review_id = None;
            Ok(())
        })
    })?;
    clients.view()
}

#[tauri::command]
pub(crate) fn mcp_comparison_revoke(
    clients: State<'_, McpClients>,
    client_id: String,
    grant_id: String,
) -> Result<McpClientsState> {
    clients.access(|r, _| {
        // Revoke remains available even if the same registered key has opened a second session.
        let session = r
            .sessions
            .iter()
            .find_map(|(s, c)| {
                (c == &client_id && r.comparison_grant(s, &grant_id).is_ok()).then(|| s.clone())
            })
            .ok_or(CHANGED)?;
        r.revoke_comparison(&session, &grant_id, "Comparison grant revoked")
    })?;
    clients.view()
}

#[tauri::command]
pub(crate) async fn mcp_comparison_take<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    request_id: String,
) -> Result<McpComparisonOpen> {
    let clients = app.state::<McpClients>();
    let (session, grant_id, review) = clients.access(|r, _| r.open_request(&request_id))?;
    if review.window_owner != caller.label() {
        return Err(CHANGED.into());
    }
    dispatch::validate(&app, &session, &grant_id, &review).await?;
    review.pair.with_authority(&app.state::<Profiles>(), || {
        clients.access(|r, _| {
            r.comparison_grant(&session, &grant_id)?;
            let open = r
                .comparisons
                .get_mut(&session)
                .and_then(|slot| slot.open.as_mut())
                .filter(|o| {
                    o.id == request_id
                        && !o.taken
                        && o.ack.as_ref().is_some_and(|ack| !ack.is_closed())
                })
                .ok_or(CHANGED)?;
            open.taken = true;
            Ok(McpComparisonOpen {
                reference: review.pair.reference.clone(),
                target: review.pair.target.clone(),
                plan_fingerprint: review.pair.plan_fingerprint.clone().ok_or(CHANGED)?,
            })
        })
    })
}

#[tauri::command]
pub(crate) async fn mcp_comparison_opened<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    request_id: String,
) -> Result<()> {
    let clients = app.state::<McpClients>();
    let (session, grant_id, review) = clients.access(|r, _| r.open_request(&request_id))?;
    if review.window_owner != caller.label() {
        return Err(CHANGED.into());
    }
    dispatch::validate(&app, &session, &grant_id, &review).await?;
    review.pair.with_authority(&app.state::<Profiles>(), || {
        clients.access(|r, _| {
            r.comparison_grant(&session, &grant_id)?;
            let slot = r.comparisons.get_mut(&session).ok_or(CHANGED)?;
            let open = slot
                .open
                .as_mut()
                .filter(|o| o.id == request_id && o.taken)
                .ok_or(CHANGED)?;
            open.ack
                .take()
                .ok_or(CHANGED)?
                .send(())
                .map_err(|_| CHANGED)?;
            slot.grant.as_mut().ok_or(CHANGED)?.view.opened = true;
            Ok(())
        })
    })
}
