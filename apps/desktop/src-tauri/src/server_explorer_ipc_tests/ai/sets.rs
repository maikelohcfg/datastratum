//! Through the desktop IPC and the actual paired transport, with no database
//! panes opened. The Python fixture owner alone can change server membership.
use super::*;
use std::{collections::BTreeMap, path::PathBuf};

fn databases(client: &mut Client) -> BTreeMap<String, String> {
    let mut output = BTreeMap::new();
    let mut after = None;
    loop {
        let page = payload(block_on(client.assistant(AssistantTool::ListDatabases {
            connection: None,
            after,
            limit: Some(25),
        })));
        let rows = page["databases"].as_array().unwrap();
        assert!(rows.len() <= 25);
        for row in rows {
            let name = row["database"].as_str().unwrap();
            let id = row["connection"].as_str().unwrap();
            assert!(output.insert(name.into(), id.into()).is_none());
        }
        after = page["nextAfter"].as_str().map(str::to_owned);
        if after.is_none() {
            break;
        }
        assert_eq!(page["truncated"], true);
        assert!(!rows.is_empty());
        assert!(output.len() <= 256);
    }
    output
}

fn add_fixture_database() {
    let directory = PathBuf::from(env::var_os("DS_EXPLORER_AI_SIGNAL").unwrap());
    fs::write(directory.join("request"), []).unwrap();
    let start = Instant::now();
    while !directory.join("complete").is_file() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "Fixture did not add its database"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn confirm(client: &str, workspace: &str, review: &Value) -> Value {
    json!({
        "clientId":client,"workspaceId":workspace,"reviewId":review["id"],
        "consent":true,"acknowledgeWrite":true,"acknowledgeFuture":false
    })
}

fn check_sql(explorer: &Explorer, client: &mut Client, grant: &str) {
    let sql = payload(block_on(client.sql(SqlTool::DiscoverPage {
        after: None,
        limit: Some(1),
    })));
    assert_eq!(sql["grants"][0]["grant"], grant);
    let held = payload(block_on(client.sql(SqlTool::Execute {
        grant: grant.to_owned(),
        sql: "SELECT marker FROM activity".into(),
    })));
    assert!(held.get("rows").is_none());
    let result = held["result"].as_str().unwrap().to_owned();
    explorer
        .ipc(
            &explorer.root,
            "mcp_sql_release",
            json!({"resultId":result}),
        )
        .unwrap();
    let response = payload(block_on(client.sql(SqlTool::Result {
        result: result.clone(),
    })));
    assert_eq!(response["database"], "explorer_beta");
    assert!(response["rows"].to_string().contains("beta"));
    block_on(client.confirm_stdout(FlushReceipt::Sql(result))).unwrap();
}

/// A consent receipt must authorize only the intended native destination,
/// including when a matching sibling is already open.
fn check_handoff(
    explorer: &Explorer,
    client: &mut Client,
    server: &Value,
    handles: &BTreeMap<String, String>,
    sibling: &str,
    revoke: impl FnOnce(),
) {
    let approve = |client: &mut Client, database: &str| {
        let receipt = payload(block_on(client.assistant(AssistantTool::OpenDiagram {
            connection: handles[database].clone(),
            object: None,
        })));
        let id = &receipt["requestId"];
        let review = explorer
            .ipc(
                &explorer.root,
                "mcp_request_review",
                json!({"requestId":id}),
            )
            .unwrap();
        assert_eq!(review["scope"]["database"], database);
        explorer
            .ipc(
                &explorer.root,
                "mcp_request_decide",
                json!({"requestId":id,"digest":review["digest"],"accept":true}),
            )
            .unwrap()
    };
    let deliver = |approved: &Value, workspace: &str, target: &Value| {
        explorer.ipc(
            workspace,
            "mcp_request_handoff",
            json!({
                "requestId": approved["request"]["id"], "digest": approved["digest"],
                "workspaceId":workspace, "sessionId":target["sessionId"]
            }),
        )
    };
    if let Some(root) = server["database"]
        .as_str()
        .filter(|db| handles.contains_key(*db))
    {
        let approved = approve(client, root);
        deliver(&approved, &explorer.root, server).expect("reviewed root database");
    }
    let approved = approve(client, sibling);
    assert!(deliver(&approved, &explorer.root, server).is_err());
    let opened = explorer.open_database(server, sibling).unwrap();
    let key = opened["workspaceKey"].as_str().unwrap();
    let target = &opened["context"]["target"];
    let approved = approve(client, sibling);
    deliver(&approved, key, target).expect("reviewed sibling database");
    assert!(deliver(&approved, key, target).is_err(), "one use only");
    let mut wrong = approve(client, sibling);
    wrong["digest"] = json!("0".repeat(64));
    assert!(deliver(&wrong, key, target).is_err());
    let approved = approve(client, sibling);
    revoke();
    assert!(
        deliver(&approved, key, target).is_err(),
        "revoked during open"
    );
}

#[test]
#[ignore = "Run scripts/check-server-explorer.py --ai-sets with disposable fixtures"]
fn paired_database_sets() {
    let engine = env::var("DS_EXPLORER_AI").unwrap();
    let keys = matches!(engine.as_str(), "redis" | "valkey");
    let sql = matches!(engine.as_str(), "postgresql" | "mysql" | "mariadb");
    let (first, second) = if keys {
        ("0", "3")
    } else {
        ("explorer_alpha", "explorer_beta")
    };
    let e = Explorer::new();
    let server = fixture(&e, &engine);
    let root = &e.root;
    let host = mcp::start_mcp_host(e.app.handle().clone());
    let (mut client, id) = pair(&e);
    let (mut dynamic, other) = pair(&e);
    let ipc = |cmd: &str, args: Value| {
        e.ipc(root, cmd, args)
            .unwrap_or_else(|error| panic!("{cmd} failed: {error}"))
    };
    let inspect = |client: &str| {
        ipc(
            "mcp_access_set_inspect",
            json!({
                "clientId":client,"workspaceId":root,"sessionId":server["sessionId"]
            }),
        )
    };
    let revoke = |client: &str, set: &Value| {
        ipc(
            "mcp_access_set_revoke",
            json!({"clientId":client,"setId":set["id"]}),
        )
    };
    let save_selection = |client: &str, set: &Value, name: &str| {
        let saved = ipc(
            "mcp_preferences_save",
            json!({"clientId":client,"name":name,"grantIds":[],"setIds":[set["id"]]}),
        );
        assert_eq!(saved["entries"].as_array().unwrap().len(), 1);
        assert!(!saved.to_string().contains(set["id"].as_str().unwrap()));
        assert!(!saved.to_string().contains(client));
        assert_eq!(ipc("mcp_preferences_list", json!({})), json!([saved]));
        ipc("mcp_preferences_remove", json!({"profileId":saved["id"]}));
        saved["entries"][0]["selection"].clone()
    };
    let scope = inspect(&id);
    let inventory = scope["databases"].as_array().unwrap();
    let names: Vec<_> = inventory
        .iter()
        .filter(|item| item["system"] == false)
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&first) && names.contains(&second));
    if keys {
        assert_eq!(names.len(), if engine == "redis" { 256 } else { 16 });
    } else if engine == "postgresql" {
        assert!(
            inventory
                .iter()
                .any(|item| item["name"] == "explorer_custom_template" && item["system"] == true)
        );
        assert_eq!(names, [first, second, "explorer_replaced"]);
    } else {
        assert_eq!(names, [first, second]);
    }
    assert_eq!(scope["remaining"], 256);
    assert!(databases(&mut client).is_empty());
    let review = |client: &str, scope: &Value, mode: &str| {
        json!({
            "clientId":client,"workspaceId":root,"scopeId":scope["server"]["id"],
            "selection":{"mode":mode,"databases":[], "defaults":options(&["schema"],Value::Null),"overrides":[]}
        })
    };
    let mut choose = review(&id, &scope, "selected");
    choose["selection"]["databases"] = json!([second, first]);
    let capabilities: &[&str] = if sql {
        &["schema", "sql"]
    } else {
        &["schema", "navigate"]
    };
    choose["selection"]["overrides"] =
        json!([{"database":second,"options":options(capabilities,Value::Null)}]);
    let mut invalid = choose.clone();
    invalid["selection"]["databases"] = json!([second, second]);
    assert!(e.ipc(root, "mcp_access_set_review", invalid).is_err());
    let selected = ipc("mcp_access_set_review", choose.clone());
    let mut consent = confirm(&id, root, &selected);
    consent["consent"] = json!(false);
    assert!(
        e.ipc(root, "mcp_access_set_grant", consent.clone())
            .is_err()
    );
    consent["consent"] = json!(true);
    consent["clientId"] = json!(other);
    assert!(
        e.ipc(root, "mcp_access_set_grant", consent.clone())
            .is_err()
    );
    consent["clientId"] = json!(id);
    assert!(databases(&mut client).is_empty());
    let group = ipc("mcp_access_set_grant", consent.clone());
    assert!(e.ipc(root, "mcp_access_set_grant", consent).is_err());
    assert!(e.ipc(root, "mcp_access_set_review", choose).is_err());
    let handles = databases(&mut client);
    assert_eq!(handles.len(), 2);
    assert!(databases(&mut dynamic).is_empty());
    let capabilities = CatalogTool::Capabilities {
        connection: handles[second].clone(),
    };
    assert!(
        block_on(dynamic.catalog(capabilities.clone()))
            .unwrap()
            .is_err()
    );
    let exact = payload(block_on(client.catalog(capabilities)));
    assert_eq!(exact["database"], second);
    assert_eq!(exact["connection"], handles[second]);
    assert_eq!(
        exact["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|op| op == "compare_schemas"),
        sql
    );
    let list = CatalogTool::Objects {
        connection: handles[second].clone(),
    };
    assert!(block_on(dynamic.catalog(list.clone())).unwrap().is_err());
    let catalog = payload(block_on(client.catalog(list.clone())));
    assert!(!catalog.to_string().contains("alpha_only"));
    assert!(
        catalog
            .to_string()
            .contains(if keys { "keyspace" } else { "activity" })
    );
    let ctx = context(&mut client);
    let member = |db: &str| {
        ctx["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["database"] == db)
            .unwrap()
    };
    assert_eq!(member(first)["sqlGrant"], Value::Null);
    assert_eq!(member(second)["expiresAt"], group["expiresAt"]);
    let sql_id = member(second)["sqlGrant"].as_str();
    if sql {
        if matches!(engine.as_str(), "mysql" | "mariadb") {
            assert!(selected["members"].to_string().contains("SQL default"));
        }
        check_sql(&e, &mut client, sql_id.unwrap());
    }
    let untimed = ipc(
        "mcp_access_set_duration",
        json!({"clientId":id,"setId":group["id"],"minutes":"session"}),
    );
    assert_eq!(untimed["id"], group["id"]);
    assert_eq!(untimed["grantIds"], group["grantIds"]);
    assert_eq!(untimed["expiresAt"], Value::Null);
    assert_eq!(untimed["defaults"]["minutes"], "session");
    let current = context(&mut client);
    assert!(
        current["connections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|member| {
                member["expiresAt"].is_null()
                    && handles.contains_key(member["database"].as_str().unwrap())
            })
    );
    if let Some(grant) = sql_id {
        let discoveries = payload(block_on(client.sql(SqlTool::Discover)));
        assert_eq!(discoveries["grants"][0]["grant"], grant);
        assert_eq!(discoveries["grants"][0]["expiresAt"], Value::Null);
    }
    let start = payload(block_on(client.assistant(
        AssistantTool::GetSessionContext {
            after: None,
            limit: Some(1),
        },
    )));
    assert_eq!(start["connections"].as_array().unwrap().len(), 1);
    assert!(start["nextAfter"].is_string());
    let replacement_scope = ipc(
        "mcp_access_set_inspect",
        json!({
            "clientId":id,"workspaceId":root,"sessionId":server["sessionId"],
            "replaceSetId":group["id"]
        }),
    );
    assert_eq!(replacement_scope["remaining"], 256);
    assert!(
        replacement_scope["databases"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| { row["name"] != first && row["name"] != second || row["shared"] == false })
    );
    let mut selected_replacement = review(&id, &replacement_scope, "selected");
    selected_replacement["replaceSetId"] = group["id"].clone();
    selected_replacement["selection"]["databases"] = json!([first]);
    let replacement_review = ipc("mcp_access_set_review", selected_replacement);
    let mut replacement_consent = confirm(&id, root, &replacement_review);
    replacement_consent["consent"] = json!(false);
    assert!(
        e.ipc(root, "mcp_access_set_grant", replacement_consent.clone())
            .is_err()
    );
    assert_eq!(databases(&mut client), handles);
    replacement_consent["consent"] = json!(true);
    let replaced = ipc("mcp_access_set_grant", replacement_consent);
    assert_ne!(replaced["id"], group["id"]);
    let remaining = databases(&mut client);
    assert_eq!(remaining.len(), 1);
    assert!(remaining.contains_key(first));
    assert!(block_on(client.catalog(list)).unwrap().is_err());
    assert_eq!(
        block_on(client.assistant(AssistantTool::GetSessionContext {
            after: Some(start["nextAfter"].as_str().unwrap().to_owned()),
            limit: Some(1)
        }))
        .unwrap()
        .unwrap_err(),
        "scope_changed"
    );
    if let Some(grant) = sql_id {
        assert!(
            block_on(client.sql(SqlTool::Execute {
                grant: grant.to_owned(),
                sql: "SELECT 1".into(),
            }))
            .unwrap()
            .is_err()
        );
        assert_eq!(
            block_on(client.sql(SqlTool::DiscoverPage {
                after: Some(grant.to_owned()),
                limit: Some(1)
            }))
            .unwrap()
            .unwrap_err(),
            "scope_changed"
        );
    }
    revoke(&id, &replaced);

    let current = review(&id, &inspect(&id), "current");
    let obsolete = ipc("mcp_access_set_review", current.clone());
    let snapshot = ipc("mcp_access_set_review", current);
    let fixed = ipc("mcp_access_set_grant", confirm(&id, root, &snapshot));
    let future_sql = matches!(engine.as_str(), "mysql" | "mariadb");
    let mut future_args = review(&other, &inspect(&other), "future");
    if future_sql {
        future_args["selection"]["defaults"] = options(&["schema", "sql"], Value::Null);
        future_args["selection"]["defaults"]["automaticRelease"] = json!(true);
        future_args["selection"]["overrides"] =
            json!([{"database":first, "options":options(&["schema"],Value::Null)}]);
    }
    let future = ipc("mcp_access_set_review", future_args);
    if future_sql {
        assert!(
            future["warnings"]
                .to_string()
                .contains("Databases that join later start with review of each result")
        );
    }
    let mut consent = confirm(&other, root, &future);
    assert!(
        e.ipc(root, "mcp_access_set_grant", consent.clone())
            .is_err()
    );
    consent["acknowledgeFuture"] = json!(true);
    let expanding = ipc("mcp_access_set_grant", consent);
    let frozen = databases(&mut client);
    let expanding_initial = databases(&mut dynamic);
    assert_eq!(frozen.len(), names.len());
    assert_eq!(expanding_initial.len(), names.len());
    assert_eq!(fixed["grantIds"].as_array().unwrap().len(), names.len());
    for (client, set, mode) in [(&id, &fixed, "current"), (&other, &expanding, "future")] {
        let selection = save_selection(client, set, mode);
        assert_eq!(selection["mode"], mode);
        assert_eq!(selection["databases"], json!([]));
    }
    if engine == "redis" {
        assert_eq!(inspect(&id)["remaining"], 0);
        let mut seen = BTreeMap::new();
        let mut page = context(&mut client);
        loop {
            let rows = page["connections"].as_array().unwrap();
            assert!((1..=25).contains(&rows.len()));
            for row in rows {
                let name = row["database"].as_str().unwrap().to_owned();
                let handle = row["connection"].as_str().unwrap().to_owned();
                assert!(seen.insert(name, handle).is_none());
            }
            assert!(seen.len() <= frozen.len());
            let Some(cursor) = page["nextAfter"].as_str() else {
                break;
            };
            assert_eq!(page["truncated"], true);
            page = payload(block_on(client.assistant(
                AssistantTool::GetSessionContext {
                    after: Some(cursor.to_owned()),
                    limit: None,
                },
            )));
        }
        assert_eq!(seen, frozen);
    }
    if future_sql {
        let ctx = context(&mut dynamic);
        let grants = ctx["sqlGrants"].as_array().unwrap();
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0]["database"], second);
        ipc("mcp_sql_revoke", json!({"grantId":grants[0]["grant"]}));
        assert_eq!(context(&mut dynamic)["sqlGrants"], json!([]));
    }
    ipc(
        "mcp_access_revoke",
        json!({"clientId":other,"grantId":expanding_initial[first]}),
    );
    if engine == "postgresql" {
        remembered::replaced_database(&e, &server, add_fixture_database);
    } else if !keys {
        add_fixture_database();
    }
    let updated = databases(&mut dynamic);
    assert!(!updated.contains_key(first));
    if engine == "postgresql" {
        assert!(!updated.contains_key("explorer_replaced"));
        assert!(!updated.contains_key("explorer_new_template"));
        assert_eq!(updated.len(), 2);
    }
    assert_eq!(updated[second], expanding_initial[second]);
    if !keys {
        let new_id = &updated["explorer_added"];
        let page = payload(block_on(dynamic.catalog(CatalogTool::Objects {
            connection: new_id.clone(),
        })));
        assert!(page.to_string().contains("activity"));
        let ctx = context(&mut dynamic);
        let entry = ctx["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["connection"] == *new_id)
            .unwrap();
        assert_eq!(entry["expiresAt"], expanding["expiresAt"]);
        if future_sql {
            assert_eq!(ctx["sqlGrants"].as_array().unwrap().len(), 1);
            // A database that joins later starts with result review, even
            // though the reviewed databases release automatically.
            assert_eq!(ctx["sqlGrants"][0]["automaticRelease"], false);
            assert_eq!(ctx["sqlGrants"][0]["grant"], entry["sqlGrant"]);
            assert_eq!(ctx["sqlGrants"][0]["database"], "explorer_added");
            let grant = entry["sqlGrant"].as_str().unwrap().to_owned();
            let held = payload(block_on(dynamic.sql(SqlTool::Execute {
                grant,
                sql: "SELECT marker FROM activity".into(),
            })));
            assert!(held.get("rows").is_none(), "held for the operator");
            let result = held["result"].as_str().unwrap().to_owned();
            ipc("mcp_sql_release", json!({"resultId":result}));
            let page = payload(block_on(dynamic.sql(SqlTool::Result {
                result: result.clone(),
            })));
            assert_eq!(page["database"], "explorer_added");
            assert!(page["rows"].to_string().contains("added"));
            block_on(dynamic.confirm_stdout(FlushReceipt::Sql(result))).unwrap();
        } else {
            assert!(entry["sqlGrant"].is_null());
        }
    }
    assert_eq!(databases(&mut client), frozen);
    if engine == "postgresql" {
        // A snapshot still names the old grant, but it can't read the
        // same-named replacement through that handle.
        assert!(
            block_on(client.catalog(CatalogTool::Objects {
                connection: frozen["explorer_replaced"].clone(),
            }))
            .unwrap()
            .is_err()
        );
    }
    let refresh = ipc(
        "mcp_access_set_refresh",
        json!({"clientId":other,"setId":expanding["id"]}),
    );
    assert!(refresh["notice"].is_null(), "{:?}", refresh["notice"]);
    assert_eq!(
        refresh["excluded"],
        if future_sql {
            json!([first, second])
        } else if engine == "postgresql" {
            json!([first, "explorer_replaced"])
        } else {
            json!([first])
        }
    );
    assert_eq!(refresh["expiresAt"], expanding["expiresAt"]);
    assert_eq!(databases(&mut dynamic), updated);
    let saved = save_selection(&other, &refresh, "Remaining fixture databases");
    assert_eq!(saved["mode"], "selected");
    assert_eq!(
        saved["databases"],
        json!(updated.keys().collect::<Vec<_>>())
    );
    if future_sql {
        let capabilities = |database: &str| {
            saved["overrides"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["database"] == database)
                .map_or(&saved["defaults"], |item| &item["options"])["capabilities"]
                .as_array()
                .unwrap()
        };
        assert!(!capabilities(second).iter().any(|item| item == "sql"));
        assert!(
            capabilities("explorer_added")
                .iter()
                .any(|item| item == "sql")
        );
    }
    assert_eq!(
        call(&e.window, None, "workspaces_list", json!({})).unwrap()["keys"],
        json!([root])
    );
    revoke(&id, &fixed);
    if !keys {
        assert!(
            e.ipc(root, "mcp_access_set_grant", confirm(&id, root, &obsolete))
                .is_err()
        );
    }
    assert!(databases(&mut client).is_empty());
    assert_eq!(databases(&mut dynamic), updated);
    if engine == "postgresql" {
        let mut explicit = review(&id, &inspect(&id), "selected");
        explicit["selection"]["databases"] = json!(["explorer_custom_template"]);
        let approved = ipc("mcp_access_set_review", explicit);
        let set = ipc("mcp_access_set_grant", confirm(&id, root, &approved));
        let only = databases(&mut client);
        assert_eq!(only.len(), 1);
        assert!(only.contains_key("explorer_custom_template"));
        revoke(&id, &set);

        for grant in updated.values() {
            ipc(
                "mcp_access_revoke",
                json!({"clientId":other,"grantId":grant}),
            );
        }
        let empty = context(&mut dynamic);
        assert_eq!(empty["connections"], json!([]));
        assert_eq!(empty["status"], "paired");
        assert!(empty["nextStep"].as_str().unwrap().contains("later"));
        assert_ne!(context(&mut client)["nextStep"], empty["nextStep"]);
    }
    let mut navigation = review(&id, &inspect(&id), "selected");
    navigation["selection"]["databases"] = json!([first, second]);
    navigation["selection"]["defaults"] = options(&["schema", "navigate"], Value::Null);
    let approved = ipc("mcp_access_set_review", navigation);
    let set = ipc("mcp_access_set_grant", confirm(&id, root, &approved));
    let handles = databases(&mut client);
    check_handoff(&e, &mut client, &server, &handles, second, || {
        revoke(&id, &set);
    });
    e.disconnect(root, &server);
    assert!(databases(&mut dynamic).is_empty());
    let inbox = ipc("mcp_inbox", json!({}));
    assert!(
        inbox["clients"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["sets"] == json!([]))
    );
    host.abort();
}
