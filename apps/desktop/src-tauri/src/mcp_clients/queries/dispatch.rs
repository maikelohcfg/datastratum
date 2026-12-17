use super::*;
use datastratum_mcp_bridge::QueryTool;
use tauri::Emitter;

fn operations(g: &Grant) -> Vec<&'static str> {
    if g.view.status == "active" {
        if g.view.allow_editor {
            vec!["explain_query", "open_in_editor"]
        } else {
            vec!["explain_query"]
        }
    } else if g.can_open() {
        vec!["open_in_editor"]
    } else {
        vec![]
    }
}

pub(in crate::mcp_clients) async fn invoke<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    request: QueryTool,
    send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
) -> Result<()> {
    let state = app.state::<McpClients>();
    let pending = state.access(|r, _| {
        let epoch = r.activity_epoch(session)?;
        let owner = r.sessions.get(session).ok_or(UNPAIRED)?;
        let capacity = r
            .query_stdout
            .get(session)
            .is_none_or(|slots| slots.len() < 16);
        let grant = match &request {
            QueryTool::Discover => {
                let Some(g) = r
                    .queries
                    .get(session)
                    .and_then(|s| s.grant.as_ref())
                    .filter(|g| !operations(g).is_empty())
                else {
                    return if send(r#"{"grants":[]}"#) {
                        Ok(None)
                    } else {
                        Err(CHANGED.into())
                    };
                };
                Some(g)
            }
            QueryTool::Estimate { grant } => r
                .query_grant(session, grant)
                .ok()
                .filter(|g| capacity && g.view.status == "active"),
            QueryTool::Open { grant } => r
                .query_grant(session, grant)
                .ok()
                .filter(|g| capacity && g.can_open()),
        };
        let Some(g) = grant else {
            r.store.event(owner, "Query request denied", 0)?;
            return Err(CHANGED.into());
        };
        Ok(Some((
            g.view.id.clone(),
            g.review.clone().ok_or(CHANGED)?,
            epoch,
        )))
    })?;
    let Some((id, review, epoch)) = pending else {
        return Ok(());
    };
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    if matches!(request, QueryTool::Estimate { .. }) {
        state.pause_query_fixture().await
    }
    if let Err(e) = recheck(app, &review).await {
        let _ = state.access(|r, _| {
            r.check_activity(session, epoch)?;
            r.end_query(
                session,
                &id,
                "changed",
                "Query request withheld after source check",
            )
        });
        return Err(e);
    }
    let source = &review.scope.source;
    if matches!(request, QueryTool::Open { .. }) {
        let (ack, confirmation) = oneshot::channel();
        let request_id = new_id();
        let workspace = app
            .state::<crate::workspaces::Workspaces>()
            .for_session(source.session_id())
            .await;
        let admission = source
            .with_authority(&workspace.workbench, &app.state::<Profiles>(), || {
                state.access(|r, _| {
                    r.check_activity(session, epoch)?;
                    let g = r.query_grant(session, &id)?;
                    if !g.can_open() {
                        return Err(CHANGED.into());
                    }
                    let audit = Audit {
                        operation: Some(new_id()),
                        tool: Some("open_in_editor"),
                        ..g.audit.clone()
                    };
                    r.store.scoped(
                        &audit,
                        "Unsent editor handoff requested; confirmation pending",
                        0,
                    )?;
                    let grant = r
                        .queries
                        .get_mut(session)
                        .and_then(|s| s.grant.as_mut())
                        .ok_or(CHANGED)?;
                    grant.transition("pendingEditor");
                    grant.open = Some(Open {
                        id: request_id.clone(),
                        started: Instant::now(),
                        allocating: false,
                        draft: None,
                        ack: Some(ack),
                        adopted: false,
                        audit,
                    });
                    app.emit_to(workspace.owner(), "mcp-query-editor-request", &request_id)
                        .map_err(|_| CHANGED.to_string())
                })
            })
            .await;
        if let Err(e) = admission {
            let _ = state.access(|r, _| {
                r.check_activity(session, epoch)?;
                r.end_query(session, &id, "changed", "Query editor request withheld")
            });
            return Err(e);
        }
        if !timeout(HANDOFF, confirmation)
            .await
            .is_ok_and(|r| r.is_ok())
        {
            let _ = state.access(|r, _| {
                r.end_query(
                    session,
                    &id,
                    "uncertainEditor",
                    "Unsent editor handoff unconfirmed",
                )
            });
            return Err(CHANGED.into());
        }
    }
    let checked = source
        .with_authority(
            &app.state::<crate::workspaces::Workspaces>()
                .for_session(source.session_id())
                .await
                .workbench,
            &app.state::<Profiles>(),
            || {
                state.access(|r, _| {
                    r.check_activity(session, epoch)?;
                    let g = r.query_grant(session, &id)?;
                    let editor = match &request {
                        QueryTool::Discover => {
                            let operations = operations(g);
                            if operations.is_empty() {
                                return Err(CHANGED.into());
                            }
                            let payload =
                            serde_json::json!({"grants":[{"grant":id,"operations":operations}]})
                                .to_string();
                            return if send(&payload) {
                                Ok(())
                            } else {
                                Err(CHANGED.into())
                            };
                        }
                        QueryTool::Estimate { .. } if g.view.status == "active" => false,
                        QueryTool::Open { .. } if g.open.as_ref().is_some_and(|o| o.adopted) => {
                            true
                        }
                        _ => return Err(CHANGED.into()),
                    };
                    let deadline = g.deadline.clone();
                    let audit = if editor {
                        g.open.as_ref().ok_or(CHANGED)?.audit.clone()
                    } else {
                        Audit {
                            operation: Some(new_id()),
                            tool: Some("explain_query"),
                            ..g.audit.clone()
                        }
                    };
                    r.store.scoped(
                        &audit,
                        if editor {
                            "Editor STDIO receipt unconfirmed"
                        } else {
                            "Estimate STDIO handoff unconfirmed; read consumed"
                        },
                        review.view.columns.len(),
                    )?;
                    if state.clock.remaining(&deadline, state.clock.now()?) == 0 {
                        r.end_query(
                            session,
                            &id,
                            "expired",
                            "Query grant expired before dispatch",
                        )?;
                        return Err(CHANGED.into());
                    }
                    let grant = r
                        .queries
                        .get_mut(session)
                        .and_then(|s| s.grant.as_mut())
                        .ok_or(CHANGED)?;
                    let text = if editor {
                        grant.end("pendingEditor");
                        grant.awaiting_stdout = Some(Instant::now());
                        r#"{"opened":true}"#
                    } else {
                        grant.transition("pendingEstimate");
                        grant.awaiting_stdout = Some(Instant::now());
                        if !grant.view.allow_editor {
                            grant.review = None;
                        }
                        &review.plan.result_json
                    };
                    if !send(text) {
                        grant.end(if editor {
                            "uncertainEditor"
                        } else {
                            "uncertainEstimate"
                        });
                        return Err(CHANGED.into());
                    }
                    r.query_stdout
                        .entry(session.to_owned())
                        .or_default()
                        .insert((id.clone(), editor), audit);
                    Ok(())
                })
            },
        )
        .await;
    if checked.is_err() {
        let _ = state.access(|r, _| {
            r.check_activity(session, epoch)?;
            r.end_query(session, &id, "changed", "Query handoff withheld or ended")
        });
    }
    checked
}
