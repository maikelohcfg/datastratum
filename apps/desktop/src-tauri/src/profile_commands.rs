use crate::mongo_browser::MongoBrowser;
use crate::profile_network::diagnostic;
use crate::profiles::{Profiles, id};
use crate::workbench::Workbench;
use crate::workbench_windows::{WindowOwner, require_window};
use crate::workspaces::{Scoped, Workspaces};
use datastratum_core::{
    ProfileCheck, ProfileCheckStatus, ProfileDraft, ProfileEngine, ProfileFields, ProfileSummary,
    WorkbenchContext,
};
use tauri::{Runtime, State, WebviewWindow};
use uuid::Uuid;

#[tauri::command]
pub async fn profiles_list(
    profiles: State<'_, Profiles>,
    after: Option<String>,
) -> Result<Vec<ProfileSummary>, String> {
    let after = after.as_deref().map(id).transpose()?;
    profiles.run(move |r| r.summary(after)).await
}

#[tauri::command]
pub async fn profile_open<R: Runtime>(
    profiles: State<'_, Profiles>,
    window: WebviewWindow<R>,
    profile_id: Option<String>,
    engine: Option<ProfileEngine>,
) -> Result<ProfileDraft, String> {
    let profile = profile_id.as_deref().map(id).transpose()?;
    let _action = profiles.actions.lock().await;
    require_window(&window)?;
    let owner = window.label().to_owned();
    profiles
        .run(move |r| {
            r.refresh_storage();
            r.open_engine_for(&owner, profile, engine)
        })
        .await
}

/// A saved profile stays read-only while any connection workspace holds it open.
async fn editable(
    profiles: &Profiles,
    workspaces: &Workspaces,
    draft: Uuid,
    window_owner: String,
) -> Result<(), String> {
    let owner = profiles
        .run(move |r| {
            r.require_window_draft(draft, &window_owner)?;
            r.current_profile_id(draft)
        })
        .await?;
    if owner.is_some() && workspaces.has_active(owner).await {
        return Err("Disconnect this profile before editing it.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn profile_save(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    owner: WindowOwner,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileDraft, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workspaces, draft, owner.into_label()).await?;
    profiles.run(move |r| r.save(draft, fields)).await
}

#[tauri::command]
pub async fn profile_rename(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    _owner: WindowOwner,
    profile_id: String,
    revision: u32,
    name: String,
) -> Result<(), String> {
    let profile = id(&profile_id)?;
    let _action = profiles.actions.lock().await;
    if workspaces.has_active(Some(profile)).await {
        return Err("Disconnect this profile before renaming it.".into());
    }
    profiles
        .run(move |r| r.rename((profile, revision), name))
        .await
}

#[tauri::command]
pub async fn profile_remove(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    _owner: WindowOwner,
    profile_id: String,
    revision: u32,
) -> Result<bool, String> {
    let profile = id(&profile_id)?;
    let _action = profiles.actions.lock().await;
    if workspaces.has_active(Some(profile)).await {
        return Err("Disconnect this profile before removing it.".into());
    }
    profiles.run(move |r| r.remove((profile, revision))).await
}

#[tauri::command]
pub async fn profile_discard(
    profiles: State<'_, Profiles>,
    owner: WindowOwner,
    draft_id: String,
) -> Result<(), String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    profiles
        .run(move |r| r.discard_for(draft, owner.label()))
        .await
}

#[tauri::command]
pub async fn profile_test(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    owner: WindowOwner,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileCheck, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workspaces, draft, owner.into_label()).await?;
    let (material, owner) = profiles
        .run(move |r| r.material(draft, &fields, false))
        .await?;
    let transport = material.connection_test_transport();
    let password = material.fields.uses_password();
    let check = if material.fields.mysql.is_some() {
        crate::profile_network::mysql::test(material).await
    } else if material.fields.sqlserver.is_some() {
        crate::profile_network::sqlserver::test(material).await
    } else if let Some(key) = &material.fields.key {
        let engine = key.engine;
        match material.connect_key().await {
            Ok(client) => {
                let version = client.version().map(ToOwned::to_owned);
                let db = client.database();
                drop(client);
                let db_observation = if db == 0 {
                    "DB 0 used the fresh connection default.".into()
                } else {
                    format!("SELECT {db} succeeded.")
                };
                let identity = if version.is_some() {
                    ""
                } else {
                    " INFO returned NOPERM. Only the configured engine is known."
                };
                let auth = if password {
                    "ACL authentication succeeded."
                } else {
                    "No credentials were sent."
                };
                let mut check = diagnostic(
                    ProfileCheckStatus::Ok,
                    &format!(
                        "{db_observation} Connected over {transport}. {auth}{identity} The temporary connection closed."
                    ),
                );
                check.key_identity = Some(Box::new(datastratum_core::KeyProfileIdentity {
                    engine,
                    version,
                }));
                check
            }
            Err(cause) => cause.diagnostic(),
        }
    } else {
        let result = if material.fields.mongo.is_some() {
            match material.connect_mongo(owner.unwrap_or((draft, 0))).await {
                Ok(client) => client
                    .close()
                    .await
                    .map_err(crate::profile_network::mongo_diagnostic),
                Err(check) => Err(check),
            }
        } else {
            match material.connect(None).await {
                Ok(mut live) => {
                    let read = live.session.relations("pg_catalog", None, 1).await;
                    let closed = live.session.close().await;
                    read.and(closed)
                        .map_err(crate::profile_network::pg_diagnostic)
                }
                Err(check) => Err(check),
            }
        };
        result
            .map(|()| {
                diagnostic(
                    ProfileCheckStatus::Ok,
                    &format!(
                        "The test connection succeeded over {transport} and its session closed."
                    ),
                )
            })
            .unwrap_or_else(|check| check)
    };
    if let Some(owner) = owner {
        profiles.run(move |r| r.check_revision(owner)).await?;
    }
    Ok(check)
}

