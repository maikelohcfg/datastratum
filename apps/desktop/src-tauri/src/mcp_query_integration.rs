//! Exercise the query grant and the fresh native editor through the desktop's real commands.
use crate::{editor_commands::test_invoke, mcp_clients::McpClients};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tauri::{Listener, Manager, WebviewWindow, async_runtime::block_on, test::MockRuntime};
use uuid::Uuid;

pub(super) fn exercise(
    window: &WebviewWindow<MockRuntime>,
    session: &str,
    client: Value,
    root: &Path,
    mut tool: impl FnMut(&str, Value) -> Value + Send,
) {
    let desktop =
        |cmd, args| test_invoke(window, cmd, args).unwrap_or_else(|e| panic!("{cmd}: {e}"));
    let denied = |v: Value| assert_eq!(v["isError"], true);
    let body = |v: Value| {
        assert_ne!(v["isError"], true, "{}", v["content"]);
        v["content"][0]["text"].as_str().unwrap().to_owned()
    };
    let (handoff, events) = mpsc::channel();
    window.listen("mcp-query-editor-request", move |e| {
        let _ = handoff.send(serde_json::from_str::<String>(e.payload()).unwrap());
    });
    let grant = |allow_editor: bool| {
        let scope = desktop(
            "mcp_query_scope",
            json!({"clientId":client,"sessionId":session,"schema":"public","table":"orders"}),
        );
        let review = desktop(
            "mcp_query_review",
            json!({"clientId":client,"scopeId":scope["id"],"columns":["id","status"],"afterKey":"9007199254740992"}),
        );
        let mut args = json!({"clientId":client,"reviewId":review["id"],"allowEditor":allow_editor,"consent":false});
        assert!(test_invoke(window, "mcp_query_grant", args.clone()).is_err());
        args["consent"] = json!(true);
        let state = desktop("mcp_query_grant", args);
        (
            state["clients"][0]["query"]["id"]
                .as_str()
                .unwrap()
                .to_owned(),
            review,
        )
    };
    let (first, review) = grant(false);
    let expected = review["resultJson"].as_str().unwrap();
    let plan: Value = serde_json::from_str(expected).unwrap();
    let nodes = plan["nodes"].as_array().unwrap();
    assert_eq!(plan.as_object().unwrap().len(), 1);
    assert_eq!(nodes.first().unwrap()["type"], "Limit");
    assert!(nodes.len() >= 2);
    for n in nodes {
        assert_eq!(n.as_object().unwrap().len(), 6);
        for key in ["type", "rows", "width", "startupCost", "totalCost"] {
            assert!(n[key].is_string());
        }
        assert!(n["depth"].is_u64());
    }
    for hidden in ["public", "orders", "status", "9007199254740992", "SELECT"] {
        assert!(!expected.contains(hidden));
    }
    let args = json!({"grant":first});
    let listed: Value = serde_json::from_str(&body(tool("list_query_grants", json!({})))).unwrap();
    assert_eq!(listed["grants"][0]["grant"], first);
    denied(tool("open_in_editor", args.clone()));
    denied(tool(
        "explain_query",
        json!({"grant":first,"sql":"SELECT 1"}),
    ));
    assert_eq!(body(tool("explain_query", args.clone())), expected);
    denied(tool("explain_query", args.clone()));
    denied(tool("open_in_editor", args));

    let (second, review) = grant(true);
    let args = json!({"grant":second});
    denied(tool("open_in_editor", args.clone()));
    assert_eq!(
        body(tool("explain_query", args.clone())),
        review["resultJson"]
    );
    let host = window.state::<crate::workspaces::Workspaces>().sole();
    let catalog = Uuid::parse_str(session).unwrap();
    let existing = block_on(host.open_editor(catalog)).unwrap();
    thread::scope(|threads| {
        let call = threads.spawn(|| tool("open_in_editor", args.clone()));
        let request = events
            .recv_timeout(Duration::from_secs(15))
            .expect("native draft handoff");
        let open = desktop("mcp_query_take", json!({"requestId":request}));
        assert_eq!(open["sessionId"], session);
        assert_eq!(open["sql"], review["sql"]);
        assert!(open["sql"].as_str().unwrap().contains("$1"));
        assert!(!open.to_string().contains("9007199254740992"));
        let sql = open["sql"].as_str().unwrap();
        let digest = format!("{:x}", Sha256::digest(sql.as_bytes()));
        assert_eq!(open["sqlFingerprint"], digest);
        assert_eq!(open["editor"]["batch"], Value::Null);
        let id = Uuid::parse_str(open["editor"]["editorId"].as_str().unwrap()).unwrap();
        assert_ne!(id.to_string(), existing.editor_id);
        assert!(block_on(host.editor(catalog, id)).is_err());
        let a = json!({"requestId":request,"sqlFingerprint":digest,"editorId":id});
        desktop("mcp_query_opened", a);
        assert!(
            block_on(host.editor(catalog, id))
                .unwrap()
                .peek()
                .batch
                .is_none()
        );
        assert_eq!(
            serde_json::from_str::<Value>(&body(call.join().unwrap())).unwrap(),
            json!({"opened":true})
        );
    });
    denied(tool("open_in_editor", args));
    let (mismatch, _) = grant(true);
    let args = json!({"grant":mismatch});
    let _ = body(tool("explain_query", args.clone()));
    thread::scope(|threads| {
        let call = threads.spawn(|| tool("open_in_editor", args.clone()));
        let Ok(request) = events.recv_timeout(Duration::from_secs(15)) else {
            panic!(
                "No editor event after plan delivery: {}",
                call.join().unwrap()
            );
        };
        let open = desktop("mcp_query_take", json!({"requestId":request}));
        let id = Uuid::parse_str(open["editor"]["editorId"].as_str().unwrap()).unwrap();
        assert_eq!(host.editor_adopted(catalog, id), Some(false));
        let wrong = json!({"requestId":request,"editorId":id,"sqlFingerprint":"0".repeat(64)});
        assert!(test_invoke(window, "mcp_query_opened", wrong).is_err());
        denied(call.join().unwrap());
        assert!(host.attached_editor(catalog, id).is_err());
        assert_eq!(
            host.editor_adopted(catalog, Uuid::parse_str(&existing.editor_id).unwrap()),
            Some(true)
        );
    });
    denied(tool("open_in_editor", args));
    let (third, _) = grant(false);
    let held = window.state::<McpClients>().hold_next_query_estimate();
    thread::scope(|threads| {
        let call = threads.spawn(|| tool("explain_query", json!({"grant":third})));
        block_on(async {
            tokio::time::timeout(Duration::from_secs(7), held.ready)
                .await
                .unwrap()
                .unwrap()
        });
        fs::write(root.join("revoke-column"), []).unwrap();
        let end = Instant::now() + Duration::from_secs(4);
        while !root.join("revoke-column-done").exists() {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(10));
        }
        let _ = held.release.send(());
        denied(call.join().unwrap());
    });
    denied(tool("explain_query", json!({"grant":third})));
}
