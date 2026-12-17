use super::*;
use datastratum_postgres::ai_context::ROLE;
use tauri::State;

#[tauri::command]
pub(crate) async fn mcp_clients_state(
    state: State<'_, McpClients>,
    workspaces: State<'_, crate::workspaces::Workspaces>,
    profiles: State<'_, Profiles>,
) -> Result<McpClientsState> {
    let active = state.access(|r, _| {
        Ok(r.clients
            .iter()
            .filter_map(|(id, c)| Some((id.clone(), c.grant.clone()?, c.binding.clone()?)))
            .collect::<Vec<_>>())
    })?;
    if !active.is_empty() {
        for (id, grant, owner_session) in active {
            // Check each grant against its own connection workspace only.
            let current = workspaces
                .for_session(&owner_session)
                .await
                .saved_postgres_target()
                .await;
            if !current
                .as_ref()
                .is_some_and(|t| t.session_id == owner_session && grant.matches_target(t))
                || profiles
                    .check_migration_profile(
                        (
                            Uuid::parse_str(&grant.owner).map_err(|_| STALE)?,
                            grant.revision,
                        ),
                        &grant.authority,
                    )
                    .is_err()
            {
                state.access(|r, _| {
                    if r.clients
                        .get(&id)
                        .and_then(|c| c.grant.as_ref())
                        .is_some_and(|g| g.id == grant.id)
                    {
                        r.finish(&id, "stale", "Connection changed")?;
                    }
                    Ok(())
                })?;
            }
        }
    }
    state.view()
}
#[tauri::command]
pub(crate) fn mcp_clients_confirm(
    state: State<'_, McpClients>,
    request_id: String,
    code: String,
) -> Result<McpClientsState> {
    state.access(|r, _| r.confirm(&request_id, &code))?;
    state.view()
}
/// Create a fresh six-digit code for this pending request and ask its own
/// bridge process to show it. The code is never returned to the renderer.
#[tauri::command]
pub(crate) fn mcp_clients_review(
    state: State<'_, McpClients>,
    request_id: String,
) -> Result<McpClientsState> {
    let _ = request_id;
    let _ = state;
    Err("Pairing review is not available in this build.".into())
}
/// End this pending request. Only this command ends a request on purpose.
#[tauri::command]
pub(crate) fn mcp_clients_reject(
    state: State<'_, McpClients>,
    request_id: String,
) -> Result<McpClientsState> {
    let _ = request_id;
    let _ = state;
    Err("Pairing review is not available in this build.".into())
}
/// Hide the in-app notice for this request. The request stays pending.
#[tauri::command]
pub(crate) fn mcp_clients_dismiss(
    state: State<'_, McpClients>,
    request_id: String,
) -> Result<McpClientsState> {
    let _ = request_id;
    let _ = state;
    Err("Pairing review is not available in this build.".into())
}
#[tauri::command]
pub(crate) fn mcp_clients_decline(
    state: State<'_, McpClients>,
    request_id: String,
) -> Result<McpClientsState> {
    state.access(|r, _| {
        if r.pairs.remove(&request_id).is_some() {
            r.store.event(&request_id, "Pairing declined", 0)
        } else if r.paired(&request_id).is_ok() {
            r.finish(&request_id, "disconnected", "Grant declined")
        } else {
            Err(CODE_EXPIRED.into())
        }
    })?;
    state.view()
}
#[tauri::command]
pub(crate) fn mcp_clients_revoke(
    state: State<'_, McpClients>,
    client_id: String,
) -> Result<McpClientsState> {
    state.access(|r, _| r.finish(&client_id, "revoked", "Client access revoked"))?;
    state.view()
}

