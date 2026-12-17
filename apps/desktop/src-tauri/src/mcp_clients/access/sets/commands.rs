use super::*;
use crate::{
    mcp_clients::McpClients,
    workbench::{
        Workbench,
        ai_catalog::{STALE, bind_server},
    },
    workbench_windows::WindowOwner,
    workspaces::{Scoped, Workspaces},
};
use datastratum_core::{McpSetDatabase, McpSetScope};
use tauri::{AppHandle, Manager, Runtime};

const REVIEW_LIMIT: Duration = Duration::from_secs(110);
const INVENTORY_LIMIT: Duration = Duration::from_secs(15);
const AUTO_REFRESH_LIMIT: Duration = Duration::from_secs(35);

pub(in crate::mcp_clients) async fn inventory<R: Runtime>(
    app: &AppHandle<R>,
    anchor: &CatalogBinding,
) -> Result<DatabaseInventory> {
    let clients = app.state::<McpClients>();
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other metadata reads are in progress.")?;
    tokio::time::timeout(
        INVENTORY_LIMIT,
        anchor.database_inventory(&app.state::<Workspaces>()),
    )
    .await
    .map_err(|_| "Database inventory timed out.")?
}

async fn database_binding<R: Runtime>(
    app: &AppHandle<R>,
    inventory: &DatabaseInventory,
    database: &str,
) -> Result<CatalogBinding> {
    let clients = app.state::<McpClients>();
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other metadata reads are in progress.")?;
    inventory.member(&app.state::<Workspaces>(), database).await
}

pub(in crate::mcp_clients) fn system_names(inventory: &DatabaseInventory) -> HashSet<String> {
    inventory
        .names()
        .into_iter()
        .filter(|name| inventory.is_system(name))
        .collect()
}

fn workspace_key(workbench: &Scoped<Workbench>, id: &str) -> Result<Uuid> {
    let key = workbench.key();
    if Uuid::parse_str(id).ok() != Some(key) {
        return Err(CHANGED.into());
    }
    Ok(key)
}

pub(in crate::mcp_clients) async fn inspect<R: Runtime>(
    app: AppHandle<R>,
    workbench: Scoped<Workbench>,
    client_id: String,
    workspace_id: String,
    session_id: String,
    replace_set_id: Option<String>,
) -> Result<McpSetScope> {
    let workspace = workspace_key(&workbench, &workspace_id)?;
    let clients = app.state::<McpClients>();
    let bridge = clients.access(|r, _| r.comparison_session(&client_id))?;
    let workspaces = app.state::<Workspaces>();
    let anchor = bind_server(
        &workspaces,
        workbench.workspace().owner(),
        workspace,
        &session_id,
    )
    .await?;
    let inventory = inventory(&app, &anchor).await?;
    anchor
        .with_authority(&workspaces, || {
            clients.access(|r, _| {
                if r.comparison_session(&client_id)? != bridge {
                    return Err(CHANGED.into());
                }
                let server =
                    crate::mcp_clients::access::commands::describe_scope(r, &anchor, &client_id)?;
                let replacing = replace_set_id
                    .as_deref()
                    .map(|id| r.set_replacement(&bridge, &anchor, id))
                    .transpose()?;
                let obsolete = r.set_obsolete(&bridge, &anchor, replacing.as_ref())?;
                let used = r
                    .access
                    .shares
                    .values()
                    .filter(|share| {
                        share.bridge == bridge && !obsolete.shares.contains(&share.view.id)
                    })
                    .count();
                let databases = inventory
                    .names()
                    .into_iter()
                    .map(|name| {
                        let system = inventory.is_system(&name);
                        let shared = r
                            .check_database_overlap(
                                &bridge,
                                &anchor,
                                &name,
                                &obsolete,
                                Some(system),
                            )
                            .is_err();
                        McpSetDatabase {
                            name,
                            system,
                            shared,
                        }
                    })
                    .collect();
                retain_latest(&mut r.access.sets.scopes, &bridge, |scope| {
                    (&scope.bridge, scope.opened)
                });
                r.access.sets.scopes.insert(
                    server.id.clone(),
                    ServerScope {
                        view: server.clone(),
                        anchor: anchor.clone(),
                        bridge,
                        opened: Instant::now(),
                    },
                );
                Ok(McpSetScope {
                    server,
                    databases,
                    remaining: MAX_SHARES.saturating_sub(used) as u32,
                })
            })
        })
        .await
}

