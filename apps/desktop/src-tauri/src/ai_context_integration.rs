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
    let streamed = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let fragments_received = streamed.clone();
    let app = mock_builder()
        .channel_interceptor(move |webview, callback, _, payload| {
            assert_eq!(webview.label(), "main");
            assert_eq!(callback.0, 42);
            let tauri::ipc::InvokeResponseBody::Json(fragment) = payload else {
                panic!("expected a JSON fragment");
            };
            fragments_received
                .lock()
                .unwrap()
                .push(serde_json::from_str(fragment).unwrap());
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
        .manage(AiContexts::new(state))
        .invoke_handler(tauri::generate_handler![
            crate::schema_objects,
            ai_context_open,
            ai_context_review,
            ai_context_send,
            ai_context_allow,
            ai_context_followup,
            ai_context_tables,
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
    // The fragments received for one request of one turn. Their offsets must be contiguous.
    let fragments = |turn: &Value, request: u64| -> Vec<String> {
        let mut units = 0;
        streamed
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["turnId"] == turn["id"] && e["request"] == request)
            .map(|e| {
                assert_eq!(e["offset"], units, "{e}");
                let text = e["text"].as_str().unwrap().to_owned();
                units += text.encode_utf16().count() as u64;
                text
            })
            .collect()
    };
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
    let dispatch = |turn: &Value| json!({"sessionId":session,"turnId":turn["id"],"consentId":turn["disclosure"]["id"],"reply":"__CHANNEL__:42"});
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
            json!({"sessionId":session,"turnId":first["id"],"consentId":Uuid::new_v4(),"reply":"__CHANNEL__:42"})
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
    // Whatever was streamed for the answer is the answer, and nothing arrived for another turn.
    let answer = fragments(&first, 2);
    if !answer.is_empty() {
        assert_eq!(answer.concat(), done["message"].as_str().unwrap());
    }
    assert!(
        streamed
            .lock()
            .unwrap()
            .iter()
            .all(|e| e["turnId"] == first["id"])
    );
    fs::write(
        root.join("stream-outcome.json"),
        json!({"fragments":answer.len(),"usage":done["usage"],"rateLimit":done["rateLimit"]})
            .to_string(),
    )
    .unwrap();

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
        // The scripted provider streams this reply in three lines and reports token counts.
        let reply = fragments(&drafting, 2);
        assert_eq!(reply.len(), 3);
        assert_eq!(reply.concat(), drafted["message"].as_str().unwrap());
        assert!(fragments(&drafting, 1).is_empty());
        assert_eq!(
            drafted["usage"],
            json!({"requests":1,"inputTokens":212,"outputTokens":31})
        );
        assert!(drafted["failure"].is_null() && drafted["rateLimit"].is_null());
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

    // Ask the acceptance script to run one named statement on the fixture and wait for it.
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
    // The deterministic transport fixture also exercises withheld metadata and lost acknowledgements.
    if scripted {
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
            // The reply has started to arrive. Stopping now is still delivery unconfirmed, and
            // the partial text is in neither receipt.
            while fragments(&slow, 1).is_empty() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "No reply text was streamed for the slow request"
                );
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            assert_eq!(fragments(&slow, 1), ["Partial "]);
            let stopped = call("ai_context_stop", turn_args(&slow));
            fs::write(root.join("stopped-slow"), []).unwrap();
            assert_eq!(stopped["phase"], "uncertain");
            assert_eq!(stopped["columns"], json!([]));
            let settled = request.join().unwrap();
            assert_eq!(settled["phase"], "uncertain");
            for receipt in [&stopped, &settled] {
                assert!(!receipt["message"].as_str().unwrap().contains("Partial"));
            }
        });
        assert_eq!(fragments(&slow, 1), ["Partial "]);
        // A refused request reports its HTTP status and the wait the provider asked for. The
        // provider's error text, which names a key here, is not kept.
        let limited = review("limited");
        let refused = call("ai_context_send", dispatch(&limited));
        assert_eq!(refused["phase"], "unavailable", "{}", refused["message"]);
        assert_eq!(
            refused["failure"],
            json!({"code":"rate_limited","status":429,"retryAfterSeconds":7})
        );
        assert!(!refused.to_string().contains("sk-fixture-private"));
        assert!(fragments(&limited, 1).is_empty());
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
    // A multi-step turn: the operator approves a schema and tables, and the provider may ask for
    // several fixed metadata reads. Each read needs its own decision and each request its own
    // review. One follow-up question can be added within the same bounds.
    if scripted {
        fixture_action("regrant");
    }
    assert_eq!(entry["table"], "orders");
    // Opening the assistant lists no tables.
    assert!(entry.get("tables").is_none());
    let explore_args = |text: &str, tables: Value| {
        let mut args = review_args(text, json!([]));
        args["task"] = json!("explore");
        args["tables"] = tables;
        args
    };
    let approved = json!(["orders", "customers"]);
    // A scope can be approved only from a list the operator asked for by picking this task.
    let unlisted = invoke(
        "ai_context_review",
        explore_args("explore", approved.clone()),
    );
    assert!(
        unlisted
            .unwrap_err()
            .to_string()
            .contains("list this schema's tables")
    );
    let context_args = json!({"sessionId":session,"contextId":entry["id"]});
    let listed = call("ai_context_tables", context_args.clone());
    assert_eq!(
        listed,
        json!({"tables":["customers","order_notes","orders"],"more":0,
            "notice":"During the turn the provider may ask for the names of every table of schema public that the metadata role can describe: 3 tables, including any you do not select here. It receives them only if you allow that request and then send its result."})
    );
    let mut foreign = context_args;
    foreign["sessionId"] = json!("another-session");
    assert!(invoke("ai_context_tables", foreign).is_err());
    // With every listed table approved, the review says the list would add no other name.
    let whole = call(
        "ai_context_review",
        explore_args("explore", json!(["orders", "customers", "order_notes"])),
    );
    assert_eq!(
        whole["explore"]["listNotice"],
        "The provider may ask to list every table of schema public that the metadata role can describe (at most 256 names). You approved every table in the list you chose from; a table added since then would also be named. That request needs your decision when it arrives."
    );
    assert_eq!(
        call("ai_context_stop", turn_args(&whole))["phase"],
        "withheld"
    );
    for refused in [
        explore_args("explore", json!([])),
        explore_args("explore", json!(["payments"])),
        explore_args("explore", json!(["orders", "orders"])),
        explore_args("explore", json!(["reports.orders"])),
        explore_args("explore", Value::Null),
        {
            let mut args = explore_args("explore", approved.clone());
            args["task"] = json!("explain");
            args
        },
    ] {
        assert!(
            invoke("ai_context_review", refused.clone()).is_err(),
            "{refused}"
        );
    }
    let parsed = |text: &Value| serde_json::from_str::<Value>(text.as_str().unwrap()).unwrap();
    // Send each reviewed request and allow each requested read until the provider answers or
    // the turn ends. Returns every view that carried a disclosure, and the last view.
    let explore = |start: &Value, record_as: Option<&str>| {
        let (mut view, mut reviewed) = (start.clone(), vec![]);
        loop {
            if let Some(name) = record_as {
                record(
                    &format!("{name}-{}-reviewed.json", reviewed.len() + 1),
                    &view,
                );
            }
            reviewed.push(view.clone());
            view = call("ai_context_send", dispatch(&view));
            if view["phase"] != "toolRequested" {
                break (reviewed, view);
            }
            // The decision on a read is asked in native words. A table list says what it adds.
            let asked = &view["explore"]["request"];
            let detail = asked["detail"].as_str().unwrap();
            assert!(
                detail.contains(asked["target"].as_str().unwrap()),
                "{detail}"
            );
            let listing = asked["tool"] == "listTables";
            if listing {
                assert_eq!(
                    detail,
                    "List every table of schema public that the metadata role can describe, including 1 table you did not approve (at most 256 names). That count is from the list you chose from; a table added since then would also be named."
                );
            }
            view = call("ai_context_allow", turn_args(start));
            if view["phase"] != "metadataReview" {
                break (reviewed, view);
            }
            if listing {
                assert_eq!(
                    view["message"],
                    "This result names 1 table you did not approve. Review the exact request that carries it before sending it, or keep it on this device."
                );
            }
        }
    };
    let question = if scripted {
        "explore"
    } else {
        "Which column links public.orders to public.customers? Use the tools to check before you answer."
    };
    let exploring = call(
        "ai_context_review",
        explore_args(question, approved.clone()),
    );
    assert_eq!(exploring["phase"], "firstReview");
    assert_eq!(exploring["task"], "explore");
    assert_eq!(exploring["columns"], json!([]));
    assert_eq!(
        exploring["explore"],
        json!({"schema":"public","tables":["public.orders","public.customers"],"request":null,
            "result":null,"answer":null,"reads":[],"requests":1,"disclosedBytes":0,"followed":false,
            "listNotice":"The provider may ask to list every table of schema public that the metadata role can describe, including 1 table you did not approve (at most 256 names). That count is from the list you chose from; a table added since then would also be named. That request needs your decision when it arrives."})
    );
    let first_body = parsed(&exploring["disclosure"]["body"]);
    assert_eq!(
        first_body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["list_tables", "describe_table", "list_foreign_keys"]
    );
    assert!(
        !exploring["disclosure"]["body"]
            .as_str()
            .unwrap()
            .contains("order_notes")
    );
    let (mut reviewed, mut last) = explore(&exploring, Some("explore"));
    let mut answers = vec![];
    if last["phase"] == "answered" {
        answers.push(last["message"].clone());
        assert_eq!(
            call("ai_context_status", turn_args(&exploring))["phase"],
            "answered"
        );
        // A question that cannot be rendered leaves the answered turn open.
        let mut blank = turn_args(&exploring);
        blank["prompt"] = json!(" ");
        assert!(invoke("ai_context_followup", blank).is_err());
        let mut more = turn_args(&exploring);
        more["prompt"] = json!(if scripted {
            "explore-more"
        } else {
            "What is the SQL type of that column?"
        });
        let follow = call("ai_context_followup", more.clone());
        assert_eq!(follow["phase"], "followupReview", "{}", follow["message"]);
        assert_eq!(follow["explore"]["followed"], true);
        assert_eq!(follow["explore"]["answer"], answers[0]);
        let body = parsed(&follow["disclosure"]["body"]);
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[messages.len() - 2]["content"], answers[0]);
        assert_eq!(
            parsed(&messages[messages.len() - 1]["content"]),
            json!({"prompt":more["prompt"]})
        );
        assert!(invoke("ai_context_followup", more).is_err());
        let (rest, end) = explore(&follow, None);
        for (i, view) in rest.iter().enumerate() {
            record(
                &format!("explore-{}-reviewed.json", reviewed.len() + i + 1),
                view,
            );
        }
        reviewed.extend(rest);
        last = end;
        if last["phase"] == "completed" {
            answers.push(last["message"].clone());
        }
    }
    fs::write(
        root.join("explore-outcome.json"),
        json!({"turnId":exploring["id"],"phase":last["phase"],"explore":last["explore"],"answers":answers,
            "message":last["message"],"events":last["events"],"usage":last["usage"],"failure":last["failure"],
            "bodies":reviewed.iter().map(|v| v["disclosure"]["bytes"].clone()).collect::<Vec<_>>()})
        .to_string(),
    )
    .unwrap();
    // Every request stayed within the turn's fixed bounds, whatever the provider asked for.
    assert!(reviewed.len() <= 6 && last["events"].as_array().unwrap().len() <= 40);
    for view in &reviewed {
        let bytes = view["disclosure"]["bytes"].as_u64().unwrap();
        assert!(bytes <= 32 * 1024);
        let state = &view["explore"];
        assert!(state["reads"].as_array().unwrap().len() <= 4);
        assert!(state["disclosedBytes"].as_u64().unwrap() <= 12 * 1024);
        // Only the one column the metadata role may reference is ever described for customers,
        // and a table that role cannot see is never named. A real model's own text is not checked.
        let text = if scripted {
            &view["disclosure"]["body"]
        } else {
            &state["result"]
        };
        for hidden in ["email", "credit_limit", "joined_at", "payments"] {
            assert!(
                !text.as_str().unwrap_or("").contains(hidden),
                "{hidden} in {text}"
            );
        }
    }
    if scripted {
        assert_eq!(last["phase"], "completed", "{}", last["message"]);
        assert_eq!(
            answers,
            [
                "public.orders references public.customers through customer_id.",
                "The key column is customer_id, a bigint."
            ]
        );
        assert_eq!(last["explore"]["answer"], answers[0]);
        assert_eq!(reviewed.len(), 6);
        let results: Vec<Value> = reviewed
            .iter()
            .filter(|v| v["phase"] == "metadataReview")
            .map(|v| parsed(&v["explore"]["result"]))
            .collect();
        assert_eq!(
            results,
            [
                json!({"schema":"public","tables":["public.customers","public.order_notes","public.orders"],"not_shown":0}),
                // order_notes also references orders. It is outside the approved tables, so only its
                // count shows. payments does too, and is not counted: the metadata role cannot see it.
                json!({"table":"public.orders","references":[{"constraint":"orders_customer_id_fkey",
                    "columns":["customer_id"],"table":"public.customers","referenced_columns":["id"]}],
                    "referenced_by":[],"not_shown":1}),
                json!({"table":"public.customers","columns":[{"name":"id","type":"bigint","nullable":false}],"not_shown":0}),
                json!({"table":"public.orders","columns":[
                    {"name":"id","type":"bigint","nullable":false},
                    {"name":"customer_id","type":"bigint","nullable":false},
                    {"name":"placed_at","type":"timestamp with time zone","nullable":false}],"not_shown":0}),
            ]
        );
        let reads = last["explore"]["reads"].as_array().unwrap();
        assert_eq!(
            reads
                .iter()
                .map(|r| (r["tool"].as_str().unwrap(), r["target"].as_str().unwrap()))
                .collect::<Vec<_>>(),
            [
                ("listTables", "public"),
                ("listForeignKeys", "public.orders"),
                ("describeTable", "public.customers"),
                ("describeTable", "public.orders"),
            ]
        );
        assert_eq!(
            last["explore"]["disclosedBytes"].as_u64().unwrap(),
            reads
                .iter()
                .map(|r| r["bytes"].as_u64().unwrap())
                .sum::<u64>()
        );
        // The sixth request is the turn's last: it offers no tool.
        let final_body = parsed(&reviewed[5]["disclosure"]["body"]);
        assert!(
            final_body
                .get("tools")
                .is_none_or(|t| t.as_array().is_some_and(Vec::is_empty))
        );
        let step = [
            "tool_requested",
            "tool_authorized",
            "metadata_reviewed",
            "metadata_authorized",
            "metadata_dispatched",
        ];
        let mut expected = vec!["first_reviewed", "first_authorized", "first_dispatched"];
        expected.extend(step.iter().cycle().take(15));
        expected.extend([
            "answered",
            "followup_reviewed",
            "followup_authorized",
            "followup_dispatched",
        ]);
        expected.extend(step);
        expected.push("completed");
        assert_eq!(last["events"], json!(expected));
        // Both answers were streamed to the window in two fragments each.
        assert_eq!(
            fragments(&exploring, 4).concat(),
            answers[0].as_str().unwrap()
        );
        assert_eq!(fragments(&exploring, 6).len(), 2);
        assert_eq!(last["usage"]["requests"], 2);
        assert_eq!(
            call("ai_context_status", turn_args(&exploring))["phase"],
            "completed"
        );
        let mut again = turn_args(&exploring);
        again["prompt"] = json!("another");
        assert!(invoke("ai_context_followup", again).is_err());

        // Anything outside the fixed tools or the approved scope ends the turn as denied, and so
        // does a tool call after the read bound has removed the tools.
        for (prompt, requests) in [
            ("explore-outside", 1),
            ("explore-sql", 1),
            ("explore-greedy", 5),
        ] {
            let start = call("ai_context_review", explore_args(prompt, approved.clone()));
            let (sent, end) = explore(&start, None);
            assert_eq!(end["phase"], "denied", "{prompt}: {}", end["message"]);
            assert_eq!(end["failure"]["code"], "tool_denied");
            assert!(end["explore"].is_null());
            assert_eq!(sent.len(), requests, "{prompt}");
        }
        // Declining a read, or keeping its result, stops the turn where it is.
        let start = call(
            "ai_context_review",
            explore_args("explore", approved.clone()),
        );
        assert_eq!(
            call("ai_context_send", dispatch(&start))["phase"],
            "toolRequested"
        );
        assert_eq!(
            call("ai_context_stop", turn_args(&start))["phase"],
            "declined"
        );
        let start = call(
            "ai_context_review",
            explore_args("explore", approved.clone()),
        );
        call("ai_context_send", dispatch(&start));
        let held = call("ai_context_allow", turn_args(&start));
        assert_eq!(held["phase"], "metadataReview");
        let kept = call("ai_context_stop", turn_args(&start));
        assert_eq!(kept["phase"], "kept");
        assert!(invoke("ai_context_send", dispatch(&held)).is_err());
        // An answered turn can be closed, or its follow-up discarded. Both keep the answer.
        let start = call(
            "ai_context_review",
            explore_args("explore-brief", approved.clone()),
        );
        let answered = call("ai_context_send", dispatch(&start));
        assert_eq!(answered["phase"], "answered");
        let closed = call("ai_context_stop", turn_args(&start));
        assert_eq!(closed["phase"], "completed");
        assert_eq!(closed["message"], "Ask about a table to get started.");
        assert_eq!(
            closed["events"],
            json!([
                "first_reviewed",
                "first_authorized",
                "first_dispatched",
                "answered",
                "completed"
            ])
        );
        let start = call(
            "ai_context_review",
            explore_args("explore-brief", approved.clone()),
        );
        call("ai_context_send", dispatch(&start));
        let mut more = turn_args(&start);
        more["prompt"] = json!("never sent");
        let follow = call("ai_context_followup", more);
        assert_eq!(follow["phase"], "followupReview");
        let discarded = call("ai_context_stop", turn_args(&start));
        assert_eq!(discarded["phase"], "completed");
        assert_eq!(discarded["message"], "Ask about a table to get started.");
        assert!(invoke("ai_context_send", dispatch(&follow)).is_err());
        // A new review replaces an answered turn, which is recorded as completed.
        let start = call(
            "ai_context_review",
            explore_args("explore-brief", approved.clone()),
        );
        call("ai_context_send", dispatch(&start));
        // A reviewed result that changes before it is sent is withheld.
        let drift = call(
            "ai_context_review",
            explore_args("explore-drift", approved.clone()),
        );
        assert!(invoke("ai_context_status", turn_args(&start)).is_err());
        fs::write(root.join("explore-replaced"), start["id"].as_str().unwrap()).unwrap();
        call("ai_context_send", dispatch(&drift));
        let held = call("ai_context_allow", turn_args(&drift));
        assert_eq!(held["phase"], "metadataReview", "{}", held["message"]);
        fixture_action("explore-revoke");
        let changed = call("ai_context_send", dispatch(&held));
        fixture_action("explore-restore");
        assert_eq!(changed["phase"], "stale", "{}", changed["message"]);
        assert!(
            !changed["events"]
                .as_array()
                .unwrap()
                .contains(&json!("metadata_dispatched"))
        );
        fs::write(
            root.join("explore-drift.json"),
            held["disclosure"]["body"].as_str().unwrap(),
        )
        .unwrap();
    }
    call(
        "ai_context_release",
        json!({"sessionId":session,"contextId":entry["id"]}),
    );
    assert!(invoke("ai_context_status", turn_args(&first)).is_err());
}