#[tauri::command]
pub(crate) async fn mcp_clients_scope(
    state: State<'_, McpClients>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    client_id: String,
    session_id: String,
    schema: String,
    table: String,
) -> Result<McpScope> {
    if [&schema, &table]
        .into_iter()
        .any(|s| s.is_empty() || s.len() > 63 || s.contains('\0'))
    {
        return Err(STALE.into());
    }
    let review_id = new_id();
    let bridge_session = state.access(|r, _| {
        r.paired(&client_id)?;
        let bridge_session = r.comparison_session(&client_id)?;
        let c = r.clients.get_mut(&client_id).ok_or(UNPAIRED)?;
        c.review = None;
        c.reviewing = Some(review_id.clone());
        Ok(bridge_session)
    })?;
    let _permit = state
        .readers
        .try_acquire()
        .map_err(|_| "Other metadata reads are in progress.")?;
    let source = Source::capture(&workbench, &profiles, &session_id).await?;
    let mut live = source.connect(&profiles).await?;
    let observed = source.observe(&mut live, &schema, &table, None).await?;
    drop(live);
    source.check(&workbench, &profiles).await?;
    let view = McpScope {
        id: review_id.clone(),
        connection_name: source.target.connection_name.clone(),
        connection_revision: source.target.connection_revision.to_string(),
        database: source.target.database.clone(),
        schema,
        table,
        role: ROLE.into(),
        columns: observed.columns.clone(),
    };
    let review = Arc::new(Review {
        view: view.clone(),
        bridge_session,
        source,
        table: observed,
        opened: Instant::now(),
    });
    state.access(|r, _| {
        r.paired(&client_id)?;
        if r.comparison_session(&client_id)? != review.bridge_session {
            return Err(UNPAIRED.into());
        }
        let c = r.clients.get_mut(&client_id).ok_or(UNPAIRED)?;
        if c.reviewing.as_deref() != Some(&review_id) {
            return Err(STALE.into());
        }
        c.reviewing = None;
        c.review = Some(review);
        Ok(())
    })?;
    Ok(view)
}
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn mcp_clients_grant(
    state: State<'_, McpClients>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    client_id: String,
    scope_id: String,
    columns: Vec<String>,
    minutes: u32,
    reconnect: bool,
    consent: bool,
) -> Result<McpClientsState> {
    if !consent || !matches!(minutes, 15 | 60) {
        return Err("Review the duration and allow this metadata disclosure.".into());
    }
    let review = state.access(|r, _| {
        let c = r.paired(&client_id)?;
        if reconnect && c.key.is_none() {
            return Err("This bridge has no verified persistent client key.".into());
        }
        c.review
            .as_ref()
            .filter(|v| v.view.id == scope_id && v.opened.elapsed() < Duration::from_secs(300))
            .cloned()
            .ok_or_else(|| STALE.into())
    })?;
    let shape = review.table.scope(&columns)?;
    let fingerprint = shape.fingerprint()?;
    let _permit = state
        .readers
        .try_acquire()
        .map_err(|_| "Other metadata reads are in progress.")?;
    let source = &review.source;
    source.check(&workbench, &profiles).await?;
    let mut live = source.connect(&profiles).await?;
    let observed = source
        .observe(&mut live, &shape.schema, &shape.name, Some(&columns))
        .await?;
    drop(live);
    if observed != shape {
        return Err(STALE.into());
    }
    source
        .with_authority(&workbench, &profiles, || {
            state.access(|r, now| {
                let client = r.paired(&client_id)?;
                if r.comparison_session(&client_id)? != review.bridge_session {
                    return Err(UNPAIRED.into());
                }
                if client.review.as_ref().is_none_or(|v| {
                    v.view.id != scope_id || v.opened.elapsed() >= Duration::from_secs(300)
                }) {
                    return Err(STALE.into());
                }
                let key = if reconnect {
                    Some(client.key.clone().ok_or(UNPAIRED)?)
                } else {
                    None
                };
                if let Some(key) = key.as_ref()
                    && r.clients.iter().any(|(id, c)| {
                        c.key.as_ref() == Some(key)
                            && (c.grant.as_ref().is_some_and(|g| g.view.reconnect)
                                || id != &client_id && r.remembers(id))
                    })
                {
                    return Err("Revoke the existing grant for this registered key first.".into());
                }
                let deadline = state
                    .clock
                    .deadline(now, Duration::from_secs(u64::from(minutes) * 60));
                let view = McpGrant {
                    connection_name: source.target.connection_name.clone(),
                    connection_revision: source.target.connection_revision.to_string(),
                    database: source.native.database.clone(),
                    schema: shape.schema.clone(),
                    table: shape.name.clone(),
                    role: ROLE.into(),
                    columns: shape.columns.iter().map(|c| c.name.clone()).collect(),
                    expires_at: deadline.expires()?,
                    reconnect,
                };
                let grant = Grant {
                    id: new_id(),
                    bridge_session: (!reconnect).then(|| review.bridge_session.clone()),
                    view: view.clone(),
                    owner: source.owner.to_string(),
                    revision: source.target.connection_revision,
                    environment: source.target.environment.clone(),
                    authority: source.authority.clone(),
                    native: source.native.clone(),
                    shape: fingerprint,
                    deadline,
                };
                r.store.issue(&client_id, key.as_deref(), &grant)?;
                let client = r.clients.get_mut(&client_id).ok_or(UNPAIRED)?;
                client.review = None;
                client.binding = Some(source.target.session_id.clone());
                client.view.status = "active".into();
                client.view.grant = Some(view);
                client.grant = Some(grant);
                Ok(())
            })
        })
        .await?;
    state.view()
}