pub(super) fn selection_members(
    names: Vec<String>,
    is_system: impl Fn(&str) -> bool,
    scope: &McpAccessScope,
    selection: &McpSetSelection,
) -> Result<Vec<(String, McpAccessOptions)>> {
    let selected = match selection.mode {
        McpSetMode::Selected => {
            if !(1..=MAX_SHARES).contains(&selection.databases.len()) {
                return Err(
                    "Choose between one and 256 databases from the inspected server.".into(),
                );
            }
            let mut chosen = selection.databases.clone();
            chosen.sort_unstable();
            if chosen.windows(2).any(|pair| pair[0] == pair[1])
                || chosen.iter().any(|name| names.binary_search(name).is_err())
            {
                return Err(
                    "Choose distinct available databases from the inspected server.".into(),
                );
            }
            chosen
        }
        McpSetMode::Current | McpSetMode::Future => {
            if !selection.databases.is_empty() {
                return Err("Select a policy or an explicit database list.".into());
            }
            names.into_iter().filter(|name| !is_system(name)).collect()
        }
    };
    if selected.len() > MAX_SHARES {
        return Err("The full database inventory exceeds this session’s capacity. Choose specific databases.".into());
    }
    if selected.is_empty() && selection.mode == McpSetMode::Current {
        return Err("The server has no eligible databases to share.".into());
    }
    if selected.is_empty() && permits_sql(&selection.defaults) {
        return Err("SQL access needs an eligible current database for the login review.".into());
    }
    let validate = |options: &McpAccessOptions| {
        if options.objects.is_some() || options.minutes != selection.defaults.minutes {
            return Err(
                "A database set shares eligible objects and uses a single duration.".into(),
            );
        }
        validate_options(scope, options)
    };
    validate(&selection.defaults)?;
    if selection.overrides.len() > selected.len() {
        return Err("Choose one override per selected database.".into());
    }
    let mut overrides = HashMap::new();
    for item in &selection.overrides {
        if selected.binary_search(&item.database).is_err()
            || overrides
                .insert(item.database.as_str(), &item.options)
                .is_some()
        {
            return Err("Choose one override per selected database.".into());
        }
        validate(&item.options).map_err(|error| member_error(&item.database, error))?;
    }
    Ok(selected
        .into_iter()
        .map(|name| {
            let options = overrides
                .get(name.as_str())
                .copied()
                .unwrap_or(&selection.defaults)
                .clone();
            (name, options)
        })
        .collect())
}

fn permits_sql(options: &McpAccessOptions) -> bool {
    options.capabilities.iter().any(|name| name == "sql")
}

fn future_sql_login(review: &SetReview) -> Result<Option<RestrictedIdentity>> {
    if review.view.selection.mode != McpSetMode::Future
        || !permits_sql(&review.view.selection.defaults)
    {
        return Ok(None);
    }
    let mut logins = review
        .members
        .iter()
        .filter(|member| {
            !review
                .view
                .selection
                .overrides
                .iter()
                .any(|item| item.database == member.binding().database)
        })
        .filter_map(|member| member.sql.as_ref())
        .map(|sql| &sql.view.identity);
    let Some(identity) = logins.next() else {
        return Err("SQL for future databases requires at least one reviewed current database with SQL access.".into());
    };
    if logins.any(|observed| !same_login(identity, observed)) {
        return Err(
            "Default SQL access for future databases requires matching reviewed login privileges."
                .into(),
        );
    }
    Ok(Some(identity.clone()))
}

fn same_login(expected: &RestrictedIdentity, actual: &RestrictedIdentity) -> bool {
    let mut actual = actual.clone();
    actual.database.clone_from(&expected.database);
    actual == *expected
}

