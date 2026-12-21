use super::commands::*;
use super::*;
use crate::{
    editor_commands::test_invoke,
    mcp_clients::McpClients,
    sqlite_file_ipc_tests::{Desktop, request},
    workbench::Workbench,
    workspaces::{Scoped, Workspaces},
};
use datastratum_core::{McpGrantBound, RestrictedReadCaps, SqliteFileIntent};
use datastratum_mcp_bridge::{Pairing, Peer, SqlTool};
use serde_json::Value;
use tauri::Manager;
use uuid::Uuid;

pub(super) fn pair(clients: &McpClients, index: u8) -> (String, String) {
    let peer = Peer {
        session: format!("{index:032x}"),
        label: format!("Assistant {index}"),
        bridge_key: format!("{index:064x}"),
        client_key: None,
    };
    let client = clients
        .access(|registry, now| {
            assert!(matches!(
                registry.opened(&clients.clock, now, &peer)?,
                Pairing::Unpaired
            ));
            let (id, code) = registry.test_code(&clients.clock, now, &peer.session);
            registry.confirm(&id, &code)?;
            Ok(id)
        })
        .unwrap();
    (client, peer.session)
}

fn options(capabilities: &[&str], objects: Option<Vec<McpAccessObject>>) -> McpAccessOptions {
    McpAccessOptions {
        permissions: None,
        capabilities: capabilities.iter().map(|name| (*name).to_owned()).collect(),
        objects,
        minutes: 15.into(),
        caps: RestrictedReadCaps::default(),
        automatic_release: false,
    }
}

