//! Desktop-only commands. The companion cannot inspect, issue or revoke a grant.
use super::*;
use crate::{
    mcp_clients::McpClients,
    workbench::{
        Workbench,
        ai_catalog::{CatalogRequest, bind},
    },
    workbench_windows::WindowOwner,
    workspaces::{Scoped, Workspaces},
};
use datastratum_core::{McpAccessPage, McpSetGrant, McpSetReview, McpSetScope, McpSetSelection};
use serde::Deserialize;
use tauri::{AppHandle, Manager, Runtime};
use uuid::Uuid;

const PAGE_SIZE: u16 = 10;
const VALIDATE_LIMIT: Duration = Duration::from_secs(20);

pub(super) fn describe_scope(
    registry: &Registry,
    binding: &CatalogBinding,
    client_id: &str,
) -> Result<McpAccessScope> {
    let owner = Uuid::parse_str(&binding.connection_id).map_err(|_| CHANGED)?;
    let production_enabled = registry.production_enabled(owner, binding.revision);
    let (capabilities, warnings) = describe(binding, production_enabled);
    Ok(McpAccessScope {
        id: new_id(),
        client_id: client_id.into(),
        workspace_id: binding.workspace.to_string(),
        session_id: binding.session.clone(),
        connection_name: binding.name.clone(),
        connection_id: binding.connection_id.clone(),
        connection_revision: binding.revision,
        database: binding.database.clone(),
        engine: binding.engine.clone(),
        environment: binding.environment.clone(),
        role: binding.role.clone(),
        capabilities,
        warnings,
        production_enabled,
    })
}

#[tauri::command]
pub(crate) async fn mcp_access_inspect<R: Runtime>(
    app: AppHandle<R>,
    workbench: Scoped<Workbench>,
    client_id: String,
    workspace_id: String,
    session_id: String,
) -> Result<McpAccessScope> {
    if Uuid::parse_str(&workspace_id).ok() != Some(workbench.key()) {
        return Err(CHANGED.into());
    }
    let clients = app.state::<McpClients>();
    let bridge = clients.access(|r, _| r.comparison_session(&client_id))?;
    let workspaces = app.state::<Workspaces>();
    let binding = bind(
        &workspaces,
        workbench.workspace().owner(),
        workbench.key(),
        &session_id,
    )
    .await?;
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::AssistantAccess,
        crate::usage_statistics::catalog_engine(&binding.engine),
    );
    let scope = binding
        .with_authority(&workspaces, || {
            clients.access(|r, _| {
                if r.comparison_session(&client_id)? != bridge {
                    return Err(CHANGED.into());
                }
                let view = describe_scope(r, &binding, &client_id)?;
                retain_latest(&mut r.access.scopes, &bridge, |scope| {
                    (&scope.bridge, scope.opened)
                });
                r.access.scopes.insert(
                    view.id.clone(),
                    Scope {
                        view: view.clone(),
                        binding: binding.clone(),
                        bridge,
                        opened: Instant::now(),
                    },
                );
                Ok(view)
            })
        })
        .await?;
    Ok(scope)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogPage {
    items: Vec<McpAccessObject>,
    next_after: Option<String>,
}

async fn catalog_page(
    workspaces: &Workspaces,
    binding: &CatalogBinding,
    namespace: String,
    after: Option<String>,
    limit: u16,
    allowed: Option<&[McpAccessObject]>,
) -> Result<CatalogPage> {
    let request = CatalogRequest::ListObjects {
        namespace,
        after,
        limit,
    };
    let page = binding.read(workspaces, allowed, request).await?;
    serde_json::from_value(page)
        .map_err(|_| "The native catalog returned an invalid object page.".into())
}

