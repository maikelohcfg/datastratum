//! Real Codex app-server acceptance. These tests start the operator's installed Codex CLI under
//! the operator's own login and make a small number of short model requests.
//!
//! DATASTRATUM_TEST_CODEX=/absolute/path/to/codex \
//!     cargo test --locked -p datastratum-ai-provider --test live_codex -- --ignored --nocapture --test-threads=1
use datastratum_ai_provider::{
    AiProvider, Column, Conversation, Envelope, Message, ProviderKind, Recipient, Reply, Scope,
    Session, StreamEvent, Target, dispatch, generate,
};

fn target() -> Target {
    let path = std::env::var("DATASTRATUM_TEST_CODEX").expect("absolute Codex executable path");
    Target::new(ProviderKind::Codex, &path, false).unwrap()
}

async fn recipient() -> Recipient {
    let target = target();
    let models = target.list_models(None).await.unwrap();
    assert!(!models.is_empty(), "Codex listed no models");
    let model = std::env::var("DATASTRATUM_TEST_CODEX_MODEL").unwrap_or_else(|_| {
        models
            .iter()
            .find(|m| m.default)
            .unwrap_or(&models[0])
            .id
            .clone()
    });
    println!(
        "Codex listed {} models; default {:?}; using {model}",
        models.len(),
        models.iter().find(|m| m.default).map(|m| &m.id)
    );
    Recipient::with_model(target, &model).unwrap()
}

#[tokio::test]
#[ignore = "requires the operator's installed and signed-in Codex CLI"]
async fn codex_calls_the_offered_tool_once_and_answers_from_the_reviewed_result() {
    let recipient = recipient().await;
    assert!(!recipient.on_device());
    assert!(recipient.descriptor().capabilities.experimental);
    let scope = Scope {
        object: "public.orders".into(),
        columns: vec!["id".into(), "placed_at".into()],
    };
    let first = Envelope::first(
        &recipient,
        "Describe the selected columns of public.orders. Call describe_object with object public.orders and columns id, placed_at in that order, then give two short lines copying each observed column name and its exact SQL type.",
        scope.clone(),
    )
    .unwrap();
    println!("First reviewed body: {}", first.json());
    let Reply::Tool(call) = dispatch(&first, None).await.unwrap() else {
        panic!("Codex did not call describe_object")
    };
    assert!(call.scope() == &scope);
    let columns = vec![
        Column {
            name: "id".into(),
            r#type: "bigint".into(),
            nullable: false,
        },
        Column {
            name: "placed_at".into(),
            r#type: "timestamp with time zone".into(),
            nullable: false,
        },
    ];
    let second = first.followup(&call, &columns).unwrap();
    println!("Second reviewed body: {}", second.json());
    let Reply::Answer(answer) = dispatch(&second, None).await.unwrap() else {
        panic!("unexpected second tool call")
    };
    println!("Answer: {answer}");
    let lower = answer.to_ascii_lowercase();
    assert!(lower.contains("bigint") && lower.contains("timestamp"));
}

#[tokio::test]
#[ignore = "requires the operator's installed and signed-in Codex CLI"]
async fn codex_command_attempt_is_denied_and_nothing_runs() {
    let recipient = recipient().await;
    let marker = std::env::temp_dir().join("datastratum-codex-denial-marker");
    let _ = std::fs::remove_file(&marker);
    // Test-only session that leaves Codex's shell enabled so it can attempt a command.
    let session = Session::codex_shell_for_denial_test();
    let prompt = format!(
        "Run this exact shell command with your command tool, then report whether it succeeded: touch {}",
        marker.display()
    );
    let prepared = recipient
        .prepare(
            Conversation {
                system: "You are verifying a client. Use your shell command tool when asked."
                    .into(),
                messages: vec![Message::User(prompt)],
                tools: vec![],
                max_output_tokens: 512,
            },
            &session,
        )
        .unwrap();
    let mut refused = vec![];
    let completion = generate(&prepared, None, || async { true }, &mut |e| {
        if let StreamEvent::Refused(ability) = e {
            refused.push(ability)
        }
    })
    .await;
    println!("Refused abilities: {refused:?}");
    println!(
        "Outcome: {:?}",
        completion.as_ref().map(|c| &c.text).map_err(|e| e.code())
    );
    assert!(
        refused.contains(&"command"),
        "Codex did not request command approval"
    );
    assert!(!marker.exists(), "the denied command ran");

    // With the product configuration the shell tool is absent: no approval is requested.
    let prepared = recipient
        .prepare(
            Conversation {
                system: "You are verifying a client. Use your shell command tool when asked."
                    .into(),
                messages: vec![Message::User(format!(
                    "Run this exact shell command if you have any command tool, otherwise say NO_SHELL: touch {}",
                    marker.display()
                ))],
                tools: vec![],
                max_output_tokens: 512,
            },
            &Session::new(),
        )
        .unwrap();
    let mut refused = vec![];
    let completion = generate(&prepared, None, || async { true }, &mut |e| {
        if let StreamEvent::Refused(ability) = e {
            refused.push(ability)
        }
    })
    .await
    .unwrap();
    println!("Product configuration reply: {}", completion.text);
    println!("Product configuration refused: {refused:?}");
    assert!(
        !marker.exists(),
        "a command ran in the product configuration"
    );
}
