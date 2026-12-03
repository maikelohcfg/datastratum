//! Exercise normal Tauri commands against a saved PostgreSQL profile and an HTTP provider.
use crate::{
    ai_context::*, editor_commands::test_invoke, profile_fixture::connect_saved_fixture,
    profiles::Profiles, workbench::Workbench,
};
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};
use uuid::Uuid;

#[test]
#[ignore = "Run scripts/ai_context_acceptance.py against its disposable TLS PostgreSQL server"]
fn saved_profile_two_disclosures() {
    let root = PathBuf::from(env::var_os("DS_AI_ACCEPTANCE_ROOT").unwrap());
    let state = root.join("state");
    let app = mock_builder()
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
        .manage(AiContexts::new(state))
        .invoke_handler(tauri::generate_handler![
            crate::schema_objects,
            ai_context_open,
            ai_context_review,
            ai_context_send,
            ai_context_allow,
            ai_context_stop,
            ai_context_status,
            ai_context_release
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
    let invoke = |name, args| test_invoke(&window, name, args);
    let call = |name, args| invoke(name, args).unwrap_or_else(|e| panic!("{name} failed: {e}"));
    let other = call(
        "ai_context_open",
        json!({"sessionId":session,"schema":"reports","table":"orders"}),
    );
    assert_eq!(
        other["columns"],
        json!([{"name":"archived_key","nativeType":"uuid","nullable":false}])
    );
    call(
        "ai_context_release",
        json!({"sessionId":session,"contextId":other["id"]}),
    );
    let entry = call(
        "ai_context_open",
        json!({"sessionId": session,"schema":"public","table":"orders"}),
    );
    assert_eq!(entry["role"], "ds_ai_meta");
    let names: Vec<_> = entry["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["id", "customer_id", "placed_at"]);
    let recipient = entry["recipients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["local"] == true)
        .unwrap();
    let prompt = "Use describe_object once for exactly the selected columns of public.orders. Explain their native types and whether they accept nulls.";
    let review_args = |text: &str, cols: Value| {
        json!({"sessionId":session,"contextId":entry["id"],"localOnly":true,
        "recipientId":recipient["id"],"columns":cols,"prompt":text})
    };
    let review = |text: &str| call("ai_context_review", review_args(text, json!(names)));
    let turn_args = |turn: &Value| json!({"sessionId":session,"turnId":turn["id"]});
    let dispatch = |turn: &Value| json!({"sessionId":session,"turnId":turn["id"],"consentId":turn["disclosure"]["id"]});
    assert!(
        invoke(
            "ai_context_review",
            review_args(prompt, json!(["private_memo"]))
        )
        .is_err()
    );
    let first = review(prompt);
    assert_eq!(first["phase"], "firstReview");
    assert!(
        invoke(
            "ai_context_send",
            json!({"sessionId":session,"turnId":first["id"],"consentId":Uuid::new_v4()})
        )
        .is_err()
    );
    assert!(
        invoke(
            "ai_context_status",
            json!({"sessionId":Uuid::new_v4(),"turnId":first["id"]})
        )
        .is_err()
    );
    let record = |name: &str, turn: &Value| {
        let bytes = turn["disclosure"]["body"].as_str().unwrap().as_bytes();
        assert_eq!(
            Some(bytes.len() as u64),
            turn["disclosure"]["bytes"].as_u64()
        );
        fs::write(root.join(name), bytes).unwrap();
    };
    record("first-reviewed.json", &first);
    let requested = call("ai_context_send", dispatch(&first));
    assert_eq!(
        requested["phase"], "toolRequested",
        "{}",
        requested["message"]
    );
    assert!(invoke("ai_context_send", dispatch(&first)).is_err());
    let metadata = call("ai_context_allow", turn_args(&first));
    assert_eq!(
        metadata["phase"], "metadataReview",
        "{}",
        metadata["message"]
    );
    assert_eq!(metadata["metadata"].as_array().unwrap().len(), 3);
    for (column, ty) in metadata["metadata"].as_array().unwrap().iter().zip([
        "bigint",
        "bigint",
        "timestamp with time zone",
    ]) {
        assert_eq!(column["nativeType"], ty);
        assert_eq!(column["nullable"], false);
    }
    record("second-reviewed.json", &metadata);
    assert!(invoke("ai_context_allow", turn_args(&first)).is_err());
    let done = call("ai_context_send", dispatch(&metadata));
    assert_eq!(done["phase"], "completed", "{}", done["message"]);
    assert!(!done["message"].as_str().unwrap().trim().is_empty());
    assert!(invoke("ai_context_send", dispatch(&metadata)).is_err());
    assert_eq!(
        call("ai_context_status", turn_args(&first))["phase"],
        "completed"
    );
    assert_eq!(done["task"], "explain");
    assert!(done["sqlDraft"].is_null());

    // A draft turn sends the same two reviewed requests. Its reply is offered to an SQL editor
    // only when it is exactly one SELECT statement. Nothing in this path runs the statement.
    let draft_args = |text: &str, task: &str| {
        let mut args = review_args(text, json!(names));
        args["task"] = json!(task);
        args
    };
    assert!(invoke("ai_context_review", draft_args("draft", "index")).is_err());
    let mut mixed = draft_args("draft", "draft");
    mixed["indexQuery"] =
        json!({"projection":"id","equality":"customer_id","ordering":"placed_at","value":"1"});
    assert!(invoke("ai_context_review", mixed).is_err());
    let scripted = env::var_os("DS_AI_SCRIPTED").is_some();
    let draft_turn = |text: &str, record_as: Option<&str>| {
        let start = call("ai_context_review", draft_args(text, "draft"));
        assert_eq!(start["task"], "draft");
        assert!(
            start["disclosure"]["body"]
                .as_str()
                .unwrap()
                .contains("write one PostgreSQL SELECT statement")
        );
        if let Some(name) = record_as {
            record(&format!("{name}-first-reviewed.json"), &start);
        }
        let mut reply = call("ai_context_send", dispatch(&start));
        if reply["phase"] == "toolRequested" {
            let metadata = call("ai_context_allow", turn_args(&start));
            assert_eq!(metadata["phase"], "metadataReview");
            assert!(metadata["sqlDraft"].is_null());
            if let Some(name) = record_as {
                record(&format!("{name}-second-reviewed.json"), &metadata);
            }
            reply = call("ai_context_send", dispatch(&metadata));
        }
        (start, reply)
    };
    let request = if scripted {
        "draft"
    } else {
        "Write a query that returns id and placed_at of the 20 most recent orders of one customer."
    };
    let (drafting, drafted) = draft_turn(request, Some("draft"));
    fs::write(
        root.join("draft-outcome.json"),
        json!({"turnId":drafting["id"],"phase":drafted["phase"],"sqlDraft":drafted["sqlDraft"],"message":drafted["message"]})
            .to_string(),
    )
    .unwrap();
    if scripted {
        let expected = "SELECT \"id\", \"placed_at\" FROM public.orders WHERE \"customer_id\" = $1 ORDER BY \"placed_at\" DESC LIMIT 20;";
        assert_eq!(drafted["phase"], "completed", "{}", drafted["message"]);
        assert_eq!(drafted["sqlDraft"], expected);
        assert!(drafted["message"].as_str().unwrap().contains("```sql"));
        assert_eq!(
            call("ai_context_status", turn_args(&drafting))["sqlDraft"],
            expected
        );
        let closed = call("ai_context_stop", turn_args(&drafting));
        assert_eq!(closed["phase"], "completed");
        assert!(closed["sqlDraft"].is_null());
        // A reply that would change data stays text: no statement is offered to an editor.
        let (_, refused) = draft_turn("draft-write", None);
        assert_eq!(refused["phase"], "completed", "{}", refused["message"]);
        assert!(refused["sqlDraft"].is_null());
        assert!(refused["message"].as_str().unwrap().contains("DELETE FROM"));
        // A provider can answer the first request without asking for the metadata read. The
        // turn then ends after one reviewed request and no read, and the same check applies.
        let (direct, answered) = draft_turn("draft-direct", None);
        assert_eq!(answered["phase"], "completed", "{}", answered["message"]);
        assert_eq!(
            answered["sqlDraft"],
            "SELECT id, placed_at FROM public.orders ORDER BY placed_at DESC LIMIT 20;"
        );
        assert_eq!(
            answered["events"],
            json!([
                "first_reviewed",
                "first_authorized",
                "first_dispatched",
                "completed"
            ])
        );
        assert_eq!(answered["id"], direct["id"]);
        // An explain turn never yields a draft, whatever the reply contains.
        let plain = review("draft");
        call("ai_context_send", dispatch(&plain));
        let metadata = call("ai_context_allow", turn_args(&plain));
        let answered = call("ai_context_send", dispatch(&metadata));
        assert_eq!(answered["phase"], "completed");
        assert!(answered["sqlDraft"].is_null());
        assert!(answered["message"].as_str().unwrap().contains("```sql"));
    }

    // The deterministic transport fixture also exercises withheld metadata and lost acknowledgements.
    if scripted {
        let fixture_action = |action: &str| {
            fs::write(root.join(format!("{action}-requested")), []).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while !root.join(format!("{action}-observed")).exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "Fixture observation timed out"
                );
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        };
        fixture_action("explorer-before");
        let slow = review("slow");
        std::thread::scope(|scope| {
            let request = scope.spawn(|| call("ai_context_send", dispatch(&slow)));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while !root.join("received-slow").exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "Provider did not receive the slow request"
                );
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            assert_eq!(
                call("ai_context_status", turn_args(&slow))["phase"],
                "firstSending"
            );
            assert!(invoke("ai_context_send", dispatch(&slow)).is_err());
            let stopped = call("ai_context_stop", turn_args(&slow));
            fs::write(root.join("stopped-slow"), []).unwrap();
            assert_eq!(stopped["phase"], "uncertain");
            assert_eq!(stopped["columns"], json!([]));
            assert_eq!(request.join().unwrap()["phase"], "uncertain");
        });
        fixture_action("explorer-after");
        let page = call(
            "schema_objects",
            json!({"sessionId":session,"schema":"public","after":null,"limit":32}),
        );
        assert!(
            page["objects"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["name"] == "orders")
        );
        let pending = review("check pending metadata");
        call("ai_context_send", dispatch(&pending));
        assert_eq!(
            call("ai_context_allow", turn_args(&pending))["phase"],
            "metadataReview"
        );
        fixture_action("revoke");
        let redacted = call("ai_context_status", turn_args(&pending));
        assert_eq!(redacted["phase"], "stale");
        assert_eq!(redacted["metadata"], json!([]));
        assert!(redacted["disclosure"].is_null());
        fixture_action("restore");
        for (action, expected) in [
            ("decline", "declined"),
            ("keep", "kept"),
            ("row", "denied"),
            ("disconnect", "uncertain"),
            ("drift", "stale"),
        ] {
            let start = review(action);
            let reply = call("ai_context_send", dispatch(&start));
            let args = turn_args(&start);
            let outcome = match action {
                "decline" => call("ai_context_stop", args),
                "keep" => {
                    let local = call("ai_context_allow", args.clone());
                    assert_eq!(local["phase"], "metadataReview");
                    call("ai_context_stop", args)
                }
                "drift" => {
                    // The fixture revokes a selected column before returning the provider tool call.
                    if reply["phase"] == "toolRequested" {
                        call("ai_context_allow", args)
                    } else {
                        reply
                    }
                }
                _ => reply,
            };
            assert_eq!(
                outcome["phase"], expected,
                "{}: {}",
                action, outcome["message"]
            );
        }
    }
    call(
        "ai_context_release",
        json!({"sessionId":session,"contextId":entry["id"]}),
    );
    assert!(invoke("ai_context_status", turn_args(&first)).is_err());
}
