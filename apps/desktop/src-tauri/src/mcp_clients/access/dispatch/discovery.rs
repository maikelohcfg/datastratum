use super::*;
use mcp_clients::catalog::ConnectionDiscovery;
use serde_json::json;
use std::collections::BTreeSet;

const NAMESPACE_BYTES_PER_SHARE: usize = 1024;

#[derive(Default)]
struct LegacyHints {
    discovery: Vec<&'static str>,
    operations: BTreeSet<&'static str>,
}

impl LegacyHints {
    /// Derive hints only from this session's live registry records. The named tool
    /// still owns any native authority check and delivery or consumption of its grant.
    fn for_session(registry: &Registry, session: &str, clock: &Clock, now: Now) -> Self {
        let mut hints = Self::default();
        if registry
            .admitted(session)
            .is_ok_and(|(_, _, grant)| clock.remaining(&grant.deadline, now) > 0)
        {
            hints.operations.insert("describe_object");
        }
        if registry.can_discover_relationship(session, clock, now) {
            hints.add(
                "list_connections",
                &[
                    "get_connection_capabilities",
                    "list_objects",
                    "get_relationships",
                ],
            );
        }
        if registry
            .rows
            .get(session)
            .is_some_and(|slot| slot.can_discover(clock, now))
        {
            hints.add("list_row_read_grants", &["execute_read_query"]);
        }
        if let Some(operation) = registry
            .queries
            .get(session)
            .and_then(|slot| slot.available_operation(clock, now))
        {
            hints.add("list_query_grants", &[operation]);
        }
        if let Some(slot) = registry.comparisons.get(session) {
            let operations = slot.discovery_operations(clock, now);
            if !operations.is_empty() {
                hints.add("list_comparison_grants", operations);
            }
        }
        let changes = registry.discover_change_operations(session, clock, now);
        if changes.contains(&"propose_data_changes") {
            hints.discovery.push("list_change_grants");
        }
        hints.operations.extend(changes);
        hints
    }

    fn add(&mut self, discover: &'static str, operations: &[&'static str]) {
        self.discovery.push(discover);
        self.operations.extend(operations.iter().copied());
    }
}

#[derive(Clone, Copy)]
enum Discovery<'a> {
    Context,
    Connections,
    Databases(Option<&'a str>),
    Capabilities(&'a str),
}

impl<'a> Discovery<'a> {
    fn tool(self) -> &'static str {
        match self {
            Self::Context => "get_session_context",
            Self::Connections => "list_connections",
            Self::Databases(_) => "list_databases",
            Self::Capabilities(_) => "get_connection_capabilities",
        }
    }

    fn connection(self) -> Option<&'a str> {
        match self {
            Self::Databases(connection) => connection,
            Self::Capabilities(connection) => Some(connection),
            _ => None,
        }
    }
}

pub(super) async fn context<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    page: pages::Page<'_>,
    send: &mut SendResponse<'_>,
) -> Result<()> {
    discover(app, session, Discovery::Context, Some(page), send).await
}

pub(super) async fn connections<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    send: &mut SendResponse<'_>,
) -> Result<()> {
    discover(app, session, Discovery::Connections, None, send).await
}

pub(super) async fn databases<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    connection: Option<&str>,
    page: pages::Page<'_>,
    send: &mut SendResponse<'_>,
) -> Result<()> {
    discover(
        app,
        session,
        Discovery::Databases(connection),
        Some(page),
        send,
    )
    .await
}

pub(super) async fn capabilities<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    connection: &str,
    send: &mut SendResponse<'_>,
) -> Result<()> {
    discover(
        app,
        session,
        Discovery::Capabilities(connection),
        None,
        send,
    )
    .await
}

