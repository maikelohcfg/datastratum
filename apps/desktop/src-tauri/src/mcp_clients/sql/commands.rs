//! Desktop commands for SQL query grants. Credentials and execution stay native.
use super::*;
use crate::workbench::ai_catalog::bind;
use crate::workbench_windows::WindowOwner;
use crate::workspaces::Workspaces;
use datastratum_core::{McpSqlConnection, McpSqlState, RestrictedIdentity};
use tauri::{AppHandle, Manager, Runtime};

async fn state<R: Runtime>(app: &AppHandle<R>) -> Result<McpSqlState> {
    let clients = app.state::<McpClients>();
    let summaries = app.state::<Profiles>().run(|r| r.summary(None)).await?;
    clients.access(|r, now| {
        let connections = summaries
            .iter()
            .filter_map(|s| {
                let owner = Uuid::parse_str(&s.id).ok()?;
                let engine = s.fields.engine();
                Some(McpSqlConnection {
                    id: s.id.clone(),
                    revision: s.revision,
                    name: s.fields.name.clone(),
                    engine: engine_name(engine).into(),
                    environment: s.fields.environment,
                    database: s.fields.database.clone(),
                    production_enabled: r.production_enabled(owner, s.revision),
                    supported: restricted_engine(engine).is_some(),
                })
            })
            .collect();
        let (grants, results) = r.sql_views(&clients.clock, now);
        Ok(McpSqlState {
            connections,
            grants,
            results,
            activity: r.store.sql_activity()?,
        })
    })
}

#[tauri::command]
pub(crate) async fn mcp_sql_state<R: Runtime>(app: AppHandle<R>) -> Result<McpSqlState> {
    state(&app).await
}

/// Observe natively which login and role submitted SQL would run as.
#[tauri::command]
pub(crate) async fn mcp_sql_inspect<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    connection_id: String,
) -> Result<McpSqlReview> {
    let clients = app.state::<McpClients>();
    let session = clients.access(|r, _| r.comparison_session(&client_id))?;
    let owner = crate::profiles::id(&connection_id)?;
    let (revision, fields, _, _) = app
        .state::<Profiles>()
        .run(move |r| r.migration_profile(owner))
        .await?;
    if restricted_engine(fields.engine()).is_none() {
        return Err("This engine does not support restricted SQL grants.".into());
    }
    let workspaces = app.state::<Workspaces>();
    let workspace = workspaces
        .holding_profile(owner, revision)
        .await
        .ok_or(dispatch::CLOSED)?;
    let held = workspace.workbench.held();
    let session_id = held.session.as_deref().ok_or(dispatch::CLOSED)?;
    let binding = bind(&workspaces, workspace.owner(), workspace.key(), session_id).await?;
    if binding.connection_id != connection_id
        || binding.revision != revision
        || binding.database != fields.initial_database()
    {
        return Err(CHANGED.into());
    }
    let review = inspect_scope(&app, binding.clone(), &client_id, session.clone()).await?;
    binding
        .with_authority(&workspaces, || {
            clients.access(|r, _| {
                if r.comparison_session(&client_id)? != session {
                    return Err(UNPAIRED.into());
                }
                Ok(r.retain_sql_review(review))
            })
        })
        .await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(crate) async fn mcp_sql_grant<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    review_id: String,
    minutes: McpGrantDuration,
    caps: RestrictedReadCaps,
    automatic_release: bool,
    consent: bool,
    acknowledge_write: bool,
) -> Result<McpSqlState> {
    if !consent {
        return Err(
            "Confirm that this client may submit its own read-only SQL to this connection.".into(),
        );
    }
    let clients = app.state::<McpClients>();
    let review = clients.access(|r, _| r.sql_review_binding(&client_id, &review_id))?;
    review.check_acknowledgement(acknowledge_write)?;
    recheck_review(&app, &review).await?;
    let binding = &review.binding.as_ref().ok_or(CHANGED)?.scope;
    binding
        .with_authority(&app.state::<Workspaces>(), || {
            clients.access(|r, now| {
                r.grant_sql(
                    &client_id,
                    &review_id,
                    minutes,
                    caps,
                    automatic_release,
                    acknowledge_write,
                    &clients.clock,
                    now,
                )
            })
        })
        .await?;
    state(&app).await
}

