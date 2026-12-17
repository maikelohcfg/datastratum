//! Reusable operator settings. No bridge identity or live authority is durable.
use super::{Clock, McpClients, Now, Registry, Result, access::Share, new_id, policy};
use crate::{workbench::ai_catalog::CatalogBinding, workspaces::Workspaces};
use datastratum_core::{
    McpAccessOptions, McpAccessProfile, McpPermission, McpProfileEntry, McpSetGrant, McpSetMode,
    McpSetOverride, McpSetSelection,
};
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use tauri::{AppHandle, Manager, Runtime, State};
use uuid::Uuid;

const CHANGED: &str = "The reviewed access changed. Choose active grants again before saving.";
const INVALID: &str = "The saved access preference is invalid.";
const MAX_PER_KIND: usize = 4;
const MAX_MEMBERS: usize = 256;
const MAX_OBJECTS: usize = 128;

struct ServerCheck {
    anchor: CatalogBinding,
    members: Vec<CatalogBinding>,
}

#[derive(Default)]
struct Snapshot {
    entries: Vec<McpProfileEntry>,
    singles: Vec<CatalogBinding>,
    servers: BTreeMap<String, ServerCheck>,
}

#[tauri::command]
pub(crate) async fn mcp_preferences_save<R: Runtime>(
    app: AppHandle<R>,
    client_id: String,
    name: String,
    grant_ids: Vec<String>,
    set_ids: Vec<String>,
) -> Result<McpAccessProfile> {
    let name = name.trim();
    validate_name(name)?;
    let name = name.to_owned();
    validate_selection_counts(grant_ids.len(), set_ids.len())?;
    let mut seen = HashSet::new();
    for id in grant_ids.iter().chain(&set_ids) {
        validate_id(id)?;
        if !seen.insert(id) {
            return Err("Select each grant or set only once.".into());
        }
    }
    validate_id(&client_id)?;
    let clients = app.state::<McpClients>();
    let workspaces = app.state::<Workspaces>();
    let (session, snapshot) = clients.access(|registry, now| {
        let session = registry.comparison_session(&client_id)?;
        let snapshot = capture(
            registry,
            &clients.clock,
            now,
            &client_id,
            &session,
            &grant_ids,
            &set_ids,
        )?;
        Ok((session, snapshot))
    })?;

    // Read the already open server catalogs. Saving preferences never calls a
    // profile credential resolver or opens a database for a later session.
    {
        let _permit = clients
            .readers
            .try_acquire()
            .map_err(|_| "Other metadata reads are in progress.")?;
        tokio::time::timeout(Duration::from_secs(45), snapshot.check(&workspaces))
            .await
            .map_err(|_| "The active database settings could not be verified in time.")??;
    }
    let bindings = snapshot.bindings();
    let remembered = serde_json::to_vec(&snapshot.entries).map_err(|_| INVALID)?;
    CatalogBinding::with_authorities(&workspaces, &bindings, || {
        clients.access(|registry, now| {
            if registry.comparison_session(&client_id)? != session {
                return Err(CHANGED.into());
            }
            let current = capture(
                registry,
                &clients.clock,
                now,
                &client_id,
                &session,
                &grant_ids,
                &set_ids,
            )?;
            if serde_json::to_vec(&current.entries).map_err(|_| INVALID)? != remembered {
                return Err(CHANGED.into());
            }
            let profile = McpAccessProfile {
                id: new_id(),
                name,
                entries: current.entries,
            };
            registry.store.save_preference(&profile)?;
            Ok(profile)
        })
    })
    .await
}

#[tauri::command]
pub(crate) fn mcp_preferences_list(
    clients: State<'_, McpClients>,
) -> Result<Vec<McpAccessProfile>> {
    clients.access(|registry, _| registry.store.list_preferences())
}

#[tauri::command]
pub(crate) fn mcp_preferences_remove(
    clients: State<'_, McpClients>,
    profile_id: String,
) -> Result<()> {
    clients.access(|registry, _| registry.store.remove_preference(&profile_id))
}

impl Snapshot {
    fn bindings(&self) -> Vec<&CatalogBinding> {
        self.singles
            .iter()
            .chain(
                self.servers
                    .values()
                    .flat_map(|server| std::iter::once(&server.anchor).chain(&server.members)),
            )
            .collect()
    }

