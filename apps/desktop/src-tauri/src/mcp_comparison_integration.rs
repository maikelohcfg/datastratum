//! Stock Codex uses STDIO to compare real saved captures and open their existing M4 plan.
use crate::{
    editor_commands::test_invoke,
    mcp_clients::*,
    profile_fixture,
    profiles::Profiles,
    workbench::{
        Workbench,
        snapshots::{self, Snapshots},
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tauri::{Listener, Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};
use uuid::Uuid;

#[test]
#[ignore = "Run scripts/mcp_comparison_codex.py with its disposable databases and installed Codex client"]
fn stock_client_compares_and_opens() {
    let root = PathBuf::from(env::var_os("DS_MCP_ACCEPTANCE_ROOT").unwrap());
    let directory = root.join("state");
    fs::create_dir(&directory).unwrap();
    let bridge = env::current_exe()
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
        .manage(Snapshots::open(&directory))
        .manage(McpClients::with_bridge(directory, bridge))
        .invoke_handler(tauri::generate_handler![
            snapshots::snapshot_start,
            snapshots::snapshot_status,
            snapshots::comparison::migration::migration_plan_page,
            mcp_clients_state,
            mcp_clients_review,
            mcp_clients_confirm,
            mcp_comparison_captures,
            mcp_comparison_review,
            mcp_comparison_grant,
            mcp_comparison_revoke,
            mcp_comparison_take,
            mcp_comparison_opened
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let (handoff, events) = mpsc::channel();
    window.listen("mcp-migration-request", move |e| {
        let _ = handoff.send(serde_json::from_str::<String>(e.payload()).unwrap());
    });
    let desktop =
        |cmd, args| test_invoke(&window, cmd, args).unwrap_or_else(|err| panic!("{cmd}: {err}"));
    let capture = |db: &str| {
        let mut fields = profile_fixture::fields(false);
        fields.database = db.into();
        fields.name = db.into();
        let (_, session) = block_on(profile_fixture::connect_fixture_fields(
            &app.state::<crate::workspaces::Workspaces>().sole(),
            &app.state::<Profiles>(),
            None,
            fields,
        ));
        let request = Uuid::new_v4().to_string();
        let start = desktop(
            "snapshot_start",
            json!({"sessionId":session,"requestId":request,"schema":"dispatch"}),
        );
        assert_ne!(start["phase"], "failed", "{}", start["error"]);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let job = desktop(
                "snapshot_status",
                json!({"sessionId":session,"requestId":request}),
            );
            match job["phase"].as_str() {
                Some("completed") => break job["receipt"]["id"].as_str().unwrap().to_owned(),
                Some("capturing") if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(25))
                }
                _ => panic!("capture failed: {}", job["error"]),
            }
        }
    };
    let reference = capture("orders_dev");
    let _ = block_on(app.state::<crate::workspaces::Workspaces>().sole().close());
    let target = capture("orders_staging");
    start_mcp_host(app.handle().clone());
    let config = desktop("mcp_clients_state", json!({}));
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
    let mut exchange = |request: Value| {
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut text = String::new();
        assert!(output.read_line(&mut text).unwrap() > 0);
        serde_json::from_str::<Value>(&text).unwrap()
    };
    // Asking for access creates the request; only Review request shows a code.
    let asked = exchange(serde_json::from_str(config["configuration"].as_str().unwrap()).unwrap());
    assert!(asked.to_string().contains("authorization_required"));
    let client = desktop("mcp_clients_state", json!({}))["pending"][0]["id"].clone();
    desktop("mcp_clients_review", json!({"requestId":client}));
    let code = crate::mcp_integration::shown_code(&app, &client, exchange(json!({"op":"code"})));
    let mut tool = |name: &str, args: Value| exchange(json!({"tool":name,"arguments":args}));
    let contents = |v: Value| -> Value {
        assert_ne!(v["isError"], true, "{}", v["content"]);
        serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let denied = |v: Value| assert_eq!(v["isError"], true, "{}", v["content"]);
    denied(tool("list_comparison_grants", json!({})));
    desktop(
        "mcp_clients_confirm",
        json!({"requestId":client,"code":code}),
    );
    assert_eq!(
        contents(tool("list_comparison_grants", json!({}))),
        json!({"grants":[]})
    );
    let choices = desktop("mcp_comparison_captures", json!({"clientId":client}));
    assert_eq!(choices["items"].as_array().unwrap().len(), 2);
    let grant = |proposal: bool| {
        let review = desktop(
            "mcp_comparison_review",
            json!({"clientId":client,"referenceId":reference,"targetId":target}),
        );
        assert_eq!(review["canPropose"], true);
        let mut args = json!({"clientId":client,"reviewId":review["id"],"allowProposal":proposal,"consent":false,"minutes":15});
        assert!(test_invoke(&window, "mcp_comparison_grant", args.clone()).is_err());
        args["consent"] = json!(true);
        let state = desktop("mcp_comparison_grant", args);
        let handle = state["clients"][0]["comparison"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        (handle, review["resultJson"].as_str().unwrap().to_owned())
    };
    let revoke = |handle: &str| {
        desktop(
            "mcp_comparison_revoke",
            json!({"clientId":client,"grantId":handle}),
        );
    };
    let (first, body) = grant(false);
    let observed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(observed["observations"].as_array().unwrap().len(), 8);
    let checksum = format!("{:x}", Sha256::digest(body.as_bytes()));
    let compare = |id: &str| json!({"grant":id});
    let propose = |id: &str| json!({"grant":id,"comparison":checksum});
    assert_eq!(
        contents(tool("list_comparison_grants", json!({})))["grants"][0]["grant"],
        first
    );
    assert_eq!(
        tool("compare_schemas", compare(&first))["content"][0]["text"],
        body
    );
    denied(tool("propose_migration", propose(&first)));
    revoke(&first);
    denied(tool("compare_schemas", compare(&first)));
    let (second, again) = grant(true);
    assert_eq!(body, again);
    denied(tool("propose_migration", propose(&second)));
    assert_eq!(
        tool("compare_schemas", compare(&second))["content"][0]["text"],
        body
    );
    denied(tool(
        "propose_migration",
        json!({"grant":second,"comparison":"0".repeat(64)}),
    ));
    thread::scope(|scope| {
        let call = scope.spawn(|| tool("propose_migration", propose(&second)));
        let request = events
            .recv_timeout(Duration::from_secs(12))
            .expect("native plan handoff");
        let plan = desktop("mcp_comparison_take", json!({"requestId":request}));
        assert_eq!(plan["reference"]["id"], reference);
        assert_eq!(plan["target"]["id"], target);
        let actual = desktop(
            "migration_plan_page",
            json!({"referenceId":reference,"targetId":target,"section":"steps","offset":0}),
        );
        assert_eq!(actual["planFingerprint"], plan["planFingerprint"]);
        // The current planner also covers the fixture's changed index and
        // foreign key. The reviewed plan includes both drop/create pairs.
        assert_eq!(actual["stepCount"], 7);
        assert!(!actual["destructiveSteps"].as_array().unwrap().is_empty());
        desktop("mcp_comparison_opened", json!({"requestId":request}));
        assert_eq!(contents(call.join().unwrap()), json!({"opened":true}));
    });
    let held = app.state::<McpClients>().hold_next_comparison();
    thread::scope(|scope| {
        let call = scope.spawn(|| tool("compare_schemas", compare(&second)));
        block_on(async {
            tokio::time::timeout(Duration::from_secs(12), held.ready)
                .await
                .unwrap()
                .unwrap()
        });
        revoke(&second);
        let _ = held.release.send(());
        denied(call.join().unwrap());
    });
    let (third, _) = grant(false);
    let held = app.state::<McpClients>().hold_next_comparison();
    thread::scope(|scope| {
        let call = scope.spawn(|| tool("compare_schemas", compare(&third)));
        block_on(async {
            tokio::time::timeout(Duration::from_secs(12), held.ready)
                .await
                .unwrap()
                .unwrap()
        });
        fs::write(root.join("revoke-privilege"), []).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !root.join("privilege-revoked").exists() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        let _ = held.release.send(());
        denied(call.join().unwrap());
    });
    drop(input);
    assert!(child.wait().unwrap().success());
    fs::write(root.join("passed"), []).unwrap();
}
