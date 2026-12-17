use super::{commands, *};
use datastratum_core::{McpSetOverride, RestrictedReadCaps};

fn scope() -> McpAccessScope {
    McpAccessScope {
        id: new_id(),
        client_id: new_id(),
        workspace_id: new_id(),
        session_id: new_id(),
        connection_name: "Fixture server".into(),
        connection_id: new_id(),
        connection_revision: 1,
        database: "anchor".into(),
        engine: "postgresql".into(),
        environment: "staging".into(),
        role: "reader".into(),
        capabilities: vec!["schema".into(), "sql".into(), "monitoring".into()],
        warnings: Vec::new(),
        production_enabled: false,
    }
}

fn selection(mode: McpSetMode) -> McpSetSelection {
    McpSetSelection {
        mode,
        databases: Vec::new(),
        defaults: McpAccessOptions {
            permissions: None,
            capabilities: vec!["schema".into()],
            objects: None,
            minutes: 15.into(),
            caps: RestrictedReadCaps::default(),
            automatic_release: false,
        },
        overrides: Vec::new(),
    }
}

fn selection_members(
    names: Vec<String>,
    scope: &McpAccessScope,
    selection: &McpSetSelection,
) -> Result<Vec<(String, McpAccessOptions)>> {
    commands::selection_members(
        names,
        |name| is_system_database(&scope.engine, name),
        scope,
        selection,
    )
}

#[test]
fn current_requires_complete_nonempty_membership_and_future_can_begin_empty() {
    let scope = scope();
    let current = selection(McpSetMode::Current);
    assert!(selection_members(Vec::new(), &scope, &current).is_err());
    let names = (0..=MAX_SHARES)
        .map(|i| format!("database_{i:03}"))
        .collect();
    assert!(selection_members(names, &scope, &current).is_err());

    let mut future = selection(McpSetMode::Future);
    assert!(
        selection_members(Vec::new(), &scope, &future)
            .unwrap()
            .is_empty()
    );
    future.defaults.capabilities.push("sql".into());
    assert!(selection_members(Vec::new(), &scope, &future).is_err());
    future.defaults.automatic_release = true;
    assert!(selection_members(vec!["anchor".into()], &scope, &future).is_ok());
}

#[test]
fn explicit_membership_is_exact_and_overrides_are_per_member() {
    let scope = scope();
    let inventory = vec!["ClientA".into(), "client_b".into(), "template1".into()];
    let mut chosen = selection(McpSetMode::Selected);
    chosen.databases = vec!["client_b".into(), "ClientA".into(), "template1".into()];
    let mut override_options = chosen.defaults.clone();
    override_options.capabilities = vec!["monitoring".into()];
    chosen.overrides = vec![McpSetOverride {
        database: "ClientA".into(),
        options: override_options,
    }];
    let selected = selection_members(inventory.clone(), &scope, &chosen).unwrap();
    assert_eq!(selected[0].0, "ClientA");
    assert_eq!(selected[0].1.capabilities, ["monitoring"]);
    assert_eq!(selected[1].1.capabilities, ["schema"]);
    assert_eq!(selected[2].0, "template1");
    let all_current =
        selection_members(inventory.clone(), &scope, &selection(McpSetMode::Current)).unwrap();
    assert!(all_current.iter().all(|(name, _)| name != "template1"));

    chosen.overrides[0].options.minutes = 60.into();
    assert!(selection_members(inventory.clone(), &scope, &chosen).is_err());
    chosen.overrides.clear();
    chosen.databases.push("clienta".into());
    assert!(selection_members(inventory.clone(), &scope, &chosen).is_err());
    chosen.databases.pop();
    chosen.databases.push("ClientA".into());
    assert!(selection_members(inventory, &scope, &chosen).is_err());
}

#[test]
fn bulk_modes_skip_native_system_flags_while_explicit_selection_can_include_them() {
    let scope = scope();
    let names = vec!["ordinary".into(), "user_template".into()];
    let is_system = |name: &str| name == "user_template";
    for mode in [McpSetMode::Current, McpSetMode::Future] {
        let members =
            commands::selection_members(names.clone(), is_system, &scope, &selection(mode))
                .unwrap();
        assert_eq!(
            members
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["ordinary"]
        );
    }
    let mut chosen = selection(McpSetMode::Selected);
    chosen.databases = vec!["user_template".into()];
    let members = commands::selection_members(names, is_system, &scope, &chosen).unwrap();
    assert_eq!(members[0].0, "user_template");
}

