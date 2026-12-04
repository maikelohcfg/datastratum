use super::*;
use datastratum_core::McpQueryOpen;
use sha2::{Digest, Sha256};
use tauri::State;

#[tauri::command]
pub(crate) async fn mcp_query_scope<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    session_id: String,
    schema: String,
    table: String,
) -> Result<McpRowScope> {
    let id = new_id();
    let clients = app.state::<McpClients>();
    let session = clients.access(|r, _| {
        let s = r.comparison_session(&client_id)?;
        let slot = r.queries.entry(s.clone()).or_default();
        if slot.in_use() {
            return Err("Revoke the current query grant before choosing another estimate.".into());
        }
        *slot = Slot {
            request: id.clone(),
            ..Default::default()
        };
        Ok(s)
    })?;
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other PostgreSQL reviews are in progress.")?;
    let (source, view) = RowSource::capture(
        &app.state::<crate::workspaces::Workspaces>()
            .for_session(&session_id)
            .await
            .workbench,
        &app.state::<Profiles>(),
        &session_id,
        &schema,
        &table,
        &id,
    )
    .await?;
    clients.access(|r, _| {
        if r.comparison_session(&client_id)? != session {
            return Err(CHANGED.into());
        }
        let s = r
            .queries
            .get_mut(&session)
            .filter(|s| s.request == id)
            .ok_or(CHANGED)?;
        s.scope = Some(Arc::new(Scope {
            source,
            view: view.clone(),
            started: Instant::now(),
        }));
        Ok(view)
    })
}
#[tauri::command]
pub(crate) async fn mcp_query_review<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    scope_id: String,
    columns: Vec<String>,
    after_key: String,
) -> Result<McpQueryReview> {
    let id = new_id();
    let clients = app.state::<McpClients>();
    let (session, scope) = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let slot = r
            .queries
            .get_mut(&session)
            .filter(|s| s.grant.is_none())
            .ok_or(CHANGED)?;
        let scope = slot
            .scope
            .clone()
            .filter(|s| s.view.id == scope_id)
            .ok_or(CHANGED)?;
        slot.review = None;
        slot.request = id.clone();
        Ok((session, scope))
    })?;
    let plan = estimate(&app, &scope, &columns, &after_key).await?;
    let view = McpQueryReview {
        id: id.clone(),
        scope: scope.view.clone(),
        columns,
        after_key,
        sql: plan.sql.clone(),
        result_json: plan.result_json.clone(),
        node_count: plan.node_count,
    };
    scope
        .source
        .with_authority(
            &app.state::<crate::workspaces::Workspaces>()
                .for_session(scope.source.session_id())
                .await
                .workbench,
            &app.state::<Profiles>(),
            || {
                clients.access(|r, _| {
                    if r.comparison_session(&client_id)? != session {
                        return Err(CHANGED.into());
                    }
                    let slot = r
                        .queries
                        .get_mut(&session)
                        .filter(|s| s.request == id && s.scope.is_some())
                        .ok_or(CHANGED)?;
                    slot.review = Some(Arc::new(Review {
                        scope: scope.clone(),
                        view: view.clone(),
                        plan,
                    }));
                    Ok(view)
                })
            },
        )
        .await
}
#[tauri::command]
pub(crate) async fn mcp_query_grant<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    review_id: String,
    allow_editor: bool,
    consent: bool,
) -> Result<McpClientsState> {
    if !consent {
        return Err("Authorize disclosure of the exact reviewed estimate.".into());
    }
    let clients = app.state::<McpClients>();
    let (session, review) = clients.access(|r, _| {
        let s = r.comparison_session(&client_id)?;
        let v = r
            .queries
            .get(&s)
            .and_then(|s| s.review.clone())
            .filter(|v| v.view.id == review_id)
            .ok_or(CHANGED)?;
        Ok((s, v))
    })?;
    if let Err(e) = recheck(&app, &review).await {
        clients.access(|r, _| {
            if let Some(s) = r.queries.get_mut(&session)
                && s.review.as_ref().is_some_and(|r| r.view.id == review_id)
            {
                s.review = None
            }
            Ok(())
        })?;
        return Err(e);
    }
    review
        .scope
        .source
        .with_authority(
            &app.state::<crate::workspaces::Workspaces>()
                .for_session(review.scope.source.session_id())
                .await
                .workbench,
            &app.state::<Profiles>(),
            || {
                clients.access(|r, now| {
                    if r.comparison_session(&client_id)? != session {
                        return Err(CHANGED.into());
                    }
                    let slot = r
                        .queries
                        .get_mut(&session)
                        .filter(|s| {
                            s.grant.is_none()
                                && s.review.as_ref().is_some_and(|v| Arc::ptr_eq(v, &review))
                        })
                        .ok_or(CHANGED)?;
                    let deadline = clients.clock.deadline(now, Duration::from_secs(15 * 60));
                    let id = new_id();
                    let audit = Audit {
                        client: client_id,
                        grant: id.clone(),
                        profile: review.scope.source.profile_id.clone(),
                        revision: review.scope.source.revision,
                        tool: Some("explain_query"),
                        operation: None,
                    };
                    let view = McpQueryGrant {
                        id,
                        expires_at: deadline.expires()?,
                        status: "active".into(),
                        allow_editor,
                        review: review.view.clone(),
                    };
                    r.store.scoped(
                        &audit,
                        if allow_editor {
                            "Estimate and unsent editor grant issued"
                        } else {
                            "Estimate-only grant issued"
                        },
                        review.view.columns.len(),
                    )?;
                    slot.grant = Some(Grant {
                        view,
                        deadline,
                        review: Some(review.clone()),
                        audit,
                        open: None,
                        awaiting_stdout: None,
                    });
                    slot.scope = None;
                    slot.review = None;
                    Ok(())
                })
            },
        )
        .await?;
    clients.view()
}
#[tauri::command]
pub(crate) fn mcp_query_revoke(
    clients: State<'_, McpClients>,
    client_id: String,
    grant_id: String,
) -> Result<McpClientsState> {
    clients.access(|r, _| {
        let s = r
            .sessions
            .iter()
            .find_map(|(s, id)| {
                (id == &client_id
                    && r.query_grant(s, &grant_id)
                        .is_ok_and(|g| g.review.is_some() || g.awaiting_stdout.is_some()))
                .then(|| s.clone())
            })
            .ok_or(CHANGED)?;
        r.end_query(&s, &grant_id, "revoked", "Query grant revoked")
    })?;
    clients.view()
}

