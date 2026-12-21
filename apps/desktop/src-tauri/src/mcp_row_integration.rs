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

#[test]
#[ignore = "Run scripts/mcp_catalog_codex.py against the disposable PostgreSQL TLS fixture"]
fn stock_client_reads_only_reviewed_physical_relationship() {
    exercise(Feature::Catalog)
}
#[derive(PartialEq)]
enum Feature {
    Catalog,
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
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .manage(McpClients::with_bridge(directory, bridge))
        .invoke_handler(tauri::generate_handler![
            crate::mcp_clients::catalog::mcp_catalog_scope,
            crate::mcp_clients::catalog::mcp_catalog_review,
            crate::mcp_clients::catalog::mcp_catalog_grant,
            crate::mcp_clients::catalog::mcp_catalog_status,
            crate::mcp_clients::catalog::mcp_catalog_revoke,
            mcp_clients_state,
            mcp_clients_review,
            mcp_clients_confirm,
            mcp_clients_scope,
            mcp_clients_grant,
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
        &app.state::<crate::workspaces::Workspaces>().sole(),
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
    // Asking for access creates the request; only Review request shows a code.
    let asked = exchange(serde_json::from_str(config["configuration"].as_str().unwrap()).unwrap());
    assert!(asked.to_string().contains("authorization_required"));
    let client = desktop("mcp_clients_state", json!({}))["pending"][0]["id"].clone();
    desktop("mcp_clients_review", json!({"requestId":client}));
    let code = crate::mcp_integration::shown_code(&app, &client, exchange(json!({"op":"code"})));
    let mut tool = |name: &str, args: Value| exchange(json!({"tool":name,"arguments":args}));
    let denied = |r: Value| assert_eq!(r["isError"], true);
    let grants = |r: Value| {
        serde_json::from_str::<Value>(r["content"][0]["text"].as_str().unwrap()).unwrap()["grants"]
            .clone()
    };
    let discovery = match feature {
        Feature::Catalog => "list_connections",
        Feature::Read => "list_row_read_grants",
        Feature::Estimate => "list_query_grants",
        Feature::Change => "list_change_grants",
    };
    denied(tool(discovery, json!({})));
    desktop(
        "mcp_clients_confirm",
        json!({"requestId":client,"code":code}),
    );
    if feature == Feature::Catalog {
        catalog_check(&window, &session, client, &root, tool);
        drop(input);
        assert!(child.wait().unwrap().success());
        fs::write(root.join("passed"), []).unwrap();
        return;
    }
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

fn catalog_check(
    window: &tauri::WebviewWindow<tauri::test::MockRuntime>,
    session: &str,
    client: Value,
    root: &std::path::Path,
    mut tool: impl FnMut(&str, Value) -> Value,
) {
    let desktop = |cmd, args| test_invoke(window, cmd, args).unwrap();
    let payload = |v: Value| {
        assert_ne!(v["isError"], true, "{}", v["content"]);
        serde_json::from_str::<Value>(v["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let empty = |v: Value| assert_eq!(payload(v), json!({"connections":[]}));
    empty(tool("list_connections", json!({})));
    let old_scope = desktop(
        "mcp_clients_scope",
        json!({"clientId":client,"sessionId":session,"schema":"public","table":"orders"}),
    );
    desktop(
        "mcp_clients_grant",
        json!({"clientId":client,"scopeId":old_scope["id"],"columns":["id"],"minutes":15,"reconnect":false,"consent":true}),
    );
    empty(tool("list_connections", json!({})));
    let create = || {
        let scope = desktop(
            "mcp_catalog_scope",
            json!({"clientId":client,"sessionId":session,"fromSchema":"public","fromTable":"order_lines","toSchema":"public","toTable":"orders"}),
        );
        assert_eq!(scope["edges"].as_array().unwrap().len(), 1);
        assert_eq!(
            scope["edges"][0]["pairs"],
            json!([{"from":"tenant","to":"tenant"},{"from":"order_id","to":"id"}])
        );
        let review = desktop(
            "mcp_catalog_review",
            json!({"clientId":client,"scopeId":scope["id"],"constraint":"line_order"}),
        );
        let make = |consent| json!({"clientId":client,"reviewId":review["id"],"consent":consent});
        assert!(test_invoke(window, "mcp_catalog_grant", make(false)).is_err());
        let grant = desktop("mcp_catalog_grant", make(true));
        (
            grant,
            serde_json::from_str::<Value>(review["disclosureJson"].as_str().unwrap()).unwrap(),
        )
    };
    let action = |name: &str| {
        fs::write(root.join(name), []).unwrap();
        let until = Instant::now() + Duration::from_secs(15);
        while !root.join(format!("{name}.done")).exists() {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(30));
        }
    };
    let (grant, preview) = create();
    let ops = [
        "list_connections",
        "get_connection_capabilities",
        "list_objects",
        "get_relationships",
    ];
    for name in ops {
        let args = if name == "list_connections" {
            json!({})
        } else {
            json!({"connection":grant["id"]})
        };
        assert_eq!(payload(tool(name, args)), preview[name]);
    }
    assert_eq!(
        tool("list_objects", json!({"connection":uuid::Uuid::new_v4()}))["isError"],
        true
    );
    assert_eq!(
        tool(
            "get_relationships",
            json!({"connection":grant["id"],"table":"private_table"})
        )["isError"],
        true
    );
    action("restrict-pair");
    assert_eq!(
        tool("get_relationships", json!({"connection":grant["id"]}))["isError"],
        true
    );
    assert_eq!(
        desktop("mcp_catalog_status", json!({"clientId":client}))["status"],
        "changed"
    );
    empty(tool("list_connections", json!({})));
    action("restore-pair");
    let (second, _) = create();
    action("replace-fk");
    assert_eq!(
        tool("list_objects", json!({"connection":second["id"]}))["isError"],
        true
    );
    let (third, _) = create();
    // The revoke answers nothing; the page reads the receipt through its status command.
    assert_eq!(
        desktop(
            "mcp_catalog_revoke",
            json!({"clientId":client,"grantId":third["id"]})
        ),
        Value::Null
    );
    let receipt = desktop("mcp_catalog_status", json!({"clientId":client}));
    assert_eq!(
        (&receipt["id"], &receipt["status"]),
        (&third["id"], &json!("revoked"))
    );
    assert_eq!(
        tool("get_relationships", json!({"connection":third["id"]}))["isError"],
        true
    );
    empty(tool("list_connections", json!({})));
}