#[tauri::command]
pub(crate) async fn mcp_sql_duration<R: Runtime>(
    app: AppHandle<R>,
    owner: WindowOwner,
    client_id: String,
    grant_id: String,
    minutes: McpGrantDuration,
) -> Result<McpSqlState> {
    let clients = app.state::<McpClients>();
    let binding = clients.access(|r, _| {
        let grant = r.standalone_sql(&client_id, &grant_id)?;
        let binding = &grant.binding.as_ref().ok_or(CHANGED)?.scope;
        if !binding.belongs_to(owner.label()) {
            return Err(CHANGED.into());
        }
        Ok(binding.clone())
    })?;
    binding
        .with_authority(&app.state::<Workspaces>(), || {
            clients.access(|r, now| {
                r.update_sql_duration(&client_id, &grant_id, minutes, &clients.clock, now)
            })
        })
        .await?;
    state(&app).await
}

#[tauri::command]
pub(crate) async fn mcp_sql_revoke<R: Runtime>(
    app: AppHandle<R>,
    grant_id: String,
) -> Result<McpSqlState> {
    app.state::<McpClients>()
        .access(|r, _| r.end_sql_grant(&grant_id, "revoked", "SQL query grant revoked"))?;
    state(&app).await
}

#[tauri::command]
pub(crate) async fn mcp_sql_release<R: Runtime>(
    app: AppHandle<R>,
    result_id: String,
) -> Result<McpSqlState> {
    let clients = app.state::<McpClients>();
    let binding = dispatch::recheck_result(&app, None, &result_id)
        .await?
        .ok_or(CHANGED)?;
    binding
        .with_authority(&app.state::<Workspaces>(), || {
            clients.access(|r, now| r.release_sql(&result_id, &clients.clock, now))
        })
        .await?;
    state(&app).await
}

#[tauri::command]
pub(crate) async fn mcp_sql_decline<R: Runtime>(
    app: AppHandle<R>,
    result_id: String,
) -> Result<McpSqlState> {
    app.state::<McpClients>()
        .access(|r, _| r.decline_sql(&result_id))?;
    state(&app).await
}

/// A grant suspended by its failure budget continues only on the operator's word.
#[tauri::command]
pub(crate) async fn mcp_sql_resume<R: Runtime>(
    app: AppHandle<R>,
    grant_id: String,
) -> Result<McpSqlState> {
    let clients = app.state::<McpClients>();
    clients.access(|r, now| r.resume_sql(&grant_id, &clients.clock, now))?;
    state(&app).await
}

/// Production connections stay excluded until enabled for this exact revision.
#[tauri::command]
pub(crate) async fn mcp_sql_production<R: Runtime>(
    app: AppHandle<R>,
    connection_id: String,
    revision: u32,
    enabled: bool,
) -> Result<McpSqlState> {
    let owner = crate::profiles::id(&connection_id)?;
    let (current, fields, _, authority) = app
        .state::<Profiles>()
        .run(move |r| r.migration_profile(owner))
        .await?;
    if current != revision {
        return Err("This connection changed. Reload the connection list.".into());
    }
    if enabled && fields.environment != ProfileEnvironment::Production {
        return Err("Only production connections need this setting.".into());
    }
    app.state::<Profiles>()
        .with_migration_profile((owner, revision), &authority, || {
            app.state::<McpClients>()
                .access(|r, _| r.set_sql_production(owner, revision, enabled))
        })??;
    state(&app).await
}

/// What the operator must know before granting SQL access to this login.
pub(super) fn review_warnings(
    identity: &RestrictedIdentity,
    production: bool,
    enabled: bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if identity.superuser {
        warnings.push(format!(
            "{} is a superuser or can become one. Restricted SQL permits SELECT on ordinary application tables in this database. Those tables may contain sensitive data.",
            identity.login
        ));
    }
    if identity.reads_other_sessions {
        warnings.push(format!(
            "{} can read other accounts' statements or additional system data. Restricted SQL limits this sensitive visibility to queries on ordinary application tables.",
            identity.login
        ));
    }
    if identity.can_write {
        warnings.push(format!(
            "{} has write privileges ({}). This grant permits only restricted reads in a read-only transaction.",
            identity.role,
            identity.write_privileges.join(", ")
        ));
    }
    if !identity.assumable_roles.is_empty() {
        warnings.push(format!(
            "This login can assume {}. Restricted SQL does not allow switching roles.",
            identity.assumable_roles.join(", ")
        ));
    }
    if production {
        warnings.push(if enabled {
            "Production connection. SQL grants are enabled for this revision.".into()
        } else {
            "Production connection. Enable SQL grants for this connection before granting.".into()
        });
    }
    if identity.signals_sessions {
        warnings.push(format!(
            "This login has permission to signal other sessions of {}. DataStratum refuses direct calls to session-control functions. Consider a dedicated low-privilege login.",
            identity.login
        ));
    }
    warnings
}
