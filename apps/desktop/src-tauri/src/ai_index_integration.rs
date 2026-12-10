//! Exercise a live provider proposal, human decision and fresh PostgreSQL verification.
use crate::{
    ai_context::*, editor_commands::test_invoke, index_proposals::*,
    profile_fixture::connect_saved_fixture, profiles::Profiles, workbench::Workbench,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};

pub(super) async fn pause_after_plan_check() {
    let Some(dir) = env::var_os("DS_INDEX_REVOKE_DIR").map(PathBuf::from) else {
        return;
    };
    fs::write(dir.join("revoke-now"), []).unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while !dir.join("revoked").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the fixture did not revoke metadata authority");
}

#[test]
#[ignore = "Run scripts/ai_index_acceptance.py with its disposable PostgreSQL and loopback model"]
fn reviewed_model_proposal() {
    const REPLY_CALLBACK: u32 = 42;
    let root = PathBuf::from(env::var_os("DS_INDEX_AI_ROOT").unwrap());
    let state = root.join("state");
    let app = mock_builder()
        .channel_interceptor(|webview, callback, _, _| {
            assert_eq!(webview.label(), "main");
            assert_eq!(callback.0, REPLY_CALLBACK);
            true
        })
        .manage(Profiles::with_fixture_ca(
            state.clone(),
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
        .manage(IndexProposals::new(state.clone()))
        .manage(AiContexts::new(state))
        .invoke_handler(tauri::generate_handler![
            ai_context_open,
            ai_context_review,
            ai_context_allow,
            ai_context_send,
            index_proposal_list,
            index_proposal_status,
            index_proposal_approve,
            index_proposal_decline,
            index_proposal_verify
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let (_, session) = block_on(connect_saved_fixture(
        &app.state::<crate::workspaces::Workspaces>().sole(),
        &app.state::<Profiles>(),
        None,
    ));
    let invoke = |cmd, args| test_invoke(&window, cmd, args);
    let call = |cmd, args| invoke(cmd, args).unwrap_or_else(|e| panic!("{cmd} failed: {e}"));
    let entry = call(
        "ai_context_open",
        json!({"sessionId":session,"schema":"public","table":"orders"}),
    );
    let ids = ["id", "customer_id", "placed_at"];
    let local = entry["recipients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["local"] == true)
        .unwrap();
    let default_prompt = env::var_os("DS_INDEX_DEFAULT_PROMPT").is_some();
    let prompt = if default_prompt {
        "Inspect the estimated plan for the selected query on public.orders and propose an index if appropriate."
    } else {
        "Use estimate_index_query with the selected object and columns to inspect latest orders for one customer. After receiving the plan use propose_index with this object and the two keys customer_id and placed_at to request a staging B-tree review."
    };
    let first = call(
        "ai_context_review",
        json!({"sessionId":session,"contextId":entry["id"],"localOnly":true,
        "recipientId":local["id"],"columns":ids,"indexQuery":{"projection":ids[0],"equality":ids[1],"ordering":ids[2],"value":"11"},
        "prompt":prompt}),
    );
    let dispatch = |v: &Value| {
        call(
            "ai_context_send",
            json!({"sessionId":session,"turnId":v["id"],"consentId":v["disclosure"]["id"],
                "reply":format!("__CHANNEL__:{REPLY_CALLBACK}")}),
        )
    };
    let save = |name: &str, v: &Value| {
        fs::write(root.join(name), v["disclosure"]["body"].as_str().unwrap()).unwrap()
    };
    assert_eq!(first["phase"], "firstReview");
    save("first", &first);
    let requested = dispatch(&first);
    assert_eq!(
        requested["phase"], "toolRequested",
        "{}",
        requested["message"]
    );
    let next = call(
        "ai_context_allow",
        json!({"sessionId":session,"turnId":requested["id"]}),
    );
    assert_eq!(next["phase"], "metadataReview", "{}", next["message"]);
    assert!(!next["plan"].as_array().unwrap().is_empty());
    save("second", &next);
    let result = dispatch(&next);
    if env::var_os("DS_INDEX_REVOKE_DIR").is_some() {
        assert_eq!(result["phase"], "stale", "{}", result["message"]);
        assert!(result["proposalId"].is_null());
        return;
    }
    assert_eq!(result["phase"], "completed", "{}", result["message"]);
    if default_prompt && result["proposalId"].is_null() {
        assert!(!result["message"].as_str().unwrap().trim().is_empty());
        fs::write(root.join("answer-only"), []).unwrap();
        return;
    }
    let id = result["proposalId"]
        .as_str()
        .expect("The provider did not request a proposal");
    let args = json!({"sessionId":session,"proposalId":id});
    let before = call("index_proposal_status", args.clone());
    assert_eq!(before["phase"], "review", "{}", before["message"]);
    assert_eq!(before["writer"], "ds_index_writer");
    assert_eq!(before["plan"], next["plan"]);
    assert!(!before["sql"].as_str().unwrap().is_empty());
    assert!(
        invoke(
            "index_proposal_approve",
            json!({"sessionId":session,"proposalId":id,"digest":"changed"})
        )
        .is_err()
    );
    fs::write(root.join("review-ready"), []).unwrap();
    let timeout = Instant::now() + Duration::from_secs(15);
    while !root.join("index-absent").exists() {
        assert!(Instant::now() < timeout);
        std::thread::sleep(Duration::from_millis(50));
    }
    let approve = json!({"sessionId":session,"proposalId":id,"digest":before["digest"]});
    let _ = call("index_proposal_approve", approve.clone());
    let timeout = Instant::now() + Duration::from_secs(45);
    loop {
        let view = call("index_proposal_status", args.clone());
        match view["phase"].as_str() {
            Some("ack") => break,
            Some("running") if Instant::now() < timeout => {
                std::thread::sleep(Duration::from_millis(50))
            }
            _ => panic!(
                "Unexpected build result: {} {}",
                view["phase"], view["message"]
            ),
        }
    }
    let verified = call("index_proposal_verify", args);
    assert_eq!(verified["phase"], "verified", "{}", verified["message"]);
    fs::write(root.join("verified"), []).unwrap();
}