pub(in crate::mcp_clients) async fn inspect_member<R: Runtime>(
    app: &AppHandle<R>,
    server: &ServerScope,
    inventory: &DatabaseInventory,
    database: &str,
    options: McpAccessOptions,
) -> Result<Review> {
    let clients = app.state::<McpClients>();
    let binding = database_binding(app, inventory, database).await?;
    if binding.database != database
        || binding.workspace != server.anchor.workspace
        || binding.session != server.anchor.session
        || binding.connection_id != server.anchor.connection_id
        || binding.revision != server.anchor.revision
    {
        return Err(CHANGED.into());
    }
    let view = clients.access(|r, _| {
        crate::mcp_clients::access::commands::describe_scope(r, &binding, &server.view.client_id)
    })?;
    validate_options(&view, &options)?;
    let sql = if permits_sql(&options) {
        Some(
            sql::inspect_scope(
                app,
                binding.clone(),
                &server.view.client_id,
                server.bridge.clone(),
            )
            .await?,
        )
    } else {
        None
    };
    let mut warnings = crate::mcp_clients::access::commands::permission_warnings(&options);
    if matches!(binding.engine.as_str(), "mysql" | "mariadb")
        && sql
            .as_ref()
            .is_some_and(|s| !datastratum_core::approved::restricted_select(&s.view.identity))
    {
        warnings.push("The selected database is the SQL default. The login can read other databases where its privileges allow it.".into());
    }
    if options.automatic_release {
        warnings
            .push("SQL results can be released automatically within the reviewed limits.".into());
    }
    Ok(Review {
        view: McpAccessReview {
            id: new_id(),
            scope: view.clone(),
            operations: operations(&binding, &options),
            options,
            sql: sql.as_ref().map(|review| review.view.clone()),
            warnings,
        },
        scope: Scope {
            view,
            binding,
            bridge: server.bridge.clone(),
            opened: Instant::now(),
        },
        sql,
        replacing: None,
        opened: Instant::now(),
    })
}

async fn inspect_members<R: Runtime>(
    app: &AppHandle<R>,
    server: &ServerScope,
    inventory: &DatabaseInventory,
    selected: Vec<(String, McpAccessOptions)>,
) -> Result<Vec<Review>> {
    let mut members = Vec::with_capacity(selected.len());
    // Setup and live readers share a native concurrency budget. A set must
    // finish within the review deadline even when an inventory is large.
    for (database, options) in selected {
        members.push(
            inspect_member(app, server, inventory, &database, options)
                .await
                .map_err(|error| member_error(&database, error))?,
        );
    }
    Ok(members)
}

pub(in crate::mcp_clients) async fn review<R: Runtime>(
    app: AppHandle<R>,
    workbench: Scoped<Workbench>,
    client_id: String,
    workspace_id: String,
    scope_id: String,
    selection: McpSetSelection,
    replace_set_id: Option<String>,
) -> Result<McpSetReview> {
    let workspace = workspace_key(&workbench, &workspace_id)?;
    let clients = app.state::<McpClients>();
    let (scope, replacing) = clients.access(|r, _| {
        let scope = r.set_scope(&client_id, &scope_id, workspace)?;
        r.check_duration(
            &client_id,
            &scope.bridge,
            &scope.anchor,
            selection.defaults.minutes,
        )?;
        let replacing = replace_set_id
            .as_deref()
            .map(|id| r.set_replacement(&scope.bridge, &scope.anchor, id))
            .transpose()?;
        Ok((scope, replacing))
    })?;
    let inventory = inventory(&app, &scope.anchor).await?;
    let selected = selection_members(
        inventory.names(),
        |name| inventory.is_system(name),
        &scope.view,
        &selection,
    )?;
    clients.access(|r, _| {
        let obsolete = r.set_obsolete(&scope.bridge, &scope.anchor, replacing.as_ref())?;
        r.check_remaining_shares(&scope.bridge, selected.len(), &obsolete)?;
        for (name, _) in &selected {
            r.check_database_overlap(
                &scope.bridge,
                &scope.anchor,
                name,
                &obsolete,
                Some(inventory.is_system(name)),
            )
            .map_err(|error| member_error(name, error))?;
        }
        Ok(())
    })?;
    let future = selection.mode == McpSetMode::Future;
    let members = tokio::time::timeout(
        REVIEW_LIMIT,
        inspect_members(&app, &scope, &inventory, selected),
    )
    .await
    .map_err(|_| "The database policy review timed out. Choose fewer databases.")??;
    let mut warnings = if future {
        vec!["New eligible databases can receive these default permissions while this policy remains active. Database overrides apply only to the reviewed members.".into()]
    } else {
        Vec::new()
    };
    if future && selection.defaults.automatic_release {
        warnings.push("Automatic release applies to the databases reviewed now. Databases that join later start with review of each result; review the policy again to release their results automatically.".into());
    }
    let view = McpSetReview {
        id: new_id(),
        server: scope.view.clone(),
        selection,
        members: members.iter().map(|review| review.view.clone()).collect(),
        warnings,
    };
    let review = SetReview {
        view: view.clone(),
        scope: scope.clone(),
        members,
        replacing,
        opened: Instant::now(),
    };
    future_sql_login(&review)?;
    scope
        .anchor
        .with_authority(&app.state::<Workspaces>(), || {
            clients.access(|r, _| {
                r.set_scope(&client_id, &scope_id, workspace)?;
                r.check_new_set(&review, &inventory)?;
                retain_latest(&mut r.access.sets.reviews, &scope.bridge, |review| {
                    (&review.scope.bridge, review.opened)
                });
                r.access.sets.reviews.insert(view.id.clone(), review);
                Ok(view)
            })
        })
        .await
}

