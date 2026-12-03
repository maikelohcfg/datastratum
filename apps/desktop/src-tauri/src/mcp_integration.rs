//! Installed third-party MCP client, real bridge, normal desktop commands and a TLS database fixture.
use crate::{
    editor_commands::test_invoke, mcp_clients::*, profile_fixture::connect_saved_fixture,
    profiles::Profiles, workbench::Workbench,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};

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
            mcp_clients_confirm,
            mcp_clients_decline,
            mcp_clients_scope,
            mcp_clients_grant,
            mcp_clients_revoke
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
    let desktop = |name, args| {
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
    let challenge = exchange(&serde_json::from_str(config).unwrap());
    let state = desktop("mcp_clients_state", json!({}));
    let pending = state["pending"].as_array().unwrap();
    assert_eq!(pending.len(), 1);
    let client = pending[0]["id"].clone();
    let allowed = json!({"object":"public.orders","columns":["id","placed_at"]});
    let denied = |result: Value| {
        assert_eq!(result["isError"], true);
        assert!(result["content"][0]["text"].as_str().unwrap().len() <= 150);
    };
    denied(exchange(&allowed));
    let pair = json!({"requestId":client,"code":challenge["code"]});
    let paired = desktop("mcp_clients_confirm", pair.clone());
    assert!(paired["pending"].as_array().unwrap().is_empty());
    assert!(test_invoke(&window, "mcp_clients_confirm", pair).is_err());
    denied(exchange(&allowed));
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
