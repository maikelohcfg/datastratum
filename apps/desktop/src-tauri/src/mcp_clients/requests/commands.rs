use super::{
    CHANGED, Handoff, METADATA_LIMIT, McpClients, Pending, Registry, Result, Workspaces, access,
    content, open_destination_exists, preflight::ScopeKey,
};
use crate::workbench::ai_catalog::CatalogBinding;
use crate::workbench_windows::WindowOwner;
use datastratum_core::McpRequestReview;
use tauri::{AppHandle, Manager, Runtime};
use uuid::Uuid;

const WRONG_WINDOW: &str = "Review this request in the DataStratum window that owns its database.";

fn require_owner(
    caller: &WindowOwner,
    workspaces: &Workspaces,
    share: &access::Share,
) -> Result<()> {
    if !share.binding.belongs_to(caller.label()) {
        return Err(WRONG_WINDOW.into());
    }
    workspaces
        .get_for(caller.label(), share.binding.workspace)
        .ok_or(CHANGED)?;
    Ok(())
}

async fn recheck_content(
    clients: &McpClients,
    workspaces: &Workspaces,
    share: &access::Share,
    pending: &Pending,
) -> Result<()> {
    let _read = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other metadata reads are in progress.")?;
    let current = tokio::time::timeout(
        METADATA_LIMIT,
        content::prepare(workspaces, share, &pending.tool),
    )
    .await
    .map_err(|_| CHANGED)??;
    if current != pending.content {
        return Err(CHANGED.into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn mcp_request_review<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    request_id: String,
) -> Result<McpRequestReview> {
    let clients = app.state::<McpClients>();
    let workspaces = app.state::<Workspaces>();
    if let Some((_, shares)) =
        clients.access(|r, now| r.preflight_view(&request_id, &clients.clock, now))?
    {
        for share in &shares {
            require_owner(&caller, &workspaces, share)?;
        }
        let bindings: Vec<_> = shares.iter().map(|share| &share.binding).collect();
        return CatalogBinding::with_authorities(&workspaces, &bindings, || {
            clients.access(|r, now| r.reveal_preflight(&request_id, &clients.clock, now))
        })
        .await;
    }
    let (pending, share) = clients.access(|r, _| r.request(&request_id))?;
    if pending.view.request.automatic {
        return Err(CHANGED.into());
    }
    // The owning window is checked outside the MCP registry lock.
    require_owner(&caller, &workspaces, &share)?;
    recheck_content(&clients, &workspaces, &share, &pending).await?;
    share
        .binding
        .with_authority(&workspaces, || {
            clients.access(|registry, _| {
                let (_, current) = registry.request(&request_id)?;
                let entry = registry.requests.entry(&pending)?;
                if current.view.id != share.view.id {
                    return Err(CHANGED.into());
                }
                if !entry.reviewed {
                    registry.store.scoped(
                        &pending.audit,
                        "Assistant request opened for desktop review",
                        0,
                    )?;
                }
                if clients
                    .clock
                    .remaining(&pending.deadline, clients.clock.now()?)
                    == 0
                {
                    return Err(CHANGED.into());
                }
                registry
                    .requests
                    .pending
                    .get_mut(&request_id)
                    .ok_or(CHANGED)?
                    .reviewed = true;
                Ok(pending.view.clone())
            })
        })
        .await
}

#[tauri::command]
pub(crate) async fn mcp_request_decide<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    request_id: String,
    digest: String,
    accept: bool,
    for_session: Option<bool>,
) -> Result<Option<McpRequestReview>> {
    let clients = app.state::<McpClients>();
    let workspaces = app.state::<Workspaces>();
    let for_session = for_session.unwrap_or(false);
    if let Some((_, shares)) =
        clients.access(|r, now| r.preflight_view(&request_id, &clients.clock, now))?
    {
        for share in &shares {
            require_owner(&caller, &workspaces, share)?;
        }
        let bindings: Vec<_> = shares.iter().map(|share| &share.binding).collect();
        CatalogBinding::with_authorities(&workspaces, &bindings, || {
            clients.access(|r, now| {
                r.decide_preflight(
                    &request_id,
                    &digest,
                    accept,
                    for_session,
                    &clients.clock,
                    now,
                )
            })
        })
        .await?;
        return Ok(None);
    }
    decide_navigation(
        &app,
        &caller,
        &request_id,
        Some(&digest),
        accept,
        for_session,
    )
    .await
}

#[tauri::command]
pub(crate) async fn mcp_request_auto<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    request_id: String,
) -> Result<McpRequestReview> {
    decide_navigation(&app, &caller, &request_id, None, true, false)
        .await?
        .ok_or_else(|| CHANGED.into())
}

