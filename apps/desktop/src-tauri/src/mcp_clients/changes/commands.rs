use super::*;
use crate::workbench_windows::WindowOwner;
use tauri::State;

#[tauri::command]
pub(crate) async fn mcp_change_scope<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    client_id: String,
    session_id: String,
    tab_id: String,
    row_id: String,
    column: i16,
) -> Result<McpChangeScope> {
    let clients = app.state::<McpClients>();
    let workspace = app
        .state::<crate::workspaces::Workspaces>()
        .for_session(&session_id)
        .await;
    if workspace.owner() != caller.label() || !workspace.owns_session(&session_id) {
        return Err(CHANGED.into());
    }
    let ticket = new_id();
    let session = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        if let Some(g) = r
            .changes
            .slots
            .get(&session)
            .and_then(|s| s.latest.as_ref())
            .and_then(|id| r.changes.grants.get(id))
            && !g.accepts_scope_replacement()
        {
            return Err("Resolve or revoke the current staging proposal first.".into());
        }
        if r.changes
            .grants
            .values()
            .filter(|g| g.session == session && g.enabled)
            .count()
            >= 32
        {
            return Err("Wait for an earlier staging grant to expire.".into());
        }
        let slot = r.changes.slots.entry(session.clone()).or_default();
        slot.ticket = ticket.clone();
        slot.pending = None;
        Ok(session)
    })?;
    let _reader = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other source checks are in progress.")?;
    let (source, view) = ChangeSource::capture(
        &workspace.workbench,
        &app.state::<Profiles>(),
        &session_id,
        &tab_id,
        &row_id,
        column,
        &ticket,
    )
    .await?;
    clients.access(|r, _| {
        if r.comparison_session(&client_id)? != session {
            return Err(CHANGED.into());
        }
        let slot = r
            .changes
            .slots
            .get_mut(&session)
            .filter(|s| s.ticket == ticket)
            .ok_or(CHANGED)?;
        slot.pending = Some(Arc::new(Scope {
            source: Arc::new(source),
            view: view.clone(),
            started: Instant::now(),
        }));
        Ok(view)
    })
}

#[tauri::command]
pub(crate) async fn mcp_change_grant<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    client_id: String,
    scope_id: String,
    consent: bool,
) -> Result<McpClientsState> {
    if !consent {
        return Err("Review the staging cell and explicitly allow one proposal.".into());
    }
    let clients = app.state::<McpClients>();
    let (session, scope) = clients.access(|r, _| {
        let session = r.comparison_session(&client_id)?;
        let scope = r
            .changes
            .slots
            .get(&session)
            .and_then(|s| s.pending.clone())
            .filter(|s| s.view.id == scope_id)
            .ok_or(CHANGED)?;
        Ok((session, scope))
    })?;
    let _reader = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other source checks are in progress.")?;
    let workspace = app
        .state::<crate::workspaces::Workspaces>()
        .for_session(&scope.source.target.session_id)
        .await;
    if workspace.owner() != caller.label()
        || !workspace.owns_session(&scope.source.target.session_id)
    {
        return Err(CHANGED.into());
    }
    scope
        .source
        .recheck_scope(&workspace.workbench, &app.state::<Profiles>())
        .await?;
    scope
        .source
        .with_authority(&workspace.workbench, &app.state::<Profiles>(), || {
            clients.access(|r, now| {
                if r.comparison_session(&client_id)? != session {
                    return Err(CHANGED.into());
                }
                let slot = r
                    .changes
                    .slots
                    .get_mut(&session)
                    .filter(|s| {
                        s.pending
                            .as_ref()
                            .is_some_and(|pending| Arc::ptr_eq(pending, &scope))
                    })
                    .ok_or(CHANGED)?;
                let deadline = clients.clock.deadline(now, LIFE);
                let id = new_id();
                let g = Change {
                    owner: client_id,
                    window_owner: caller.into_label(),
                    session: session.clone(),
                    source: scope.source.clone(),
                    view: McpChangeGrant {
                        id: id.clone(),
                        scope: scope.view.clone(),
                        phase: "granted".into(),
                        can_revoke: true,
                        expires_at: deadline.expires()?,
                        proposal_id: None,
                        approval_id: None,
                        job_id: None,
                        digest: None,
                        decision_expires_at: None,
                        replacement: None,
                        observed: None,
                        observation: None,
                    },
                    deadline,
                    decision: None,
                    enabled: true,
                };
                r.store.scoped(
                    &g.audit(None, "propose_data_changes"),
                    "One staging proposal allowed",
                    0,
                )?;
                slot.pending = None;
                slot.latest = Some(id.clone());
                r.changes.grants.insert(id, g);
                Ok(())
            })
        })
        .await?;
    clients.view()
}