#[allow(clippy::too_many_arguments)]
pub(in crate::mcp_clients) async fn grant<R: Runtime>(
    app: AppHandle<R>,
    workbench: Scoped<Workbench>,
    client_id: String,
    workspace_id: String,
    review_id: String,
    consent: bool,
    acknowledge_write: bool,
    acknowledge_future: bool,
) -> Result<McpSetGrant> {
    if !consent {
        return Err("Confirm the reviewed database policy before granting it.".into());
    }
    let workspace = workspace_key(&workbench, &workspace_id)?;
    let clients = app.state::<McpClients>();
    let (review, previous) = clients.access(|r, _| {
        let review = r.set_review(&client_id, &review_id, workspace)?;
        let scope = &review.scope;
        r.set_obsolete(&scope.bridge, &scope.anchor, review.replacing.as_ref())?;
        let previous = review
            .replacing
            .as_ref()
            .map(|old| r.set_grant(&scope.bridge, &old.id).map(|set| set.anchor))
            .transpose()?;
        Ok((review, previous))
    })?;
    if review.view.selection.mode == McpSetMode::Future && !acknowledge_future {
        return Err("Acknowledge that the policy includes eligible future databases.".into());
    }
    let anchor = &review.scope.anchor;
    let workspaces = app.state::<Workspaces>();
    let inventory = tokio::time::timeout(REVIEW_LIMIT, async {
        for member in &review.members {
            let database = &member.binding().database;
            if let Some(sql) = &member.sql {
                sql.check_acknowledgement(acknowledge_write)
                    .map_err(|error| member_error(database, error))?;
                if !sql.view.grantable {
                    return Err(member_error(
                        database,
                        "Enable SQL grants for this production connection before granting access.",
                    ));
                }
                sql::recheck_review(&app, sql)
                    .await
                    .map_err(|error| member_error(database, error))?;
            }
        }
        let inventory = inventory(&app, anchor).await?;
        let current = selection_members(
            inventory.names(),
            |name| inventory.is_system(name),
            &review.scope.view,
            &review.view.selection,
        )?;
        if !current.iter().map(|(name, _)| name).eq(review
            .members
            .iter()
            .map(|member| &member.binding().database))
        {
            return Err("The server’s database inventory changed. Review the policy again.".into());
        }
        for member in &review.members {
            let binding = member.binding();
            let database = &binding.database;
            if !inventory.same_member(binding) {
                return Err(member_error(database, CHANGED));
            }
            if matches!(binding.engine.as_str(), "redis" | "valkey") {
                // The inventory range alone does not prove this index may be selected.
                database_binding(&app, &inventory, database)
                    .await
                    .map_err(|error| member_error(database, error))?;
            }
        }
        Ok(inventory)
    })
    .await
    .map_err(|_| "The database policy recheck timed out. Choose fewer databases.")??;
    let system_databases = system_names(&inventory);
    let mut bindings: Vec<_> = review.members.iter().map(Review::binding).collect();
    bindings.push(anchor);
    bindings.extend(previous.iter());
    CatalogBinding::with_authorities(&workspaces, &bindings, || {
        clients.access(|r, now| {
            r.set_review(&client_id, &review_id, workspace)?;
            let obsolete = r.check_new_set(&review, &inventory)?;
            let defaults = &review.view.selection.defaults;
            r.check_duration(&client_id, &review.scope.bridge, anchor, defaults.minutes)?;
            let deadline = clients.clock.grant_deadline(now, defaults.minutes);
            let mut set = SetGrant {
                view: McpSetGrant {
                    id: new_id(),
                    server: review.scope.view.clone(),
                    mode: review.view.selection.mode,
                    defaults: defaults.clone(),
                    expires_at: deadline.grant_expiry()?,
                    grant_ids: Vec::new(),
                    excluded: Vec::new(),
                    notice: None,
                },
                anchor: anchor.clone(),
                bridge: review.scope.bridge.clone(),
                deadline,
                refreshing: Arc::new(AtomicBool::new(false)),
                sql_login: future_sql_login(&review)?,
                future_sql_disabled: false,
                system_databases,
                revision: Arc::new(()),
            };
            let prepared =
                r.prepare_replacing_members(&obsolete, &set, &review.members, acknowledge_write)?;
            let mut events = r.retirement_events(
                &obsolete,
                "Database access replaced after review",
                "SQL grant replaced after review",
            );
            let replacing = obsolete.set.as_deref();
            if let Some(id) = replacing {
                let old = r.set_grant(&set.bridge, id)?;
                events.push((old.audit(), "Database policy replaced after review", 0));
            }
            events.extend(Registry::member_events(
                &set,
                &prepared,
                "Reviewed database policy issued",
            ));
            r.commit_set(&set, &prepared, replacing, &events)?;
            if let Some(id) = replacing {
                r.access.sets.grants.remove(id);
            }
            r.retire_obsolete(obsolete, "revoked");
            r.publish_members(&mut set, prepared);
            r.access.sets.reviews.remove(&review_id);
            let view = set.view.clone();
            r.access.sets.grants.insert(view.id.clone(), set);
            Ok(view)
        })
    })
    .await
}