#[tauri::command]
pub(crate) async fn mcp_access_objects<R: Runtime>(
    app: AppHandle<R>,
    workbench: Scoped<Workbench>,
    client_id: String,
    scope_id: String,
    after: Option<String>,
) -> Result<McpAccessPage> {
    let clients = app.state::<McpClients>();
    let scope = clients.access(|r, _| r.access_scope(&client_id, &scope_id, workbench.key()))?;
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other metadata reads are in progress.")?;
    let workspaces = app.state::<Workspaces>();
    let page = catalog_page(
        &workspaces,
        &scope.binding,
        String::new(),
        after,
        PAGE_SIZE,
        None,
    )
    .await?;
    scope
        .binding
        .with_authority(&workspaces, || {
            clients.access(|r, _| {
                r.access_scope(&client_id, &scope_id, workbench.key())?;
                Ok(McpAccessPage {
                    objects: page.items,
                    next: page.next_after,
                })
            })
        })
        .await
}

pub(in crate::mcp_clients) async fn validate_objects<R: Runtime>(
    app: &AppHandle<R>,
    binding: &CatalogBinding,
    options: &McpAccessOptions,
) -> Result<()> {
    let Some(objects) = &options.objects else {
        return Ok(());
    };
    let clients = app.state::<McpClients>();
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other metadata reads are in progress.")?;
    let workspaces = app.state::<Workspaces>();
    tokio::time::timeout(VALIDATE_LIMIT, async {
        let mut groups: std::collections::BTreeMap<&str, Vec<McpAccessObject>> =
            std::collections::BTreeMap::new();
        for object in objects {
            groups
                .entry(object.namespace.as_str())
                .or_default()
                .push(object.clone());
        }
        for (namespace, group) in groups {
            for objects in group.chunks(usize::from(PAGE_SIZE)) {
                let page = catalog_page(
                    &workspaces,
                    binding,
                    namespace.to_owned(),
                    None,
                    PAGE_SIZE,
                    Some(objects),
                )
                .await?;
                if page.items.len() != objects.len()
                    || objects.iter().any(|object| !page.items.contains(object))
                {
                    return Err("A selected catalog object changed or is no longer visible.".into());
                }
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| "Checking the selected objects timed out.")?
}

#[tauri::command]
pub(crate) async fn mcp_access_review<R: Runtime>(
    app: AppHandle<R>,
    workbench: Scoped<Workbench>,
    client_id: String,
    scope_id: String,
    options: McpAccessOptions,
    replace_grant_id: Option<String>,
) -> Result<McpAccessReview> {
    let clients = app.state::<McpClients>();
    let (scope, replacing) = clients.access(|r, _| {
        let scope = r.access_scope(&client_id, &scope_id, workbench.key())?;
        r.check_duration(&client_id, &scope.bridge, &scope.binding, options.minutes)?;
        let replacing = replace_grant_id
            .as_deref()
            .map(|id| r.single_replacement(&scope, id))
            .transpose()?;
        let obsolete = r.single_obsolete(&scope, replacing.as_ref())?;
        r.check_remaining_shares(&scope.bridge, 1, &obsolete)?;
        r.check_single_overlap(&scope, &obsolete)?;
        Ok((scope, replacing))
    })?;
    validate_options(&scope.view, &options)?;
    validate_objects(&app, &scope.binding, &options).await?;
    let permits = |name: &str| {
        options
            .capabilities
            .iter()
            .any(|permission| permission == name)
    };
    let sql = if permits("sql") {
        Some(
            sql::inspect_scope(
                &app,
                scope.binding.clone(),
                &client_id,
                scope.bridge.clone(),
            )
            .await?,
        )
    } else {
        None
    };
    let operations = operations(&scope.binding, &options);
    let mut warnings = Vec::new();
    if options.automatic_release {
        warnings.push(
            "This client may receive SQL results automatically within the reviewed limits.".into(),
        );
    }
    if matches!(scope.binding.engine.as_str(), "mysql" | "mariadb")
        && sql
            .as_ref()
            .is_some_and(|s| !datastratum_core::approved::restricted_select(&s.view.identity))
    {
        warnings.push("The selected database is the SQL default. The login can read other databases where its database privileges allow it.".into());
    }
    warnings.extend(permission_warnings(&options));
    let view = McpAccessReview {
        id: new_id(),
        scope: scope.view.clone(),
        options,
        sql: sql.as_ref().map(|review| review.view.clone()),
        warnings,
        operations,
    };
    scope
        .binding
        .with_authority(&app.state::<Workspaces>(), || {
            clients.access(|r, _| {
                r.access_scope(&client_id, &scope_id, workbench.key())?;
                let obsolete = r.single_obsolete(&scope, replacing.as_ref())?;
                r.check_remaining_shares(&scope.bridge, 1, &obsolete)?;
                r.check_single_overlap(&scope, &obsolete)?;
                retain_latest(&mut r.access.reviews, &scope.bridge, |review| {
                    (&review.scope.bridge, review.opened)
                });
                r.access.reviews.insert(
                    view.id.clone(),
                    Review {
                        view: view.clone(),
                        scope: scope.clone(),
                        sql,
                        replacing,
                        opened: Instant::now(),
                    },
                );
                Ok(view)
            })
        })
        .await
}

pub(super) fn permission_warnings(options: &McpAccessOptions) -> Vec<String> {
    use datastratum_core::McpPermission::{Allow, Ask};
    let enabled = |key: &str| options.capabilities.iter().any(|value| value == key);
    let behavior = |tool| crate::mcp_clients::policy::mode(options, tool);
    let actions = [("navigate", "open_in_editor"), ("propose", "propose_index")];
    let mut warnings = Vec::new();
    if actions
        .iter()
        .any(|(key, tool)| enabled(key) && behavior(tool) == Ask)
    {
        warnings
            .push("Navigation or drafts marked Ask require a separate desktop decision.".into());
    }
    if actions
        .iter()
        .any(|(key, tool)| enabled(key) && behavior(tool) == Allow)
    {
        warnings.push("Navigation or drafts marked Allow can open automatically in the owning desktop window when the database is already open. Draft SQL stays unsent.".into());
    }
    if enabled("sql")
        && ["execute_read_query", "explain_query"]
            .into_iter()
            .any(|tool| behavior(tool) == Ask)
    {
        warnings.push("Restricted SQL marked Ask needs approval before submission. Result disclosure follows the separate release setting.".into());
    }
    warnings
}

#[tauri::command]
pub(crate) async fn mcp_access_grant<R: Runtime>(
    app: AppHandle<R>,
    workbench: Scoped<Workbench>,
    client_id: String,
    review_id: String,
    consent: bool,
    acknowledge_write: bool,
) -> Result<McpAccessGrant> {
    if !consent {
        return Err("Confirm the reviewed database access before granting it.".into());
    }
    let clients = app.state::<McpClients>();
    let (review, previous) = clients.access(|r, _| {
        let review = r.access_review(&client_id, &review_id, workbench.key())?;
        r.single_obsolete(&review.scope, review.replacing.as_ref())?;
        let previous = review
            .replacing
            .as_ref()
            .map(|old| {
                r.standalone_share(&review.scope.bridge, &old.id)
                    .map(|share| share.binding.clone())
            })
            .transpose()?;
        Ok((review, previous))
    })?;
    if let Some(sql) = &review.sql {
        if !sql.view.grantable {
            return Err("The reviewed login cannot receive SQL access.".into());
        }
        sql.check_acknowledgement(acknowledge_write)?;
        sql::recheck_review(&app, sql).await?;
    }
    validate_objects(&app, &review.scope.binding, &review.view.options).await?;
    if review.view.options.minutes.persistent() {
        review
            .scope
            .binding
            .observe_origin(&app.state::<Workspaces>())
            .await?;
    }
    let mut bindings = vec![&review.scope.binding];
    bindings.extend(previous.iter());
    CatalogBinding::with_authorities(&app.state::<Workspaces>(), &bindings, || {
        clients.access(|r, now| {
            r.grant_access(
                &client_id,
                &review_id,
                workbench.key(),
                acknowledge_write,
                &clients.clock,
                now,
            )
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn mcp_access_duration<R: Runtime>(
    app: AppHandle<R>,
    owner: WindowOwner,
    client_id: String,
    grant_id: String,
    minutes: McpGrantDuration,
) -> Result<McpAccessGrant> {
    let clients = app.state::<McpClients>();
    let (bridge, binding) = clients.access(|r, _| {
        let bridge = r.comparison_session(&client_id)?;
        let share = r.standalone_share(&bridge, &grant_id)?;
        if !share.binding.belongs_to(owner.label()) {
            return Err(CHANGED.into());
        }
        r.check_duration(&client_id, &bridge, &share.binding, minutes)?;
        Ok((bridge, share.binding.clone()))
    })?;
    if minutes.persistent() {
        binding.observe_origin(&app.state::<Workspaces>()).await?;
    }
    binding
        .with_authority(&app.state::<Workspaces>(), || {
            clients.access(|r, now| {
                if r.comparison_session(&client_id)? != bridge {
                    return Err(CHANGED.into());
                }
                r.update_share_duration(
                    &client_id,
                    &bridge,
                    &grant_id,
                    minutes,
                    &clients.clock,
                    now,
                )
            })
        })
        .await
}

#[tauri::command]
pub(crate) fn mcp_access_revoke(
    clients: tauri::State<'_, McpClients>,
    _owner: WindowOwner,
    client_id: String,
    grant_id: String,
) -> Result<()> {
    clients.access(|r, _| {
        if r.access
            .shares
            .get(&grant_id)
            .is_none_or(|share| share.view.client_id != client_id)
        {
            return Err(CHANGED.into());
        }
        r.end_access(&grant_id, "revoked", "Database access revoked")
    })
}

#[tauri::command]
pub(crate) async fn mcp_access_set_inspect<R: Runtime>(
    app: AppHandle<R>,
    workbench: Scoped<Workbench>,
    client_id: String,
    workspace_id: String,
    session_id: String,
    replace_set_id: Option<String>,
) -> Result<McpSetScope> {
    sets::commands::inspect(
        app,
        workbench,
        client_id,
        workspace_id,
        session_id,
        replace_set_id,
    )
    .await
}

#[tauri::command]
pub(crate) async fn mcp_access_set_review<R: Runtime>(
    app: AppHandle<R>,
    workbench: Scoped<Workbench>,
    client_id: String,
    workspace_id: String,
    scope_id: String,
    selection: McpSetSelection,
    replace_set_id: Option<String>,
) -> Result<McpSetReview> {
    sets::commands::review(
        app,
        workbench,
        client_id,
        workspace_id,
        scope_id,
        selection,
        replace_set_id,
    )
    .await
}

#[tauri::command]
pub(crate) async fn mcp_access_set_duration<R: Runtime>(
    app: AppHandle<R>,
    owner: WindowOwner,
    client_id: String,
    set_id: String,
    minutes: McpGrantDuration,
) -> Result<McpSetGrant> {
    sets::commands::duration(app, owner, client_id, set_id, minutes).await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(crate) async fn mcp_access_set_grant<R: Runtime>(
    app: AppHandle<R>,
    workbench: Scoped<Workbench>,
    client_id: String,
    workspace_id: String,
    review_id: String,
    consent: bool,
    acknowledge_write: bool,
    acknowledge_future: bool,
) -> Result<McpSetGrant> {
    sets::commands::grant(
        app,
        workbench,
        client_id,
        workspace_id,
        review_id,
        consent,
        acknowledge_write,
        acknowledge_future,
    )
    .await
}

#[tauri::command]
pub(crate) async fn mcp_access_set_refresh<R: Runtime>(
    app: AppHandle<R>,
    owner: WindowOwner,
    client_id: String,
    set_id: String,
) -> Result<McpSetGrant> {
    sets::commands::refresh(app, owner, client_id, set_id).await
}

#[tauri::command]
pub(crate) fn mcp_access_set_revoke(
    clients: tauri::State<'_, McpClients>,
    _owner: WindowOwner,
    client_id: String,
    set_id: String,
) -> Result<()> {
    sets::commands::revoke(clients, client_id, set_id)
}
