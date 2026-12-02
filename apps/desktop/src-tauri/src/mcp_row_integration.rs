//! Exercise the authenticated companion, native desktop commands and a real Codex MCP client.
use crate::{
    editor_commands::test_invoke, mcp_clients::*, profile_fixture, profiles::Profiles,
    workbench::Workbench,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};

#[test]
#[ignore = "Run scripts/mcp_row_read_codex.py with the disposable TLS fixture and stock Codex"]
fn stock_client_reads_reviewed_page_once() {
    exercise(Feature::Read)
}

#[test]
#[ignore = "Run scripts/mcp_row_read_codex.py --query-plan with the disposable TLS fixture and stock Codex"]
fn stock_client_receives_estimate_and_opens_unsent_editor() {
    exercise(Feature::Estimate)
}

#[test]
#[ignore = "Run scripts/mcp_change_codex.py with the disposable staging fixture and stock Codex"]
fn stock_client_proposes_one_desktop_approved_staging_change() {
    exercise(Feature::Change)
}

#[derive(PartialEq)]
enum Feature {
    Read,
    Estimate,
    Change,
}

fn exercise(feature: Feature) {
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
        .manage(Workbench::new(None))
        .manage(McpClients::with_bridge(directory, bridge))
        .invoke_handler(tauri::generate_handler![
            mcp_clients_state,
            mcp_clients_confirm,
            mcp_row_scope,
            mcp_row_review,
            mcp_row_grant,
            mcp_row_revoke,
            mcp_query_scope,
            mcp_query_review,
            mcp_query_grant,
            mcp_query_revoke,
            mcp_query_take,
            mcp_query_opened,
            crate::table_commands::table_open,
            crate::table_commands::table_page,
            mcp_change_scope,
            mcp_change_grant,
            mcp_change_revoke,
            mcp_change_decide,
            mcp_change_verify,
            mcp_change_archive
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let desktop =
        |cmd, args| test_invoke(&window, cmd, args).unwrap_or_else(|e| panic!("{cmd}: {e}"));
    let (_, session) = block_on(profile_fixture::connect_fixture_fields(
        &app.state::<Workbench>(),
        &app.state::<Profiles>(),
        None,
        profile_fixture::fields(false),
    ));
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
        let mut line = String::new();
        assert!(output.read_line(&mut line).unwrap() > 0);
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let code = exchange(serde_json::from_str(config["configuration"].as_str().unwrap()).unwrap());
    let client = desktop("mcp_clients_state", json!({}))["pending"][0]["id"].clone();
    let mut tool = |name: &str, args: Value| exchange(json!({"tool":name,"arguments":args}));
    let denied = |r: Value| assert_eq!(r["isError"], true);
    let grants = |r: Value| {
        serde_json::from_str::<Value>(r["content"][0]["text"].as_str().unwrap()).unwrap()["grants"]
            .clone()
    };
    let discovery = match feature {
        Feature::Read => "list_row_read_grants",
        Feature::Estimate => "list_query_grants",
        Feature::Change => "list_change_grants",
    };
    denied(tool(discovery, json!({})));
    desktop(
        "mcp_clients_confirm",
        json!({"requestId":client,"code":code["code"]}),
    );
    assert_eq!(grants(tool(discovery, json!({}))), json!([]));
    if feature != Feature::Read {
        if feature == Feature::Change {
            crate::mcp_change_integration::exercise(&window, &session, client, &root, tool);
        } else {
            crate::mcp_query_integration::exercise(&window, &session, client, &root, tool);
        }
        drop(input);
        assert!(child.wait().unwrap().success());
        fs::write(root.join("passed"), []).unwrap();
        return;
    }
    let scope = || {
        desktop(
            "mcp_row_scope",
            json!({"clientId":client,"sessionId":session,"schema":"public","table":"orders"}),
        )
    };
    let args = |scope: &Value, columns: Value, after: Value, limit: u32| json!({"clientId":client,"scopeId":scope["id"],"columns":columns,"afterKey":after,"limit":limit});
    let s = scope();
    assert_eq!(s["role"], "ds_mcp_reader");
    assert_eq!(s["primaryKey"], "id");
    assert_eq!(s["columns"].as_array().unwrap().len(), 3);
    assert!(
        test_invoke(
            &window,
            "mcp_row_review",
            args(&s, json!(["id", "internal_note"]), Value::Null, 5)
        )
        .is_err()
    );
    assert!(
        test_invoke(
            &window,
            "mcp_row_review",
            args(&s, json!(["id", "status"]), json!("9007199254741002"), 1)
        )
        .is_err()
    );
    let reviewed = |after: Value| {
        let s = scope();
        desktop(
            "mcp_row_review",
            args(&s, json!(["id", "status", "is_gift"]), after, 5),
        )
    };
    let grant = |review: &Value| {
        let mut a = json!({"clientId":client,"reviewId":review["id"],"minutes":15,"consent":false});
        assert!(test_invoke(&window, "mcp_row_grant", a.clone()).is_err());
        a["consent"] = Value::Bool(true);
        desktop("mcp_row_grant", a)["clients"][0]["rowRead"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = reviewed(json!("9007199254740992"));
    let rows = serde_json::from_str::<Value>(first["resultJson"].as_str().unwrap()).unwrap();
    assert_eq!(rows["rows"].as_array().unwrap().len(), 5);
    assert_eq!(
        rows["rows"][0],
        json!(["9007199254740993", "row-reviewed-sentinel-4a9e", false])
    );
    assert_eq!(rows["rows"][2], json!(["9007199254740997", null, false]));
    let handle = grant(&first);
    assert_eq!(
        grants(tool("list_row_read_grants", json!({})))[0]["grant"],
        handle
    );
    denied(tool(
        "execute_read_query",
        json!({"grant":handle,"limit":10}),
    ));
    let response = tool("execute_read_query", json!({"grant":handle}));
    assert_eq!(response["content"][0]["text"], first["resultJson"]);
    denied(tool("execute_read_query", json!({"grant":handle})));
    let receipt = desktop("mcp_clients_state", json!({}));
    assert_eq!(receipt["clients"][0]["rowRead"]["status"], "delivered");
    assert_eq!(receipt["clients"][0]["rowRead"]["review"]["resultJson"], "");
    let empty = reviewed(json!(i64::MAX.to_string()));
    assert_eq!(empty["rowCount"], 0);
    let empty_id = grant(&empty);
    assert_eq!(
        tool("execute_read_query", json!({"grant":empty_id}))["content"][0]["text"],
        empty["resultJson"]
    );

    let signal = |name: &str| {
        fs::write(root.join(name), []).unwrap();
        let until = Instant::now() + Duration::from_secs(4);
        while !root.join(format!("{name}-done")).exists() {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(10));
        }
    };
    for change in ["revoke-grant", "change-row", "revoke-column"] {
        let id = grant(&reviewed(Value::Null));
        let held = app.state::<McpClients>().hold_next_row_read();
        thread::scope(|threads| {
            let call = threads.spawn(|| tool("execute_read_query", json!({"grant":id})));
            block_on(async {
                tokio::time::timeout(Duration::from_secs(5), held.ready)
                    .await
                    .unwrap()
                    .unwrap()
            });
            if change == "revoke-grant" {
                desktop("mcp_row_revoke", json!({"clientId":client,"grantId":id}));
            } else {
                signal(change);
            }
            let _ = held.release.send(());
            denied(call.join().unwrap());
        });
        denied(tool("execute_read_query", json!({"grant":id})));
        if change == "change-row" {
            signal("restore-row");
        }
    }
    assert_eq!(grants(tool("list_row_read_grants", json!({}))), json!([]));
    drop(input);
    assert!(child.wait().unwrap().success());
    fs::write(root.join("passed"), []).unwrap();
}