pub(in crate::mcp_clients) async fn duration<R: Runtime>(
    app: AppHandle<R>,
    owner: WindowOwner,
    client_id: String,
    set_id: String,
    minutes: McpGrantDuration,
) -> Result<McpSetGrant> {
    let clients = app.state::<McpClients>();
    let original = clients.access(|r, _| {
        let bridge = r.comparison_session(&client_id)?;
        let set = r.set_grant(&bridge, &set_id)?;
        if !set.anchor.belongs_to(owner.label()) {
            return Err(CHANGED.into());
        }
        Ok(set)
    })?;
    original
        .anchor
        .with_authority(&app.state::<Workspaces>(), || {
            clients.access(|r, now| {
                if r.comparison_session(&client_id)? != original.bridge {
                    return Err(CHANGED.into());
                }
                r.update_set_duration(&original, minutes, &clients.clock, now)
            })
        })
        .await
}

pub(in crate::mcp_clients) fn revoke(
    clients: tauri::State<'_, McpClients>,
    client_id: String,
    set_id: String,
) -> Result<()> {
    clients.access(|r, _| {
        if r.access
            .sets
            .grants
            .get(&set_id)
            .is_none_or(|set| set.view.server.client_id != client_id)
        {
            return Err(CHANGED.into());
        }
        r.end_set(&set_id, "revoked", "Database policy revoked")
    })
}

pub(in crate::mcp_clients) async fn refresh<R: Runtime>(
    app: AppHandle<R>,
    owner: WindowOwner,
    client_id: String,
    set_id: String,
) -> Result<McpSetGrant> {
    let clients = app.state::<McpClients>();
    let (set, epoch) = clients.access(|r, _| {
        let bridge = r.comparison_session(&client_id)?;
        let set = r.set_grant(&bridge, &set_id)?;
        if !set.anchor.belongs_to(owner.label()) {
            return Err(CHANGED.into());
        }
        Ok((set, r.activity_epoch(&bridge)?))
    })?;
    refresh_one(&app, set, epoch, REVIEW_LIMIT).await
}