fn fingerprint(sql: &str) -> String {
    format!("{:x}", Sha256::digest(sql.as_bytes()))
}

#[tauri::command]
pub(crate) async fn mcp_query_take<R: Runtime>(
    app: AppHandle<R>,
    caller: crate::workbench_windows::WindowOwner,
    request_id: String,
) -> Result<McpQueryOpen> {
    let clients = app.state::<McpClients>();
    let (_, _, review) = clients.access(|r, _| r.query_request(&request_id))?;
    recheck(&app, &review).await?;
    let source = &review.scope.source;
    let w = app
        .state::<crate::workspaces::Workspaces>()
        .for_session(source.session_id())
        .await;
    if w.owner() != caller.label() {
        return Err(CHANGED.into());
    }
    let catalog = Uuid::parse_str(source.session_id()).map_err(|_| CHANGED)?;
    let prior = source
        .with_authority(&w, &app.state::<Profiles>(), || {
            clients.access(|r, _| {
                let (s, _, _) = r.query_request(&request_id)?;
                let open = r
                    .queries
                    .get_mut(&s)
                    .and_then(|s| s.grant.as_mut()?.open.as_mut())
                    .ok_or(CHANGED)?;
                if let Some(d) = &open.draft {
                    return Ok(Some(d.snapshot.clone()));
                }
                if open.allocating {
                    return Err("This reviewed draft is already opening.".into());
                }
                open.allocating = true;
                Ok(None)
            })
        })
        .await?;
    let editor = if let Some(snapshot) = prior {
        snapshot
    } else {
        let snapshot = w.open_external_draft(catalog, source.identity()).await?;
        let mut draft = Some(Draft::new(app.clone(), catalog, snapshot.clone())?);
        let result = source
            .with_authority(&w, &app.state::<Profiles>(), || {
                clients.access(|r, _| {
                    let (s, _, _) = r.query_request(&request_id)?;
                    let open = r
                        .queries
                        .get_mut(&s)
                        .and_then(|s| s.grant.as_mut()?.open.as_mut())
                        .ok_or(CHANGED)?;
                    open.draft = draft.take();
                    Ok(())
                })
            })
            .await;
        if let Some(unused) = draft {
            unused.close().await
        }
        result?;
        snapshot
    };
    Ok(McpQueryOpen {
        sql: review.plan.sql.clone(),
        sql_fingerprint: fingerprint(&review.plan.sql),
        editor,
        session_id: source.session_id().into(),
        connection_id: source.profile_id.clone(),
        connection_revision: source.revision,
    })
}

