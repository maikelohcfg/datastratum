//! Real local model acceptance. Run against a disposable Ollama server with cloud disabled.
use datastratum_ai_provider::{Column, Envelope, Recipient, Reply, Scope, dispatch};

#[tokio::test]
#[ignore = "requires a disposable local tool-capable Ollama model"]
async fn local_model_uses_the_reviewed_tool_once_and_receives_its_released_metadata() {
    let endpoint = std::env::var("DATASTRATUM_TEST_OLLAMA_URL").expect("fixture loopback endpoint");
    let model =
        std::env::var("DATASTRATUM_TEST_OLLAMA_MODEL").unwrap_or_else(|_| "qwen2.5:1.5b".into());
    let recipient = Recipient::new(&endpoint, &model, true).unwrap();
    let scope = Scope {
        object: "public.orders".into(),
        columns: vec!["id".into(), "customer_id".into(), "placed_at".into()],
    };
    let first=Envelope::first(&recipient,"Describe the selected columns in public.orders. Use describe_object with object public.orders and columns id, customer_id, placed_at in that order, then give three short lines copying each observed column name and its exact SQL type verbatim.",scope.clone()).unwrap();
    let Reply::Tool(call) = dispatch(&first, None).await.unwrap() else {
        panic!("the real model did not issue a structured tool call")
    };
    assert!(call.scope() == &scope);
    let columns = vec![
        Column {
            name: "id".into(),
            r#type: "bigint".into(),
            nullable: false,
        },
        Column {
            name: "customer_id".into(),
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
    let Reply::Answer(answer) = dispatch(&second, None).await.unwrap() else {
        panic!("unexpected second tool call")
    };
    assert!(
        answer.to_ascii_lowercase().contains("bigint"),
        "The answer omitted the observed bigint type: {answer}"
    );
    assert!(
        answer.to_ascii_lowercase().contains("timestamp"),
        "The answer omitted the observed timestamp type: {answer}"
    );
    println!(
        "Model {model} issued describe_object for all three selected columns and answered with their returned types. First approved body {} UTF-8 bytes, second {} UTF-8 bytes, answer {} UTF-8 bytes.",
        first.json().len(),
        second.json().len(),
        answer.len()
    );
}
