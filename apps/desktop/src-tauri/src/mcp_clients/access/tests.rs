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