#[tauri::command]
pub(crate) fn mcp_change_revoke(
    clients: State<'_, McpClients>,
    client_id: String,
    grant_id: String,
) -> Result<()> {
    clients.access(|r, _| {
        let g = r
            .changes
            .grants
            .get_mut(&grant_id)
            .filter(|g| g.enabled && g.owner == client_id)
            .ok_or(CHANGED)?;
        g.enabled = false;
        if matches!(g.view.phase.as_str(), "review" | "proposed" | "granted") {
            g.view.phase = "revoked".into()
        }
        r.store.scoped(
            &g.audit(g.view.approval_id.as_deref(), "request_execution"),
            "Staging proposal revoked",
            0,
        )
    })
}

#[tauri::command]
pub(crate) async fn mcp_change_decide<R: Runtime>(
    app: AppHandle<R>,
    caller: WindowOwner,
    client_id: String,
    approval_id: String,
    digest: String,
    approve: bool,
) -> Result<McpClientsState> {
    let clients = app.state::<McpClients>();
    let (id, source, epoch) = clients.access(|r, _| {
        let g = r
            .changes
            .grants
            .values()
            .find(|g| {
                g.enabled
                    && g.owner == client_id
                    && g.window_owner == caller.label()
                    && g.view.approval_id.as_ref() == Some(&approval_id)
                    && g.view.phase == "review"
            })
            .ok_or(CHANGED)?;
        if g.view.digest.as_ref() != Some(&digest) {
            return Err(CHANGED.into());
        }
        if approve && g.view.replacement.as_ref() == Some(&g.view.scope.expected) {
            return Err(
                "The proposed text matches the current value. Decline this request.".into(),
            );
        }
        let epoch = approve.then(|| r.activity_epoch(&g.session)).transpose()?;
        Ok((g.view.id.clone(), g.source.clone(), epoch))
    })?;
    if approve {
        let _reader = clients
            .readers
            .try_acquire()
            .map_err(|_| "Other source checks are in progress.")?;
        if source
            .check_writer_authority(
                &app.state::<crate::workspaces::Workspaces>()
                    .for_session(&source.target.session_id)
                    .await
                    .workbench,
                &app.state::<Profiles>(),
            )
            .await
            .is_err()
        {
            clients.access(|r, _| {
                if let Some(g) = r.changes.grants.get_mut(&id).filter(|g| {
                    g.enabled
                        && g.view.phase == "review"
                        && g.view.approval_id.as_ref() == Some(&approval_id)
                        && g.view.digest.as_ref() == Some(&digest)
                }) {
                    g.view.phase = "denied".into();
                    r.store.scoped(
                        &g.audit(Some(&approval_id), "request_execution"),
                        "Staging decision denied after source recheck",
                        0,
                    )?;
                }
                Ok(())
            })?;
            return Err(
                "The restricted writer or source changed. Review a fresh staging scope.".into(),
            );
        }
    }
    let decide = |r: &mut Registry, _: Now| {
        let single = if approve {
            let session = r.comparison_session(&client_id)?;
            r.check_activity(&session, epoch.ok_or(CHANGED)?)?;
            Some(session)
        } else {
            None
        };
        let g = r
            .changes
            .grants
            .get_mut(&id)
            .filter(|g| {
                g.enabled
                    && single.as_ref().is_none_or(|s| s == &g.session)
                    && r.sessions.get(&g.session) == Some(&client_id)
                    && g.view.phase == "review"
                    && g.view.approval_id.as_ref() == Some(&approval_id)
            })
            .ok_or(CHANGED)?;
        if g.digest(&approval_id, g.decision.as_ref().ok_or(CHANGED)?)? != digest {
            return Err(CHANGED.into());
        }
        if !approve {
            r.store.scoped(
                &g.audit(Some(&approval_id), "request_execution"),
                "Desktop declined staging proposal",
                0,
            )?;
            g.view.phase = "declined".into();
            return Ok(None);
        }
        let permit = clients
            .writers
            .clone()
            .try_acquire_owned()
            .map_err(|_| "Other staging jobs are running. Review this decision again.")?;
        let desktop_slot = app
            .state::<crate::workspaces::Workspaces>()
            .jobs()
            .admit()?;
        let replacement = g.view.replacement.clone().ok_or(CHANGED)?;
        let job = new_id();
        let writer_key = getrandom::u64().map_err(|_| store::PRIVATE)? as i64;
        let audit = g.audit(Some(&job), "request_execution");
        let data = serde_json::to_vec(&json!({
            "source":source.as_ref(),
            "original":g.view.scope.expected,
            "replacement":replacement,
            "writer_key":writer_key
        }))
        .map_err(|_| store::PRIVATE)?;
        // Native relation, attribute and key remain stable across renamed profiles and
        // re-opened sessions. Cross-cluster collisions conservatively block admission.
        let cell = serde_json::to_vec(&(
            source.native.database_oid,
            source.guard.table_oid,
            source.guard.field_attnum,
            source.guard.cell.key,
        ))
        .map_err(|_| store::PRIVATE)?;
        // Listed from before its claim until its outcome is recorded: quitting asks
        // about it, and the next start reports one cut off before or after its dispatch.
        let listed = clients.running.list(
            Uuid::parse_str(&job).map_err(|_| store::PRIVATE)?,
            &g.window_owner,
        );
        r.store
            .claim_job(&job, &approval_id, &cell, &data, &audit)?;
        g.view.job_id = Some(job.clone());
        g.view.phase = "running".into();
        Ok(Some((
            job::Work {
                audit,
                source: source.clone(),
                session: g.session.clone(),
                replacement,
                writer_key,
                job,
            },
            (permit, desktop_slot, listed),
        )))
    };
    let work = if approve {
        source
            .with_authority(
                &app.state::<crate::workspaces::Workspaces>()
                    .for_session(&source.target.session_id)
                    .await
                    .workbench,
                &app.state::<Profiles>(),
                || clients.access(decide),
            )
            .await?
    } else {
        clients.access(decide)?
    };
    if let Some((work, permit)) = work {
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let _permit = permit;
            job::run(handle, work).await
        });
    }
    clients.view()
}

#[tauri::command]
pub(crate) async fn mcp_change_verify<R: Runtime>(
    app: AppHandle<R>,
    job_id: String,
) -> Result<McpClientsState> {
    job::verify(&app, &job_id).await?;
    app.state::<McpClients>().view()
}
#[tauri::command]
pub(crate) fn mcp_change_archive(
    clients: State<'_, McpClients>,
    job_id: String,
) -> Result<McpClientsState> {
    clients.access(|r, _| {
        r.store.archive_job(&job_id)?;
        if let Some(g) = r
            .changes
            .grants
            .values_mut()
            .find(|g| g.view.job_id.as_ref() == Some(&job_id))
        {
            g.view.phase = "archived".into();
            g.view.observed = None
        }
        Ok(())
    })?;
    clients.view()
}