#[tauri::command]
pub async fn profile_select_ca(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    window: tauri::WebviewWindow,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileDraft, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    require_window(&window)?;
    editable(&profiles, &workspaces, draft, window.label().to_owned()).await?;
    let before = fields.clone();
    profiles
        .run(move |registry| registry.can_select_ca(draft, &before))
        .await?;
    let path = crate::export_picker::choose_ca(window).await?;
    profiles
        .run(move |registry| {
            registry.can_select_ca(draft, &fields)?;
            match path {
                Some(path) => {
                    let cert =
                        datastratum_profiles::SelectedCa::read(&path).map_err(|e| e.to_string())?;
                    registry.select_ca(draft, fields, cert)
                }
                None => registry.view(draft, fields),
            }
        })
        .await
}

#[tauri::command]
pub async fn profile_pin(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    owner: WindowOwner,
    draft_id: String,
    fields: ProfileFields,
    fingerprint: String,
) -> Result<ProfileCheck, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workspaces, draft, owner.into_label()).await?;
    let requested = fields.clone();
    profiles.run(move |r| r.can_pin(draft, &requested)).await?;
    let bastion = fields
        .ssh
        .as_ref()
        .ok_or("Select a bastion before pinning its host key.")?;
    let presented = match crate::tunnel::observe(bastion).await {
        Ok(key) => key,
        Err(msg) => return Ok(diagnostic(ProfileCheckStatus::Unavailable, msg)),
    };
    let observed = datastratum_profiles::fingerprint(&presented).map_err(|e| e.to_string())?;
    let installed = profiles
        .run(move |r| r.install_pin(draft, &fields, &presented, &fingerprint))
        .await;
    let mut check = match installed {
        Ok(()) => diagnostic(
            ProfileCheckStatus::Ok,
            "The independently verified bastion key is pinned.",
        ),
        Err(e) => diagnostic(ProfileCheckStatus::Error, &e),
    };
    if check.status == ProfileCheckStatus::Ok {
        check.pinned_fingerprint = Some(observed.clone());
    }
    check.presented_fingerprint = Some(observed);
    Ok(check)
}

#[tauri::command]
pub async fn profile_connect(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    workbench: Scoped<Workbench>,
    draft_id: String,
    fields: ProfileFields,
) -> Result<WorkbenchContext, serde_json::Value> {
    connect_workspace(
        &profiles,
        &workspaces,
        workbench.workspace(),
        draft_id,
        fields,
    )
    .await
}

