//! Real OpenAI-compatible acceptance against a disposable local Ollama server's `/v1` endpoint.
//! A loopback relay records the bytes the adapter actually writes, so each reviewed body can be
//! compared with the delivered request.
//!
//! DATASTRATUM_TEST_OPENAI_URL=http://127.0.0.1:22008/v1 DATASTRATUM_TEST_OPENAI_MODEL=qwen2.5:1.5b \
//!     cargo test --locked -p datastratum-ai-provider --test live_openai_compatible -- --ignored --nocapture --test-threads=1
use std::sync::{Arc, Mutex};

use datastratum_ai_provider::{
    AiProvider, Column, Conversation, Envelope, Message, ProviderKind, Recipient, Reply, Scope,
    Session, StreamEvent, Target, dispatch, generate,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type Log = Arc<Mutex<Vec<Vec<u8>>>>;

/// Forwards each accepted connection to the upstream server and records what the client wrote.
async fn relay(upstream: String) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let log: Log = Arc::default();
    let record = log.clone();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let server = TcpStream::connect(&upstream).await.unwrap();
            let index = {
                let mut log = record.lock().unwrap();
                log.push(vec![]);
                log.len() - 1
            };
            let record = record.clone();
            tokio::spawn(async move {
                let (mut client_read, mut client_write) = client.into_split();
                let (mut server_read, mut server_write) = server.into_split();
                let up = async {
                    let mut buffer = [0; 8192];
                    while let Ok(n) = client_read.read(&mut buffer).await {
                        if n == 0 || server_write.write_all(&buffer[..n]).await.is_err() {
                            break;
                        }
                        record.lock().unwrap()[index].extend_from_slice(&buffer[..n]);
                    }
                    let _ = server_write.shutdown().await;
                };
                let down = async {
                    let _ = tokio::io::copy(&mut server_read, &mut client_write).await;
                };
                tokio::join!(up, down);
            });
        }
    });
    (address.to_string(), log)
}

fn body(request: &[u8]) -> &[u8] {
    let split = request
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("complete request head");
    &request[split + 4..]
}

async fn setup() -> (Recipient, Log) {
    let base = std::env::var("DATASTRATUM_TEST_OPENAI_URL").expect("loopback /v1 base URL");
    let model =
        std::env::var("DATASTRATUM_TEST_OPENAI_MODEL").unwrap_or_else(|_| "qwen2.5:1.5b".into());
    let rest = base
        .strip_prefix("http://")
        .expect("loopback HTTP base URL");
    let (authority, path) = rest.split_once('/').expect("base URL path");
    let (address, log) = relay(authority.to_string()).await;
    let target = Target::new(
        ProviderKind::OpenAiCompatible,
        &format!("http://{address}/{path}"),
        true,
    )
    .unwrap();
    assert!(target.loopback() && !target.on_device());
    let models = target.list_models(None).await.unwrap();
    println!(
        "Listed models: {:?}",
        models.iter().map(|m| &m.id).collect::<Vec<_>>()
    );
    assert!(
        models.iter().any(|m| m.id == model),
        "{model} is not listed"
    );
    (Recipient::with_model(target, &model).unwrap(), log)
}

#[tokio::test]
#[ignore = "requires a disposable local OpenAI-compatible server with a tool-capable model"]
async fn openai_compatible_tool_flow_delivers_exactly_the_reviewed_bytes() {
    let (recipient, log) = setup().await;
    let scope = Scope {
        object: "public.orders".into(),
        columns: vec!["id".into(), "customer_id".into(), "placed_at".into()],
    };
    let first = Envelope::first(&recipient, "Describe the selected columns in public.orders. Use describe_object with object public.orders and columns id, customer_id, placed_at in that order, then give three short lines copying each observed column name and its exact SQL type verbatim.", scope.clone()).unwrap();
    let Reply::Tool(call) = dispatch(&first, None).await.unwrap() else {
        panic!("the model did not issue a structured tool call")
    };
    assert!(call.scope() == &scope);
    let columns = [
        ("id", "bigint"),
        ("customer_id", "bigint"),
        ("placed_at", "timestamp with time zone"),
    ]
    .map(|(name, kind)| Column {
        name: name.into(),
        r#type: kind.into(),
        nullable: false,
    })
    .to_vec();
    let second = first.followup(&call, &columns).unwrap();
    let Reply::Answer(answer) = dispatch(&second, None).await.unwrap() else {
        panic!("unexpected second tool call")
    };
    println!("Answer: {answer}");
    let lower = answer.to_ascii_lowercase();
    assert!(lower.contains("bigint") && lower.contains("timestamp"));

    // Models are listed on a separate connection; the two generations are the last two.
    let log = log.lock().unwrap();
    let sent: Vec<&[u8]> = log.iter().rev().take(2).rev().map(|r| body(r)).collect();
    for (reviewed, delivered) in [first.json(), second.json()].iter().zip(sent) {
        assert_eq!(
            reviewed.as_bytes(),
            delivered,
            "delivered body differs from the reviewed body"
        );
        println!(
            "Reviewed and delivered body matched: {} bytes",
            delivered.len()
        );
    }
    let head = String::from_utf8_lossy(&log[log.len() - 1]).to_ascii_lowercase();
    assert!(head.starts_with("post /v1/chat/completions http/1.1"));
    assert!(
        !head.contains("authorization:"),
        "no credential on a keyless local route"
    );
}

#[tokio::test]
#[ignore = "requires a disposable local OpenAI-compatible server"]
async fn openai_compatible_streams_text_and_usage_through_the_generic_interface() {
    let (recipient, log) = setup().await;
    let prepared = recipient
        .prepare(
            Conversation {
                system: "Answer in one short sentence.".into(),
                messages: vec![Message::User(
                    "Name the SQL type used for whole numbers up to 2^63.".into(),
                )],
                tools: vec![],
                max_output_tokens: 64,
            },
            &Session::new(),
        )
        .unwrap();
    let mut fragments = 0;
    let mut usage = None;
    let completion = generate(&prepared, None, || async { true }, &mut |e| match e {
        StreamEvent::Text(_) => fragments += 1,
        StreamEvent::Usage(u) => usage = Some(u),
        _ => {}
    })
    .await
    .unwrap();
    println!(
        "Streamed {fragments} text fragments; stop {:?}; usage {:?}; text {:?}",
        completion.stop, completion.usage, completion.text
    );
    assert!(fragments > 1, "the reply was not streamed");
    assert!(!completion.text.trim().is_empty());
    assert!(usage.is_some_and(|u| u.output_tokens.is_some()));

    // Dropping the generation after its first fragment cancels it, and nothing is retried.
    let before = log.lock().unwrap().len();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut tx = Some(tx);
    let mut first_fragment = |e| {
        if matches!(e, StreamEvent::Text(_))
            && let Some(tx) = tx.take()
        {
            let _ = tx.send(());
        }
    };
    let generation = generate(&prepared, None, || async { true }, &mut first_fragment);
    tokio::select! {
        _ = generation => panic!("the generation finished before it was cancelled"),
        _ = rx => {}
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        log.lock().unwrap().len(),
        before + 1,
        "a cancelled generation was retried"
    );
    println!("Cancelled after the first streamed fragment; one connection, no retry");
}