#[test]
fn retiring_members_keeps_only_future_policies_and_preserves_exclusions() {
    use crate::{
        editor_commands::test_invoke,
        mcp_clients::McpClients,
        sqlite_file_ipc_tests::{Desktop, request},
        workbench::ai_catalog::bind,
        workspaces::Workspaces,
    };
    use datastratum_core::SqliteFileIntent;
    use tauri::Manager;

    // Exercise the registry with a real database-scoped binding. SQLite opens
    // a disposable file, so this test does not require an installed server.
    let desktop = Desktop::new();
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("policy.sqlite");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE fixture(id INTEGER)")
        .unwrap();
    let file = desktop.capture(&path, SqliteFileIntent::Open);
    let opened = test_invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&file, "read_only"),
    )
    .unwrap();
    let session = opened["receipt"]["sessionId"].as_str().unwrap();
    desktop
        .app
        .manage(McpClients::new(desktop.private.path().to_owned()));
    let clients = desktop.app.state::<McpClients>();
    let workspaces = desktop.app.state::<Workspaces>();
    let workspace = workspaces.sole();
    let (client, bridge) = super::super::tests::pair(&clients, 4);
    let (peer, peer_bridge) = super::super::tests::pair(&clients, 5);
    let (binding, sql) = tauri::async_runtime::block_on(async {
        let binding = bind(&workspaces, workspace.owner(), workspace.key(), session)
            .await
            .unwrap();
        let sql = sql::inspect_scope(
            desktop.app.handle(),
            binding.clone(),
            &client,
            bridge.clone(),
        )
        .await
        .unwrap();
        (binding, sql)
    });
    clients
        .access(|r, now| {
            let view = super::super::commands::describe_scope(r, &binding, &client)?;
            let mut options = selection(McpSetMode::Future).defaults;
            options.capabilities.push("sql".into());
            let deadline = clients.clock.deadline(now, Duration::from_secs(900));
            let scope = Scope {
                view: view.clone(),
                binding: binding.clone(),
                bridge: bridge.clone(),
                opened: Instant::now(),
            };
            let member = Review {
                view: McpAccessReview {
                    id: new_id(),
                    scope: view.clone(),
                    operations: operations(&binding, &options),
                    options: options.clone(),
                    sql: Some(sql.view.clone()),
                    warnings: Vec::new(),
                },
                scope,
                sql: Some(sql),
                replacing: None,
                opened: Instant::now(),
            };
            for (mode, revoke_sql) in [
                (McpSetMode::Selected, false),
                (McpSetMode::Current, false),
                (McpSetMode::Future, false),
                (McpSetMode::Future, true),
            ] {
                let mut set = SetGrant {
                    view: McpSetGrant {
                        id: new_id(),
                        server: view.clone(),
                        mode,
                        defaults: options.clone(),
                        expires_at: deadline.grant_expiry()?,
                        grant_ids: Vec::new(),
                        excluded: Vec::new(),
                        notice: None,
                    },
                    anchor: binding.clone(),
                    bridge: bridge.clone(),
                    deadline: deadline.clone(),
                    refreshing: Arc::new(AtomicBool::new(false)),
                    sql_login: None,
                    future_sql_disabled: false,
                    system_databases: HashSet::new(),
                    revision: Arc::new(()),
                };
                let pending = r.prepare_members(&set, std::slice::from_ref(&member), false)?;
                let sql_id = pending[0].sql.as_ref().unwrap().view.id.clone();
                r.record_members(&set, &pending, "Reviewed database policy issued")?;
                r.publish_members(&mut set, pending);
                let id = set.view.id.clone();
                let share_id = set.view.grant_ids[0].clone();
                assert_eq!(set.covers_future("main"), mode == McpSetMode::Future);
                r.access.sets.grants.insert(id.clone(), set);
                assert!(r.set_grant(&peer_bridge, &id).is_err());
                assert!(r.access_sets(&peer).is_empty());
                assert!(
                    r.check_share_overlap(&bridge, &binding, "main", None)
                        .is_err()
                );
                assert_eq!(r.sql_summary(&client).0.len(), 1);
                assert_eq!(r.future_hint(&bridge), None);

                let replacement = r.set_replacement(&bridge, &binding, &id)?;
                let obsolete = r.set_obsolete(&bridge, &binding, Some(&replacement))?;
                assert!(obsolete.shares.contains(&share_id));
                assert!(obsolete.sql.contains(&sql_id));
                r.check_database_overlap(&bridge, &binding, "main", &obsolete, None)?;
                assert!(
                    r.set_obsolete(&peer_bridge, &binding, Some(&replacement))
                        .is_err()
                );
                let previous = r.set_grant(&bridge, &id)?;
                let session = McpGrantDuration::Bound(datastratum_core::McpGrantBound::Session);
                let changed = r.update_set_duration(&previous, session, &clients.clock, now)?;
                assert_eq!(changed.id, id);
                assert_eq!(
                    changed.grant_ids.as_slice(),
                    std::slice::from_ref(&share_id)
                );
                assert!(changed.expires_at.is_none());
                assert_eq!(r.share(&bridge, &share_id)?.view.options.minutes, session);
                assert_eq!(r.sql.grants[&sql_id].view.duration, session);
                assert!(
                    r.set_obsolete(&bridge, &binding, Some(&replacement))
                        .is_err()
                );

                let private_notice = "Private server diagnostic for fixture database";
                r.access.sets.grants.get_mut(&id).unwrap().view.notice =
                    Some(private_notice.into());
                assert_eq!(
                    r.future_hint(&bridge),
                    (mode == McpSetMode::Future).then_some(DISCOVERY_INCOMPLETE)
                );
                assert_eq!(r.future_hint(&peer_bridge), None);
                assert_eq!(r.future_hint("unpaired"), None);
                r.access.sets.grants.get_mut(&id).unwrap().view.notice = None;

                if revoke_sql {
                    r.end_sql_grant(&sql_id, "revoked", "SQL query grant revoked")?;
                    let metadata = r.share(&bridge, &share_id)?;
                    assert!(metadata.view.sql_grant_id.is_none());
                    assert_eq!(metadata.view.options.capabilities, ["schema"]);
                    assert!(!r.set_grant(&bridge, &id)?.covers_future("main"));
                }
                r.end_access(
                    &share_id,
                    "stale",
                    "Database policy member is no longer eligible",
                )?;
                assert!(r.share(&bridge, &share_id).is_err());
                assert!(r.sql_summary(&client).0.is_empty());
                if mode == McpSetMode::Future {
                    let saved = r.set_grant(&bridge, &id)?;
                    assert_eq!(saved.view.excluded, ["main"]);
                    assert!(!saved.covers_future("main"));
                    assert!(saved.view.grant_ids.is_empty());
                    assert_eq!(r.future_hint(&bridge), Some(DISCOVER_LATER));
                    r.access.sets.grants.get_mut(&id).unwrap().view.notice =
                        Some(private_notice.into());
                    assert_eq!(r.future_hint(&bridge), Some(DISCOVERY_INCOMPLETE));
                    assert_eq!(r.future_hint(&peer_bridge), None);
                } else {
                    assert!(r.set_grant(&bridge, &id).is_err());
                    assert!(r.access_sets(&client).is_empty());
                    assert!(!r.access.current(&bridge));
                    assert!(
                        r.check_share_overlap(&bridge, &binding, "main", None)
                            .is_ok()
                    );
                    assert!(r.store.activity()?.iter().any(|event| {
                        event.contains("Database policy ended with its last member")
                    }));
                }

                r.close_workspace_access(workspace.key());
                assert!(r.access_sets(&client).is_empty());
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn databases_that_join_later_start_with_result_review() {
    let mut future = selection(McpSetMode::Future);
    future.defaults.capabilities.push("sql".into());
    future.defaults.automatic_release = true;
    let joined = commands::future_member_options(&future.defaults);
    assert!(!joined.automatic_release);
    assert_eq!(
        serde_json::to_value(McpAccessOptions {
            automatic_release: true,
            ..joined
        })
        .unwrap(),
        serde_json::to_value(&future.defaults).unwrap(),
        "Only the release mode differs from the reviewed defaults"
    );
}
