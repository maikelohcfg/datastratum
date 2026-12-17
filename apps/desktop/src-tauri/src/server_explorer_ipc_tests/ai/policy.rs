//! Policy approval, pause, rediscovery and draft handoff through desktop IPC.
use super::*;
use datastratum_mcp_bridge::ChangeTool;

struct TestWindow<'a> {
    explorer: &'a Explorer,
    workspace: &'a str,
    target: &'a Value,
}

impl TestWindow<'_> {
    fn invoke(&self, command: &str, args: Value) -> Value {
        self.explorer.ipc(self.workspace, command, args).unwrap()
    }

    fn refuses(&self, command: &str, args: Value) {
        assert!(
            self.explorer.ipc(self.workspace, command, args).is_err(),
            "{command}"
        );
    }

    fn inspect(&self, client_id: &str) -> Value {
        self.invoke("mcp_access_inspect", json!({
            "clientId": client_id, "workspaceId": self.workspace, "sessionId":self.target["sessionId"]
        }))
    }

    fn approve(&self, receipt: &Value, for_session: bool) -> Value {
        let request = &receipt["requestId"];
        assert!(request.is_string());
        let mut decision =
            json!({"requestId":request,"digest":"forged","accept":true,"forSession":for_session});
        self.refuses("mcp_request_decide", decision.clone());
        let review = self.invoke("mcp_request_review", json!({"requestId":request}));
        assert_eq!(review["request"]["preflight"], true);
        assert_eq!(review["scope"]["sessionId"], self.target["sessionId"]);
        self.refuses("mcp_request_decide", decision.clone());
        decision["digest"] = review["digest"].clone();
        assert_eq!(
            self.invoke("mcp_request_decide", decision.clone()),
            Value::Null
        );
        self.refuses("mcp_request_decide", decision);
        review
    }

    fn activity_contains(&self, event: &str) {
        let activity = self.invoke("mcp_clients_state", json!({}));
        assert!(
            activity["activity"].to_string().contains(event),
            "Missing audit event {event:?}"
        );
    }
}

fn pending(response: &Value) {
    assert_eq!(response["status"], "pending_approval", "{response}");
    assert!(response["requestId"].is_string());
    for field in ["items", "object", "rows", "result", "sql"] {
        assert!(
            response.get(field).is_none(),
            "Disclosed {field} before approval"
        );
    }
}

fn approval_status(client: &mut Client, response: &Value) -> Value {
    payload(block_on(client.change(ChangeTool::Approval {
        approval: response["requestId"].as_str().unwrap().to_owned(),
    })))
}