pub(crate) async fn refresh_session<R: Runtime>(app: &AppHandle<R>, session: &str, epoch: u64) {
    let clients = app.state::<McpClients>();
    let sets = clients.access(|r, _| {
        r.check_activity(session, epoch)?;
        let Some(client) = r.access_client(session) else {
            return Ok(Vec::new());
        };
        Ok(r.access
            .sets
            .grants
            .values()
            .filter(|set| {
                set.bridge == session
                    && set.view.server.client_id == client
                    && set.view.mode == McpSetMode::Future
            })
            .cloned()
            .collect::<Vec<_>>())
    });
    let Ok(sets) = sets else {
        return;
    };
    if sets.is_empty() {
        return;
    }
    let budget = AUTO_REFRESH_LIMIT / sets.len() as u32;
    for set in sets {
        let _ = refresh_one(app, set, epoch, budget).await;
    }
}

async fn refresh_one<R: Runtime>(
    app: &AppHandle<R>,
    original: SetGrant,
    epoch: u64,
    time_limit: Duration,
) -> Result<McpSetGrant> {
    let clients = app.state::<McpClients>();
    let bridge = &original.bridge;
    let id = &original.view.id;
    if original.view.mode != McpSetMode::Future || original.refreshing.swap(true, Ordering::Acquire)
    {
        return clients.access(|r, _| {
            r.check_activity(bridge, epoch)?;
            Ok(r.set_grant(bridge, id)?.view)
        });
    }
    let _reset = Refresh(original.refreshing.clone());
    let update = tokio::time::timeout(time_limit, async {
        clients.access(|r, _| r.check_activity(bridge, epoch))?;
        if original
            .anchor
            .check(&app.state::<Workspaces>())
            .await
            .is_err()
        {
            clients
                .access(|r, _| r.end_set(id, "stale", "Database policy server session changed"))?;
            return Err(CHANGED.into());
        }
        if original.future_sql_disabled {
            return Err(PRODUCTION_SQL_WITHDRAWN.into());
        }
        if original.view.excluded.len() >= MAX_EXCLUSIONS {
            return Err(EXCLUSION_LIMIT.into());
        }
        refresh_members(app, &original, epoch).await
    })
    .await;
    let notice = match update {
        Ok(Ok(view)) => return Ok(view),
        Ok(Err(ref error)) if error == STALE => {
            clients
                .access(|r, _| r.end_set(id, "stale", "Database policy server session changed"))?;
            return Err(CHANGED.into());
        }
        Ok(Err(error)) => error,
        Err(_) => "Refreshing the database policy timed out. Try Refresh in the app.".into(),
    };
    clients.access(|r, _| {
        r.check_activity(bridge, epoch)?;
        r.set_grant(bridge, id)?;
        let set = r.access.sets.grants.get_mut(id).ok_or(CHANGED)?;
        set.view.notice = Some(if set.future_sql_disabled {
            PRODUCTION_SQL_WITHDRAWN.into()
        } else if set.view.excluded.len() >= MAX_EXCLUSIONS {
            EXCLUSION_LIMIT.into()
        } else {
            notice
        });
        Ok(set.view.clone())
    })
}

/// A database that joins a future set later has had no decision of its own,
/// so its SQL results start in review (ADR-024) even when the set's default
/// releases automatically. Reviewing the policy again can change that.
pub(super) fn future_member_options(defaults: &McpAccessOptions) -> McpAccessOptions {
    McpAccessOptions {
        automatic_release: false,
        ..defaults.clone()
    }
}

