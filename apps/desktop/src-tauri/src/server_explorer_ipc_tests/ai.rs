//! The authenticated desktop boundary, separate from the real STDIO client test.
//! Uses the same native commands and workspace headers as the access wizard.
mod policy;
mod remembered;
mod sets;

use super::*;
use datastratum_mcp_bridge::{
    AssistantTool, CatalogTool, Challenge, Client, DraftRequest, Endpoint, FlushReceipt, Notice,
    ObjectPage, ObjectRef, Pairing, SqlTool,
};

/// Ask for pairing, choose Review request and read the code from the bridge,
/// as the operator does from the bridge's own window.
fn review(explorer: &Explorer, client: &mut Client) -> (String, String) {
    block_on(client.request_pairing()).unwrap().unwrap();
    let state = explorer
        .ipc(&explorer.root, "mcp_clients_state", json!({}))
        .unwrap();
    assert_eq!(state["pending"][0]["phase"], "waiting");
    let id = state["pending"][0]["id"].as_str().unwrap().to_owned();
    let state = explorer
        .ipc(
            &explorer.root,
            "mcp_clients_review",
            json!({"requestId":id}),
        )
        .unwrap();
    assert_eq!(state["pending"][0]["phase"], "codeShown");
    let Notice::Show(code) = block_on(client.notice()).unwrap() else {
        panic!("Review request shows the code in the bridge")
    };
    assert!(!state.to_string().contains(&code));
    (id, code)
}
/// The bridge reads the approval before it sends its next request.
fn approved(client: &mut Client) {
    assert!(matches!(
        block_on(client.notice()).unwrap(),
        Notice::Approved
    ));
}

fn fixture(explorer: &Explorer, engine: &str) -> Value {
    let draft = explorer.new_profile(engine);
    let mut fields = draft["fields"].clone();
    fields["name"] = json!("AI fixture");
    fields["host"] = json!("127.0.0.1");
    fields["storage"] = json!("session");
    fields["transport"] = json!("plain");
    fields["credentialScope"] = json!("database");
    let (port, db, login, key) = match engine {
        "postgresql" => ("PG", "explorer_alpha", "explorer_reader", "PG"),
        "mysql" | "mariadb" => ("MYSQL", "", "explorer_password", "MYSQL"),
        "redis" | "valkey" => ("KEY", "0", "default", "KEY"),
        "mongodb" => {
            fields["mongo"]["authDatabase"] = Value::Null;
            fields["host"] = json!("localhost");
            ("MONGO", "", "explorer_reader", "MONGO")
        }
        _ => panic!("Unsupported engine"),
    };
    fields["port"] = json!(fixture_port(&format!("DS_EXPLORER_{port}_PORT")));
    fields["database"] = json!(db);
    let password = env::var_os(format!("DS_EXPLORER_{key}_PASSWORD_FILE"));
    if let Some(file) = password {
        fields["username"] = json!(login);
        fields["authentication"] = json!("password");
        explorer.save_and_connect(
            &draft,
            explorer.attach_password(&draft, fields, fs::read(file).unwrap()),
            true,
        )
    } else {
        assert_eq!(engine, "mongodb");
        fields["username"] = json!("");
        fields["authentication"] = json!("none");
        explorer.save_and_connect(&draft, fields, false)
    }
}

