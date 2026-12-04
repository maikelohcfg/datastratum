//! A portable reference identifies a compatible saved local profile. Only the
//! explicit connection action resolves authentication material.
use crate::{
    ai_context::source::Source,
    profiles::{Profiles, id},
    workbench::Workbench,
};
use datastratum_core::{
    PortableProfile, PortableProfilePage, ProfileEngine, ProfileEnvironment, ProfileFields,
    WorkbenchContext, WorkbenchTarget,
};
use tauri::{AppHandle, Manager, Runtime, State};

type Result<T> = std::result::Result<T, String>;
const STALE: &str = "The saved PostgreSQL profile changed. Resolve the connection reference again.";

fn describe(id: String, revision: u32, fields: ProfileFields) -> Option<PortableProfile> {
    if fields.engine() != ProfileEngine::Postgresql {
        return None;
    }
    let environment = match fields.environment {
        ProfileEnvironment::Development => "development",
        ProfileEnvironment::Staging => "staging",
        ProfileEnvironment::Production => "production",
    };
    let database = fields.initial_database().to_owned();
    Some(PortableProfile {
        id,
        revision,
        name: fields.name,
        database,
        environment: environment.into(),
        driver: "postgresql".into(),
    })
}

pub(crate) async fn page(p: &Profiles, after: Option<String>) -> Result<PortableProfilePage> {
    let after = after.as_deref().map(id).transpose()?;
    p.run(move |r| {
        let rows = r.summary(after)?;
        let after = if rows.len() == 100 {
            rows.last().map(|r| r.id.clone())
        } else {
            None
        };
        let profiles = rows
            .into_iter()
            .filter_map(|r| describe(r.id, r.revision, r.fields))
            .collect();
        Ok(PortableProfilePage { profiles, after })
    })
    .await
}

#[tauri::command]
pub(crate) async fn portable_profiles(
    profiles: State<'_, Profiles>,
    after: Option<String>,
) -> Result<PortableProfilePage> {
    page(&profiles, after).await
}

pub(crate) async fn lookup(p: &Profiles, profile: &str) -> Result<PortableProfile> {
    let owner = id(profile)?;
    p.run(move |r| {
        let (rev, fields, _, _) = r.migration_profile(owner)?;
        describe(owner.to_string(), rev, fields).ok_or_else(|| STALE.into())
    })
    .await
}

pub(crate) fn with_profile<T>(
    p: &Profiles,
    profile: &PortableProfile,
    action: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let owner = id(&profile.id)?;
    p.with_workspace_profile(owner, |rev, fields| {
        if describe(owner.to_string(), rev, fields).as_ref() != Some(profile) {
            return Err(STALE.into());
        }
        action()
    })
}

pub(crate) async fn source(
    w: &Workbench,
    p: &Profiles,
    session: &str,
    profile: &PortableProfile,
) -> Result<Source> {
    let source = Source::capture(w, p, session).await?;
    let target = &source.target;
    if target.connection_id != profile.id
        || target.connection_revision != profile.revision
        || target.environment_launched
        || target.database != profile.database
        || !target
            .environment
            .eq_ignore_ascii_case(&profile.environment)
        || profile.driver != "postgresql"
    {
        return Err(STALE.into());
    }
    Ok(source)
}

pub(crate) async fn connect<R: Runtime>(
    app: &AppHandle<R>,
    workspace: &std::sync::Arc<crate::workspaces::Workspace>,
    profile: &PortableProfile,
    admit: impl Fn(Box<dyn FnOnce() + '_>) -> Result<()>,
) -> Result<WorkbenchTarget> {
    if workspace.is_database_target() {
        return Err("Open this portable connection from a server workspace.".into());
    }
    let w = &workspace.workbench;
    let p = app.state::<Profiles>();
    let mongo = &workspace.mongo;
    let _action = p.actions.lock().await;
    let _route = mongo.route.lock().await;
    let owner = (id(&profile.id)?, profile.revision);
    let workspaces = app.state::<crate::workspaces::Workspaces>();
    workspaces.check_database_owner(workspace.key(), owner)?;
    if workspaces.open_elsewhere(owner.0, workspace.key()).await {
        return Err("This server is already connected in this window.".into());
    }
    if let Some(target) = w.saved_postgres_target().await {
        let captured = source(w, &p, &target.session_id, profile).await?;
        captured
            .with_authority(w, &p, || admit(Box::new(|| {})))
            .await?;
        return Ok(target);
    }
    if w.has_active(None).await || mongo.has_active(None).await {
        return Err(
            "Disconnect the active database session before connecting this workspace.".into(),
        );
    }
    with_profile(&p, profile, || admit(Box::new(|| {})))?;
    workspace.clear_server_login();
    let material = p.run(move |r| r.saved_material(owner)).await?;
    let login = crate::profiles::ServerLogin::capture(owner, &material);
    let scoped_profiles = p.with_login_from(workspace);
    let fields = material.fields.clone();
    with_profile(&p, profile, || admit(Box::new(|| {})))?;
    #[cfg(test)]
    let ca = p.fixture_ca();
    #[cfg(not(test))]
    let ca = None;
    let live = material
        .connect(ca)
        .await
        .map_err(|error| match error.sqlstate {
            Some(code) => format!("{} (SQLSTATE {code})", error.message),
            None => error.message,
        })?;
    let context = w
        .connect_saved_when(live, owner, fields, &scoped_profiles, |target, publish| {
            if target.database != profile.database {
                return Err(STALE.into());
            }
            with_profile(&p, profile, || admit(publish))
        })
        .await?;
    let WorkbenchContext::Connected { target } = context else {
        return Err(STALE.into());
    };
    workspace.retain_server_login(login);
    mongo.selected_other().await;
    w.keys.selected_other().await;
    Ok(*target)
}
