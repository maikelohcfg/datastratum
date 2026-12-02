//! Drive a real Codex client from Table Data selection through a local decision and fresh verification.
use crate::{editor_commands::test_invoke, mcp_clients::McpClients};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindow, async_runtime::block_on, test::MockRuntime};
use uuid::Uuid;

fn signal(root: &Path, name: &str) {
    fs::write(root.join(name), []).unwrap();
    let end = Instant::now() + Duration::from_secs(8);
    while !root.join(format!("{name}-done")).exists() {
        assert!(Instant::now() < end, "fixture checkpoint {name}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn external(v: Value) -> Value {
    assert_ne!(v["isError"], true, "{}", v["content"]);
    let body = v["content"][0]["text"].as_str().unwrap();
    for private in [
        "local-original-180a",
        "local-competing-180a",
        "accepted-cell-81da",
        "recovered-cell-52be",
        "public.orders",
        "UPDATE ONLY",
        "ds_mcp_row_writer",
    ] {
        assert!(!body.contains(private));
    }
    serde_json::from_str(body).unwrap()
}

pub(super) fn exercise(
    window: &WebviewWindow<MockRuntime>,
    session: &str,
    client: Value,
    root: &Path,
    mut tool: impl FnMut(&str, Value) -> Value + Send,
) {
    let desktop =
        |cmd, args| test_invoke(window, cmd, args).unwrap_or_else(|e| panic!("{cmd}: {e}"));
    let tab = desktop(
        "table_open",
        json!({"sessionId":session,"schema":"public","name":"orders","requestId":Uuid::new_v4().to_string()}),
    );
    let tab_id = &tab["tabId"];
    let col = tab["columns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "status")
        .unwrap()["number"]
        .clone();
    let page = desktop(
        "table_page",
        json!({"sessionId":session,"tabId":tab_id,"requestId":Uuid::new_v4().to_string(),"query":{"filters":[],"order":[],"limit":5},"after":null}),
    );
    let rows = page["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    #[derive(Clone, Copy, PartialEq)]
    enum Case {
        Commit,
        Conflict,
        LostAcknowledgement,
        RevokeWhileStaged,
        Decline,
        WriterPermissionRemoved,
    }
    use Case::*;
    for (case, row_index, text) in [
        (Commit, 0, "accepted-cell-81da"),
        (Conflict, 1, "stale-cell-91d6"),
        (LostAcknowledgement, 2, "recovered-cell-52be"),
        (RevokeWhileStaged, 3, "revoked-cell-77a1"),
        (Decline, 4, "declined-cell-e307"),
        (WriterPermissionRemoved, 4, "withheld-cell-a218"),
    ] {
        let row = &rows[row_index];
        let scope_args = json!({"clientId":client,"sessionId":session,"tabId":tab_id,"rowId":row["rowId"],"column":col});
        if case == Commit {
            let mut altered = scope_args.clone();
            altered["rowId"] = json!(Uuid::new_v4().to_string());
            assert!(test_invoke(window, "mcp_change_scope", altered).is_err());
        }
        let scope = desktop("mcp_change_scope", scope_args);
        assert_eq!(scope["keyValue"], (1044 + row_index).to_string());
        assert_eq!(scope["expected"], "local-original-180a");
        assert_eq!(scope["writer"], "ds_mcp_row_writer");
        let mut grant_args = json!({"clientId":client,"scopeId":scope["id"],"consent":false});
        assert!(test_invoke(window, "mcp_change_grant", grant_args.clone()).is_err());
        grant_args["consent"] = true.into();
        let state = desktop("mcp_change_grant", grant_args);
        let grant = &state["clients"][0]["change"]["id"];
        assert_eq!(
            external(tool("list_change_grants", json!({})))["grants"][0]["grant"],
            *grant
        );
        let args = json!({"grant":grant,"replacement":{"type":"text","value":text}});
        if case == Commit {
            let mut altered = args.clone();
            altered["sql"] = json!("SELECT 1");
            assert_eq!(tool("propose_data_changes", altered)["isError"], true);
        }
        let proposed = external(tool("propose_data_changes", args.clone()));
        assert_eq!(tool("propose_data_changes", args)["isError"], true);
        let request = json!({"proposal":proposed["proposal"]});
        let pending = external(tool("request_execution", request.clone()));
        assert_eq!(
            external(tool("request_execution", request))["approval"],
            pending["approval"]
        );
        let approval = &pending["approval"];
        let approval_status = external(tool("get_approval_status", json!({"approval":approval})));
        assert_eq!(approval_status["status"], "pending");
        assert!(approval_status.get("job").is_none());
        let state = desktop("mcp_clients_state", json!({}));
        let review = &state["clients"][0]["change"];
        assert_eq!(review["replacement"], text);
        assert_eq!(review["scope"]["sql"], scope["sql"]);
        let decide = json!({"clientId":client,"approvalId":approval,"digest":review["digest"],"approve":case!=Decline});
        if case == Commit {
            signal(root, "assert-awaiting");
            let mut altered = decide.clone();
            altered["digest"] = json!("a different review");
            assert!(test_invoke(window, "mcp_change_decide", altered).is_err());
        }
        if case == Conflict {
            signal(root, "competing-update");
        }
        if case == LostAcknowledgement {
            window.state::<McpClients>().lose_next_change_commit();
        }
        if case == RevokeWhileStaged {
            let held = window.state::<McpClients>().hold_next_change_commit();
            thread::scope(|threads| {
                let result =
                    threads.spawn(|| test_invoke(window, "mcp_change_decide", decide.clone()));
                block_on(async {
                    tokio::time::timeout(Duration::from_secs(5), held.ready)
                        .await
                        .unwrap()
                        .unwrap()
                });
                desktop(
                    "mcp_change_revoke",
                    json!({"clientId":client,"grantId":grant}),
                );
                let _ = held.release.send(());
                let _ = result.join().unwrap();
            });
            assert_eq!(
                tool("get_approval_status", json!({"approval":approval}))["isError"],
                true
            );
            continue;
        }
        if case == WriterPermissionRemoved {
            signal(root, "revoke-writer");
            assert!(test_invoke(window, "mcp_change_decide", decide.clone()).is_err());
            let after = desktop("mcp_clients_state", json!({}));
            assert!(after["clients"][0]["change"]["jobId"].is_null());
            assert_eq!(after["clients"][0]["change"]["phase"], "denied");
            signal(root, "restore-writer");
            assert!(test_invoke(window, "mcp_change_decide", decide).is_err());
            continue;
        }
        desktop("mcp_change_decide", decide.clone());
        assert!(test_invoke(window, "mcp_change_decide", decide).is_err());
        let decision = external(tool("get_approval_status", json!({"approval":approval})));
        if case == Decline {
            assert_eq!(decision["status"], "declined");
            assert!(decision.get("job").is_none());
            continue;
        }
        let job = decision["job"].as_str().unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let job_status = loop {
            let receipt = external(tool("get_job_status", json!({"job":job})));
            if receipt["status"] != "running" {
                break receipt["status"].clone();
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(15));
        };
        let expected_status = match case {
            Commit => "committed",
            Conflict => "conflict",
            LostAcknowledgement => "commit_unknown",
            _ => unreachable!(),
        };
        assert_eq!(job_status, expected_status);
        if case == Conflict {
            let end = Instant::now() + Duration::from_secs(6);
            loop {
                let state = desktop("mcp_clients_state", json!({}));
                let change = &state["clients"][0]["change"];
                if change["observation"] == "different" {
                    assert_eq!(change["observed"], "local-competing-180a");
                    break;
                }
                assert!(Instant::now() < end, "fresh conflict observation");
                thread::sleep(Duration::from_millis(20));
            }
            desktop("mcp_change_archive", json!({"jobId":job}));
        } else if case == LostAcknowledgement {
            let observed = desktop("mcp_change_verify", json!({"jobId":job}));
            assert_eq!(observed["clients"][0]["change"]["observation"], "intended");
            assert_eq!(observed["clients"][0]["change"]["observed"], text);
            assert_eq!(
                external(tool("get_job_status", json!({"job":job})))["status"],
                "commit_unknown"
            );
        }
    }
}