fn confirm_decision(
    registry: &Registry,
    pending: &std::sync::Arc<Pending>,
    share: &access::Share,
    digest: Option<&str>,
) -> Result<()> {
    let entry = registry.requests.entry(pending)?;
    let allowed = match digest {
        Some(digest) => {
            !pending.view.request.automatic && entry.reviewed && pending.view.digest == digest
        }
        None => {
            pending.view.request.automatic
                && registry.automatic_request(&pending.bridge, share, pending.tool.name())
        }
    };
    if !allowed {
        return Err(CHANGED.into());
    }
    Ok(())
}

async fn decide_navigation<R: Runtime>(
    app: &AppHandle<R>,
    caller: &WindowOwner,
    request_id: &str,
    digest: Option<&str>,
    accept: bool,
    for_session: bool,
) -> Result<Option<McpRequestReview>> {
    let clients = app.state::<McpClients>();
    let workspaces = app.state::<Workspaces>();
    let (pending, share, set) = clients.access(|registry, _| {
        let (pending, share) = registry.request(request_id)?;
        confirm_decision(registry, &pending, &share, digest)?;
        let set = registry.request_set(&share);
        Ok((pending, share, set))
    })?;
    require_owner(caller, &workspaces, &share)?;
    if digest.is_none() && !open_destination_exists(&workspaces, &share, set.as_ref()) {
        clients.access(|registry, _| {
            registry.request(request_id)?;
            registry.downgrade_automatic(&pending, &share)
        })?;
        return Err(
            "The database needs to be reopened. Review this request before opening it.".into(),
        );
    }
    if accept {
        recheck_content(&clients, &workspaces, &share, &pending).await?;
    }
    share
        .binding
        .with_authority(&workspaces, || {
            clients.access(|registry, _| {
                let (_, current) = registry.request(request_id)?;
                confirm_decision(registry, &pending, &current, digest)?;
                if current.view.id != share.view.id {
                    return Err(CHANGED.into());
                }
                registry.store.scoped(
                    &pending.audit,
                    if digest.is_none() {
                        "Assistant navigation or draft authorized by grant policy"
                    } else if accept {
                        "Assistant navigation or draft approved by desktop"
                    } else {
                        "Assistant navigation or draft declined by desktop"
                    },
                    0,
                )?;
                let now = clients.clock.now()?;
                if clients.clock.remaining(&pending.deadline, now) == 0 {
                    registry
                        .requests
                        .finish(&pending, "expired", &clients.clock, now, None)?;
                    return Err(CHANGED.into());
                }
                if accept && for_session {
                    registry.promote_tool(
                        ScopeKey::new(
                            &pending.bridge,
                            std::slice::from_ref(&current),
                            pending.tool.name(),
                        ),
                        &clients.clock,
                        now,
                    )?;
                }
                let handoff = accept.then(|| {
                    Handoff::for_request(&pending, registry.request_set(&current).map(|set| set.id))
                });
                registry.requests.finish(
                    &pending,
                    if accept { "accepted" } else { "declined" },
                    &clients.clock,
                    now,
                    handoff,
                )?;
                // This receipt contains only data for opening an editor buffer or navigation.
                // The native MCP backend does not apply an action to the database or renderer.
                Ok(accept.then(|| pending.view.clone()))
            })
        })
        .await
}

/// Authorize the exact database target once, after its native identity and the
/// original grant both survive the asynchronous connection handoff.
#[tauri::command]
pub(crate) async fn mcp_request_handoff<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    request_id: String,
    digest: String,
    workspace_id: String,
    session_id: String,
) -> Result<()> {
    let workspace_id = Uuid::parse_str(&workspace_id).map_err(|_| CHANGED)?;
    if Uuid::parse_str(&session_id).is_err() {
        return Err(CHANGED.into());
    }
    let clients = app.state::<McpClients>();
    let workspaces = app.state::<Workspaces>();
    let (share, audit) = clients.access(|registry, now| {
        registry.handoff_share(&request_id, &digest, &clients.clock, now)
    })?;
    require_owner(&caller, &workspaces, &share)?;
    let _read = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other metadata reads are in progress.")?;
    tokio::time::timeout(METADATA_LIMIT, async {
        let destination = share
            .binding
            .handoff_target(&workspaces, workspace_id, &session_id)
            .await?;
        if !destination.belongs_to(caller.label())
            || destination.workspace != workspace_id
            || destination.session != session_id
            || destination.connection_id != share.binding.connection_id
            || destination.revision != share.binding.revision
            || destination.database != share.binding.database
        {
            return Err(CHANGED.into());
        }
        CatalogBinding::with_authorities(&workspaces, &[&share.binding, &destination], || {
            clients.access(|registry, now| {
                registry.handoff_share(&request_id, &digest, &clients.clock, now)?;
                registry
                    .store
                    .scoped(&audit, "Assistant database handoff admitted", 0)?;
                let now = clients.clock.now()?;
                registry.handoff_share(&request_id, &digest, &clients.clock, now)?;
                registry
                    .requests
                    .consume_handoff(&request_id, &digest, &clients.clock, now)
            })
        })
        .await
    })
    .await
    .map_err(|_| CHANGED)?
}