    async fn check(&self, workspaces: &Workspaces) -> Result<()> {
        for binding in &self.singles {
            binding.check(workspaces).await?;
        }
        for server in self.servers.values() {
            let inventory = server.anchor.database_inventory(workspaces).await?;
            if server
                .members
                .iter()
                .any(|member| !inventory.same_member(member))
            {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }
}

fn capture(
    registry: &Registry,
    clock: &Clock,
    now: Now,
    client: &str,
    session: &str,
    grant_ids: &[String],
    set_ids: &[String],
) -> Result<Snapshot> {
    let mut snapshot = Snapshot::default();
    let mut seen = HashSet::new();
    for id in set_ids {
        let (set, anchor) = registry.preference_set(session, id, clock, now)?;
        let members = set
            .grant_ids
            .iter()
            .map(|id| live_share(registry, session, id, clock, now))
            .collect::<Result<Vec<_>>>()?;
        let entry = set_entry(&set, &anchor, &members)?;
        for member in &members {
            select_once(&mut seen, &member.binding)?;
        }
        snapshot.servers.insert(
            id.clone(),
            ServerCheck {
                anchor,
                members: members.into_iter().map(|share| share.binding).collect(),
            },
        );
        snapshot.entries.push(entry);
    }
    let current_sets = registry.access_sets(client);
    for id in grant_ids {
        let share = live_share(registry, session, id, clock, now)?;
        let binding = &share.binding;
        select_once(&mut seen, binding)?;
        let mut entry = target_entry(binding)?;
        entry.database = Some(binding.database.clone());
        entry.options = Some(base_options(&share));
        if let Some(parent) = current_sets.iter().find(|set| set.grant_ids.contains(id)) {
            if !snapshot.servers.contains_key(&parent.id) {
                let (_, anchor) = registry.preference_set(session, &parent.id, clock, now)?;
                snapshot.servers.insert(
                    parent.id.clone(),
                    ServerCheck {
                        anchor,
                        members: Vec::new(),
                    },
                );
            }
            snapshot
                .servers
                .get_mut(&parent.id)
                .ok_or(CHANGED)?
                .members
                .push(share.binding);
        } else {
            snapshot.singles.push(share.binding);
        }
        snapshot.entries.push(entry);
    }
    Ok(snapshot)
}

fn live_share(
    registry: &Registry,
    session: &str,
    id: &str,
    clock: &Clock,
    now: Now,
) -> Result<Share> {
    let share = registry.share(session, id)?;
    if share.remaining(clock, now) == 0 {
        return Err(CHANGED.into());
    }
    Ok(share)
}

fn select_once(seen: &mut HashSet<(String, String)>, binding: &CatalogBinding) -> Result<()> {
    if !seen.insert((binding.connection_id.clone(), binding.database.clone())) {
        return Err("Select a database directly or through its set only once.".into());
    }
    Ok(())
}

fn target_entry(binding: &CatalogBinding) -> Result<McpProfileEntry> {
    if binding.engine == "sqlite" {
        return Err(
            "SQLite access is tied to its open file. Share the file again after pairing.".into(),
        );
    }
    Ok(McpProfileEntry {
        connection_id: binding.connection_id.clone(),
        connection_revision: binding.revision,
        connection_name: binding.name.clone(),
        engine: binding.engine.clone(),
        environment: binding.environment.clone(),
        database: None,
        options: None,
        selection: None,
    })
}

fn set_entry(
    set: &McpSetGrant,
    anchor: &CatalogBinding,
    members: &[Share],
) -> Result<McpProfileEntry> {
    let mut entry = target_entry(anchor)?;
    let members = members
        .iter()
        .map(|member| (member.binding.database.clone(), base_options(member)))
        .collect();
    entry.selection = Some(saved_selection(
        set.mode,
        &set.defaults,
        !set.excluded.is_empty(),
        members,
    )?);
    Ok(entry)
}

fn saved_selection(
    mode: McpSetMode,
    defaults: &McpAccessOptions,
    has_exclusions: bool,
    mut members: Vec<(String, McpAccessOptions)>,
) -> Result<McpSetSelection> {
    members.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let (mode, defaults) = if !has_exclusions {
        (mode, defaults.clone())
    } else {
        // Automatic discovery must not turn a removed or narrowed database
        // back into a default member when the preference is reviewed again.
        let first = members
            .first()
            .ok_or("This set has no remaining databases to save.")?;
        (McpSetMode::Selected, first.1.clone())
    };
    let databases = if mode == McpSetMode::Selected {
        members.iter().map(|(name, _)| name.clone()).collect()
    } else {
        Vec::new()
    };
    let overrides = members
        .into_iter()
        .filter_map(|(database, options)| {
            (!same_options(&options, &defaults)).then_some(McpSetOverride { database, options })
        })
        .collect();
    Ok(McpSetSelection {
        mode,
        defaults,
        databases,
        overrides,
    })
}

fn base_options(share: &Share) -> McpAccessOptions {
    let mut options = share.view.options.clone();
    if share.view.sql_grant_id.is_none() {
        // SQL can expire or be withdrawn independently of catalog access.
        options
            .capabilities
            .retain(|capability| capability != "sql");
        options.automatic_release = false;
        if let Some(permissions) = &mut options.permissions {
            permissions.sql = McpPermission::Block;
            permissions.explain = McpPermission::Block;
        }
    }
    options
}

fn same_options(left: &McpAccessOptions, right: &McpAccessOptions) -> bool {
    left.capabilities == right.capabilities
        && left.permissions == right.permissions
        && left.objects == right.objects
        && left.minutes == right.minutes
        && left.caps == right.caps
        && left.automatic_release == right.automatic_release
}

fn validate_selection_counts(singles: usize, sets: usize) -> Result<()> {
    if singles == 0 && sets == 0 {
        return Err("Choose at least one active database grant or set to save.".into());
    }
    if singles > MAX_PER_KIND || sets > MAX_PER_KIND {
        return Err("Save at most four databases and four sets per preference. Split the selection into multiple preferences.".into());
    }
    Ok(())
}

fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 96
        || name.trim() != name
        || name.chars().any(char::is_control)
    {
        return Err(
            "Enter a preference name from 1 to 96 bytes with no control characters.".into(),
        );
    }
    Ok(())
}

pub(super) fn validate_id(id: &str) -> Result<()> {
    if id.len() != 36 || !Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id) {
        return Err(INVALID.into());
    }
    Ok(())
}