#[tauri::command]
pub(crate) async fn mcp_query_opened<R: Runtime>(
    app: AppHandle<R>,
    caller: crate::workbench_windows::WindowOwner,
    request_id: String,
    sql_fingerprint: String,
    editor_id: String,
) -> Result<()> {
    let clients = app.state::<McpClients>();
    let (s, id, review) = clients.access(|r, _| r.query_request(&request_id))?;
    let source = &review.scope.source;
    let catalog = Uuid::parse_str(source.session_id()).map_err(|_| CHANGED)?;
    let w = app
        .state::<crate::workspaces::Workspaces>()
        .for_session(source.session_id())
        .await;
    if w.owner() != caller.label() {
        return Err(CHANGED.into());
    }
    let result = async {
        let ed = Uuid::parse_str(&editor_id).map_err(|_| CHANGED)?;
        if sql_fingerprint != fingerprint(&review.plan.sql) {
            return Err(CHANGED.into());
        }
        recheck(&app, &review).await?;
        source
            .with_authority(&w, &app.state::<Profiles>(), || {
                clients.access(|r, _| {
                    r.query_request(&request_id)?;
                    let g = r
                        .queries
                        .get_mut(&s)
                        .and_then(|s| s.grant.as_mut())
                        .filter(|g| g.view.id == id)
                        .ok_or(CHANGED)?;
                    let open = g.open.as_mut().ok_or(CHANGED)?;
                    let draft = open
                        .draft
                        .as_mut()
                        .filter(|d| d.snapshot.editor_id == editor_id)
                        .ok_or(CHANGED)?;
                    let snapshot = w.attached_editor(catalog, ed)?.peek();
                    if w.editor_adopted(catalog, ed) != Some(false)
                        || snapshot.transaction != datastratum_core::EditorTransaction::Idle
                        || snapshot.batch.is_some()
                        || snapshot.connection_id != source.profile_id
                        || snapshot.connection_revision != source.revision
                    {
                        return Err(CHANGED.into());
                    }
                    r.store.scoped(
                        &open.audit,
                        "Visible unsent editor acknowledged",
                        review.view.columns.len(),
                    )?;
                    w.mark_editor_adopted(catalog, ed)?;
                    draft.release = None;
                    open.adopted = true;
                    open.ack
                        .take()
                        .ok_or(CHANGED)?
                        .send(())
                        .map_err(|_| CHANGED)?;
                    Ok(())
                })
            })
            .await
    }
    .await;
    if result.is_err() {
        let draft = clients
            .access(|r, _| {
                let g = r
                    .queries
                    .get_mut(&s)
                    .and_then(|s| s.grant.as_mut())
                    .filter(|g| g.view.id == id)
                    .ok_or(CHANGED)?;
                let draft = g
                    .open
                    .as_mut()
                    .filter(|o| o.id == request_id && !o.adopted)
                    .and_then(|o| o.draft.take());
                r.end_query(
                    &s,
                    &id,
                    "uncertainEditor",
                    "Visible editor acknowledgement withheld",
                )?;
                Ok(draft)
            })
            .ok()
            .flatten();
        if let Some(d) = draft {
            d.close().await
        }
    }
    result
}