#[test]
fn exact_sqlite_scope_requires_review_holds_rows_and_retires_linked_sql() {
    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("reviewed-fixture.sqlite");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY); INSERT INTO items VALUES(73);")
        .unwrap();
    let pick = desktop.capture(&path, SqliteFileIntent::Open);
    let opened = test_invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&pick, "read_only"),
    )
    .unwrap();
    let session = opened["receipt"]["sessionId"].as_str().unwrap().to_owned();
    desktop
        .app
        .manage(McpClients::new(desktop.private.path().to_owned()));
    let clients = desktop.app.state::<McpClients>();
    let workspace = desktop.app.state::<Workspaces>().sole().key();
    let workbench = || Scoped::<Workbench>::sole(&desktop.app);
    let app = || desktop.app.handle().clone();
    let (client, bridge) = pair(&clients, 1);
    let (other, other_bridge) = pair(&clients, 2);
    tauri::async_runtime::block_on(async {
        assert!(
            mcp_access_inspect(
                app(),
                workbench(),
                client.clone(),
                Uuid::new_v4().to_string(),
                session.clone()
            )
            .await
            .is_err()
        );
        let scope = mcp_access_inspect(
            app(),
            workbench(),
            client.clone(),
            workspace.to_string(),
            session.clone(),
        )
        .await
        .unwrap();
        assert_eq!(scope.database, "main");
        assert_eq!(scope.session_id, session);
        let mut persistent = options(&["sql"], None);
        persistent.minutes = McpGrantDuration::Bound(McpGrantBound::Persistent);
        assert!(
            mcp_access_review(
                app(),
                workbench(),
                client.clone(),
                scope.id.clone(),
                persistent,
                None,
            )
            .await
            .is_err()
        );
        assert!(
            scope
                .capabilities
                .iter()
                .any(|capability| capability == "sql")
        );
        assert!(
            mcp_access_objects(app(), workbench(), other.clone(), scope.id.clone(), None)
                .await
                .is_err()
        );
        let objects =
            mcp_access_objects(app(), workbench(), client.clone(), scope.id.clone(), None)
                .await
                .unwrap()
                .objects;
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0].name, "items");
        assert!(
            mcp_access_review(
                app(),
                workbench(),
                client.clone(),
                scope.id.clone(),
                options(&["sql"], Some(objects.clone())),
                None,
            )
            .await
            .is_err()
        );
        let mut stale = objects[0].clone();
        stale.kind = "view".into();
        assert!(
            mcp_access_review(
                app(),
                workbench(),
                client.clone(),
                scope.id.clone(),
                options(&["schema"], Some(vec![stale])),
                None,
            )
            .await
            .is_err()
        );

        let review = mcp_access_review(
            app(),
            workbench(),
            client.clone(),
            scope.id.clone(),
            options(&["schema", "sql"], None),
            None,
        )
        .await
        .unwrap();
        let sql_review = review.sql.as_ref().unwrap();
        assert_eq!(sql_review.identity.database, "main");
        assert!(sql_review.grantable);
        for review_id in [&review.id, &sql_review.id] {
            assert!(
                sql::commands::mcp_sql_grant(
                    app(),
                    client.clone(),
                    review_id.clone(),
                    15.into(),
                    RestrictedReadCaps::default(),
                    false,
                    true,
                    false
                )
                .await
                .is_err()
            );
        }
        assert!(
            mcp_access_grant(
                app(),
                workbench(),
                client.clone(),
                review.id.clone(),
                false,
                false
            )
            .await
            .is_err()
        );
        assert!(
            mcp_access_grant(
                app(),
                workbench(),
                other.clone(),
                review.id.clone(),
                true,
                false
            )
            .await
            .is_err()
        );
        let grant = mcp_access_grant(
            app(),
            workbench(),
            client.clone(),
            review.id.clone(),
            true,
            false,
        )
        .await
        .unwrap();
        assert!(
            mcp_access_grant(app(), workbench(), client.clone(), review.id, true, false)
                .await
                .is_err()
        );
        let sql_id = grant.sql_grant_id.unwrap();
        assert!(
            clients
                .access(|r, _| r.share(&other_bridge, &grant.id))
                .is_err()
        );
        assert_eq!(
            clients.access(|r, _| Ok(r.shares(&bridge).len())).unwrap(),
            1
        );
        assert!(
            sql::invoke(
                desktop.app.handle(),
                &other_bridge,
                SqlTool::Execute {
                    grant: sql_id.clone(),
                    sql: "SELECT id FROM items".into()
                }
            )
            .await
            .is_err()
        );

        let outcome = sql::invoke(
            desktop.app.handle(),
            &bridge,
            SqlTool::Execute {
                grant: sql_id.clone(),
                sql: "SELECT id FROM items".into(),
            },
        )
        .await
        .unwrap();
        let pending: Value = serde_json::from_str(&outcome).unwrap();
        assert_eq!(pending["status"], "pending_review");
        assert!(pending["rows"].is_null());
        let result = pending["result"].as_str().unwrap().to_owned();
        assert_eq!(
            clients.access(|r, _| Ok(r.sql_summary(&client).1)).unwrap(),
            1
        );
        let state = sql::commands::mcp_sql_release(app(), result.clone())
            .await
            .unwrap();
        assert!(
            state
                .results
                .iter()
                .any(|entry| entry.id == result && entry.status == "released")
        );
        let payload = sql::invoke(
            desktop.app.handle(),
            &bridge,
            SqlTool::Result {
                result: result.clone(),
            },
        )
        .await
        .unwrap();
        let released: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(released["status"], "released");
        assert_eq!(released["rowCount"], 1);
        assert!(released["rows"].to_string().contains("73"));
        sql::flushed(&clients, &bridge, &result).unwrap();

        let review_replacement = || {
            mcp_access_review(
                app(),
                workbench(),
                client.clone(),
                scope.id.clone(),
                options(&["schema"], None),
                Some(grant.id.clone()),
            )
        };
        let first = review_replacement().await.unwrap();
        assert!(
            mcp_access_grant(
                app(),
                workbench(),
                client.clone(),
                first.id.clone(),
                false,
                false
            )
            .await
            .is_err()
        );
        assert!(clients.access(|r, _| r.share(&bridge, &grant.id)).is_ok());
        let session_bound = McpGrantDuration::Bound(McpGrantBound::Session);
        clients
            .access(|r, now| {
                let changed = r.update_share_duration(
                    &client,
                    &bridge,
                    &grant.id,
                    session_bound,
                    &clients.clock,
                    now,
                )?;
                assert_eq!(changed.id, grant.id);
                assert!(changed.expires_at.is_none());
                assert_eq!(changed.sql_grant_id.as_deref(), Some(sql_id.as_str()));
                assert!(r.sql.grants[&sql_id].view.expires_at.is_none());
                assert_eq!(r.sql.grants[&sql_id].view.duration, session_bound);
                Ok(())
            })
            .unwrap();
        assert!(
            mcp_access_grant(app(), workbench(), client.clone(), first.id, true, false)
                .await
                .is_err()
        );
        assert!(clients.access(|r, _| r.share(&bridge, &grant.id)).is_ok());
        let review = review_replacement().await.unwrap();
        let replaced = mcp_access_grant(app(), workbench(), client.clone(), review.id, true, false)
            .await
            .unwrap();
        assert_ne!(replaced.id, grant.id);
        assert!(replaced.sql_grant_id.is_none());
        assert!(clients.access(|r, _| r.share(&bridge, &grant.id)).is_err());
        assert_eq!(
            clients.access(|r, _| Ok(r.shares(&bridge).len())).unwrap(),
            1
        );

        clients
            .access(|r, _| {
                r.close_workspace_access(workspace);
                Ok(())
            })
            .unwrap();
        assert!(
            clients
                .access(|r, _| r.share(&bridge, &replaced.id))
                .is_err()
        );
        assert!(
            clients
                .access(|r, _| Ok(r.sql_summary(&client).0))
                .unwrap()
                .is_empty()
        );
        assert!(
            sql::invoke(
                desktop.app.handle(),
                &bridge,
                SqlTool::Execute {
                    grant: sql_id,
                    sql: "SELECT id FROM items".into()
                }
            )
            .await
            .is_err()
        );
    });
}