async fn discover<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    kind: Discovery<'_>,
    page: Option<pages::Page<'_>>,
    send: &mut SendResponse<'_>,
) -> Result<()> {
    let clients = app.state::<McpClients>();
    let epoch = clients.access(|registry, _| registry.activity_epoch(session))?;
    // Only the first unfiltered page refreshes explicitly opted-in future sets.
    // An ordinary session or a continuation never initiates database discovery.
    let first_page = kind.connection().is_none() && page.is_some_and(|page| page.after.is_none());
    if first_page {
        crate::mcp_clients::access::sets::refresh_session(app, session, epoch).await;
    }
    let workspaces = app.state::<Workspaces>();
    let candidates = clients.access(|registry, _| {
        registry.check_activity(session, epoch)?;
        session_owner(registry, session)?;
        match kind.connection() {
            Some(id) => Ok(vec![registry.share(session, id)?]),
            None => Ok(registry.shares(session)),
        }
    })?;
    let mut shares = Vec::with_capacity(candidates.len());
    for share in candidates {
        if share.binding.check(&workspaces).await.is_ok() {
            shares.push(share);
        } else {
            clients.access(|registry, _| {
                registry.end_access(
                    &share.view.id,
                    "stale",
                    "Database access connection changed",
                )
            })?;
        }
    }
    if kind
        .connection()
        .is_some_and(|id| !shares.iter().any(|s| s.view.id == id))
    {
        return Err(CHANGED.into());
    }

    // Only explicit legacy list_connections invokes the reviewed relationship read.
    let legacy = if matches!(kind, Discovery::Connections) {
        ConnectionDiscovery::prepare(app, session).await?
    } else {
        None
    };
    let mut bindings: Vec<_> = shares.iter().map(|share| &share.binding).collect();
    if let Some(legacy) = &legacy {
        bindings.push(&legacy.binding);
    }
    let operation = new_id();
    CatalogBinding::with_authorities(&workspaces, &bindings, || {
        clients.access(|registry, now| {
            registry.check_activity(session, epoch)?;
            let owner = session_owner(registry, session)?.to_owned();
            let shares: Vec<_> = shares
                .iter()
                .filter_map(|share| {
                    current_share(registry, session, &share.view.id, None, &clients.clock, now).ok()
                })
                .collect();
            if kind
                .connection()
                .is_some_and(|id| !shares.iter().any(|s| s.view.id == id))
            {
                return Err(CHANGED.into());
            }
            let legacy = legacy.as_ref().filter(|legacy| {
                legacy
                    .entry(registry, session, &clients.clock, now)
                    .is_some()
            });
            let legacy_entry = legacy
                .map(|legacy| {
                    legacy
                        .entry(registry, session, &clients.clock, now)
                        .ok_or(CHANGED)
                })
                .transpose()?;
            let sql = if matches!(kind, Discovery::Context | Discovery::Capabilities(_)) {
                sql_grants(registry, session, &clients.clock, now)?
            } else {
                Vec::new()
            };
            let hints = if matches!(kind, Discovery::Context) {
                LegacyHints::for_session(registry, session, &clients.clock, now)
            } else {
                LegacyHints::default()
            };
            // A single handle must not wait for an unrelated workspace lock.
            // Only advertise comparison if there is another live grant. The
            // comparison itself verifies the native authority of both targets.
            let allows_compare =
                |s: &Share| s.view.operations.iter().any(|op| op == "compare_schemas");
            let compare = if let Discovery::Capabilities(id) = kind {
                registry.access.shares.values().any(|other| {
                    other.view.id != id
                        && other.bridge == session
                        && other.view.client_id == owner
                        && other.remaining(&clients.clock, now) > 0
                        && allows_compare(other)
                })
            } else {
                shares.iter().filter(|s| allows_compare(s)).nth(1).is_some()
            };
            let mut value = response(kind, &shares, sql, legacy_entry, hints, compare)?;
            if first_page {
                let dormant = registry.access_client(session).is_some_and(|client| {
                    registry
                        .remembered
                        .values()
                        .any(|item| item.client == client && !registry.live_registration(item))
                });
                let hint = match (registry.future_hint(session), dormant) {
                    (Some(future), true) => Some(format!("{future} {RESTORE_HINT}")),
                    (Some(future), false) => Some(future.to_owned()),
                    (None, true) => Some(RESTORE_HINT.into()),
                    (None, false) => None,
                };
                if let Some(hint) = hint {
                    add_discovery_hint(&mut value, &hint);
                }
            }
            let field = if matches!(kind, Discovery::Databases(_)) {
                "databases"
            } else {
                "connections"
            };
            if let Some(page) = page {
                value = page.apply(value, field)?;
            }
            let bytes = bounded(&value)?;
            let sent: BTreeSet<_> = value[field]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| row["connection"].as_str())
                .chain(value["connection"].as_str())
                .collect();
            let mut audits: Vec<_> = shares
                .iter()
                .filter(|s| sent.contains(s.view.id.as_str()))
                .map(|s| scope_audit(s, kind.tool(), &operation))
                .collect();
            if let Some(legacy) = legacy {
                audits.push(legacy.audit());
            }
            if matches!(kind, Discovery::Context) {
                registry
                    .store
                    .event(&owner, "Session context admitted", 0)?;
            }
            // Repeated discovery has its own small journal window, so it
            // cannot push other disclosures out; grant summaries count it.
            record_audits(registry, &audits, "Discovery disclosure admitted")?;
            let now = clients.clock.now()?;
            for share in &shares {
                current_share(registry, session, &share.view.id, None, &clients.clock, now)?;
            }
            if legacy.is_some_and(|legacy| {
                legacy
                    .entry(registry, session, &clients.clock, now)
                    .is_none()
            }) {
                return Err(CHANGED.into());
            }
            if value["sqlGrant"].is_string()
                || value["sqlGrants"]
                    .as_array()
                    .is_some_and(|list| !list.is_empty())
            {
                let current = sql_grants(registry, session, &clients.clock, now)?;
                for id in value["sqlGrants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|grant| grant["grant"].as_str())
                    .chain(value["sqlGrant"].as_str())
                {
                    if !current.iter().any(|grant| grant["grant"] == id) {
                        return Err(CHANGED.into());
                    }
                }
            }
            send_audited(registry, &audits, &bytes, send)?;
            if matches!(kind, Discovery::Context) {
                registry.record_context(session);
            }
            Ok(())
        })
    })
    .await
}