pub(crate) async fn connect_workspace(
    profiles: &Profiles,
    workspaces: &Workspaces,
    workspace: &std::sync::Arc<crate::workspaces::Workspace>,
    draft_id: String,
    fields: ProfileFields,
) -> Result<WorkbenchContext, serde_json::Value> {
    connect_with(
        profiles,
        workspaces,
        workspace,
        move |registry, window_owner| {
            let draft = id(&draft_id)?;
            registry.require_window_draft(draft, &window_owner)?;
            let (material, owner) = registry.material(draft, &fields, true)?;
            Ok((
                material,
                owner.ok_or("Save the profile before connecting.")?,
            ))
        },
    )
    .await
}

#[tauri::command]
pub async fn profile_connect_saved(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    workbench: Scoped<Workbench>,
    profile_id: String,
    revision: u32,
) -> Result<WorkbenchContext, serde_json::Value> {
    let owner = (id(&profile_id)?, revision);
    connect_with(
        &profiles,
        &workspaces,
        workbench.workspace(),
        move |registry, _| Ok((registry.material_to_connect(owner)?, owner)),
    )
    .await
}

async fn connect_with(
    profiles: &Profiles,
    workspaces: &Workspaces,
    workspace: &std::sync::Arc<crate::workspaces::Workspace>,
    material: impl FnOnce(
        &mut crate::profiles::Registry,
        String,
    ) -> Result<(crate::profile_network::Material, (Uuid, u32)), String>
    + Send
    + 'static,
) -> Result<WorkbenchContext, serde_json::Value> {
    let _action = workspace.profile_action(&profiles.actions).await;
    let _route = workspace.mongo.route.lock().await;
    if workspace.is_closing() {
        return Err("This connection is closing.".into());
    }
    if workspace.is_database_target() {
        return Err("Open the saved profile from a server workspace.".into());
    }
    if workspace.has_active(None).await || workspace.mongo.has_active(None).await {
        return Err("Disconnect the active session before connecting to this profile.".into());
    }
    workspace.clear_server_login();
    let window_owner = workspace.owner().to_owned();
    let (material, owner) = profiles.run(move |r| material(r, window_owner)).await?;
    workspaces.check_database_owner(workspace.key(), owner)?;
    if workspaces.open_elsewhere(owner.0, workspace.key()).await {
        return Err("This server is already connected in this window.".into());
    }
    let login = crate::profiles::ServerLogin::capture(owner, &material);
    let scoped_profiles = profiles.with_login_from(workspace);
    let context = connect_material(workspace, &scoped_profiles, material, owner, None).await?;
    workspace.retain_server_login(login);
    Ok(context)
}

#[tauri::command]
pub(crate) async fn workspace_open_database(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    workbench: Scoped<Workbench>,
    session_id: String,
    database: String,
) -> Result<datastratum_core::DatabaseWorkspace, serde_json::Value> {
    let parent = workbench.workspace();
    let parent_route = parent.mongo.route.lock().await;
    if parent.is_closing() || parent.is_database_target() {
        return Err("Open databases from an active server connection.".into());
    }
    if database.is_empty() || database.len() > 1024 || database.contains('\0') {
        return Err("Enter a valid database name.".into());
    }
    let owner = parent
        .saved_session(&session_id)
        .ok_or("This server session is no longer active.")?;
    profiles.run(move |r| r.check_revision(owner)).await?;
    let context = saved_context(parent, owner, Some(&session_id))
        .await?
        .ok_or("This server session is no longer active.")?;
    if matches!(&context, WorkbenchContext::Connected { target } if target.database == database) {
        profiles.run(move |r| r.check_revision(owner)).await?;
        if !workspaces.database_session_current(parent, &session_id, owner) {
            return Err("This server session is no longer active.".into());
        }
        return Ok(datastratum_core::DatabaseWorkspace {
            workspace_key: parent.key().to_string(),
            context,
        });
    }

    let workspace = workspaces.database_target(parent, owner, &database)?;
    drop(parent_route);
    let route = workspace.mongo.route.lock().await;
    if workspace.is_closing() || !workspaces.database_session_current(parent, &session_id, owner) {
        if !workspace.is_closing()
            && !workspace.has_active(None).await
            && !workspace.mongo.has_active(None).await
        {
            workspaces.retire_database_target(&workspace);
        }
        return Err("This server session is no longer active.".into());
    }
    let scoped_profiles = profiles.with_login_from(parent);
    let mut reused = false;
    let connected = async {
        let context = if let Some(context) = saved_context(&workspace, owner, None).await? {
            reused = true;
            context
        } else {
            let selected = database.clone();
            let material = scoped_profiles
                .run(move |r| r.saved_material_for_database(owner, &selected))
                .await?;
            connect_material(
                &workspace,
                &scoped_profiles,
                material,
                owner,
                Some(database.clone()),
            )
            .await?
        };
        let WorkbenchContext::Connected { target } = &context else {
            return Err("The database session is no longer active.".into());
        };
        if target.database != database {
            return Err("The server opened a different database.".into());
        }
        profiles.run(move |r| r.check_revision(owner)).await?;
        if !workspaces.database_session_current(parent, &session_id, owner)
            || !workspaces.database_session_current(&workspace, &target.session_id, owner)
        {
            return Err("The connection changed while the database was opening.".into());
        }
        Ok(context)
    }
    .await;
    match connected {
        Ok(context) => Ok(datastratum_core::DatabaseWorkspace {
            workspace_key: workspace.key().to_string(),
            context,
        }),
        Err(error) if !reused => {
            workspaces.retire_database_target(&workspace);
            drop(route);
            let _ = workspaces
                .close_for(workspace.owner(), workspace.key())
                .await;
            Err(error)
        }
        Err(error) => Err(error),
    }
}