async fn refresh_members<R: Runtime>(
    app: &AppHandle<R>,
    original: &SetGrant,
    epoch: u64,
) -> Result<McpSetGrant> {
    let clients = app.state::<McpClients>();
    let anchor = &original.anchor;
    let bridge = &original.bridge;
    let id = &original.view.id;
    let inventory = inventory(app, anchor).await?;
    let system_databases = system_names(&inventory);
    let workspaces = app.state::<Workspaces>();
    let additions = anchor
        .with_authority(&workspaces, || {
            clients.access(|r, _| {
                r.check_activity(bridge, epoch)?;
                let mut set = r.set_grant(bridge, id)?;
                let mut absent = Obsolete::default();
                for member_id in set.view.grant_ids.clone() {
                    let share = r.share_ref(bridge, &member_id)?;
                    let database = &share.binding.database;
                    if inventory.is_system(database) || !inventory.same_member(&share.binding) {
                        absent.include(share);
                        set.exclude(database);
                    }
                }
                if !absent.shares.is_empty() {
                    set.view.grant_ids.retain(|id| !absent.shares.contains(id));
                    let events = r.retirement_events(
                        &absent,
                        "Database policy member changed or is no longer eligible",
                        "SQL grant ended with changed database policy member",
                    );
                    let committed = r.commit_set_refresh(&set, &[], &events);
                    if committed.is_err() && r.remembered.contains_key(id) {
                        // Persist the same exclusions before the next action,
                        // even if the database becomes visible again.
                        r.pending_forget.extend(absent.shares.iter().cloned());
                    }
                    // A stale member must stop serving immediately even when
                    // the private store cannot record the discovery.
                    r.retire_obsolete(absent, "stale");
                    r.access.sets.grants.insert(id.clone(), set.clone());
                    committed?;
                }
                set.system_databases.clone_from(&system_databases);
                let additions: Vec<_> = inventory
                    .names()
                    .into_iter()
                    .filter(|name| {
                        set.covers_future(name)
                            && !r.access.shares.values().any(|share| {
                                share.set.as_deref() == Some(id) && share.binding.database == *name
                            })
                    })
                    .map(|name| (name, future_member_options(&set.view.defaults)))
                    .collect();
                r.check_share_capacity(bridge, additions.len())?;
                Ok(additions)
            })
        })
        .await?;
    let server = ServerScope {
        view: original.view.server.clone(),
        anchor: anchor.clone(),
        bridge: bridge.clone(),
        opened: Instant::now(),
    };
    let members = inspect_members(app, &server, &inventory, additions).await?;
    let mut bindings: Vec<_> = members.iter().map(Review::binding).collect();
    bindings.push(anchor);
    CatalogBinding::with_authorities(&workspaces, &bindings, || {
        clients.access(|r, _| {
            r.check_activity(bridge, epoch)?;
            let mut current = r.set_grant(bridge, id)?;
            current.system_databases = system_databases;
            let included: Vec<_> = members
                .iter()
                .filter(|member| current.covers_future(&member.binding().database))
                .cloned()
                .collect();
            if current.future_sql_disabled {
                return Err(PRODUCTION_SQL_WITHDRAWN.into());
            }
            if !included.is_empty() {
                for member in &included {
                    let name = &member.binding().database;
                    if let Some(sql) = &member.sql
                        && !current
                            .sql_login
                            .as_ref()
                            .is_some_and(|expected| same_login(expected, &sql.view.identity))
                    {
                        return Err(member_error(
                            name,
                            "The native SQL login or its reviewed privileges changed. Review a new policy.",
                        ));
                    }
                    r.check_inventory_overlap(
                        bridge,
                        anchor,
                        name,
                        Some(id),
                        Some(inventory.is_system(name)),
                    )
                    .map_err(|error| member_error(name, error))?;
                }
                let prepared = r.prepare_members(&current, &included, true)?;
                let events = Registry::member_events(
                    &current,
                    &prepared,
                    "Future database policy members issued",
                );
                r.commit_set_refresh(&current, &prepared, &events)?;
                if clients
                    .clock
                    .remaining(&current.deadline, clients.clock.now()?)
                    == 0
                {
                    return Err(CHANGED.into());
                }
                r.publish_members(&mut current, prepared);
            }
            current.view.notice =
                (current.view.excluded.len() >= MAX_EXCLUSIONS).then(|| EXCLUSION_LIMIT.into());
            let view = current.view.clone();
            r.access.sets.grants.insert(id.clone(), current);
            Ok(view)
        })
    })
    .await
}
