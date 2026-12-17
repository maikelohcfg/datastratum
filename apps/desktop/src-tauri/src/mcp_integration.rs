//! Installed third-party MCP client, real bridge, normal desktop commands and a TLS database fixture.
use crate::{
    editor_commands::test_invoke, mcp_clients::*, profile_fixture::connect_saved_fixture,
    profiles::Profiles, workbench::Workbench,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};

const SIBLING_DATABASE: &str = "ds_mcp_reporting";

/// The operator's code for a reviewed request: read from the companion's own
/// window, or, where this session cannot read window text without
/// Accessibility, the same shown code from native fixture state.
pub(crate) fn shown_code(
    app: &tauri::App<tauri::test::MockRuntime>,
    request: &Value,
    shown: Value,
) -> String {
    assert_eq!(shown["visible"], true, "The code window was not shown");
    assert_eq!(shown["active"], false, "The code window took focus");
    if let Some(code) = shown["code"].as_str() {
        return code.to_owned();
    }
    eprintln!(
        "Window text is unreadable without Accessibility; using the shown code from native fixture state"
    );
    app.state::<McpClients>()
        .fixture_pairing_code()
        .filter(|(id, _)| request == id)
        .expect("shown pairing code")
        .1
}

fn tool_result(exchange: &mut impl FnMut(&Value) -> Value, name: &str, args: Value) -> Value {
    let answer = exchange(&json!({"tool":name,"arguments":args}));
    assert_ne!(answer["isError"], true, "{name} returned a tool error");
    let data: Value = serde_json::from_str(answer["content"][0]["text"].as_str().unwrap()).unwrap();
    if let Some(structured) = answer
        .get("structuredContent")
        .filter(|value| !value.is_null())
    {
        assert_eq!(&data, structured);
    }
    data
}