async fn saved_context(
    workspace: &crate::workspaces::Workspace,
    owner: (Uuid, u32),
    session: Option<&str>,
) -> Result<Option<WorkbenchContext>, String> {
    let context = if workspace.keys.has_active(Some(owner.0)).await {
        workspace.keys.context(false).await?
    } else if workspace.mongo.has_active(Some(owner.0)).await {
        workspace.mongo.context(false).await?
    } else {
        Some(workspace.context(false).await?)
    };
    Ok(context.filter(|context| {
        matches!(context, WorkbenchContext::Connected { target }
        if session.is_none_or(|session| target.session_id == session)
            && workspace.saved_session(&target.session_id) == Some(owner)
            && !workspace.is_closing())
    }))
}

async fn connect_material(
    workspace: &crate::workspaces::Workspace,
    profiles: &Profiles,
    material: crate::profile_network::Material,
    owner: (Uuid, u32),
    database: Option<String>,
) -> Result<WorkbenchContext, serde_json::Value> {
    let workbench = &workspace.workbench;
    let mongo = &workspace.mongo;
    let fields = material.fields.clone();
    let connected: Result<WorkbenchContext, serde_json::Value> = async {
        if fields.mysql.is_some() {
            let client = match material.connect_mysql().await {
                Ok(client) => client,
                Err(check) => {
                    profiles.run(move |r| r.check_revision(owner)).await?;
                    return Err(serde_json::json!(check));
                }
            };
            let context = workbench
                .connect_mysql(client, owner, fields, profiles)
                .await?;
            mongo.selected_other().await;
            workbench.keys.selected_other().await;
            Ok(context)
        } else if fields.sqlserver.is_some() {
            let client = match material.connect_sqlserver().await {
                Ok(client) => client,
                Err(check) => {
                    profiles.run(move |r| r.check_revision(owner)).await?;
                    return Err(serde_json::json!(check));
                }
            };
            let context = workbench
                .connect_sqlserver(client, owner, fields, profiles)
                .await?;
            mongo.selected_other().await;
            workbench.keys.selected_other().await;
            Ok(context)
        } else if fields.key.is_some() {
            let client = match material.connect_key().await {
                Ok(client) => client,
                Err(cause) => {
                    return Err(connect_failure(profiles, owner, cause.diagnostic())
                        .await
                        .into());
                }
            };
            let result = workbench
                .keys
                .connect_saved(client, owner, fields, profiles.clone())
                .await?;
            let _ = workbench.close().await;
            mongo.selected_other().await;
            Ok(result)
        } else if fields.mongo.is_some() {
            let client = match material.connect_mongo(owner).await {
                Ok(client) => client,
                Err(check) => return Err(connect_failure(profiles, owner, check).await.into()),
            };
            let result = mongo
                .connect_saved(client, owner, fields, profiles.clone())
                .await?;
            let _ = workbench.close().await;
            workbench.keys.selected_other().await;
            Ok(result)
        } else {
            #[cfg(test)]
            let ca = profiles.fixture_ca();
            #[cfg(not(test))]
            let ca = None;
            let live = match material.connect(ca).await {
                Ok(live) => live,
                Err(check) => return Err(connect_failure(profiles, owner, check).await.into()),
            };
            let result = if let Some(database) = database.as_deref() {
                workbench
                    .connect_saved_at(live, owner, fields, profiles, Some(database))
                    .await?
            } else {
                workbench
                    .connect_saved(live, owner, fields, profiles)
                    .await?
            };
            mongo.selected_other().await;
            workbench.keys.selected_other().await;
            Ok(result)
        }
    }
    .await;
    // A concurrent close can finish while the connection is opening.
    if let Some(mut message) = workbench.closed_meanwhile().await {
        if let Err(error) = mongo.shutdown().await {
            message.push(' ');
            message.push_str(&error);
        }
        return Err(message.into());
    }
    if workspace.is_closing() {
        return Err("This connection is closing.".into());
    }
    connected
}