pub(super) fn exercise(
    explorer: &Explorer,
    workspace: &str,
    target: &Value,
    engine: &str,
    client: &mut Client,
    client_id: &str,
    object: &Value,
) {
    let window = TestWindow {
        explorer,
        workspace,
        target,
    };
    let sql_supported = matches!(engine, "postgresql" | "mysql" | "mariadb" | "sqlite");
    let mut config = options(
        if sql_supported {
            &["schema", "sql", "navigate"]
        } else {
            &["schema"]
        },
        Value::Null,
    );
    config["permissions"] = json!({
        "schema":"ask", "sql": if sql_supported { "ask" } else { "block" }, "explain":"block",
        "monitoring":"block", "navigate": if sql_supported { "allow" } else { "block" }, "propose":"block"
    });
    let scope = window.inspect(client_id);
    let mut inconsistent = config.clone();
    inconsistent["permissions"]["schema"] = json!("block");
    window.refuses(
        "mcp_access_review",
        json!({"clientId":client_id,"scopeId":scope["id"],"options":inconsistent}),
    );
    let handle = share(explorer, workspace, client_id, &scope, config);
    let subject: ObjectRef = serde_json::from_value(object.clone()).unwrap();
    let describe = |limit| {
        AssistantTool::DescribeObject(ObjectPage {
            connection: handle.clone(),
            object: subject.clone(),
            after: None,
            limit: Some(limit),
        })
    };
    let request = |client: &mut Client, limit| payload(block_on(client.assistant(describe(limit))));

    let first = request(client, 4);
    pending(&first);
    pending(&approval_status(client, &first));
    assert_eq!(request(client, 4)["requestId"], first["requestId"]);
    let review = window.approve(&first, false);
    assert_eq!(review["request"]["operation"], "describe_object");
    assert_eq!(approval_status(client, &first)["status"], "accepted");
    let wrong = request(client, 5);
    pending(&wrong);
    assert_ne!(
        wrong["requestId"], first["requestId"],
        "An edited call inherited permission"
    );
    let allowed = request(client, 4);
    assert!(
        allowed.get("items").is_some() || allowed.get("object").is_some(),
        "{allowed}"
    );
    window.activity_contains("Assistant preflight approval consumed");
    assert_eq!(approval_status(client, &first)["status"], "used");
    let repeated = request(client, 4);
    pending(&repeated);
    assert_ne!(
        repeated["requestId"], first["requestId"],
        "An Allow once receipt was reusable"
    );
    window.approve(&wrong, true);
    let allowed = request(client, 6);
    assert!(
        allowed.get("items").is_some() || allowed.get("object").is_some(),
        "{allowed}"
    );
    window.activity_contains("Assistant tool allowed for this grant session");

    // Even the older catalog route must enforce the policy of its own tool.
    let list = CatalogTool::Objects {
        connection: handle.clone(),
    };
    let another_tool = payload(block_on(client.catalog(list.clone())));
    pending(&another_tool);
    let saved = (engine != "sqlite").then(|| save_and_restore(&window, client_id, &handle));

    window.invoke(
        "mcp_client_pause",
        json!({"clientId":client_id,"paused":true}),
    );
    let inbox = window.invoke("mcp_inbox", json!({}));
    let client_view = inbox["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["clientId"] == client_id)
        .unwrap();
    assert_eq!(client_view["paused"], true);
    assert_eq!(client_view["requests"], json!([]));
    assert!(block_on(client.assistant(describe(6))).unwrap().is_err());
    assert!(block_on(client.catalog(list)).unwrap().is_err());
    assert_eq!(approval_status(client, &another_tool)["status"], "ended");
    window.refuses(
        "mcp_request_review",
        json!({"requestId":another_tool["requestId"]}),
    );
    window.invoke(
        "mcp_client_pause",
        json!({"clientId":client_id,"paused":false}),
    );
    let resumed = request(client, 6);
    pending(&resumed);
    assert_ne!(
        resumed["requestId"], wrong["requestId"],
        "Pause left session approval active"
    );

    if sql_supported {
        sql_and_draft(&window, client, &handle);
    }
    window.invoke(
        "mcp_access_revoke",
        json!({"clientId":client_id,"grantId":handle}),
    );
    assert_eq!(context(client)["connections"], json!([]));
    if let Some(saved) = saved {
        window.invoke("mcp_preferences_remove", json!({"profileId":saved["id"]}));
        assert_eq!(window.invoke("mcp_preferences_list", json!({})), json!([]));
    }
}

fn save_and_restore(window: &TestWindow<'_>, client_id: &str, handle: &str) -> Value {
    let profile = window.invoke(
        "mcp_preferences_save",
        json!({
            "clientId":client_id,"name":"Fixture policy","grantIds":[handle],"setIds":[]
        }),
    );
    let entry = &profile["entries"][0];
    assert_eq!(entry["database"], window.target["database"]);
    assert_eq!(
        entry["options"]["permissions"]["schema"], "ask",
        "Saved a runtime session allowance"
    );
    assert!(!profile.to_string().contains(handle));
    assert!(!profile.to_string().contains(client_id));
    assert_eq!(
        window.invoke("mcp_preferences_list", json!({})),
        json!([profile])
    );
    let (mut fresh, fresh_id) = pair(window.explorer);
    assert_eq!(context(&mut fresh)["connections"], json!([]));
    let scope = window.inspect(&fresh_id);
    for field in [
        "connectionId",
        "connectionRevision",
        "database",
        "engine",
        "environment",
    ] {
        assert_eq!(entry[field], scope[field], "Changed {field}");
    }
    let review = window.invoke(
        "mcp_access_review",
        json!({
            "clientId":fresh_id,"scopeId":scope["id"],"options":entry["options"]
        }),
    );
    let acknowledge_write = review["sql"]["identity"]["canWrite"] == true;
    let mut confirm = json!({"clientId":fresh_id,"reviewId":review["id"],"consent":false,"acknowledgeWrite":acknowledge_write});
    window.refuses("mcp_access_grant", confirm.clone());
    assert_eq!(context(&mut fresh)["connections"], json!([]));
    confirm["consent"] = json!(true);
    let restored = window.invoke("mcp_access_grant", confirm);
    assert_ne!(restored["id"], handle);
    let blocked = payload(block_on(fresh.catalog(CatalogTool::Objects {
        connection: restored["id"].as_str().unwrap().to_owned(),
    })));
    pending(&blocked);
    window.invoke(
        "mcp_access_revoke",
        json!({"clientId":fresh_id,"grantId":restored["id"]}),
    );
    profile
}

fn sql_and_draft(window: &TestWindow<'_>, client: &mut Client, handle: &str) {
    let ctx = context(client);
    let sql_handle = ctx["connections"][0]["sqlGrant"].as_str().unwrap();
    let statement = "SELECT marker FROM activity";
    assert!(
        block_on(client.sql(SqlTool::Explain {
            grant: sql_handle.into(),
            sql: statement.into()
        }))
        .unwrap()
        .is_err()
    );
    let execute = SqlTool::Execute {
        grant: sql_handle.into(),
        sql: statement.into(),
    };
    let request = payload(block_on(client.sql(execute.clone())));
    pending(&request);
    let state = window.invoke("mcp_sql_state", json!({}));
    assert!(
        state["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["grantId"] != sql_handle)
    );
    assert!(
        !window
            .invoke("mcp_inbox", json!({}))
            .to_string()
            .contains(statement)
    );
    let review = window.approve(&request, false);
    assert_eq!(review["sql"], statement);
    assert_eq!(review["request"]["operation"], "execute_read_query");
    let result = payload(block_on(client.sql(execute)));
    assert_eq!(result["status"], "pending_review");
    assert!(result.get("rows").is_none());
    let result = result["result"].as_str().unwrap().to_owned();
    window.invoke("mcp_sql_release", json!({"resultId":result}));
    let rows = payload(block_on(client.sql(SqlTool::Result {
        result: result.clone(),
    })));
    assert!(rows["rows"].to_string().contains("beta"));
    block_on(client.confirm_stdout(FlushReceipt::Sql(result))).unwrap();

    let receipt = payload(block_on(client.assistant(AssistantTool::OpenInEditor(
        DraftRequest {
            connection: handle.into(),
            sql: statement.into(),
            reason: "Unsent fixture draft".into(),
        },
    ))));
    assert_eq!(receipt["status"], "queued_automatic");
    let request_id = &receipt["requestId"];
    let result_count = || {
        window.invoke("mcp_sql_state", json!({}))["results"]
            .as_array()
            .unwrap()
            .len()
    };
    let before = result_count();
    let accepted = window.invoke("mcp_request_auto", json!({"requestId":request_id}));
    assert_eq!(accepted["request"]["automatic"], true);
    assert_eq!(accepted["sql"], statement);
    window.refuses("mcp_request_auto", json!({"requestId":request_id}));
    let mut handoff = json!({"requestId":request_id,"digest":"changed","workspaceId":window.workspace,"sessionId":window.target["sessionId"]});
    window.refuses("mcp_request_handoff", handoff.clone());
    handoff["digest"] = accepted["digest"].clone();
    window.invoke("mcp_request_handoff", handoff.clone());
    window.refuses("mcp_request_handoff", handoff);
    assert_eq!(result_count(), before, "A draft executed SQL");
    window.activity_contains("Assistant navigation or draft authorized by grant policy");
    window.activity_contains("Assistant database handoff admitted");
}

#[test]
fn sqlite_file_policy() {
    let explorer = Explorer::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("activity.sqlite3");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE activity(marker TEXT); INSERT INTO activity VALUES ('beta');")
        .unwrap();
    let selected = block_on(
        explorer
            .app
            .state::<Workspaces>()
            .sole()
            .capture_sqlite_file(
                path,
                explorer._state.path().to_owned(),
                datastratum_core::SqliteFileIntent::Open,
            ),
    )
    .unwrap();
    let opened = explorer.ipc(&explorer.root, "sqlite_file_admit", json!({
        "selectionId":selected.selection_id,"access":"read_only","requestId":Uuid::new_v4().to_string()
    })).unwrap();
    let target = json!({"database":"main","sessionId":opened["receipt"]["sessionId"]});
    assert!(target["sessionId"].is_string(), "{opened}");
    let host = mcp::start_mcp_host(explorer.app.handle().clone());
    let (mut client, client_id) = pair(&explorer);
    let object = json!({"namespace":"main","name":"activity","kind":"table"});
    exercise(
        &explorer,
        &explorer.root,
        &target,
        "sqlite",
        &mut client,
        &client_id,
        &object,
    );
    host.abort();
}
