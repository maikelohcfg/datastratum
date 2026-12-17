use super::*;
use datastratum_mcp_bridge::ComparisonTool;
use tauri::Emitter;

pub(super) async fn validate<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    grant: &str,
    review: &Review,
) -> Result<()> {
    if recheck(app, review).await.is_err() {
        let _ = app.state::<McpClients>().access(|r, _| {
            r.revoke_comparison(session, grant, "Comparison source unavailable or changed")
        });
        return Err(CHANGED.into());
    }
    Ok(())
}

fn grant_for<'a>(
    r: &'a Registry,
    session: &str,
    request: &ComparisonTool,
) -> Result<Option<&'a ComparisonGrant>> {
    match request {
        ComparisonTool::Discover => {
            let id = r.sessions.get(session).ok_or(UNPAIRED)?;
            r.clients
                .get(id)
                .filter(|c| {
                    c.view.connected && matches!(c.view.status.as_str(), "active" | "paired")
                })
                .ok_or(UNPAIRED)?;
            Ok(r.comparisons.get(session).and_then(|s| s.grant.as_ref()))
        }
        ComparisonTool::Compare { grant } => Ok(Some(r.comparison_grant(session, grant)?)),
        ComparisonTool::Propose { grant, comparison } => {
            let g = r.comparison_grant(session, grant)?;
            if !g.view.delivered || !g.view.allow_proposal || g.identity != *comparison {
                return Err(CHANGED.into());
            }
            Ok(Some(g))
        }
    }
}

pub(in crate::mcp_clients) async fn invoke<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    request: ComparisonTool,
    send: &mut (dyn for<'json> FnMut(&'json str) -> bool + Send),
) -> Result<()> {
    let state = app.state::<McpClients>();
    let tool = match request {
        ComparisonTool::Discover => "list_comparison_grants",
        ComparisonTool::Compare { .. } => "compare_schemas",
        ComparisonTool::Propose { .. } => "propose_migration",
    };
    let pending = state.access(|r, _| {
        let epoch = r.activity_epoch(session)?;
        let grant = match grant_for(r, session, &request) {
            Ok(Some(g)) => g,
            Ok(None) => {
                return if send(r#"{"grants":[]}"#) {
                    Ok(None)
                } else {
                    Err(CHANGED.into())
                };
            }
            Err(e) => {
                if let Some(owner) = r.sessions.get(session) {
                    r.store.event(owner, "Comparison request denied", 0)?;
                }
                return Err(e);
            }
        };
        let audit = grant.audit(r.sessions.get(session).ok_or(UNPAIRED)?, Some(tool));
        r.store.scoped(&audit, "Comparison request admitted", 0)?;
        Ok(Some((
            grant.view.id.clone(),
            grant.review.clone(),
            audit,
            epoch,
        )))
    })?;
    let Some((grant, review, audit, epoch)) = pending else {
        return Ok(());
    };
    let result = async {
        validate(app, session, &grant, &review).await?;
        #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
        if matches!(request, ComparisonTool::Compare { .. }) {
            state.pause_comparison_fixture().await;
        }
        if matches!(request, ComparisonTool::Propose { .. }) {
            if app.get_webview_window(&review.window_owner).is_none() {
                return Err(CHANGED.into());
            }
            let request_id = new_id();
            let (tx, rx) = oneshot::channel();
            review.pair.with_authority(&app.state::<Profiles>(), || {
                state.access(|r, _| {
                    r.check_activity(session, epoch)?;
                    grant_for(r, session, &request)?;
                    let slot = r.comparisons.get_mut(session).ok_or(CHANGED)?;
                    slot.open = Some(Open {
                        id: request_id.clone(),
                        started: Instant::now(),
                        taken: false,
                        ack: Some(tx),
                    });
                    app.emit_to(
                        review.window_owner.as_str(),
                        "mcp-migration-request",
                        &request_id,
                    )
                    .map_err(|_| "The desktop review is unavailable.".to_string())
                })
            })?;
            let opened = timeout(OPEN_LIFE, rx)
                .await
                .is_ok_and(|reply| reply.is_ok());
            state.access(|r, _| {
                r.check_activity(session, epoch)?;
                let slot = r.comparisons.get_mut(session).ok_or(CHANGED)?;
                if slot.open.as_ref().is_none_or(|o| o.id != request_id) {
                    return Err(CHANGED.into());
                }
                slot.open = None;
                if opened { Ok(()) } else { Err(CHANGED.into()) }
            })?;
        }
        // The renderer can be slow or a credential can change while a first read is held.
        validate(app, session, &grant, &review).await?;
        review.pair.with_authority(&app.state::<Profiles>(), || {
            state.access(|r, _| {
                r.check_activity(session, epoch)?;
                let g = grant_for(r, session, &request)?
                    .filter(|g| g.view.id == grant)
                    .ok_or(CHANGED)?;
                let deadline = g.deadline.clone();
                let payload = match request {
                    ComparisonTool::Discover => {
                        let mut operations = vec!["compare_schemas"];
                        if g.view.allow_proposal {
                            operations.push("propose_migration");
                        }
                        serde_json::json!({"grants":[{"grant":grant,"operations":operations}]})
                            .to_string()
                    }
                    ComparisonTool::Compare { .. } => review.pair.result_json.clone(),
                    ComparisonTool::Propose { .. } => r#"{"opened":true}"#.to_owned(),
                };
                if payload.len() > 4096 {
                    return Err(CHANGED.into());
                }
                r.store
                    .scoped(&audit, "Comparison dispatch authorized", 0)?;
                if state.clock.remaining(&deadline, state.clock.now()?) == 0 {
                    return Err(CHANGED.into());
                }
                if !send(&payload) {
                    r.receipt_warning |= r
                        .store
                        .scoped(&audit, "Comparison handoff uncertain", 0)
                        .is_err();
                    return Err(CHANGED.into());
                }
                if matches!(request, ComparisonTool::Compare { .. }) {
                    r.comparisons
                        .get_mut(session)
                        .and_then(|s| s.grant.as_mut())
                        .expect("live grant held under registry lock")
                        .view
                        .delivered = true;
                }
                r.receipt_warning |= r
                    .store
                    .scoped(&audit, "Comparison request delivered", 0)
                    .is_err();
                Ok(())
            })
        })
    }
    .await;
    if result.is_err() {
        let _ = state.access(|r, _| {
            r.store
                .scoped(&audit, "Comparison request withheld or ended", 0)
        });
    }
    result
}