pub(super) fn validate_profile(profile: &McpAccessProfile) -> Result<()> {
    validate_id(&profile.id)?;
    validate_name(&profile.name)?;
    if profile.entries.len() > 2 * MAX_PER_KIND {
        return Err(INVALID.into());
    }
    let mut singles = 0;
    let mut sets = 0;
    for entry in &profile.entries {
        validate_id(&entry.connection_id)?;
        if !label(&entry.connection_name, 512)
            || !matches!(
                entry.engine.as_str(),
                "postgresql" | "mysql" | "mariadb" | "sqlserver" | "mongodb" | "redis" | "valkey"
            )
            || !matches!(
                entry.environment.as_str(),
                "development" | "staging" | "production"
            )
        {
            return Err(INVALID.into());
        }
        match (&entry.database, &entry.options, &entry.selection) {
            (Some(database), Some(options), None) if label(database, 512) => {
                singles += 1;
                validate_options(options)?;
            }
            (None, None, Some(selection)) => {
                sets += 1;
                validate_set(selection)?;
            }
            _ => return Err(INVALID.into()),
        }
    }
    validate_selection_counts(singles, sets)
}

fn label(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit && !value.contains('\0')
}

fn validate_set(selection: &McpSetSelection) -> Result<()> {
    validate_options(&selection.defaults)?;
    if selection.databases.len() > MAX_MEMBERS || selection.overrides.len() > MAX_MEMBERS {
        return Err(INVALID.into());
    }
    let exact = selection.mode == McpSetMode::Selected;
    if exact == selection.databases.is_empty() {
        return Err(INVALID.into());
    }
    let mut names = HashSet::new();
    if selection
        .databases
        .iter()
        .any(|name| !label(name, 512) || !names.insert(name))
    {
        return Err(INVALID.into());
    }
    let mut overridden = HashSet::new();
    for item in &selection.overrides {
        if !label(&item.database, 512)
            || !overridden.insert(&item.database)
            || (exact && !names.contains(&item.database))
            || item.options.minutes != selection.defaults.minutes
        {
            return Err(INVALID.into());
        }
        validate_options(&item.options)?;
    }
    if std::iter::once(&selection.defaults)
        .chain(selection.overrides.iter().map(|item| &item.options))
        .any(|options| options.objects.is_some())
    {
        return Err(INVALID.into());
    }
    Ok(())
}

