use crate::mongo_browser::MongoBrowser;
use crate::profile_network::diagnostic;
use crate::profiles::{Profiles, id};
use crate::workbench::Workbench;
use crate::workspaces::{Scoped, Workspaces};
use datastratum_core::{
    ProfileCheck, ProfileCheckStatus, ProfileDraft, ProfileEngine, ProfileFields, ProfileSummary,
    WorkbenchContext,
};
use tauri::State;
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
pub async fn profile_open(
    profiles: State<'_, Profiles>,
    profile_id: Option<String>,
    engine: Option<ProfileEngine>,
) -> Result<ProfileDraft, String> {
    let profile = profile_id.as_deref().map(id).transpose()?;
    profiles
        .run(move |r| {
            r.refresh_storage();
            r.open_engine(profile, engine)
        })
        .await
}

/// A saved profile stays read-only while any connection workspace holds it open.
async fn editable(profiles: &Profiles, workspaces: &Workspaces, draft: Uuid) -> Result<(), String> {
    let owner = profiles.run(move |r| r.current_profile_id(draft)).await?;
    if owner.is_some() && workspaces.has_active(owner).await {
        return Err("Disconnect this profile before editing it.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn profile_save(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileDraft, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workspaces, draft).await?;
    profiles.run(move |r| r.save(draft, fields)).await
}

#[tauri::command]
pub async fn profile_discard(
    profiles: State<'_, Profiles>,
    draft_id: String,
) -> Result<(), String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    profiles.run(move |r| r.discard(draft)).await
}

#[tauri::command]
pub async fn profile_test(
    profiles: State<'_, Profiles>,
    workspaces: State<'_, Workspaces>,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileCheck, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workspaces, draft).await?;
    let (material, owner) = profiles
        .run(move |r| r.material(draft, &fields, false))
        .await?;
    let check = if material.fields.mysql.is_some() {
        crate::profile_network::mysql::test(material).await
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
                    "Verified TLS and ACL authentication succeeded."
                } else {
                    "INFO returned NOPERM. Only the configured engine is known."
                };
                let mut check = diagnostic(
                    ProfileCheckStatus::Ok,
                    &format!("{db_observation} {identity} The temporary connection closed."),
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
                    "The verified test connection succeeded and its session closed.",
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
    editable(&profiles, &workspaces, draft).await?;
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
    draft_id: String,
    fields: ProfileFields,
    fingerprint: String,
) -> Result<ProfileCheck, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workspaces, draft).await?;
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
    mongo: Scoped<MongoBrowser>,
    draft_id: String,
    fields: ProfileFields,
) -> Result<WorkbenchContext, serde_json::Value> {
    let _action = workbench.profile_action(&profiles.actions).await;
    if workbench.workspace().is_closing() {
        return Err("This connection is closing.".into());
    }
    let _route = mongo.route.lock().await;
    let connected: Result<WorkbenchContext, serde_json::Value> = async {
        // Each workspace holds one connection. Other workspaces keep theirs open.
        if workbench.has_active(None).await || mongo.has_active(None).await {
            return Err("Disconnect the active session before connecting to this profile.".into());
        }
        let draft = id(&draft_id)?;
        let requested = fields.clone();
        let (material, owner) = profiles
            .run(move |r| r.material(draft, &requested, true))
            .await?;
        let owner = owner.ok_or("Save the profile before connecting.")?;
        // One workspace per saved profile keeps every grant, job and disconnect bound to
        // exactly one open connection of that profile.
        if workspaces.open_elsewhere(owner.0, workbench.key()).await {
            return Err("This profile is already open in another connection tab.".into());
        }
        if fields.mysql.is_some() {
            let client = match material.connect_mysql().await {
                Ok(client) => client,
                Err(check) => {
                    profiles.run(move |r| r.check_revision(owner)).await?;
                    return Err(serde_json::json!(check));
                }
            };
            let context = workbench
                .connect_mysql(client, owner, fields, &profiles)
                .await?;
            mongo.selected_other().await;
            workbench.keys.selected_other().await;
            Ok(context)
        } else if fields.key.is_some() {
            let client = match material.connect_key().await {
                Ok(client) => client,
                Err(cause) => {
                    return Err(connect_failure(&profiles, owner, cause.diagnostic())
                        .await
                        .into());
                }
            };
            let result = workbench
                .keys
                .connect_saved(client, owner, fields, profiles.inner().clone())
                .await?;
            let _ = workbench.close().await;
            mongo.selected_other().await;
            Ok(result)
        } else if fields.mongo.is_some() {
            let client = match material.connect_mongo(owner).await {
                Ok(client) => client,
                Err(check) => return Err(connect_failure(&profiles, owner, check).await.into()),
            };
            let result = mongo
                .connect_saved(client, owner, fields, profiles.inner().clone())
                .await?;
            let _ = workbench.close().await;
            workbench.keys.selected_other().await;
            Ok(result)
        } else {
            let live = match material.connect(None).await {
                Ok(live) => live,
                Err(check) => return Err(connect_failure(&profiles, owner, check).await.into()),
            };
            let result = workbench
                .connect_saved(live, owner, fields, profiles.inner())
                .await?;
            mongo.selected_other().await;
            workbench.keys.selected_other().await;
            Ok(result)
        }
    }
    .await;
    // A close that ran while this connect waited leaves the new session in a workspace
    // that has left. End it, so its end is recorded, and report that instead.
    if let Some(mut message) = workbench.closed_meanwhile().await {
        if let Err(error) = mongo.shutdown().await {
            message.push(' ');
            message.push_str(&error);
        }
        return Err(message.into());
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
    workbench: Scoped<Workbench>,
    mongo: Scoped<MongoBrowser>,
    profile_id: String,
    session_id: String,
) -> Result<(), String> {
    let action = workbench.profile_action(&profiles.actions).await;
    let _route = mongo.route.lock().await;
    let (profile, session) = (id(&profile_id)?, id(&session_id)?);
    if workbench.keys.has_active(Some(profile)).await {
        workbench.keys.disconnect(profile, session).await
    } else if mongo.has_active(Some(profile)).await {
        mongo.disconnect(profile, session).await
    } else {
        workbench
            .disconnect_releasing(profile, session, Some(action))
            .await
    }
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
    editable(&profiles, &workspaces, draft).await?;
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
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileDraft, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workspaces, draft).await?;
    profiles
        .run(move |r| {
            r.refresh_storage();
            r.reconcile(draft, fields)
        })
        .await
}
