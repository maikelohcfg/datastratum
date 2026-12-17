//! Installed Codex, real bridge processes, the real desktop pairing registry and
//! the bridge's own native code window. No database is involved.
use super::*;
use crate::editor_commands::test_invoke;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};
use tauri::{Manager, WebviewWindowBuilder, test::mock_builder};

#[test]
#[ignore = "Run scripts/mcp_codex_acceptance.py --pairing on an unlocked macOS desktop"]
fn stock_codex_pairs_on_demand() {
    let root = PathBuf::from(env::var_os("DS_MCP_ACCEPTANCE_ROOT").unwrap());
    let conversations: u64 = env::var("DS_MCP_CONVERSATIONS")
        .map_or(3, |n| n.parse().unwrap());
    // Without a display the companion's code helper records a marker instead
    // of drawing its window; window presence and focus are then not checked.
    let recorded = env::var_os("DS_MCP_RECORDED_WINDOWS").is_some();
    let window_shown = |shown: &Value| {
        if recorded {
            assert_eq!(shown["recorded"], true, "{shown}");
            eprintln!("Code window replaced by the recorder: its helper ran, nothing was drawn.");
        } else {
            assert_eq!(shown["visible"], true);
            assert_eq!(
                shown["active"], false,
                "the code window must not take focus"
            );
        }
    };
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
        .manage(Profiles::new(directory.clone()))
        .manage(crate::workspaces::Workspaces::single(Workbench::new(None)))
        .manage(McpClients::with_bridge(directory, binary))
        .invoke_handler(tauri::generate_handler![
            mcp_clients_state,
            mcp_clients_review,
            mcp_clients_confirm,
            mcp_clients_reject,
            mcp_clients_dismiss,
            mcp_inbox
        ])
        .build(crate::desktop_context())
        .unwrap();
    start_mcp_host(app.handle().clone());
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let desktop = |name: &str, args| {
        test_invoke(&window, name, args).unwrap_or_else(|e| panic!("{name} failed: {e}"))
    };
    let config = desktop("mcp_clients_state", json!({}))["configuration"]
        .as_str()
        .expect("Missing installed bridge configuration")
        .to_owned();
    let script =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../scripts/mcp_codex_acceptance.py");
    let mut child = Command::new("python3")
        .arg(script)
        .arg("--pairing-agent")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut agent = |request: Value| {
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(
            output.read_line(&mut line).unwrap() > 0,
            "The agent stopped"
        );
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let pending = |state: &Value| state["pending"].as_array().unwrap().clone();
    let authorization = |reply: &Value| {
        reply["result"]["structuredContent"]["authorization"]
            .as_str()
            .unwrap_or("")
            .to_owned()
    };
    macro_rules! tool {
        ($thread:expr, $name:expr) => {
            agent(json!({"thread":$thread,"tool":$name}))
        };
    }

    // Every conversation starts its own bridge. Nothing reaches the operator.
    assert_eq!(agent(serde_json::from_str(&config).unwrap())["ready"], true);
    let started = tool!(u32::MAX, "");
    assert_eq!(started["bridges"], conversations, "{started}");
    assert_eq!(started["helpers"], 0);
    let state = desktop("mcp_clients_state", json!({}));
    assert!(pending(&state).is_empty());
    assert!(
        desktop("mcp_inbox", json!({}))["pairing"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let context = tool!(1, "get_session_context");
    assert_eq!(context["result"]["isError"], false);
    assert_eq!(authorization(&context), "not_requested");
    assert!(pending(&desktop("mcp_clients_state", json!({}))).is_empty());

    // A protected call creates one request at once; repeats reuse it.
    let first = tool!(0, "list_connections");
    assert!(first["seconds"].as_f64().unwrap() < 5.0, "{first}");
    assert_eq!(first["result"]["isError"], true);
    assert_eq!(authorization(&first), "pending");
    for name in ["request_access", "request_access", "list_connections"] {
        assert_eq!(authorization(&tool!(0, name)), "pending");
    }
    let requests = pending(&desktop("mcp_clients_state", json!({})));
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["phase"], "waiting");
    assert_eq!(tool!(u32::MAX, "")["helpers"], 0, "no code before review");

    // Review shows the code only in that bridge's window, without focus.
    let id = requests[0]["id"].clone();
    let reviewed = desktop("mcp_clients_review", json!({"requestId":id}));
    assert_eq!(pending(&reviewed)[0]["phase"], "codeShown");
    let shown = agent(json!({"op":"code"}));
    window_shown(&shown);
    // Reviewing again shows the same code in the same single helper.
    let again = desktop("mcp_clients_review", json!({"requestId":id}));
    assert_eq!(pending(&again)[0]["attemptsLeft"], 3);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(tool!(u32::MAX, "")["helpers"], 1, "one code window");
    // The operator reads the window. Without Accessibility for the reader, use
    // the test-only native accessor for the same, already shown code.
    let code = match shown["code"].as_str() {
        Some(code) => code.to_owned(),
        None => {
            eprintln!(
                "Code read from native fixture state: the window reader lacks Accessibility."
            );
            app.state::<McpClients>()
                .fixture_pairing_code()
                .filter(|(request, _)| *request == id)
                .expect("shown code")
                .1
        }
    };
    assert!(!reviewed.to_string().contains(&code));
    assert!(!desktop("mcp_inbox", json!({})).to_string().contains(&code));
    let wrong = if code == "000000" { "111111" } else { "000000" };
    assert!(
        test_invoke(
            &window,
            "mcp_clients_confirm",
            json!({"requestId":id,"code":wrong})
        )
        .is_err()
    );
    let after = desktop("mcp_clients_confirm", json!({"requestId":id,"code":code}));
    assert!(pending(&after).is_empty());
    assert!(!after.to_string().contains(&code));
    assert_eq!(agent(json!({"op":"closed"}))["helpers"], 0);
    let context = tool!(0, "get_session_context");
    assert_eq!(context["result"]["isError"], false, "{context}");
    assert_eq!(
        serde_json::from_str::<Value>(context["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()["status"],
        "paired"
    );

    // Two other conversations with the same label are grouped, decided apart.
    assert_eq!(authorization(&tool!(1, "request_access")), "pending");
    assert_eq!(authorization(&tool!(2, "request_access")), "pending");
    let both = pending(&desktop("mcp_clients_state", json!({})));
    assert_eq!(both.len(), 2);
    assert_eq!(both[0]["group"], both[1]["group"]);
    let dismissed = desktop("mcp_clients_dismiss", json!({"requestId":both[0]["id"]}));
    assert_eq!(pending(&dismissed).len(), 2, "dismiss keeps the request");
    desktop("mcp_clients_review", json!({"requestId":both[1]["id"]}));
    window_shown(&agent(json!({"op":"code"})));
    desktop("mcp_clients_reject", json!({"requestId":both[1]["id"]}));
    assert_eq!(agent(json!({"op":"closed"}))["helpers"], 0);
    let left = pending(&desktop("mcp_clients_state", json!({})));
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["id"], both[0]["id"]);
    // The paired conversation is unaffected by the rejection.
    assert_eq!(tool!(0, "get_session_context")["result"]["isError"], false);
    let rejected: Vec<_> = (1..=2)
        .map(|thread| authorization(&tool!(thread, "request_access")))
        .collect();
    assert!(rejected.contains(&"rejected".to_owned()), "{rejected:?}");
    assert!(rejected.contains(&"pending".to_owned()), "{rejected:?}");

    // The other conversations never asked: still exactly one request.
    assert_eq!(pending(&desktop("mcp_clients_state", json!({}))).len(), 1);

    // Ending the assistant ends its requests.
    let quit = agent(json!({"op":"quit"}));
    assert_eq!(quit["bridges"], 0);
    let start = Instant::now();
    while !pending(&desktop("mcp_clients_state", json!({}))).is_empty() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    fs::write(root.join("passed"), b"").unwrap();
}
