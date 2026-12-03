use super::*;
#[tauri::command]
pub(crate) async fn mcp_catalog_scope<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    session_id: String,
    from_schema: String,
    from_table: String,
    to_schema: String,
    to_table: String,
) -> Result<McpCatalogScope> {
    let clients = app.state::<McpClients>();
    let id = new_id();
    let session = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let slot = r.catalogs.entry(session.clone()).or_default();
        if slot.active.is_some() {
            return Err(
                "Revoke the current catalog grant before selecting another relationship.".into(),
            );
        }
        *slot = Slot {
            request: id.clone(),
            ..Slot::default()
        };
        Ok(session)
    })?;
    let w = app
        .state::<crate::workspaces::Workspaces>()
        .for_session(&session_id)
        .await;
    let p = app.state::<Profiles>();
    let source = tokio::time::timeout(TOOL_LIMIT, Source::capture(&w, &p, &session_id))
        .await
        .map_err(|_| CHANGED)??;
    let from = McpCatalogObject {
        schema: from_schema,
        table: from_table,
    };
    let to = McpCatalogObject {
        schema: to_schema,
        table: to_table,
    };
    let edges = read(&app, &source, &from, &to).await?;
    let view = McpCatalogScope {
        id: id.clone(),
        connection_name: source.target.connection_name.clone(),
        connection_revision: source.target.connection_revision,
        database: source.native.database.clone(),
        role: datastratum_postgres::ai_context::ROLE.into(),
        edges: edges.iter().map(|e| exact_edge(&from, &to, e)).collect(),
        from,
        to,
    };
    let scope = Arc::new(Scope {
        source,
        view: view.clone(),
        edges,
        started: Instant::now(),
    });
    scope
        .source
        .with_authority(&w, &p, || {
            clients.access(|r, _| {
                if r.comparison_session(&client_id)? != session {
                    return Err(CHANGED.into());
                }
                let slot = r
                    .catalogs
                    .get_mut(&session)
                    .filter(|s| s.request == id)
                    .ok_or(CHANGED)?;
                slot.scope = Some(scope.clone());
                Ok(view)
            })
        })
        .await
}

#[tauri::command]
pub(crate) async fn mcp_catalog_review<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    scope_id: String,
    constraint: String,
) -> Result<McpCatalogReview> {
    let clients = app.state::<McpClients>();
    let id = new_id();
    let handle = new_id();
    let (session, scope) = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let slot = r
            .catalogs
            .get_mut(&session)
            .filter(|s| s.active.is_none())
            .ok_or(CHANGED)?;
        let scope = slot
            .scope
            .as_ref()
            .filter(|s| s.view.id == scope_id)
            .ok_or(CHANGED)?
            .clone();
        slot.request = id.clone();
        slot.review = None;
        Ok((session, scope))
    })?;
    let mut selected = scope.edges.iter().filter(|e| e.constraint == constraint);
    let edge = selected.next().ok_or(CHANGED)?.clone();
    if selected.next().is_some() {
        return Err(CHANGED.into());
    }
    let visible = exact_edge(&scope.view.from, &scope.view.to, &edge);
    let json = payload(&handle, &visible)?;
    let view = McpCatalogReview {
        id: id.clone(),
        scope: scope.view.clone(),
        edge: visible,
        disclosure_json: json.to_string(),
    };
    let review = Arc::new(Review {
        scope: scope.clone(),
        view: view.clone(),
        edge,
        payload: json,
        handle,
    });
    recheck(&app, &review).await?;
    scope
        .source
        .with_authority(
            &app.state::<crate::workspaces::Workspaces>()
                .for_session(&scope.source.target.session_id)
                .await
                .workbench,
            &app.state::<Profiles>(),
            || {
                clients.access(|r, _| {
                    if r.comparison_session(&client_id)? != session {
                        return Err(CHANGED.into());
                    }
                    let slot = r
                        .catalogs
                        .get_mut(&session)
                        .filter(|s| {
                            s.request == id
                                && s.scope.as_ref().is_some_and(|x| Arc::ptr_eq(x, &scope))
                        })
                        .ok_or(CHANGED)?;
                    slot.review = Some(review);
                    Ok(view)
                })
            },
        )
        .await
}

#[tauri::command]
pub(crate) async fn mcp_catalog_grant<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    review_id: String,
    consent: bool,
) -> Result<McpCatalogGrant> {
    if !consent {
        return Err("Review and approve the exact catalog disclosure first.".into());
    }
    let clients = app.state::<McpClients>();
    let (session, review) = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let slot = r
            .catalogs
            .get(&session)
            .filter(|s| s.active.is_none())
            .ok_or(CHANGED)?;
        Ok((
            session,
            slot.review
                .as_ref()
                .filter(|v| v.view.id == review_id)
                .cloned()
                .ok_or(CHANGED)?,
        ))
    })?;
    recheck(&app, &review).await?;
    review
        .scope
        .source
        .with_authority(
            &app.state::<crate::workspaces::Workspaces>()
                .for_session(&review.scope.source.target.session_id)
                .await
                .workbench,
            &app.state::<Profiles>(),
            || {
                clients.access(|r, now| {
                    if r.comparison_session(&client_id)? != session {
                        return Err(CHANGED.into());
                    }
                    let slot = r
                        .catalogs
                        .get_mut(&session)
                        .filter(|s| {
                            s.active.is_none()
                                && s.review.as_ref().is_some_and(|v| Arc::ptr_eq(v, &review))
                        })
                        .ok_or(CHANGED)?;
                    let deadline = clients.clock.deadline(now, Duration::from_secs(900));
                    let view = McpCatalogGrant {
                        id: review.handle.clone(),
                        status: "active".into(),
                        expires_utc: deadline.expires()?,
                    };
                    r.store
                        .event(&client_id, "Reviewed catalog discovery approved", 0)?;
                    slot.active = Some(Active {
                        review: review.clone(),
                        deadline,
                        view: view.clone(),
                    });
                    slot.review = None;
                    slot.scope = None;
                    slot.receipt = None;
                    Ok(view)
                })
            },
        )
        .await
}
#[tauri::command]
pub(crate) fn mcp_catalog_status(
    clients: tauri::State<'_, McpClients>,
    client_id: String,
) -> Result<Option<McpCatalogGrant>> {
    clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        Ok(r.catalogs.get(&session).and_then(|slot| {
            slot.active
                .as_ref()
                .map(|v| v.view.clone())
                .or_else(|| slot.receipt.clone())
        }))
    })
}
#[tauri::command]
pub(crate) fn mcp_catalog_revoke(
    clients: tauri::State<'_, McpClients>,
    client_id: String,
    grant_id: String,
) -> Result<McpCatalogGrant> {
    clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let slot = r.catalogs.get_mut(&session).ok_or(CHANGED)?;
        if let Some(prior) = &slot.receipt
            && prior.id == grant_id
        {
            return Ok(prior.clone());
        }
        if slot.active.as_ref().is_none_or(|g| g.view.id != grant_id) {
            return Err(CHANGED.into());
        }
        let view = receipt(slot, "revoked").ok_or(CHANGED)?;
        r.receipt_warning |= r
            .store
            .event(&client_id, "Relationship grant revoked", 0)
            .is_err();
        Ok(view)
    })
}