fn selected_database_set(
    desktop: &impl Fn(&str, Value) -> Value,
    exchange: &mut impl FnMut(&Value) -> Value,
    client: &Value,
    workspace: uuid::Uuid,
    session: &str,
) {
    let names = BTreeSet::from(["postgres", SIBLING_DATABASE]);
    let scope = desktop(
        "mcp_access_set_inspect",
        json!({"clientId":client,"workspaceId":workspace,"sessionId":session}),
    );
    let available = scope["databases"].as_array().unwrap();
    assert!(names.iter().all(|name| {
        available
            .iter()
            .any(|database| database["name"] == *name && database["shared"] == false)
    }));
    let review = desktop(
        "mcp_access_set_review",
        json!({"clientId":client,"workspaceId":workspace,"scopeId":scope["server"]["id"],"selection":{
            "mode":"selected","databases":["postgres",SIBLING_DATABASE],"overrides":[],
            "defaults":{"capabilities":["schema"],"objects":null,"minutes":15,
                "caps":datastratum_core::RestrictedReadCaps::default(),"automaticRelease":false}
        }}),
    );
    let reviewed = review["members"].as_array().unwrap();
    assert_eq!(reviewed.len(), 2);
    assert_eq!(
        reviewed
            .iter()
            .map(|member| member["scope"]["database"].as_str().unwrap())
            .collect::<BTreeSet<_>>(),
        names
    );
    assert!(reviewed.iter().all(|member| member["sql"].is_null()));
    let set = desktop(
        "mcp_access_set_grant",
        json!({"clientId":client,"workspaceId":workspace,"reviewId":review["id"],
            "consent":true,"acknowledgeWrite":false,"acknowledgeFuture":false}),
    );
    assert_eq!(set["mode"], "selected");
    let granted_ids = set["grantIds"].as_array().unwrap();
    assert_eq!(granted_ids.len(), 2);

    let mut call = |name, args| tool_result(exchange, name, args);
    let mut handles = BTreeMap::new();
    for (tool, field) in [
        ("get_session_context", "connections"),
        ("list_databases", "databases"),
    ] {
        let first = call(tool, json!({"limit":1}));
        assert_eq!(first["truncated"], true);
        let cursor = first["nextAfter"].as_str().expect("Missing continuation");
        let second = call(tool, json!({"limit":1,"after":cursor}));
        assert!(second["nextAfter"].is_null());
        assert_ne!(second["truncated"], true);
        let mut observed = BTreeMap::new();
        for page in [&first, &second] {
            let rows = page[field].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            let row = &rows[0];
            assert_eq!(row["engine"], "postgresql");
            assert!(row["sqlGrant"].is_null());
            assert!(
                observed
                    .insert(
                        row["database"].as_str().unwrap().to_owned(),
                        row["connection"].as_str().unwrap().to_owned(),
                    )
                    .is_none()
            );
        }
        assert_eq!(
            observed.keys().map(String::as_str).collect::<BTreeSet<_>>(),
            names
        );
        assert_eq!(
            observed
                .values()
                .map(String::as_str)
                .collect::<BTreeSet<_>>(),
            granted_ids
                .iter()
                .map(|id| id.as_str().unwrap())
                .collect::<BTreeSet<_>>()
        );
        if handles.is_empty() {
            handles = observed;
        } else {
            assert_eq!(
                observed, handles,
                "Discovery tools disagreed on database handles"
            );
        }
    }

    let sibling = &handles[SIBLING_DATABASE];
    let sibling_list = call(
        "list_objects",
        json!({"connection":sibling,"namespace":"public","limit":1}),
    );
    let report = json!({"namespace":"public","name":"fixture_reports","kind":"table"});
    assert_eq!(sibling_list["items"], json!([report]));
    let detail = call(
        "describe_object",
        json!({"connection":sibling,"object":report}),
    );
    assert_eq!(
        detail["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|column| column["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["report_id", "region_label"]
    );
    assert!(!detail.to_string().contains("synthetic-row-marker"));

    desktop(
        "mcp_access_set_revoke",
        json!({"clientId":client,"setId":set["id"]}),
    );
    let context = call("get_session_context", json!({"limit":1}));
    assert_eq!(context["status"], "paired");
    assert_eq!(context["connections"], json!([]));
    assert_eq!(
        call("list_databases", json!({"limit":1}))["databases"],
        json!([])
    );
    for handle in handles.values() {
        let refused =
            exchange(&json!({"tool":"list_objects","arguments":{"connection":handle,"limit":1}}));
        assert_eq!(refused["isError"], true);
        assert_eq!(refused["content"][0]["text"], "scope_changed");
    }
}

#[test]
#[ignore = "Run scripts/mcp_codex_acceptance.py with the disposable PostgreSQL fixture"]
fn stock_client_reviewed_grant() {
    let root = PathBuf::from(env::var_os("DS_MCP_ACCEPTANCE_ROOT").unwrap());
    let directory = root.join("state");
    fs::create_dir(&directory).unwrap();
    let binary = env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("datastratum-mcp");
    let app = mock_builder()
        .manage(Profiles::with_fixture_ca(
            directory.clone(),
            fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
        ))
        .manage(crate::LaunchMode {
            smoke_test: false,
            connected_smoke: false,
        })
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .manage(McpClients::with_bridge(directory, binary))
        .invoke_handler(tauri::generate_handler![
            mcp_clients_state,
            mcp_clients_review,
            mcp_clients_confirm,
            mcp_clients_decline,
            mcp_clients_scope,
            mcp_clients_grant,
            mcp_clients_revoke,
            mcp_inbox,
            mcp_access_inspect,
            mcp_access_objects,
            mcp_access_review,
            mcp_access_grant,
            mcp_access_revoke,
            mcp_access_duration,
            mcp_access_forget,
            mcp_access_restore,
            mcp_access_set_inspect,
            mcp_access_set_review,
            mcp_access_set_grant,
            mcp_access_set_refresh,
            mcp_access_set_revoke,
            mcp_access_set_duration,
            mcp_request_review,
            mcp_request_decide
        ])
        .build(crate::desktop_context())
        .unwrap();
    start_mcp_host(app.handle().clone());
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let (_, session) = block_on(connect_saved_fixture(
        &app.state::<crate::workspaces::Workspaces>().sole(),
        &app.state::<Profiles>(),
        None,
    ));
    let desktop = |name: &str, args| {
        test_invoke(&window, name, args).unwrap_or_else(|e| panic!("{name} failed: {e}"))
    };
    let initial = desktop("mcp_clients_state", json!({}));
    let config = initial["configuration"]
        .as_str()
        .expect("Missing installed bridge configuration");
    let script =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../scripts/mcp_codex_acceptance.py");
    let mut child = Command::new("python3")
        .arg(script)
        .arg("--client-agent")
        .env_remove("DS_PROFILE_READER_PASSWORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut exchange = |request: &Value| {
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(
            output.read_line(&mut line).unwrap() > 0,
            "The client stopped before returning a response"
        );
        serde_json::from_str::<Value>(&line).unwrap()
    };
    // The assistant asks for access; nothing exists before that and no code
    // exists until the operator chooses Review request.
    let asked = exchange(&serde_json::from_str(config).unwrap());
    let status = |result: &Value| -> Value {
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    assert_eq!(status(&asked)["authorization"], "pending");
    let state = desktop("mcp_clients_state", json!({}));
    let pending = state["pending"].as_array().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["phase"], "waiting");
    let client = pending[0]["id"].clone();
    let allowed = json!({"object":"public.orders","columns":["id","placed_at"]});
    let denied = |result: Value| {
        assert_eq!(result["isError"], true);
        assert!(result["content"][0]["text"].as_str().unwrap().len() <= 150);
    };
    let awaiting = exchange(&allowed);
    assert_eq!(awaiting["isError"], true);
    assert_eq!(status(&awaiting)["authorization"], "pending");
    assert_eq!(
        desktop("mcp_clients_state", json!({}))["pending"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let reviewed = desktop("mcp_clients_review", json!({"requestId":client}));
    assert_eq!(reviewed["pending"][0]["phase"], "codeShown");
    let code = shown_code(&app, &client, exchange(&json!({"op":"code"})));
    assert!(!reviewed.to_string().contains(&code));
    assert!(!desktop("mcp_inbox", json!({})).to_string().contains(&code));
    let pair = json!({"requestId":client,"code":code});
    let paired = desktop("mcp_clients_confirm", pair.clone());
    assert!(paired["pending"].as_array().unwrap().is_empty());
    assert!(test_invoke(&window, "mcp_clients_confirm", pair).is_err());
    denied(exchange(&allowed));
    // Exercise the installed client's tool negotiation and exact native IPC. The
    // fixture includes two distinct orders tables, only one of which is shared.
    let mut call = |name: &str, args: Value| tool_result(&mut exchange, name, args);
    let empty = call("get_session_context", json!({}));
    assert_eq!(empty["connections"], json!([]));
    assert_eq!(empty["status"], "paired");
    assert_eq!(
        desktop("mcp_inbox", json!({}))["clients"][0]["contextRequests"],
        1
    );
    let target = app.state::<crate::workspaces::Workspaces>().sole().key();
    let scope = desktop(
        "mcp_access_inspect",
        json!({"clientId":client,"workspaceId":target,"sessionId":session}),
    );
    let objects = desktop(
        "mcp_access_objects",
        json!({"clientId":client,"scopeId":scope["id"],"after":null}),
    );
    let orders = objects["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["namespace"] == "public" && o["name"] == "orders")
        .unwrap();
    let review = desktop(
        "mcp_access_review",
        json!({"clientId":client,"scopeId":scope["id"],"options":{
            "capabilities":["schema","navigate"],"objects":[orders],"minutes":15,
            "caps":datastratum_core::RestrictedReadCaps::default(),"automaticRelease":false
        }}),
    );
    let share = desktop(
        "mcp_access_grant",
        json!({"clientId":client,"reviewId":review["id"],"consent":true,"acknowledgeWrite":false}),
    );
    let handle = &share["id"];
    let context = call("get_session_context", json!({}));
    assert_eq!(context["connections"][0]["connection"], *handle);
    assert_eq!(context["connections"][0]["sqlGrant"], Value::Null);
    let list = call("list_objects", json!({"connection":handle,"limit":2}));
    assert_eq!(list["items"], json!([orders]));
    let selected = json!({"connection":handle,"object":orders});
    let detail = call("describe_object", selected.clone());
    // The saved login can SELECT id and customer_id only. The metadata
    // role also knows placed_at, which must stay out of the dynamic view.
    let names: Vec<_> = detail["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|column| column["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["id", "customer_id"]);
    assert!(!detail.to_string().contains("unshared-column-comment"));
    let first = call(
        "get_object_ddl",
        json!({"connection":handle,"object":orders,"limit":1}),
    );
    assert_eq!(first["columns"]["items"][0]["name"], "id");
    assert_eq!(first["columns"]["truncated"], true);
    let next = call(
        "get_object_ddl",
        json!({"connection":handle,"object":orders,"limit":1,
        "after":first["columns"]["nextAfter"]}),
    );
    assert_eq!(next["columns"]["items"][0]["name"], "customer_id");
    assert_eq!(next["columns"]["nextAfter"], Value::Null);
    let receipt = call("open_table", selected.clone());
    let request = &receipt["requestId"];
    assert_eq!(receipt["status"], "awaiting_review");
    let pending = desktop("mcp_request_review", json!({"requestId":request}));
    assert_eq!(pending["object"], *orders);
    desktop(
        "mcp_request_decide",
        json!({"requestId":request,"digest":pending["digest"],"accept":false}),
    );
    let status = call("get_approval_status", json!({"approval":request}));
    assert_eq!(status["status"], "declined");
    let mut outside = selected.clone();
    outside["object"]["namespace"] = json!("reports");
    denied(exchange(
        &json!({"tool":"describe_object","arguments":outside}),
    ));
    desktop(
        "mcp_access_revoke",
        json!({"clientId":client,"grantId":handle}),
    );
    denied(exchange(
        &json!({"tool":"describe_object","arguments":selected}),
    ));
    selected_database_set(&desktop, &mut exchange, &client, target, &session);
    // The older per-column authorization remains independent.
    let scope = desktop(
        "mcp_clients_scope",
        json!({"clientId":client,"sessionId":session,"schema":"public","table":"orders"}),
    );
    assert_eq!(scope["role"], "ds_ai_meta");
    let mut grant = json!({"clientId":client,"scopeId":scope["id"],"columns":allowed["columns"],
                            "minutes":15,"reconnect":false,"consent":false});
    assert!(test_invoke(&window, "mcp_clients_grant", grant.clone()).is_err());
    grant["consent"] = true.into();
    desktop("mcp_clients_grant", grant);
    let result = exchange(&allowed);
    assert_ne!(result["isError"], true);
    let metadata: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        metadata["columns"],
        json!([
            {"name":"id","native_type":"bigint","nullable":false},
            {"name":"placed_at","native_type":"timestamp with time zone","nullable":false}
        ])
    );
    denied(exchange(
        &json!({"object":"reports.orders","columns":["id"]}),
    ));
    denied(exchange(
        &json!({"object":"public.orders","columns":["customer_id"]}),
    ));
    let held = block_on(hold_metadata(
        app.handle(),
        client.as_str().unwrap(),
        "public.orders",
        &["id", "placed_at"],
    ));
    desktop("mcp_clients_revoke", json!({"clientId":client}));
    assert!(!block_on(held), "A result escaped after revocation");
    denied(exchange(&allowed));
    drop(input);
    assert!(child.wait().unwrap().success());
    fs::write(root.join("passed"), []).unwrap();
}