const RESTORE_HINT: &str = "Some remembered access is still unavailable. Refresh session context once. If it is still missing, ask the operator to check the original connection and Restore in AI integrations.";

fn add_discovery_hint(value: &mut Value, hint: &str) {
    // Keep instructions for usable grants, but don't tell someone who already
    // approved future access to grant it again just because the set is empty.
    value["nextStep"] = match (value["status"].as_str(), value["nextStep"].as_str()) {
        (Some("ready"), Some(next)) => format!("{next} {hint}").into(),
        _ => hint.into(),
    };
}

fn sql_grants(registry: &Registry, session: &str, clock: &Clock, now: Now) -> Result<Vec<Value>> {
    let mut value: Value = serde_json::from_str(&registry.discover_sql(session, clock, now)?)
        .map_err(|_| METADATA_UNAVAILABLE)?;
    let Value::Array(mut grants) = value["grants"].take() else {
        return Err(METADATA_UNAVAILABLE.into());
    };
    grants.sort_by(|left, right| left["grant"].as_str().cmp(&right["grant"].as_str()));
    Ok(grants)
}

fn response(
    kind: Discovery<'_>,
    shares: &[Share],
    sql: Vec<Value>,
    legacy: Option<Value>,
    hints: LegacyHints,
    compare: bool,
) -> Result<Value> {
    let details = |share: &Share| {
        let sql_entry = share
            .view
            .sql_grant_id
            .as_deref()
            .and_then(|id| sql.iter().find(|entry| entry["grant"] == id));
        let sql_grant = sql_entry.and_then(|entry| entry["grant"].as_str());
        let operations: Vec<_> = share
            .view
            .operations
            .iter()
            .filter(|name| match name.as_str() {
                "execute_read_query" | "explain_query" | "get_query_result" => sql_grant.is_some(),
                "compare_schemas" => compare,
                _ => true,
            })
            .collect();
        let mut details = json!({
            "connection":share.view.id,
            "database":share.binding.database,
            "engine":share.binding.engine,
            "role":share.binding.role,
            "environment":share.binding.environment,
            "expiresAt":share.view.expires_at,
            "duration":share.view.options.minutes,
            "operations":operations,
            "catalogScope":share.view.options.capabilities.iter().any(|name| name == "schema")
                .then(|| catalog_scope(share.view.options.objects.as_deref())),
            "sqlGrant":sql_grant,
            "queryScope":sql_entry.map(|entry| json!({
                "defaultDatabase":entry["database"],
                "policy":if entry["queryMode"] == "restrictedSelect" {
                    "restrictedSelect"
                } else { "nativeReadPrivileges" }
            }))
        });
        if let Some(permissions) = &share.view.options.permissions {
            details["permissions"] = json!(permissions);
        }
        details
    };
    Ok(match kind {
        Discovery::Context => {
            let next = context_steps(!shares.is_empty(), !sql.is_empty(), &hints);
            json!({
                "connections":shares.iter().map(details).collect::<Vec<_>>(),
                "sqlGrants":sql,
                "legacyDiscovery":hints.discovery,
                "legacyOperations":hints.operations,
                "status":if next.is_empty() { "paired" } else { "ready" },
                "nextStep":if next.is_empty() {
                    "Ask the operator to share database access in DataStratum.".into()
                } else {
                    next.join(" ")
                }
            })
        }
        Discovery::Connections => {
            let handles: Vec<_> = legacy
                .into_iter()
                .chain(
                    shares
                        .iter()
                        .map(|share| json!({"connection":share.view.id})),
                )
                .collect();
            json!({"connections":handles})
        }
        Discovery::Databases(connection) => {
            let databases: Vec<_> = shares.iter().filter(|share| connection.is_none_or(|id| share.view.id == id))
                .map(|share| json!({
                    "connection":share.view.id,"database":share.binding.database,"engine":share.binding.engine
                })).collect();
            json!({"databases":databases})
        }
        Discovery::Capabilities(connection) => details(
            shares
                .iter()
                .find(|s| s.view.id == connection)
                .ok_or(CHANGED)?,
        ),
    })
}