fn validate_options(options: &McpAccessOptions) -> Result<()> {
    let mut names = HashSet::new();
    if options.capabilities.is_empty()
        || options.capabilities.len() > 5
        || options.capabilities.iter().any(|name| {
            !matches!(
                name.as_str(),
                "schema" | "sql" | "monitoring" | "navigate" | "propose"
            ) || !names.insert(name.as_str())
        })
        || !policy::consistent(options)
        || !options.minutes.valid()
        || (options.automatic_release && !names.contains("sql"))
    {
        return Err(INVALID.into());
    }
    options.caps.checked().map_err(|_| INVALID)?;
    if let Some(objects) = &options.objects {
        let mut seen = HashSet::new();
        if names.contains("sql")
            || names.contains("monitoring")
            || !(1..=MAX_OBJECTS).contains(&objects.len())
            || objects.iter().any(|object| {
                object.namespace.len() > 512
                    || object.namespace.contains('\0')
                    || !label(&object.name, 1024)
                    || !label(&object.kind, 64)
                    || !seen.insert(object)
            })
        {
            return Err(INVALID.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_clients::store::Store;
    use datastratum_core::{McpAccessObject, McpPermissions, RestrictedReadCaps};
    use serde_json::json;

    fn settings(sql: bool) -> McpAccessOptions {
        let blocked = McpPermission::Block;
        McpAccessOptions {
            capabilities: if sql {
                vec!["schema".into(), "sql".into()]
            } else {
                vec!["schema".into()]
            },
            permissions: Some(McpPermissions {
                schema: McpPermission::Ask,
                sql: if sql { McpPermission::Ask } else { blocked },
                explain: blocked,
                monitoring: blocked,
                navigate: blocked,
                propose: blocked,
            }),
            objects: None,
            minutes: 15.into(),
            caps: RestrictedReadCaps::default(),
            automatic_release: false,
        }
    }

    fn profile() -> McpAccessProfile {
        let mut single = settings(false);
        single.objects = Some(vec![McpAccessObject {
            namespace: "public".into(),
            name: "designs".into(),
            kind: "table".into(),
        }]);
        let exact = McpProfileEntry {
            connection_id: new_id(),
            connection_revision: 1,
            connection_name: "Design fixture".into(),
            engine: "postgresql".into(),
            environment: "development".into(),
            database: Some("workbench".into()),
            options: Some(single),
            selection: None,
        };
        let set = McpProfileEntry {
            connection_id: new_id(),
            connection_name: "Reports fixture".into(),
            database: None,
            options: None,
            selection: Some(McpSetSelection {
                mode: McpSetMode::Future,
                databases: Vec::new(),
                defaults: settings(true),
                overrides: vec![McpSetOverride {
                    database: "reports".into(),
                    options: settings(false),
                }],
            }),
            ..exact.clone()
        };
        McpAccessProfile {
            id: new_id(),
            name: "Design and reports".into(),
            entries: vec![exact, set],
        }
    }

    #[test]
    fn reusable_profiles_persist_without_creating_client_or_grant_authority() {
        let directory = tempfile::tempdir().unwrap();
        let saved = profile();
        {
            let mut store = Store::open(directory.path()).unwrap();
            store.save_preference(&saved).unwrap();
            assert!(store.load().unwrap().is_empty());
            let mut duplicate = saved.clone();
            duplicate.id = new_id();
            duplicate.name = saved.name.to_ascii_uppercase();
            assert!(store.save_preference(&duplicate).is_err());
        }
        let mut reopened = Registry::open(directory.path()).unwrap();
        assert!(reopened.clients.is_empty() && reopened.sessions.is_empty());
        let list = reopened.store.list_preferences().unwrap();
        let encoded = serde_json::to_value(&list).unwrap();
        assert_eq!(encoded, json!([saved]));
        let record = encoded.to_string();
        for field in [
            "clientId",
            "sessionId",
            "workspaceId",
            "grantId",
            "expiresAt",
            "password",
            "username",
            "credential",
        ] {
            assert!(!record.contains(&format!("\"{field}\"")));
        }
        reopened.store.remove_preference(&list[0].id).unwrap();
        assert!(reopened.store.list_preferences().unwrap().is_empty());
    }

    #[test]
    fn excluded_members_convert_to_exact_selection_with_live_options() {
        let selection = saved_selection(
            McpSetMode::Future,
            &settings(true),
            true,
            vec![
                ("visible".into(), settings(true)),
                ("kept_catalog".into(), settings(false)),
            ],
        )
        .unwrap();
        assert_eq!(selection.mode, McpSetMode::Selected);
        assert_eq!(selection.databases, ["kept_catalog", "visible"]);
        assert_eq!(
            selection.defaults.permissions.unwrap().sql,
            McpPermission::Block
        );
        assert_eq!(selection.overrides.len(), 1);
        assert_eq!(selection.overrides[0].database, "visible");
        assert_eq!(
            selection.overrides[0]
                .options
                .permissions
                .as_ref()
                .unwrap()
                .sql,
            McpPermission::Ask
        );
        assert!(saved_selection(McpSetMode::Future, &settings(true), true, Vec::new()).is_err());
    }

    #[test]
    fn invalid_or_excessive_preferences_never_enter_the_store() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(directory.path()).unwrap();
        let mut invalid = profile();
        invalid.entries[0].options.as_mut().unwrap().caps.max_rows = 0;
        assert!(store.save_preference(&invalid).is_err());
        let mut excessive = profile();
        excessive.entries = vec![excessive.entries[0].clone(); MAX_PER_KIND + 1];
        assert!(store.save_preference(&excessive).is_err());
        assert!(store.list_preferences().unwrap().is_empty());
    }
}
