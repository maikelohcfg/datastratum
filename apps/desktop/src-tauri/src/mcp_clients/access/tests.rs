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
            let Pairing::Code(code) = registry.opened(&clients.clock, now, &peer)? else {
                panic!("expected a pairing code");
            };
            let id = registry
                .pairs
                .values()
                .find(|pair| pair.session == peer.session)
                .unwrap()
                .view
                .id
                .clone();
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