fn pair(explorer: &Explorer) -> (Client, String) {
    let endpoint = Endpoint::for_state(explorer._state.path()).unwrap();
    let challenge = block_on(async {
        let start = Instant::now();
        loop {
            if let Ok(c) = Challenge::begin(&endpoint, "Fixture assistant".into(), None).await {
                break c;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "No fixture MCP host"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let (mut client, Pairing::Unpaired) = block_on(challenge.prove(None)).unwrap() else {
        panic!("The first session must have no saved identity")
    };
    let (id, code) = review(explorer, &mut client);
    explorer
        .ipc(
            &explorer.root,
            "mcp_clients_confirm",
            json!({"requestId":id,"code":code}),
        )
        .unwrap();
    approved(&mut client);
    (client, id)
}

fn payload(result: std::io::Result<Result<String, String>>) -> Value {
    serde_json::from_str(&result.unwrap().unwrap()).unwrap()
}

fn context(client: &mut Client) -> Value {
    payload(block_on(client.assistant(
        AssistantTool::GetSessionContext {
            after: None,
            limit: None,
        },
    )))
}

fn options(permissions: &[&str], objects: Value) -> Value {
    json!({"capabilities":permissions, "objects":objects, "minutes":15, "automaticRelease":false,
        "caps":{"maxRows":4, "maxBytes":8192, "timeoutSeconds":10}})
}

fn share(e: &Explorer, key: &str, id: &str, scope: &Value, config: Value) -> String {
    let review = e
        .ipc(
            key,
            "mcp_access_review",
            json!({"clientId":id,"scopeId":scope["id"],"options":config}),
        )
        .unwrap();
    let mut confirm =
        json!({"clientId":id,"reviewId":review["id"],"consent":false,"acknowledgeWrite":true});
    assert!(e.ipc(key, "mcp_access_grant", confirm.clone()).is_err());
    confirm["consent"] = json!(true);
    let grant = e.ipc(key, "mcp_access_grant", confirm.clone()).unwrap();
    assert!(
        e.ipc(key, "mcp_access_grant", confirm).is_err(),
        "A review was reused"
    );
    assert_eq!(grant["scope"]["sessionId"], scope["sessionId"]);
    grant["id"].as_str().unwrap().to_owned()
}

fn compare_sibling(
    explorer: &Explorer,
    server: &Value,
    client: &mut Client,
    id: &str,
    handle: &str,
    object: &Value,
    engine: &str,
) {
    let sibling = if engine == "postgresql" {
        json!({"workspaceKey":explorer.root, "context":{"target":server}})
    } else {
        explorer.open_database(server, "explorer_alpha").unwrap()
    };
    let key = sibling["workspaceKey"].as_str().unwrap();
    let target = &sibling["context"]["target"];
    let scope = explorer
        .ipc(
            key,
            "mcp_access_inspect",
            json!({"clientId":id,"workspaceId":key,"sessionId":target["sessionId"]}),
        )
        .unwrap();
    let reference = share(explorer, key, id, &scope, options(&["schema"], Value::Null));
    let scope = context(client);
    assert_eq!(scope["connections"].as_array().unwrap().len(), 2);
    let compare = AssistantTool::CompareSchemas {
        connection: handle.into(),
        reference: reference.clone(),
        namespace: None,
        reference_namespace: (engine != "postgresql").then(|| "explorer_alpha".to_owned()),
        object: Some(serde_json::from_value(object.clone()).unwrap()),
    };
    let diff = payload(block_on(client.assistant(compare.clone())));
    assert_eq!(diff["basis"], "columns");
    assert_eq!(diff["truncated"], false);
    assert_eq!(diff["reference"], reference);
    if engine == "postgresql" {
        assert_eq!(diff["changes"], json!([]));
    } else {
        assert!(diff["changes"].to_string().contains("beta_only"));
        assert!(diff["changes"].to_string().contains("alpha_only"));
    }
    explorer
        .ipc(
            key,
            "mcp_access_revoke",
            json!({"clientId":id,"grantId":reference}),
        )
        .unwrap();
    assert!(block_on(client.assistant(compare)).unwrap().is_err());
    assert_eq!(context(client)["connections"].as_array().unwrap().len(), 1);
}

#[test]
#[ignore = "Run scripts/check-server-explorer.py --ai with disposable fixtures"]
fn paired_database_access() {
    let engine = env::var("DS_EXPLORER_AI").unwrap();
    let is_keys = matches!(engine.as_str(), "redis" | "valkey");
    let database = if is_keys { "3" } else { "explorer_beta" };
    let explorer = Explorer::new();
    let server = fixture(&explorer, &engine);
    let opened = explorer.open_database(&server, database).unwrap();
    let key = opened["workspaceKey"].as_str().unwrap();
    let target = &opened["context"]["target"];
    let host = mcp::start_mcp_host(explorer.app.handle().clone());
    let (mut client, id) = pair(&explorer);
    let desktop = |name: &str, args: Value| explorer.ipc(key, name, args).unwrap();
    let inbox = || desktop("mcp_inbox", json!({}));
    assert_eq!(context(&mut client)["connections"], json!([]));
    assert_eq!(inbox()["clients"][0]["contextRequests"], 1);
    let args = json!({"clientId":id,"workspaceId":key,"sessionId":target["sessionId"]});
    assert!(
        explorer
            .ipc(&explorer.root, "mcp_access_inspect", args.clone())
            .is_err()
    );
    let scope = desktop("mcp_access_inspect", args.clone());
    assert_eq!(scope["database"], database);
    assert_eq!(scope["engine"], engine);
    let objects = desktop(
        "mcp_access_objects",
        json!({"clientId":id,"scopeId":scope["id"],"after":null}),
    );
    let object = objects["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| {
            if is_keys {
                v["kind"] == "keyspace"
            } else {
                v["name"] == "activity"
            }
        })
        .unwrap();
    assert!(explorer.ipc(key,"mcp_access_review",
        json!({"clientId":id,"scopeId":scope["id"],"options":options(&["schema","sql"],json!([object]))})).is_err());
    let handle = share(
        &explorer,
        key,
        &id,
        &scope,
        options(&["schema", "navigate"], json!([object])),
    );
    let ctx = context(&mut client);
    assert_eq!(ctx["connections"][0]["connection"], handle);
    assert_eq!(ctx["connections"][0]["database"], database);
    assert!(!ctx.to_string().contains("explorer_alpha"));
    assert!(!ctx.to_string().contains("127.0.0.1"));
    let list = CatalogTool::Objects {
        connection: handle.clone(),
    };
    let page = payload(block_on(client.catalog(list.clone())));
    assert_eq!(page["items"], json!([object]));
    let describe = |object: ObjectRef| {
        AssistantTool::DescribeObject(ObjectPage {
            connection: handle.clone(),
            object,
            after: None,
            limit: Some(10),
        })
    };
    let mut subject: ObjectRef = serde_json::from_value(object.clone()).unwrap();
    let detail = payload(block_on(client.assistant(describe(subject.clone()))));
    assert!(!detail.to_string().contains("alpha_only"));
    if matches!(engine.as_str(), "mysql" | "mariadb") {
        assert!(detail.to_string().contains("beta_only"));
    }
    subject.name = "alpha_only".into();
    assert!(
        block_on(client.assistant(describe(subject)))
            .unwrap()
            .is_err()
    );
    let changed = desktop(
        "mcp_access_duration",
        json!({"clientId":id,"grantId":handle,"minutes":"session"}),
    );
    assert_eq!(changed["id"], handle);
    assert_eq!(changed["expiresAt"], Value::Null);
    assert_eq!(
        context(&mut client)["connections"][0]["expiresAt"],
        Value::Null
    );
    let replacement = desktop(
        "mcp_access_review",
        json!({
            "clientId":id,"scopeId":scope["id"],"replaceGrantId":handle,
            "options":options(&["schema"],json!([object]))
        }),
    );
    let mut approve = json!({
        "clientId":id,"reviewId":replacement["id"],"consent":false,"acknowledgeWrite":false
    });
    assert!(
        explorer
            .ipc(key, "mcp_access_grant", approve.clone())
            .is_err()
    );
    assert_eq!(
        payload(block_on(client.catalog(list.clone())))["items"],
        json!([object])
    );
    approve["consent"] = json!(true);
    let replaced = desktop("mcp_access_grant", approve);
    assert_ne!(replaced["id"], handle);
    assert!(block_on(client.catalog(list.clone())).unwrap().is_err());
    let new_handle = replaced["id"].as_str().unwrap();
    let list = CatalogTool::Objects {
        connection: new_handle.into(),
    };
    let (mut other, other_id) = pair(&explorer);
    assert!(block_on(other.catalog(list.clone())).unwrap().is_err());
    assert_eq!(context(&mut other)["connections"], json!([]));
    desktop(
        "mcp_access_revoke",
        json!({"clientId":id,"grantId":new_handle}),
    );
    assert!(block_on(client.catalog(list)).unwrap().is_err());
    assert_eq!(context(&mut client)["connections"], json!([]));
    let scope = desktop("mcp_access_inspect", args);
    let mut perms = vec!["schema", "navigate"];
    let sql = matches!(engine.as_str(), "postgresql" | "mysql" | "mariadb");
    if sql {
        perms.extend(["sql", "propose"]);
    }
    let handle = share(&explorer, key, &id, &scope, options(&perms, Value::Null));
    let ctx = context(&mut client);
    if sql {
        compare_sibling(
            &explorer,
            &server,
            &mut client,
            &id,
            &handle,
            object,
            &engine,
        );
        let grant = ctx["connections"][0]["sqlGrant"]
            .as_str()
            .unwrap()
            .to_owned();
        let held = payload(block_on(client.sql(SqlTool::Execute {
            grant,
            sql: "SELECT marker FROM activity".into(),
        })));
        let result = held["result"].as_str().unwrap().to_owned();
        assert!(held.get("rows").is_none());
        let waiting = inbox();
        assert_eq!(waiting["pending"], 1);
        assert!(!waiting.to_string().contains("SELECT marker"));
        desktop("mcp_sql_release", json!({"resultId":result}));
        let response = payload(block_on(client.sql(SqlTool::Result {
            result: result.clone(),
        })));
        assert_eq!(response["database"], database);
        assert!(response["rows"].to_string().contains("beta"));
        block_on(client.confirm_stdout(FlushReceipt::Sql(result))).unwrap();
        let draft = DraftRequest {
            connection: handle.clone(),
            sql: "UPDATE activity SET marker = 'unsent'".into(),
            reason: "Fixture draft".into(),
        };
        let receipt = payload(block_on(
            client.assistant(AssistantTool::ProposeDataChanges(draft.clone())),
        ));
        let pending = inbox();
        assert_eq!(pending["pending"], 1);
        assert!(!pending.to_string().contains("unsent"));
        let request = &receipt["requestId"];
        let review = desktop("mcp_request_review", json!({"requestId":request}));
        assert_eq!(review["sql"], draft.sql);
        assert!(
            explorer
                .ipc(
                    key,
                    "mcp_request_decide",
                    json!({"requestId":request,"digest":"changed","accept":true})
                )
                .is_err()
        );
        let decision = json!({"requestId":request,"digest":review["digest"],"accept":true});
        let accepted = desktop("mcp_request_decide", decision.clone());
        assert_eq!(accepted["sql"], draft.sql);
        assert_eq!(accepted["scope"]["sessionId"], target["sessionId"]);
        assert!(explorer.ipc(key, "mcp_request_decide", decision).is_err());
        assert_eq!(inbox()["pending"], 0);
    }
    policy::exercise(
        &explorer, key, target, &engine, &mut other, &other_id, object,
    );
    remembered::exercise(&explorer, key, target, &server, &engine);
    explorer.disconnect(&explorer.root, &server);
    assert!(
        block_on(client.catalog(CatalogTool::Objects { connection: handle }))
            .unwrap()
            .is_err()
    );
    assert_eq!(context(&mut client)["connections"], json!([]));
    host.abort();
}
