use crate::profile_network::diagnostic;
use crate::profiles::{Profiles, id};
use crate::workbench::Workbench;
use datastratum_core::{
    ProfileCheck, ProfileCheckStatus, ProfileDraft, ProfileFields, ProfileSummary, WorkbenchContext,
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
) -> Result<ProfileDraft, String> {
    let profile = profile_id.as_deref().map(id).transpose()?;
    profiles
        .run(move |r| {
            r.refresh_storage();
            r.open(profile)
        })
        .await
}

async fn editable(profiles: &Profiles, workbench: &Workbench, draft: Uuid) -> Result<(), String> {
    let owner = profiles.run(move |r| r.current_profile_id(draft)).await?;
    if owner.is_some() && workbench.has_active(owner).await {
        return Err("Disconnect this profile before editing it.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn profile_save(
    profiles: State<'_, Profiles>,
    workbench: State<'_, Workbench>,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileDraft, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workbench, draft).await?;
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
    workbench: State<'_, Workbench>,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileCheck, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workbench, draft).await?;
    let (material, _) = profiles
        .run(move |r| r.material(draft, &fields, false))
        .await?;
    let mut live = match material.connect(None).await {
        Ok(db) => db,
        Err(check) => return Ok(check),
    };
    let read = live.session.relations("pg_catalog", None, 1).await;
    let closed = live.session.close().await;
    if let Err(error) = read.and(closed) {
        return Ok(crate::profile_network::pg_diagnostic(error));
    }
    Ok(diagnostic(
        ProfileCheckStatus::Ok,
        "The verified test connection succeeded and its session closed.",
    ))
}

#[tauri::command]
pub async fn profile_pin(
    profiles: State<'_, Profiles>,
    workbench: State<'_, Workbench>,
    draft_id: String,
    fields: ProfileFields,
    fingerprint: String,
) -> Result<ProfileCheck, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workbench, draft).await?;
    datastratum_profiles::validate(&fields).map_err(|e| e.to_string())?;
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
    workbench: State<'_, Workbench>,
    mongo: State<'_, crate::mongo_browser::MongoBrowser>,
    draft_id: String,
    fields: ProfileFields,
) -> Result<WorkbenchContext, String> {
    let _action = profiles.actions.lock().await;
    if mongo.enabled() {
        return Err("This workbench was launched for MongoDB. Open a regular workbench for a saved PostgreSQL profile.".into());
    }
    if workbench.has_active(None).await {
        return Err("Disconnect the active session before connecting to this profile.".into());
    }
    let draft = id(&draft_id)?;
    let requested = fields.clone();
    let (material, owner) = profiles
        .run(move |r| r.material(draft, &requested, true))
        .await?;
    let owner = owner.ok_or("Save the profile before connecting.")?;
    let live = material.connect(None).await.map_err(|c| match c.sqlstate {
        Some(code) => format!("{} (SQLSTATE {code})", c.message),
        None => c.message,
    })?;
    profiles.run(move |r| r.check_revision(owner)).await?;
    workbench
        .connect_saved(live, owner, fields, profiles.inner())
        .await
}

#[tauri::command]
pub async fn profile_disconnect(
    profiles: State<'_, Profiles>,
    workbench: State<'_, Workbench>,
    profile_id: String,
    session_id: String,
) -> Result<(), String> {
    let _action = profiles.actions.lock().await;
    workbench
        .disconnect(id(&profile_id)?, id(&session_id)?)
        .await
}

#[tauri::command]
pub async fn profile_credential(
    profiles: State<'_, Profiles>,
    workbench: State<'_, Workbench>,
    window: tauri::WebviewWindow,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileDraft, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workbench, draft).await?;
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
    workbench: State<'_, Workbench>,
    draft_id: String,
    fields: ProfileFields,
) -> Result<ProfileDraft, String> {
    let _action = profiles.actions.lock().await;
    let draft = id(&draft_id)?;
    editable(&profiles, &workbench, draft).await?;
    profiles
        .run(move |r| {
            r.refresh_storage();
            r.reconcile(draft, fields)
        })
        .await
}