/// A Revoke pressed just before a reload is carried out from the replaced page; a grant from
/// that page is still refused. Through `authorize`, as the WebView sends them.
#[test]
fn a_revoke_from_a_replaced_page_is_carried_out_and_a_grant_is_refused() {
    use crate::workbench_windows::{
        WorkbenchWindows, authorize,
        page::tests::{current, invoke_as, refused},
        page_loaded,
    };
    use crate::workspaces::MAIN_WINDOW;
    use serde_json::json;
    use tauri::{WebviewWindowBuilder, test::mock_builder};

    let private = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(crate::profiles::Profiles::new(private.path().to_owned()))
        .manage(crate::sqlserver::SqlServer::new(false))
        .manage(Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::MongoBrowser::new(None),
        ))
        .manage(WorkbenchWindows::default())
        .manage(McpClients::new(private.path().to_owned()))
        .manage(crate::assistant_trust::AssistantTrust::new(
            private.path().join("assistant"),
        ))
        .invoke_handler(authorize(tauri::generate_handler![
            crate::workbench_windows::page::workbench_page,
            crate::workbench::sqlite_files::sqlite_file_admit,
            crate::mcp_clients::mcp_access_grant,
            crate::mcp_clients::mcp_access_revoke,
            crate::mcp_clients::mcp_access_set_revoke,
            crate::assistant_trust::mcp_assistants_revoke_trust,
            crate::assistant_trust::mcp_assistants_end_session,
        ]))
        .build(crate::desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    page_loaded(app.handle(), MAIN_WINDOW);
    let old = current(&main);

    // The old page opens a disposable SQLite file, and an assistant is given access to it.
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("revoke.sqlite");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY);")
        .unwrap();
    let workspaces = app.state::<Workspaces>();
    let selection = tauri::async_runtime::block_on(workspaces.sole().capture_sqlite_file(
        path,
        private.path().to_owned(),
        SqliteFileIntent::Open,
    ))
    .unwrap()
    .selection_id;
    let opened = invoke_as(
        &main,
        Some(&old),
        "sqlite_file_admit",
        request(&selection, "read_only"),
    )
    .unwrap();
    let session = opened["receipt"]["sessionId"].as_str().unwrap().to_owned();
    let clients = app.state::<McpClients>();
    let workspace = workspaces.sole().key();
    let workbench = || Scoped::<Workbench>::sole(&app);
    let handle = || app.handle().clone();
    let (client, bridge) = pair(&clients, 7);
    let review = || {
        tauri::async_runtime::block_on(async {
            let scope = mcp_access_inspect(
                handle(),
                workbench(),
                client.clone(),
                workspace.to_string(),
                session.clone(),
            )
            .await
            .unwrap();
            mcp_access_review(
                handle(),
                workbench(),
                client.clone(),
                scope.id,
                options(&["schema"], None),
                None,
            )
            .await
            .unwrap()
        })
    };
    let first = review();
    let grant = tauri::async_runtime::block_on(mcp_access_grant(
        handle(),
        workbench(),
        client.clone(),
        first.id,
        true,
        false,
    ))
    .unwrap();
    // Before the revoke, the grant is found.
    assert!(clients.access(|r, _| r.share(&bridge, &grant.id)).is_ok());

    // The window loads a new page; the old page's revokes and a grant arrive after that.
    page_loaded(app.handle(), MAIN_WINDOW);
    let new = current(&main);
    invoke_as(
        &main,
        Some(&old),
        "mcp_access_revoke",
        json!({"clientId":client,"grantId":grant.id}),
    )
    .unwrap();
    assert!(clients.access(|r, _| r.share(&bridge, &grant.id)).is_err());
    // The other three reach their bodies: an unknown set is the command's own answer, and
    // with the assistant endpoint off there is no trust or session to end.
    let set = invoke_as(
        &main,
        Some(&old),
        "mcp_access_set_revoke",
        json!({"clientId":client,"setId":"no-such-set"}),
    );
    assert_ne!(set, Err(refused("mcp_access_set_revoke", MAIN_WINDOW)));
    assert!(set.is_err());
    assert_eq!(
        invoke_as(
            &main,
            Some(&old),
            "mcp_assistants_revoke_trust",
            json!({"id":"no-such-family"})
        ),
        Ok(Value::Null)
    );
    assert_eq!(
        invoke_as(
            &main,
            Some(&old),
            "mcp_assistants_end_session",
            json!({"id":"no-such-session"})
        ),
        Ok(Value::Bool(false))
    );
    // A grant from the old page is refused, though its review is valid; the same grant
    // from the current page is carried out (the negative control).
    let second = review();
    let args =
        json!({"clientId":client,"reviewId":second.id,"consent":true,"acknowledgeWrite":false});
    assert_eq!(
        invoke_as(&main, Some(&old), "mcp_access_grant", args.clone()),
        Err(refused("mcp_access_grant", MAIN_WINDOW))
    );
    let granted = invoke_as(&main, Some(&new), "mcp_access_grant", args).unwrap();
    let id = granted["id"].as_str().unwrap().to_owned();
    assert!(clients.access(|r, _| r.share(&bridge, &id)).is_ok());
}