async fn connect_failure(profiles: &Profiles, owner: (Uuid, u32), check: ProfileCheck) -> String {
    if let Err(changed) = profiles.run(move |r| r.check_revision(owner)).await {
        return changed;
    }
    match (check.server_code, check.sqlstate) {
        (Some(code), _) => format!("{} (MongoDB code {code})", check.message),
        (_, Some(code)) => format!("{} (SQLSTATE {code})", check.message),
        _ => check.message,
    }
}

#[tauri::command]
pub async fn profile_disconnect(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    workbench: Scoped<Workbench>,
    mongo: Scoped<MongoBrowser>,
    profile_id: String,
    session_id: String,
) -> Result<(), String> {
    let action = workbench.profile_action(&profiles.actions).await;
    let route = mongo.route.lock().await;
    let (profile, session) = (id(&profile_id)?, id(&session_id)?);
    if workbench
        .workspace()
        .saved_session(&session.to_string())
        .is_none_or(|(owner, _)| owner != profile)
    {
        return Err("This session is no longer active.".into());
    }
    if workbench.workspace().is_database_target() {
        workspaces.retire_database_target(workbench.workspace());
        drop(route);
        drop(action);
        return workspaces
            .close_for(workbench.workspace().owner(), workbench.key())
            .await
            .map(|_| ());
    }
    let disconnect = async {
        if workbench.keys.has_active(Some(profile)).await {
            workbench.keys.disconnect(profile, session).await
        } else if mongo.has_active(Some(profile)).await {
            mongo.disconnect(profile, session).await
        } else {
            workbench
                .disconnect_releasing(profile, session, Some(action))
                .await
        }
    };
    // Retire child command routing as soon as disconnect starts, and wait for each
    // audited session to close before releasing this server's profile route.
    let (children, parent) =
        tokio::join!(workspaces.disconnect_children(workbench.key()), disconnect);
    if workbench
        .workspace()
        .saved_session(&session.to_string())
        .is_none()
    {
        workbench.workspace().clear_server_login();
    }
    crate::workspaces::database_targets::combine(children, parent)
}

#[tauri::command]
pub async fn profile_credential(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    window: tauri::WebviewWindow,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileDraft, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    require_window(&window)?;
    editable(&profiles, &workspaces, draft, window.label().to_owned()).await?;
    let target = fields.clone();
    let context = profiles
        .run(move |r| {
            r.refresh_storage();
            r.credential_target(draft, &target)
        })
        .await?;
    let choice = crate::native_entry::request(&window, &fields, context).await?;
    profiles
        .run(move |r| r.accept_entry(draft, fields, choice))
        .await
}

#[tauri::command]
pub async fn profile_reconcile(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    owner: WindowOwner,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileDraft, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workspaces, draft, owner.into_label()).await?;
    profiles
        .run(move |r| {
            r.refresh_storage();
            r.reconcile(draft, fields)
        })
        .await
}