fn context_steps(modern: bool, sql: bool, legacy: &LegacyHints) -> Vec<&'static str> {
    let mut steps = Vec::new();
    if modern {
        steps.push("Choose a connection and an operation listed for it. Use catalogScope and list_objects to find shared objects.");
    }
    if sql {
        steps.push("Choose the connection’s sqlGrant for the intended default database. Check queryMode on the SQL grant. restrictedSelect supports SELECT over ordinary application tables in that database, simple joins, comparisons, arithmetic, COUNT(*), grouping, sorting and integer limits. Other functions, views, subqueries and CTEs are unavailable in that mode.");
    }
    if !legacy.discovery.is_empty() {
        steps.push("Call the relevant tool in legacyDiscovery to verify the older grant and get its current handles.");
    }
    if legacy.operations.contains("describe_object") {
        steps.push("For the older column review, call describe_object with the exact object and selected columns shown in DataStratum.");
    }
    if legacy.operations.iter().any(|tool| {
        matches!(
            *tool,
            "request_execution" | "get_approval_status" | "get_job_status"
        )
    }) {
        steps.push("For an existing staging proposal, approval or job, use the matching handle previously returned by that workflow.");
    }
    steps
}

fn catalog_scope(objects: Option<&[McpAccessObject]>) -> Value {
    let Some(objects) = objects else {
        return json!({"policy":"allEligibleObjects","namespaces":null});
    };
    let unique = objects
        .iter()
        .map(|object| object.namespace.as_str())
        .collect::<BTreeSet<_>>();
    let mut remaining = NAMESPACE_BYTES_PER_SHARE - 2;
    let mut namespaces = Vec::new();
    for namespace in &unique {
        let Ok(encoded) = serde_json::to_string(namespace) else {
            continue;
        };
        let cost = encoded.len() + usize::from(!namespaces.is_empty());
        if cost <= remaining {
            namespaces.push(*namespace);
            remaining -= cost;
        }
    }
    json!({
        "policy":"selectedObjects",
        "selectedObjectCount":objects.len(),
        "namespaces":namespaces,
        "namespaceCount":unique.len(),
        "namespacesTruncated":namespaces.len() < unique.len()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guidance_for_future_access_preserves_active_grant_instructions() {
        let mut paired = json!({"status": "paired", "nextStep": "Ask to share access."});
        let mut ready = json!({"status": "ready", "nextStep": "Use the active handle."});
        let mut list = json!({"databases": []});
        for value in [&mut paired, &mut ready, &mut list] {
            add_discovery_hint(value, "Try discovery later.");
        }
        assert_eq!(paired["nextStep"], "Try discovery later.");
        assert_eq!(
            ready["nextStep"],
            "Use the active handle. Try discovery later."
        );
        assert_eq!(list["nextStep"], paired["nextStep"]);
    }

    #[test]
    fn empty_context_and_legacy_hint_reveal_no_connection_metadata() {
        let empty = response(
            Discovery::Context,
            &[],
            vec![],
            None,
            LegacyHints::default(),
            false,
        )
        .unwrap();
        assert_eq!(empty["connections"], json!([]));
        assert_eq!(empty["status"], "paired");
        let mut hints = LegacyHints::default();
        hints.add("list_connections", &["get_relationships"]);
        hints.add("list_query_grants", &["open_in_editor"]);
        hints.operations.insert("describe_object");
        let legacy = response(Discovery::Context, &[], vec![], None, hints, false).unwrap();
        assert_eq!(legacy["connections"], json!([]));
        assert_eq!(
            legacy["legacyDiscovery"],
            json!(["list_connections", "list_query_grants"])
        );
        assert_eq!(
            legacy["legacyOperations"],
            json!(["describe_object", "get_relationships", "open_in_editor"])
        );
        assert!(
            legacy["nextStep"]
                .as_str()
                .unwrap()
                .contains("exact object and selected columns")
        );
        let sql = json!({"grant":"existing","role":"reader","automaticRelease":false});
        let existing = response(
            Discovery::Context,
            &[],
            vec![sql.clone()],
            None,
            LegacyHints::default(),
            false,
        )
        .unwrap();
        assert_eq!(existing["connections"], json!([]));
        assert_eq!(existing["sqlGrants"], json!([sql]));
        assert_eq!(existing["status"], "ready");
        assert!(
            existing["nextStep"]
                .as_str()
                .unwrap()
                .contains("intended default database")
        );
    }

    #[test]
    fn catalog_scope_exposes_only_selected_namespaces_under_a_byte_budget() {
        assert_eq!(
            catalog_scope(None),
            json!({"policy":"allEligibleObjects","namespaces":null})
        );
        let selected = |namespace: String| McpAccessObject {
            namespace,
            name: "omitted-object-name".into(),
            kind: "table".into(),
        };
        let mut objects = (0..128)
            .map(|i| selected(format!("{i:03}-{}", "é".repeat(250))))
            .collect::<Vec<_>>();
        objects[127].namespace = objects[0].namespace.clone();
        let scope = catalog_scope(Some(&objects));
        assert_eq!(scope["policy"], "selectedObjects");
        assert_eq!(scope["selectedObjectCount"], 128);
        assert_eq!(scope["namespaceCount"], 127);
        assert_eq!(scope["namespacesTruncated"], true);
        let namespaces = scope["namespaces"].as_array().unwrap();
        assert!(!namespaces.is_empty());
        assert!(namespaces.iter().all(|value| {
            objects
                .iter()
                .any(|object| object.namespace == value.as_str().unwrap())
        }));
        assert!(scope["namespaces"].to_string().len() <= NAMESPACE_BYTES_PER_SHARE);
        assert!(!scope.to_string().contains("omitted-object-name"));
    }
}
