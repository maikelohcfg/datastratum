use super::*;
use tauri::State;

#[tauri::command]
pub(crate) async fn mcp_row_scope<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    session_id: String,
    schema: String,
    table: String,
) -> Result<McpRowScope> {
    let id = new_id();
    let clients = app.state::<McpClients>();
    let session = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let slot = r.rows.entry(session.clone()).or_default();
        if slot.grant.is_some() {
            return Err("Revoke the current row grant before choosing another page.".into());
        }
        *slot = Slot {
            request: id.clone(),
            ..Default::default()
        };
        Ok(session)
    })?;
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other database reads are in progress.")?;
    let (source, view) = tokio::time::timeout(
        TOOL_LIMIT,
        RowSource::capture(
            &app.state::<crate::workspaces::Workspaces>()
                .for_session(&session_id)
                .await
                .workbench,
            &app.state::<Profiles>(),
            &session_id,
            &schema,
            &table,
            &id,
        ),
    )
    .await
    .map_err(|_| "Checking the restricted PostgreSQL role timed out.")??;
    clients.access(|r, _| {
        if r.comparison_session(&client_id)? != session {
            return Err(CHANGED.into());
        }
        let slot = r
            .rows
            .get_mut(&session)
            .filter(|s| s.request == id)
            .ok_or(CHANGED)?;
        slot.scope = Some(Arc::new(Scope {
            source,
            view: view.clone(),
            started: Instant::now(),
        }));
        Ok(view)
    })
}

#[tauri::command]
pub(crate) async fn mcp_row_review<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    scope_id: String,
    columns: Vec<String>,
    after_key: Option<String>,
    limit: u32,
) -> Result<McpRowReview> {
    let clients = app.state::<McpClients>();
    let id = new_id();
    let (session, scope) = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let slot = r
            .rows
            .get_mut(&session)
            .filter(|s| s.grant.is_none())
            .ok_or(CHANGED)?;
        let scope = slot
            .scope
            .as_ref()
            .filter(|v| v.view.id == scope_id)
            .cloned()
            .ok_or(CHANGED)?;
        slot.review = None;
        slot.request = id.clone();
        Ok((session, scope))
    })?;
    let page = checked_page(&app, &scope, &columns, after_key.as_deref(), limit).await?;
    let view = McpRowReview {
        id: id.clone(),
        scope: scope.view.clone(),
        columns,
        after_key,
        limit,
        row_count: page.row_count,
        result_json: page.result_json.clone(),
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
                        .rows
                        .get_mut(&session)
                        .filter(|s| s.request == id && s.scope.is_some())
                        .ok_or(CHANGED)?;
                    slot.review = Some(Arc::new(Review {
                        view: view.clone(),
                        scope: scope.clone(),
                        page,
                    }));
                    Ok(view)
                })
            },
        )
        .await
}
#[tauri::command]
pub(crate) async fn mcp_row_grant<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    review_id: String,
    minutes: u32,
    consent: bool,
) -> Result<McpClientsState> {
    if !consent || !matches!(minutes, 15 | 60) {
        return Err("Review the exact page, choose an expiry and allow one disclosure.".into());
    }
    let clients = app.state::<McpClients>();
    let (session, review) = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let review = r
            .rows
            .get(&session)
            .and_then(|s| s.review.clone())
            .filter(|r| r.view.id == review_id)
            .ok_or(CHANGED)?;
        Ok((session, review))
    })?;
    if let Err(error) = recheck(&app, &review).await {
        clients.access(|r, _| {
            if let Some(s) = r.rows.get_mut(&session)
                && s.review.as_ref().is_some_and(|v| v.view.id == review_id)
            {
                s.review = None
            }
            Ok(())
        })?;
        return Err(error);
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
                        .rows
                        .get_mut(&session)
                        .filter(|s| {
                            s.grant.is_none()
                                && s.review.as_ref().is_some_and(|v| Arc::ptr_eq(v, &review))
                        })
                        .ok_or(CHANGED)?;
                    let deadline = clients
                        .clock
                        .deadline(now, Duration::from_secs(u64::from(minutes) * 60));
                    let id = new_id();
                    let scope = Audit {
                        client: client_id.clone(),
                        grant: id.clone(),
                        profile: review.scope.source.profile_id.clone(),
                        revision: review.scope.source.revision,
                        tool: Some("execute_read_query"),
                        operation: None,
                    };
                    let audit = RowAudit {
                        scope,
                        review_id: review.view.id.clone(),
                        columns: review.view.columns.len(),
                        rows: review.view.row_count,
                        bytes: review.page.result_json.len(),
                    };
                    r.store.row(&audit, "One-use row grant issued")?;
                    slot.grant = Some(Grant {
                        expires: deadline.expires()?,
                        id,
                        deadline,
                        review: review.clone(),
                        audit,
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
pub(crate) fn mcp_row_revoke(
    clients: State<'_, McpClients>,
    client_id: String,
    grant_id: String,
) -> Result<McpClientsState> {
    clients.access(|r, _| {
        let session = r
            .sessions
            .iter()
            .find_map(|(s, c)| {
                (c == &client_id && r.row_grant(s, &grant_id).is_ok()).then(|| s.clone())
            })
            .ok_or(CHANGED)?;
        r.end_row(&session, &grant_id, "revoked", "One-use row grant revoked")
    })?;
    clients.view()
}