/// Every assistant revoke on the stop list is carried out from a replaced page and answers
/// nothing a page could use; every error it gives there is a fixed text. Every grant,
/// pairing and state read from the replaced page is still refused.
#[test]
fn the_assistant_revokes_are_carried_out_from_a_replaced_page_and_answer_nothing() {
    use crate::workbench_windows::{
        WorkbenchWindows, authorize,
        page::tests::{current, invoke_as, refused},
        page_loaded,
    };
    use crate::workspaces::MAIN_WINDOW;
    use datastratum_core::{
        McpSqlReview, ProfileEnvironment, RestrictedEngine, RestrictedIdentity,
    };
    use serde_json::json;
    use tauri::{WebviewWindowBuilder, test::mock_builder};

    let private = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(crate::profiles::Profiles::new(private.path().to_owned()))
        .manage(crate::sqlserver::SqlServer::new(false))
        .manage(Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::MongoBrowser::new(None),
        ))
        .manage(WorkbenchWindows::default())
        .manage(McpClients::new(private.path().to_owned()))
        .manage(crate::assistant_trust::AssistantTrust::new(
            private.path().join("assistant"),
        ))
        .invoke_handler(authorize(tauri::generate_handler![
            crate::workbench_windows::page::workbench_page,
            // The twelve revokes on the stop list.
            crate::mcp_clients::mcp_access_forget,
            crate::mcp_clients::mcp_access_revoke,
            crate::mcp_clients::mcp_access_set_revoke,
            crate::assistant_trust::mcp_assistants_revoke_trust,
            crate::assistant_trust::mcp_assistants_end_session,
            crate::mcp_clients::mcp_clients_revoke,
            crate::mcp_clients::mcp_sql_revoke,
            crate::mcp_clients::catalog::mcp_catalog_revoke,
            crate::mcp_clients::mcp_change_revoke,
            crate::mcp_clients::mcp_comparison_revoke,
            crate::mcp_clients::mcp_query_revoke,
            crate::mcp_clients::mcp_row_revoke,
            // State reads.
            crate::mcp_clients::mcp_clients_state,
            crate::mcp_clients::mcp_sql_state,
            crate::mcp_clients::catalog::mcp_catalog_status,
            crate::assistant_trust::mcp_assistants_state,
            // Grants.
            crate::mcp_clients::mcp_access_grant,
            crate::mcp_clients::mcp_access_set_grant,
            crate::mcp_clients::mcp_clients_grant,
            crate::mcp_clients::mcp_sql_grant,
            crate::mcp_clients::catalog::mcp_catalog_grant,
            crate::mcp_clients::mcp_row_grant,
            crate::mcp_clients::mcp_query_grant,
            crate::mcp_clients::mcp_change_grant,
            crate::mcp_clients::mcp_comparison_grant,
            // Pairing: the start (a fresh code shown by the bridge), the code's
            // confirmation, a trusted login's approval, and turning the endpoint on.
            crate::mcp_clients::mcp_clients_review,
            crate::mcp_clients::mcp_clients_confirm,
            crate::assistant_trust::mcp_assistants_login_approve,
            crate::assistant_trust::mcp_assistants_endpoint_set,
        ]))
        .build(crate::desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    page_loaded(app.handle(), MAIN_WINDOW);
    let old = current(&main);
    let clients = app.state::<McpClients>();

    // A paired client to revoke, and a second one holding a real SQL grant.
    let (revoked, _) = pair(&clients, 21);
    let (holder, session) = pair(&clients, 22);
    let grant = clients
        .access(|r, now| {
            let review = r.insert_sql_review(
                McpSqlReview {
                    id: crate::mcp_clients::new_id(),
                    client_id: holder.clone(),
                    connection_id: Uuid::new_v4().to_string(),
                    connection_revision: 1,
                    connection_name: "orders".into(),
                    environment: ProfileEnvironment::Development,
                    identity: RestrictedIdentity {
                        engine: RestrictedEngine::Postgresql,
                        server_version: "16.16".into(),
                        database: "app".into(),
                        login: "ds_reader".into(),
                        role: "ds_reader".into(),
                        superuser: false,
                        can_write: false,
                        write_privileges: vec![],
                        assumable_roles: vec![],
                        signals_sessions: false,
                        reads_other_sessions: false,
                    },
                    warnings: vec![],
                    grantable: true,
                },
                session.clone(),
                Uuid::new_v4(),
                "authority".into(),
                RestrictedEngine::Postgresql,
            );
            r.grant_sql(
                &holder,
                &review.id,
                15.into(),
                RestrictedReadCaps::default(),
                false,
                false,
                &clients.clock,
                now,
            )
        })
        .unwrap();
    let client_status = |id: &str| {
        clients
            .access(|r, _| Ok(r.clients.get(id).map(|c| c.view.status.clone())))
            .unwrap()
    };
    let sql_status = |id: &str| {
        clients
            .access(|r, _| Ok(r.sql.grants.get(id).map(|g| g.view.status.clone())))
            .unwrap()
    };
    // Before: the client is paired and the SQL grant is active.
    assert_eq!(client_status(&revoked).as_deref(), Some("paired"));
    assert_eq!(sql_status(&grant).as_deref(), Some("active"));

    // The window loads a new page; the old page's requests arrive after that.
    page_loaded(app.handle(), MAIN_WINDOW);
    let new = current(&main);
    let from_old = |command: &str, args: Value| invoke_as(&main, Some(&old), command, args);

    // (a) Carried out, answering nothing: the client is revoked, the grant has ended.
    assert_eq!(
        from_old("mcp_clients_revoke", json!({"clientId":revoked})),
        Ok(Value::Null)
    );
    assert_eq!(client_status(&revoked).as_deref(), Some("revoked"));
    assert!(
        clients
            .access(|r, _| Ok(!r.sessions.values().any(|c| c == &revoked)))
            .unwrap()
    );
    assert_eq!(
        from_old("mcp_sql_revoke", json!({"grantId":grant})),
        Ok(Value::Null)
    );
    assert_eq!(sql_status(&grant).as_deref(), Some("revoked"));

    // (b) Every stop-listed revoke reaches its own body from the old page. With ids that
    // name nothing, each answers its own fixed text, with no id, name or count in it, or
    // nothing at all.
    let unknown = "00000000-0000-4000-8000-000000000000";
    let fixed = [
        (
            "mcp_access_forget",
            json!({"clientId":holder,"id":unknown}),
            Err(crate::mcp_clients::durable::REVIEW),
        ),
        (
            "mcp_access_revoke",
            json!({"clientId":holder,"grantId":unknown}),
            Err("The client or selected database changed. Review database access again."),
        ),
        (
            "mcp_access_set_revoke",
            json!({"clientId":holder,"setId":unknown}),
            Err("The client or selected database changed. Review database access again."),
        ),
        (
            "mcp_assistants_revoke_trust",
            json!({"id":unknown}),
            Ok(Value::Null),
        ),
        (
            "mcp_assistants_end_session",
            json!({"id":unknown}),
            Ok(Value::Bool(false)),
        ),
        (
            "mcp_clients_revoke",
            json!({"clientId":unknown}),
            Err(crate::mcp_clients::UNPAIRED),
        ),
        // An unknown SQL grant has nothing to end.
        (
            "mcp_sql_revoke",
            json!({"grantId":unknown}),
            Ok(Value::Null),
        ),
        (
            "mcp_catalog_revoke",
            json!({"clientId":holder,"grantId":unknown}),
            Err("The catalog review or its authority changed. Review this relationship again."),
        ),
        (
            "mcp_change_revoke",
            json!({"clientId":holder,"grantId":unknown}),
            Err("This proposal scope or paired session changed. Review a fresh scope."),
        ),
        (
            "mcp_comparison_revoke",
            json!({"clientId":holder,"grantId":unknown}),
            Err("Comparison access changed. Review the capture pair again."),
        ),
        (
            "mcp_query_revoke",
            json!({"clientId":holder,"grantId":unknown}),
            Err("The estimate, target or query grant changed. Review a fresh estimate."),
        ),
        (
            "mcp_row_revoke",
            json!({"clientId":holder,"grantId":unknown}),
            Err("The reviewed page, source or access changed. Review a fresh page."),
        ),
    ];
    for (command, args, expected) in fixed {
        assert!(
            crate::workbench_windows::page::STOPS.contains(&command),
            "{command}"
        );
        let answer = from_old(command, args);
        match (&answer, expected) {
            (Ok(answer), Ok(expected)) => assert_eq!(answer, &expected, "{command}"),
            (Err(Value::String(text)), Err(expected)) => {
                assert_eq!(text, expected, "{command}");
                assert!(
                    !text.contains(unknown)
                        && !text.contains(&holder)
                        && !text.chars().any(|c| c.is_ascii_digit()),
                    "{command}: {text}"
                );
            }
            _ => panic!("{command}: {answer:?}"),
        }
    }

    // (c) Every grant, pairing and state read from the old page is refused, whatever its
    // arguments: none reaches its body.
    let refused_from_old = [
        "mcp_clients_state",
        "mcp_sql_state",
        "mcp_catalog_status",
        "mcp_assistants_state",
        "mcp_access_grant",
        "mcp_access_set_grant",
        "mcp_clients_grant",
        "mcp_sql_grant",
        "mcp_catalog_grant",
        "mcp_row_grant",
        "mcp_query_grant",
        "mcp_change_grant",
        "mcp_comparison_grant",
        "mcp_clients_review",
        "mcp_clients_confirm",
        "mcp_assistants_login_approve",
        "mcp_assistants_endpoint_set",
    ];
    for command in refused_from_old {
        assert!(
            !crate::workbench_windows::page::STOPS.contains(&command),
            "{command}"
        );
        assert_eq!(
            from_old(command, json!({"clientId":holder})),
            Err(refused(command, MAIN_WINDOW)),
            "{command}"
        );
    }

    // (d) Negative control: from the current page the state reads are carried out, and the
    // pairing start reaches its own body.
    let from_new = |command: &str, args: Value| invoke_as(&main, Some(&new), command, args);
    for command in ["mcp_clients_state", "mcp_sql_state", "mcp_assistants_state"] {
        assert!(from_new(command, json!({})).is_ok(), "{command}");
    }
    assert!(from_new("mcp_catalog_status", json!({"clientId":holder})).is_ok());
    let review = from_new("mcp_clients_review", json!({"requestId":unknown}));
    assert!(review.is_err());
    assert_ne!(review, Err(refused("mcp_clients_review", MAIN_WINDOW)));

    // (e) Revoke remembered access, on real remembered approvals of a client with a saved
    // key. A reconnect restores what `restore_session` selects: the client's remembered
    // approvals that are not paused and not live.
    use crate::mcp_clients::durable::{Member, Registration, Target, restore_session};
    let keyed = |index: u8| Peer {
        session: format!("{index:032x}"),
        label: "Remembering assistant".into(),
        bridge_key: format!("{index:064x}"),
        client_key: Some(format!("{:064x}", 77)),
    };
    let (first_session, second_session) = (keyed(23).session, keyed(24).session);
    let (remembering, approvals) = clients
        .access(|r, now| {
            assert!(matches!(
                r.opened(&clients.clock, now, &keyed(23))?,
                Pairing::Unpaired
            ));
            let (client, code) = r.test_code(&clients.clock, now, &first_session);
            r.confirm(&client, &code)?;
            let key = r.verified_client_key(&client, &first_session)?;
            let mut approvals = Vec::new();
            for database in ["orders", "billing"] {
                let target = Target {
                    owner: MAIN_WINDOW.into(),
                    profile: Uuid::new_v4().to_string(),
                    revision: 1,
                    name: "local".into(),
                    database: database.into(),
                    engine: "postgresql".into(),
                    environment: "development".into(),
                    role: "reader".into(),
                    origin: [7; 32],
                };
                let id = crate::mcp_clients::new_id();
                let item = Registration {
                    members: vec![Member {
                        id: id.clone(),
                        target: target.clone(),
                        options: McpAccessOptions {
                            capabilities: vec!["metadata".into()],
                            minutes: datastratum_core::McpGrantDuration::Bound(
                                McpGrantBound::Persistent,
                            ),
                            permissions: None,
                            caps: RestrictedReadCaps::default(),
                            automatic_release: false,
                            objects: None,
                        },
                        operations: vec!["list_objects".into()],
                        sql: None,
                    }],
                    target,
                    id,
                    key: key.clone(),
                    client: client.clone(),
                    paused: false,
                    policy: None,
                };
                r.commit_remembered(None, Some(item.clone()), &[])?;
                approvals.push(r.remembered[&item.id].clone());
            }
            Ok((client, approvals))
        })
        .unwrap();
    let returning = |session: &str| {
        clients
            .access(|r, _| {
                let client = r.access_client(session).ok_or(UNPAIRED)?.to_owned();
                Ok(r.remembered
                    .values()
                    .filter(|item| {
                        item.client == client && !item.paused && !r.live_registration(item)
                    })
                    .map(|item| item.id.clone())
                    .collect::<HashSet<_>>())
            })
            .unwrap()
    };
    let stored = || {
        clients
            .access(|r, _| {
                Ok(r.store
                    .registrations()?
                    .into_iter()
                    .map(|item| item.id)
                    .collect::<HashSet<_>>())
            })
            .unwrap()
    };
    let ids: HashSet<_> = approvals.iter().map(|item| item.id.clone()).collect();
    // Control: before the forget, both would return at a reconnect.
    assert_eq!(returning(&first_session), ids);
    assert_eq!(stored(), ids);
    let (forgotten, failing) = (&approvals[0], &approvals[1]);
    clients
        .access(|r, _| r.check_restore(forgotten, &first_session))
        .unwrap();

    // Forgotten from the old page: it answers nothing and is gone from the registry and its
    // store, and its snapshot can no longer be restored.
    let forget = |item: &Registration| json!({"clientId":remembering,"id":item.id});
    assert_eq!(
        from_old("mcp_access_forget", forget(forgotten)),
        Ok(Value::Null)
    );
    let left: HashSet<_> = [failing.id.clone()].into();
    assert_eq!(returning(&first_session), left);
    assert_eq!(stored(), left);
    assert!(
        clients
            .access(|r, _| r.check_restore(forgotten, &first_session))
            .is_err()
    );

    // Control: while one approval is still remembered, a reconnect with the saved key
    // resumes without pairing and selects that one, and only that one, to return.
    let reconnect = |peer: Peer| {
        clients.access(|r, _| r.close(&first_session)).ok();
        clients
            .access(|r, now| r.opened(&clients.clock, now, &peer))
            .unwrap()
    };
    assert!(matches!(reconnect(keyed(24)), Pairing::Resumed));
    assert_eq!(returning(&second_session), left);

    // A forget whose store write fails answers the store's fixed text, and the approval
    // cannot be restored meanwhile. Once the store works again, the forget is completed.
    let db = rusqlite::Connection::open(private.path().join("external-mcp/grants.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER block_receipt BEFORE INSERT ON events
         BEGIN SELECT RAISE(ABORT, 'fixture audit unavailable'); END;",
    )
    .unwrap();
    assert_eq!(
        from_old("mcp_access_forget", forget(failing)),
        Err(Value::String(crate::mcp_clients::store::PRIVATE.into()))
    );
    assert!(
        clients
            .access(|r, _| r.check_restore(failing, &second_session))
            .is_err()
    );
    db.execute_batch("DROP TRIGGER block_receipt").unwrap();
    assert!(stored().is_empty());

    // The assistant disconnects and reconnects with its saved key. With nothing remembered
    // it is not resumed: it has to pair again, with a code the person confirms, and the
    // reconnect's restore selects nothing and grants nothing.
    clients.access(|r, _| r.close(&second_session)).unwrap();
    let third = keyed(25);
    let third_session = third.session.clone();
    assert!(matches!(reconnect(third), Pairing::Unpaired));
    assert!(
        clients
            .access(|r, _| Ok(r.access_client(&third_session).is_none()))
            .unwrap()
    );
    tauri::async_runtime::block_on(restore_session(app.handle(), &third_session));
    assert!(
        clients
            .access(|r, _| Ok(r.remembered.is_empty() && r.access.shares.is_empty()))
            .unwrap()
    );
}

/// Forget assistant revokes every conversation of the assistant that is not revoked yet, and
/// sends no forget of remembered access. That rests on facts pinned here through the
/// commands: `mcp_access_forget` refuses an approval while it is in use, while
/// `mcp_clients_revoke` removes the revoked client's remembered access whether or not an
/// approval is in use, and whether the conversation is connected or not. It also pins what a
/// failed revoke leaves: one that failed while saving has ended the conversation, and the
/// host finishes it at its next registry call; one that never started leaves the
/// conversation as it was, and nothing retries it.
#[test]
fn forget_refuses_an_approval_in_use_and_a_client_revoke_removes_its_remembered_access() {
    use crate::mcp_clients::durable::{Member, REVIEW, Registration, Target};
    use crate::mcp_clients::store::PRIVATE;
    use crate::mcp_clients::{mcp_access_forget, mcp_clients_revoke};
    use crate::workbench_windows::WindowOwner;

    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("remembered-fixture.sqlite");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY); INSERT INTO items VALUES(5);")
        .unwrap();
    let pick = desktop.capture(&path, SqliteFileIntent::Open);
    let opened = test_invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&pick, "read_only"),
    )
    .unwrap();
    let session = opened["receipt"]["sessionId"].as_str().unwrap().to_owned();
    desktop
        .app
        .manage(McpClients::new(desktop.private.path().to_owned()));
    let clients = desktop.app.state::<McpClients>();
    let workspace = desktop.app.state::<Workspaces>().sole().key();
    let workbench = || Scoped::<Workbench>::sole(&desktop.app);
    let app = || desktop.app.handle().clone();

    let keyed = |index: u8, key: u8| Peer {
        session: format!("{index:032x}"),
        label: "Remembering assistant".into(),
        bridge_key: format!("{index:064x}"),
        client_key: Some(format!("{key:064x}")),
    };
    let open = |peer: &Peer| clients.access(|r, now| r.opened(&clients.clock, now, peer));
    // An assistant with a saved key, paired with a code the person confirmed. It holds a
    // live reviewed grant issued through the commands, remembered under the grant's id as a
    // persistent grant on a saved server connection is. A SQLite session cannot hold
    // persistent access, so that record is written here.
    let remembering = |peer: &Peer| {
        let (client, key) = clients
            .access(|r, now| {
                assert!(matches!(
                    r.opened(&clients.clock, now, peer)?,
                    Pairing::Unpaired
                ));
                let (client, code) = r.test_code(&clients.clock, now, &peer.session);
                r.confirm(&client, &code)?;
                let key = r.verified_client_key(&client, &peer.session)?;
                Ok((client, key))
            })
            .unwrap();
        let grant = tauri::async_runtime::block_on(async {
            let scope = mcp_access_inspect(
                app(),
                workbench(),
                client.clone(),
                workspace.to_string(),
                session.clone(),
            )
            .await
            .unwrap();
            let review = mcp_access_review(
                app(),
                workbench(),
                client.clone(),
                scope.id,
                options(&["schema", "sql"], None),
                None,
            )
            .await
            .unwrap();
            mcp_access_grant(app(), workbench(), client.clone(), review.id, true, false)
                .await
                .unwrap()
        });
        clients
            .access(|r, _| {
                let target = Target {
                    owner: "main".into(),
                    profile: Uuid::new_v4().to_string(),
                    revision: 1,
                    name: "local".into(),
                    database: "orders".into(),
                    engine: "postgresql".into(),
                    environment: "development".into(),
                    role: "reader".into(),
                    origin: [7; 32],
                };
                let mut persistent = options(&["metadata"], None);
                persistent.minutes = McpGrantDuration::Bound(McpGrantBound::Persistent);
                let item = Registration {
                    members: vec![Member {
                        id: grant.id.clone(),
                        target: target.clone(),
                        options: persistent,
                        operations: vec!["list_objects".into()],
                        sql: None,
                    }],
                    target,
                    id: grant.id.clone(),
                    key,
                    client: client.clone(),
                    paused: false,
                    policy: None,
                };
                r.commit_remembered(None, Some(item), &[])
            })
            .unwrap();
        (client, grant.id)
    };
    // Whether the page lists the approval, and as in use; whether the client has remembered
    // access in the registry and in its store; and whether the grant is live.
    let state = |client: &str, id: &str| {
        clients.access(|r, _| {
            let views = r.persistent_views();
            Ok((
                views
                    .iter()
                    .find(|view| view.id == id)
                    .map(|view| view.active),
                r.remembered.values().any(|item| item.client == client),
                r.store
                    .registrations()?
                    .into_iter()
                    .any(|item| item.client == client),
                r.access.shares.contains_key(id),
            ))
        })
    };
    let status = |client: &str| {
        clients
            .access(|r, _| Ok(r.clients[client].view.status.clone()))
            .unwrap()
    };
    let forget = |client: &str, id: &str| {
        mcp_access_forget(
            desktop.app.state::<McpClients>(),
            WindowOwner::primary(),
            client.into(),
            id.into(),
        )
    };
    let revoke =
        |client: &str| mcp_clients_revoke(desktop.app.state::<McpClients>(), client.into());

    let (client, approval) = remembering(&keyed(31, 78));
    // Control: the approval is remembered, stored, and in use: the page lists it as active.
    assert_eq!(
        state(&client, &approval),
        Ok((Some(true), true, true, true))
    );

    // Forgetting it while it is in use is refused, and changes nothing.
    assert_eq!(
        forget(&client, &approval),
        Err("This approval is active. Revoke its current grant instead.".into())
    );
    assert_eq!(
        state(&client, &approval),
        Ok((Some(true), true, true, true))
    );

    // Revoking the client is carried out, ends the grant, and leaves no remembered access
    // for that client, in the registry or in its store.
    assert_eq!(revoke(&client), Ok(()));
    assert_eq!(state(&client, &approval), Ok((None, false, false, false)));
    assert_eq!(status(&client), "revoked");
    // So a forget sent after the revoke finds nothing to forget, and a reconnect with the
    // saved key is not resumed: it has to pair again, with a code the person confirms.
    assert_eq!(forget(&client, &approval), Err(REVIEW.into()));
    assert!(matches!(open(&keyed(32, 78)), Ok(Pairing::Unpaired)));

    // A revoke fails in one of two places, and the two leave different things.
    // (a) It fails while saving the end of the conversation: the sessions and grant have
    //     ended already, and the host finishes it at its next registry call.
    // (b) It never starts, because an earlier store write that every registry call retries
    //     first fails again: the conversation is left as it was, and nothing retries it.
    // Both are driven here with the audit insert blocked. The registry is read directly,
    // without the retries every registry call makes first, to see what each left.
    let peek = |client: &str, id: &str| {
        let mut inner = clients.inner.lock().unwrap();
        let r = inner.as_mut().unwrap();
        let c = &r.clients[client];
        (
            c.view.status.clone(),
            c.view.connected,
            r.sessions.values().any(|owner| owner == client),
            r.access.shares.contains_key(id),
            r.remembered.values().any(|item| item.client == client),
        )
    };
    let (blocked, held) = remembering(&keyed(33, 79));
    let (untouched, kept_live) = remembering(&keyed(38, 81));
    assert_eq!(state(&blocked, &held), Ok((Some(true), true, true, true)));
    assert_eq!(
        state(&untouched, &kept_live),
        Ok((Some(true), true, true, true))
    );
    let live_status = status(&untouched);
    let db = rusqlite::Connection::open(desktop.private.path().join("external-mcp/grants.sqlite"))
        .unwrap();
    db.execute_batch(
        "CREATE TRIGGER block_receipt BEFORE INSERT ON events
         BEGIN SELECT RAISE(ABORT, 'fixture audit unavailable'); END;",
    )
    .unwrap();
    // (a) The revoke answers the store's fixed text, after it has ended the session and the
    // grant. The remembered access is left until the host finishes the revoke.
    assert_eq!(revoke(&blocked), Err(PRIVATE.into()));
    assert_eq!(
        peek(&blocked, &held),
        ("retiring".into(), false, false, false, true)
    );
    // (b) The next revoke never starts: the host first retries finishing (a), which fails
    // again, so this conversation keeps its session, its grant and its remembered access.
    assert_eq!(revoke(&untouched), Err(PRIVATE.into()));
    assert_eq!(
        peek(&untouched, &kept_live),
        (live_status.clone(), true, true, true, true)
    );
    // While the store keeps failing, every registry call is refused: nothing is listed,
    // restored or resumed by a reconnect with the saved key.
    assert_eq!(state(&blocked, &held), Err(PRIVATE.into()));
    assert!(open(&keyed(34, 79)).is_err());
    // Once the store works again, the next registry call finishes (a): nothing of its access
    // is left, and a reconnect has to pair again. Nothing retried (b): it is still paired,
    // with its grant and remembered access, until it is revoked again.
    db.execute_batch("DROP TRIGGER block_receipt").unwrap();
    assert_eq!(state(&blocked, &held), Ok((None, false, false, false)));
    assert_eq!(status(&blocked), "revoked");
    assert!(matches!(open(&keyed(35, 79)), Ok(Pairing::Unpaired)));
    assert_eq!(
        state(&untouched, &kept_live),
        Ok((Some(true), true, true, true))
    );
    assert_eq!(status(&untouched), live_status);
    assert_eq!(revoke(&untouched), Ok(()));
    assert_eq!(
        state(&untouched, &kept_live),
        Ok((None, false, false, false))
    );
    assert_eq!(status(&untouched), "revoked");

    // A conversation that disconnected keeps its remembered access, no longer in use, for a
    // reconnect with its saved key. Revoking it is carried out as well, and nothing of it is
    // left: a reconnect has to pair again.
    let resting = keyed(36, 80);
    let (dormant, kept) = remembering(&resting);
    clients.access(|r, _| r.close(&resting.session)).unwrap();
    assert_eq!(status(&dormant), "disconnected");
    assert_eq!(state(&dormant, &kept), Ok((Some(false), true, true, false)));
    assert_eq!(revoke(&dormant), Ok(()));
    assert_eq!(state(&dormant, &kept), Ok((None, false, false, false)));
    assert_eq!(status(&dormant), "revoked");
    assert!(matches!(open(&keyed(37, 80)), Ok(Pairing::Unpaired)));
}
