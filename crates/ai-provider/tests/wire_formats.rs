//! Local mock servers reproduce the documented OpenAI Chat Completions and Anthropic Messages
//! wire formats: streaming, tool calls, errors, rate limits and cancellation. No live service is
//! contacted.
use datastratum_ai_provider::{
    AiProvider, Column, Conversation, Delivery, Envelope, MAX_ANSWER, Message, ProviderKind,
    Recipient, Reply, Scope, Session, StopReason, StreamEvent, Target, ToolSpec, dispatch,
    generate,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Duration, timeout};

const KEY: &str = "sk-test-0123456789abcdef";

struct Seen {
    head: String,
    body: Vec<u8>,
}

async fn read_request(socket: &mut TcpStream) -> Seen {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        bytes.push(socket.read_u8().await.unwrap());
        assert!(bytes.len() < 8192);
    }
    let head = String::from_utf8(bytes).unwrap();
    let len = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0; len];
    socket.read_exact(&mut body).await.unwrap();
    Seen { head, body }
}

fn header<'a>(seen: &'a Seen, name: &str) -> Option<&'a str> {
    seen.head.lines().find_map(|line| {
        let (n, v) = line.split_once(':')?;
        n.eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// Reply with a chunked body, one chunk per element, as streaming servers do.
async fn respond(socket: &mut TcpStream, status: &str, headers: &[(&str, &str)], chunks: &[&str]) {
    let mut head =
        format!("HTTP/1.1 {status}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    socket.write_all(head.as_bytes()).await.unwrap();
    for chunk in chunks {
        socket
            .write_all(format!("{:x}\r\n{chunk}\r\n", chunk.len()).as_bytes())
            .await
            .unwrap();
        socket.flush().await.unwrap();
    }
    socket.write_all(b"0\r\n\r\n").await.unwrap();
    let _ = socket.shutdown().await;
}

fn sse(data: &[Value]) -> Vec<String> {
    data.iter().map(|d| format!("data: {d}\n\n")).collect()
}

fn named_sse(events: &[(&str, Value)]) -> Vec<String> {
    events
        .iter()
        .map(|(name, d)| format!("event: {name}\ndata: {d}\n\n"))
        .collect()
}

fn scope() -> Scope {
    Scope {
        object: "public.orders".into(),
        columns: vec!["id".into(), "placed_at".into()],
    }
}

fn columns() -> Vec<Column> {
    vec![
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
    ]
}

async fn listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

fn openai(port: u16) -> Recipient {
    let target = Target::new(
        ProviderKind::OpenAiCompatible,
        &format!("http://127.0.0.1:{port}/v1"),
        false,
    )
    .unwrap();
    Recipient::with_model(target, "gpt-fixture").unwrap()
}

fn anthropic(port: u16) -> Recipient {
    let target = Target::new(
        ProviderKind::Anthropic,
        &format!("http://127.0.0.1:{port}"),
        false,
    )
    .unwrap();
    Recipient::with_model(target, "claude-fixture").unwrap()
}

#[tokio::test]
async fn openai_streamed_tool_call_and_answer_follow_the_reviewed_bytes() {
    let (listener, port) = listener().await;
    let recipient = openai(port);
    let first = Envelope::first(&recipient, "Explain these columns.", scope()).unwrap();
    let body: Value = serde_json::from_str(first.json()).unwrap();
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["name"], "describe_object");
    let expected = first.json().as_bytes().to_vec();
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let seen = read_request(&mut s).await;
        assert!(
            seen.head
                .starts_with("POST /v1/chat/completions HTTP/1.1\r\n")
        );
        assert_eq!(
            header(&seen, "authorization"),
            Some(&*format!("Bearer {KEY}"))
        );
        assert_eq!(header(&seen, "accept"), Some("text/event-stream"));
        assert_eq!(seen.body, expected);
        // Arguments arrive in fragments keyed by index; usage follows in a final empty chunk.
        let chunks = sse(&[
            json!({"id":"c1","object":"chat.completion.chunk","created":1,"model":"gpt-fixture","choices":[{"index":0,"delta":{"role":"assistant","content":null,"tool_calls":[{"index":0,"id":"call_abc123","type":"function","function":{"name":"describe_object","arguments":""}}]},"finish_reason":null}]}),
            json!({"id":"c1","object":"chat.completion.chunk","created":1,"model":"gpt-fixture","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"object\":\"public.orders\","}}]},"finish_reason":null}]}),
            json!({"id":"c1","object":"chat.completion.chunk","created":1,"model":"gpt-fixture","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"columns\":[\"id\",\"placed_at\"]}"}}]},"finish_reason":null}]}),
            json!({"id":"c1","object":"chat.completion.chunk","created":1,"model":"gpt-fixture","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
            json!({"id":"c1","object":"chat.completion.chunk","created":1,"model":"gpt-fixture","choices":[],"usage":{"prompt_tokens":120,"completion_tokens":18,"total_tokens":138}}),
        ]);
        let mut parts: Vec<&str> = chunks.iter().map(String::as_str).collect();
        parts.push("data: [DONE]\n\n");
        respond(
            &mut s,
            "200 OK",
            &[
                ("Content-Type", "text/event-stream"),
                ("x-ratelimit-remaining-requests", "499"),
                ("x-ratelimit-remaining-tokens", "29000"),
                ("x-ratelimit-reset-requests", "120ms"),
            ],
            &parts,
        )
        .await;
        listener
    });
    let Reply::Tool(call) = dispatch(&first, Some(KEY)).await.unwrap() else {
        panic!("expected a tool call")
    };
    assert!(call.scope() == &scope());
    let listener = server.await.unwrap();
    let second = first.followup(&call, &columns()).unwrap();
    let body: Value = serde_json::from_str(second.json()).unwrap();
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages[2]["role"], "assistant");
    assert_eq!(messages[2]["tool_calls"][0]["id"], "call_abc123");
    assert_eq!(
        messages[2]["tool_calls"][0]["function"]["arguments"],
        serde_json::to_string(&scope()).unwrap()
    );
    assert_eq!(messages[3]["role"], "tool");
    assert_eq!(messages[3]["tool_call_id"], "call_abc123");
    assert!(body.get("tools").is_none());
    let expected = second.json().as_bytes().to_vec();
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        assert_eq!(read_request(&mut s).await.body, expected);
        let chunks = sse(&[
            json!({"id":"c2","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","content":"id is bigint; "},"finish_reason":null}]}),
            json!({"id":"c2","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":"placed_at is timestamp with time zone."},"finish_reason":"stop"}]}),
        ]);
        let mut parts: Vec<&str> = chunks.iter().map(String::as_str).collect();
        parts.push("data: [DONE]\n\n");
        respond(
            &mut s,
            "200 OK",
            &[("Content-Type", "text/event-stream")],
            &parts,
        )
        .await;
    });
    let Reply::Answer(answer) = dispatch(&second, Some(KEY)).await.unwrap() else {
        panic!("expected an answer")
    };
    assert_eq!(
        answer,
        "id is bigint; placed_at is timestamp with time zone."
    );
    server.await.unwrap();
}

#[tokio::test]
async fn openai_stream_reports_usage_and_rate_limits_through_the_generic_interface() {
    let (listener, port) = listener().await;
    let recipient = openai(port);
    assert_eq!(recipient.descriptor().kind, ProviderKind::OpenAiCompatible);
    // A loopback OpenAI-compatible endpoint may forward requests: it is not on this device.
    assert!(recipient.target().loopback());
    assert!(!recipient.descriptor().on_device);
    let conversation = Conversation {
        system: "Answer briefly.".into(),
        messages: vec![Message::User("Say hello.".into())],
        tools: vec![],
        max_output_tokens: 64,
    };
    let prepared = recipient.prepare(conversation, &Session::new()).unwrap();
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        read_request(&mut s).await;
        let chunks = sse(&[
            json!({"choices":[{"index":0,"delta":{"content":"Hel"},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{"content":"lo"},"finish_reason":"length"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":2}}),
        ]);
        let mut parts: Vec<&str> = chunks.iter().map(String::as_str).collect();
        parts.push("data: [DONE]\n\n");
        respond(
            &mut s,
            "200 OK",
            &[
                ("x-ratelimit-remaining-tokens", "123"),
                ("retry-after", "3"),
            ],
            &parts,
        )
        .await;
    });
    let mut deltas = vec![];
    let mut usage = None;
    let mut rate = None;
    let completion = generate(&prepared, Some(KEY), || async { true }, &mut |e| match e {
        StreamEvent::Text(t) => deltas.push(t),
        StreamEvent::Usage(u) => usage = Some(u),
        StreamEvent::RateLimit(r) => rate = Some(r),
        _ => {}
    })
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(deltas, ["Hel", "lo"]);
    assert_eq!(completion.text, "Hello");
    assert_eq!(completion.stop, StopReason::MaxTokens);
    assert_eq!(usage.unwrap().output_tokens, Some(2));
    let rate = rate.unwrap();
    assert_eq!(
        (rate.tokens_remaining, rate.retry_after_seconds),
        (Some(123), Some(3))
    );
}

#[tokio::test]
async fn openai_rate_limit_and_auth_errors_are_stable_and_redacted() {
    let (listener, port) = listener().await;
    let recipient = openai(port);
    let first = Envelope::first(&recipient, "Explain.", scope()).unwrap();
    let server = tokio::spawn(async move {
        for (status, body, extra) in [
            (
                "429 Too Many Requests",
                json!({"error":{"message":"Rate limit reached for gpt-fixture in organization org-secret on tokens. Limit 1.","type":"tokens","param":null,"code":"rate_limit_exceeded"}}),
                vec![("retry-after", "20"), ("x-ratelimit-remaining-tokens", "0")],
            ),
            (
                "401 Unauthorized",
                json!({"error":{"message":format!("Incorrect API key provided: {KEY}"),"type":"invalid_request_error","param":null,"code":"invalid_api_key"}}),
                vec![],
            ),
        ] {
            let (mut s, _) = listener.accept().await.unwrap();
            read_request(&mut s).await;
            let text = body.to_string();
            let mut headers = vec![("Content-Type", "application/json")];
            headers.extend(extra);
            respond(&mut s, status, &headers, &[&text]).await;
        }
    });
    let limited = dispatch(&first, Some(KEY)).await.err().unwrap();
    assert_eq!(limited.code(), "rate_limited");
    assert_eq!(limited.status(), Some(429));
    assert_eq!(limited.retry_after(), Some(20));
    assert_eq!(limited.delivery(), Delivery::Received);
    let rejected = dispatch(&first, Some(KEY)).await.err().unwrap();
    assert_eq!(rejected.code(), "authentication_failed");
    for e in [limited, rejected] {
        let text = format!("{e} {e:?}");
        assert!(
            !text.contains(KEY) && !text.contains("org-secret"),
            "{text}"
        );
    }
    server.await.unwrap();
}

#[tokio::test]
async fn anthropic_streamed_tool_use_follows_the_documented_events() {
    let (listener, port) = listener().await;
    let recipient = anthropic(port);
    let first = Envelope::first(&recipient, "Explain these columns.", scope()).unwrap();
    let body: Value = serde_json::from_str(first.json()).unwrap();
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_tokens"], 4096);
    assert!(
        body["system"]
            .as_str()
            .unwrap()
            .starts_with("Use describe_object")
    );
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["tools"][0]["name"], "describe_object");
    assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    let expected = first.json().as_bytes().to_vec();
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let seen = read_request(&mut s).await;
        assert!(seen.head.starts_with("POST /v1/messages HTTP/1.1\r\n"));
        assert_eq!(header(&seen, "x-api-key"), Some(KEY));
        assert_eq!(header(&seen, "anthropic-version"), Some("2023-06-01"));
        assert!(header(&seen, "authorization").is_none());
        assert_eq!(seen.body, expected);
        let events = named_sse(&[
            (
                "message_start",
                json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"claude-fixture","stop_reason":null,"usage":{"input_tokens":210,"output_tokens":1}}}),
            ),
            (
                "content_block_start",
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            ),
            ("ping", json!({"type":"ping"})),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Reading the columns."}}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":0}),
            ),
            (
                "content_block_start",
                json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_01AbC","name":"describe_object","input":{}}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":""}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"object\": \"public.orders\", "}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"columns\": [\"id\", \"placed_at\"]}"}}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":1}),
            ),
            (
                "message_delta",
                json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":54}}),
            ),
            ("message_stop", json!({"type":"message_stop"})),
        ]);
        let parts: Vec<&str> = events.iter().map(String::as_str).collect();
        respond(
            &mut s,
            "200 OK",
            &[
                ("Content-Type", "text/event-stream"),
                ("anthropic-ratelimit-requests-remaining", "49"),
                ("anthropic-ratelimit-tokens-remaining", "79000"),
                ("anthropic-ratelimit-requests-reset", "2026-12-02T23:00:00Z"),
            ],
            &parts,
        )
        .await;
        listener
    });
    let Reply::Tool(call) = dispatch(&first, Some(KEY)).await.unwrap() else {
        panic!("expected a tool call")
    };
    let listener = server.await.unwrap();
    let second = first.followup(&call, &columns()).unwrap();
    let body: Value = serde_json::from_str(second.json()).unwrap();
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(
        messages[1]["content"][0],
        json!({"type":"text","text":"Reading the columns."})
    );
    assert_eq!(messages[1]["content"][1]["type"], "tool_use");
    assert_eq!(messages[1]["content"][1]["id"], "toolu_01AbC");
    assert_eq!(messages[1]["content"][1]["input"], json!(scope()));
    assert_eq!(messages[2]["role"], "user");
    assert_eq!(messages[2]["content"][0]["type"], "tool_result");
    assert_eq!(messages[2]["content"][0]["tool_use_id"], "toolu_01AbC");
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        read_request(&mut s).await;
        // An error event can arrive after HTTP 200.
        let events = named_sse(&[
            (
                "message_start",
                json!({"type":"message_start","message":{"usage":{"input_tokens":5,"output_tokens":0}}}),
            ),
            (
                "error",
                json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
            ),
        ]);
        let parts: Vec<&str> = events.iter().map(String::as_str).collect();
        respond(&mut s, "200 OK", &[], &parts).await;
        listener
    });
    let overloaded = dispatch(&second, Some(KEY)).await.err().unwrap();
    assert_eq!(
        (overloaded.code(), overloaded.delivery()),
        ("overloaded", Delivery::Received)
    );
    let listener = server.await.unwrap();
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        read_request(&mut s).await;
        let body = json!({"type":"error","error":{"type":"rate_limit_error","message":"Number of request tokens has exceeded your per-minute rate limit"},"request_id":"req_011"}).to_string();
        respond(
            &mut s,
            "429 Too Many Requests",
            &[("retry-after", "12"), ("content-type", "application/json")],
            &[&body],
        )
        .await;
    });
    let limited = dispatch(&second, Some(KEY)).await.err().unwrap();
    assert_eq!(
        (limited.code(), limited.retry_after()),
        ("rate_limited", Some(12))
    );
    server.await.unwrap();
}

#[tokio::test]
async fn a_stream_without_its_terminal_event_is_incomplete() {
    let (listener, port) = listener().await;
    let first = Envelope::first(&anthropic(port), "Explain.", scope()).unwrap();
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        read_request(&mut s).await;
        let events = named_sse(&[
            (
                "message_start",
                json!({"type":"message_start","message":{"usage":{"input_tokens":5}}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"partial"}}),
            ),
        ]);
        let parts: Vec<&str> = events.iter().map(String::as_str).collect();
        respond(&mut s, "200 OK", &[], &parts).await;
    });
    let e = dispatch(&first, Some(KEY)).await.err().unwrap();
    assert_eq!(e.code(), "provider_incomplete");
    server.await.unwrap();
}

#[tokio::test]
async fn dropping_a_streaming_generation_closes_the_socket() {
    let (listener, port) = listener().await;
    let first = Envelope::first(&openai(port), "Explain.", scope()).unwrap();
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        read_request(&mut s).await;
        s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
            .await
            .unwrap();
        let chunk = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"thinking\"}}]}\n\n";
        s.write_all(format!("{:x}\r\n{chunk}\r\n", chunk.len()).as_bytes())
            .await
            .unwrap();
        // The client cancels while the stream is open; the socket must close without a retry.
        let mut rest = [0u8; 64];
        let n = timeout(Duration::from_secs(5), s.read(&mut rest))
            .await
            .unwrap()
            .unwrap();
        closed_tx.send(n).unwrap();
        assert!(
            timeout(Duration::from_millis(300), listener.accept())
                .await
                .is_err()
        );
    });
    assert!(
        timeout(Duration::from_millis(300), dispatch(&first, Some(KEY)))
            .await
            .is_err()
    );
    assert_eq!(closed_rx.await.unwrap(), 0);
    server.await.unwrap();
}

#[tokio::test]
async fn keys_require_tls_or_literal_loopback_and_models_are_listed_from_the_provider() {
    // A plaintext remote endpoint is refused for every HTTP adapter.
    for kind in [ProviderKind::OpenAiCompatible, ProviderKind::Anthropic] {
        assert!(Target::new(kind, "http://api.example.com", false).is_err());
        assert!(Target::new(kind, "http://localhost:1234", false).is_err());
        assert!(Target::new(kind, "https://user:pw@api.example.com", false).is_err());
        assert!(Target::new(kind, "https://api.example.com", true).is_err());
    }
    assert!(
        Target::new(
            ProviderKind::Anthropic,
            "https://api.anthropic.com/v1",
            false
        )
        .is_err()
    );
    assert!(
        !Target::new(
            ProviderKind::OpenAiCompatible,
            "https://openrouter.ai/api/v1",
            false
        )
        .unwrap()
        .on_device()
    );
    assert!(Target::new(ProviderKind::Codex, "codex", false).is_err());

    let (listener, port) = listener().await;
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let seen = read_request(&mut s).await;
        assert!(seen.head.starts_with("GET /v1/models HTTP/1.1\r\n"));
        assert!(seen.body.is_empty());
        let body = json!({"object":"list","data":[{"id":"gpt-fixture","object":"model","created":1,"owned_by":"system"},{"id":"bad model","object":"model"}]}).to_string();
        respond(&mut s, "200 OK", &[], &[&body]).await;
        for (path, page) in [
            (
                "GET /v1/models?limit=1000 HTTP/1.1",
                json!({"data":[{"type":"model","id":"claude-a","display_name":"Claude A","created_at":"2026-01-01T00:00:00Z"}],"has_more":true,"first_id":"claude-a","last_id":"claude-a"}),
            ),
            (
                "GET /v1/models?limit=1000&after_id=claude-a HTTP/1.1",
                json!({"data":[{"type":"model","id":"claude-b","display_name":"Claude B","created_at":"2026-01-01T00:00:00Z"}],"has_more":false,"first_id":"claude-b","last_id":"claude-b"}),
            ),
        ] {
            let (mut s, _) = listener.accept().await.unwrap();
            let seen = read_request(&mut s).await;
            assert!(seen.head.starts_with(path), "{}", seen.head);
            assert_eq!(header(&seen, "x-api-key"), Some(KEY));
            assert_eq!(header(&seen, "anthropic-version"), Some("2023-06-01"));
            let body = page.to_string();
            respond(&mut s, "200 OK", &[], &[&body]).await;
        }
    });
    let models = Target::new(
        ProviderKind::OpenAiCompatible,
        &format!("http://127.0.0.1:{port}/v1/"),
        false,
    )
    .unwrap()
    .list_models(Some(KEY))
    .await
    .unwrap();
    assert_eq!(
        models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["gpt-fixture"]
    );
    let models = anthropic(port).list_models(Some(KEY)).await.unwrap();
    assert_eq!(
        models
            .iter()
            .map(|m| (m.id.as_str(), m.display_name.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("claude-a", Some("Claude A")),
            ("claude-b", Some("Claude B"))
        ]
    );
    server.await.unwrap();
}

#[tokio::test]
async fn generic_tool_specs_render_for_each_wire_format() {
    let conversation = Conversation {
        system: "s".into(),
        messages: vec![Message::User("u".into())],
        tools: vec![ToolSpec {
            name: "list_objects".into(),
            description: "List granted objects.".into(),
            parameters: json!({"type":"object","properties":{}}),
        }],
        max_output_tokens: 10,
    };
    let openai = openai(1)
        .prepare(conversation.clone(), &Session::new())
        .unwrap();
    let anthropic = anthropic(1)
        .prepare(conversation.clone(), &Session::new())
        .unwrap();
    let o: Value = serde_json::from_str(openai.body()).unwrap();
    let a: Value = serde_json::from_str(anthropic.body()).unwrap();
    assert_eq!(o["tools"][0]["function"]["name"], "list_objects");
    assert_eq!(o["max_completion_tokens"], 10);
    assert_eq!(
        a["tools"][0]["input_schema"],
        json!({"type":"object","properties":{}})
    );
    assert_eq!(a["system"], "s");
    let mut bad = conversation;
    bad.tools[0].name = "shell; rm".into();
    assert!(self::openai(1).prepare(bad, &Session::new()).is_err());
}

/// One scripted exchange: check the reviewed bytes arrived, then stream `events` back.
async fn serve(listener: TcpListener, expected: Vec<u8>, events: Vec<String>) -> TcpListener {
    let (mut s, _) = listener.accept().await.unwrap();
    assert_eq!(read_request(&mut s).await.body, expected);
    let parts: Vec<&str> = events.iter().map(String::as_str).collect();
    respond(
        &mut s,
        "200 OK",
        &[("Content-Type", "text/event-stream")],
        &parts,
    )
    .await;
    listener
}

#[tokio::test]
async fn a_draft_turn_sends_its_reviewed_bytes_on_both_http_wire_formats() {
    const SQL: &str =
        "```sql\nSELECT \"id\" FROM public.orders ORDER BY \"placed_at\" DESC LIMIT 20;\n```";
    let (head, tail) = SQL.split_at(31);
    let openai_call = {
        let mut events = sse(&[
            json!({"id":"d1","choices":[{"index":0,"delta":{"role":"assistant","content":null,"tool_calls":[{"index":0,"id":"call_draft1","type":"function","function":{"name":"describe_object","arguments":serde_json::to_string(&scope()).unwrap()}}]},"finish_reason":null}]}),
            json!({"id":"d1","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
        ]);
        events.push("data: [DONE]\n\n".into());
        events
    };
    let openai_answer = {
        let mut events = sse(&[
            json!({"id":"d2","choices":[{"index":0,"delta":{"role":"assistant","content":head},"finish_reason":null}]}),
            json!({"id":"d2","choices":[{"index":0,"delta":{"content":tail},"finish_reason":"stop"}]}),
        ]);
        events.push("data: [DONE]\n\n".into());
        events
    };
    let anthropic_call = named_sse(&[
        (
            "message_start",
            json!({"type":"message_start","message":{"id":"msg_d1","type":"message","role":"assistant","content":[],"model":"claude-fixture","stop_reason":null,"usage":{"input_tokens":200,"output_tokens":1}}}),
        ),
        (
            "content_block_start",
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_draft1","name":"describe_object","input":{}}}),
        ),
        (
            "content_block_delta",
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":serde_json::to_string(&scope()).unwrap()}}),
        ),
        (
            "content_block_stop",
            json!({"type":"content_block_stop","index":0}),
        ),
        (
            "message_delta",
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":30}}),
        ),
        ("message_stop", json!({"type":"message_stop"})),
    ]);
    let anthropic_answer = named_sse(&[
        (
            "message_start",
            json!({"type":"message_start","message":{"id":"msg_d2","type":"message","role":"assistant","content":[],"model":"claude-fixture","stop_reason":null,"usage":{"input_tokens":260,"output_tokens":1}}}),
        ),
        (
            "content_block_start",
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        ),
        (
            "content_block_delta",
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":head}}),
        ),
        (
            "content_block_delta",
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":tail}}),
        ),
        (
            "content_block_stop",
            json!({"type":"content_block_stop","index":0}),
        ),
        (
            "message_delta",
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":40}}),
        ),
        ("message_stop", json!({"type":"message_stop"})),
    ]);
    for (kind, call, answer) in [
        (ProviderKind::OpenAiCompatible, openai_call, openai_answer),
        (ProviderKind::Anthropic, anthropic_call, anthropic_answer),
    ] {
        let (listener, port) = listener().await;
        let recipient = if kind == ProviderKind::Anthropic {
            anthropic(port)
        } else {
            openai(port)
        };
        let prompt = "List the latest orders.";
        let first = Envelope::draft(&recipient, prompt, scope()).unwrap();
        let system = |body: &Value| {
            if kind == ProviderKind::Anthropic {
                body["system"].clone()
            } else {
                body["messages"][0]["content"].clone()
            }
        };
        // Only the system text separates a draft request from an explain request.
        let mut body: Value = serde_json::from_str(first.json()).unwrap();
        let explain: Value =
            serde_json::from_str(Envelope::first(&recipient, prompt, scope()).unwrap().json())
                .unwrap();
        let instruction = system(&body);
        assert!(
            instruction
                .as_str()
                .unwrap()
                .contains("write one PostgreSQL SELECT statement")
        );
        if kind == ProviderKind::Anthropic {
            body["system"] = system(&explain);
        } else {
            body["messages"][0]["content"] = system(&explain);
        }
        assert_eq!(body, explain);

        let server = tokio::spawn(serve(listener, first.json().as_bytes().to_vec(), call));
        let Reply::Tool(described) = dispatch(&first, Some(KEY)).await.unwrap() else {
            panic!("expected the metadata tool")
        };
        let listener = server.await.unwrap();
        let second = first.followup(&described, &columns()).unwrap();
        let body: Value = serde_json::from_str(second.json()).unwrap();
        assert_eq!(system(&body), instruction);
        assert!(body.get("tools").is_none());
        let server = tokio::spawn(serve(listener, second.json().as_bytes().to_vec(), answer));
        let Reply::Answer(reply) = dispatch(&second, Some(KEY)).await.unwrap() else {
            panic!("expected text")
        };
        assert_eq!(reply, SQL);
        server.await.unwrap();
    }
}

/// A bounded multi-step turn on both HTTP wire formats: a tool call, its reviewed result, an
/// answer, the follow-up question, and a call outside the approved tables that is denied.
#[tokio::test]
async fn a_multi_step_turn_sends_its_reviewed_bytes_on_both_http_wire_formats() {
    use datastratum_ai_provider::explore::{
        Ask, Exchange, ForeignKey, Grant, LIST_FOREIGN_KEYS, Observation, Turned,
    };
    const ANSWER: &str = "public.orders references public.customers through customer_id.";
    let openai_call = |id: &str, name: &str, arguments: Value| {
        let mut events = sse(&[
            json!({"id":"e1","choices":[{"index":0,"delta":{"role":"assistant","content":null,"tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":name,"arguments":arguments.to_string()}}]},"finish_reason":null}]}),
            json!({"id":"e1","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
        ]);
        events.push("data: [DONE]\n\n".into());
        events
    };
    let openai_answer = {
        let mut events = sse(&[
            json!({"id":"e2","choices":[{"index":0,"delta":{"role":"assistant","content":ANSWER},"finish_reason":"stop"}]}),
        ]);
        events.push("data: [DONE]\n\n".into());
        events
    };
    let anthropic_call = |id: &str, name: &str, arguments: Value| {
        named_sse(&[
            (
                "message_start",
                json!({"type":"message_start","message":{"id":"msg_e1","type":"message","role":"assistant","content":[],"model":"claude-fixture","stop_reason":null,"usage":{"input_tokens":300,"output_tokens":1}}}),
            ),
            (
                "content_block_start",
                json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":id,"name":name,"input":{}}}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":arguments.to_string()}}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":0}),
            ),
            (
                "message_delta",
                json!({"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":20}}),
            ),
            ("message_stop", json!({"type":"message_stop"})),
        ])
    };
    let anthropic_answer = named_sse(&[
        (
            "message_start",
            json!({"type":"message_start","message":{"id":"msg_e2","type":"message","role":"assistant","content":[],"model":"claude-fixture","stop_reason":null,"usage":{"input_tokens":340,"output_tokens":1}}}),
        ),
        (
            "content_block_start",
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        ),
        (
            "content_block_delta",
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":ANSWER}}),
        ),
        (
            "content_block_stop",
            json!({"type":"content_block_stop","index":0}),
        ),
        (
            "message_delta",
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":18}}),
        ),
        ("message_stop", json!({"type":"message_stop"})),
    ]);
    for kind in [ProviderKind::OpenAiCompatible, ProviderKind::Anthropic] {
        let anthropic_kind = kind == ProviderKind::Anthropic;
        let call = |id: &str, name: &str, arguments: Value| {
            if anthropic_kind {
                anthropic_call(id, name, arguments)
            } else {
                openai_call(id, name, arguments)
            }
        };
        let answer = if anthropic_kind {
            anthropic_answer.clone()
        } else {
            openai_answer.clone()
        };
        let (listener, port) = listener().await;
        let recipient = if anthropic_kind {
            anthropic(port)
        } else {
            openai(port)
        };
        let grant = Grant {
            schema: "public".into(),
            tables: ["public.orders", "public.customers"]
                .map(String::from)
                .to_vec(),
        };
        let first = Exchange::first(&recipient, "How are these tables related?", grant).unwrap();
        let tools = |exchange: &Exchange| {
            let body: Value = serde_json::from_str(exchange.json()).unwrap();
            body["tools"].as_array().map_or(0, Vec::len)
        };
        assert_eq!(tools(&first), 3);
        let mut ignore = |_: StreamEvent| {};

        let server = tokio::spawn(serve(
            listener,
            first.json().as_bytes().to_vec(),
            call(
                "call_keys1",
                LIST_FOREIGN_KEYS,
                json!({"table":"public.orders"}),
            ),
        ));
        let sent = first.send(Some(KEY), || async { true }, &mut ignore).await;
        let Turned::Tool(step) = sent.unwrap().reply else {
            panic!("expected a metadata tool call")
        };
        assert_eq!(step.ask(), Ask::ListForeignKeys(0));
        let listener = server.await.unwrap();

        let observed = Observation::ForeignKeys {
            references: vec![ForeignKey {
                constraint: "orders_customer_id_fkey".into(),
                table: "public.customers".into(),
                columns: vec!["customer_id".into()],
                other_columns: vec!["id".into()],
            }],
            referenced_by: vec![],
            outside: 1,
        };
        let (second, result) = first.observe(&step, &observed).unwrap();
        assert!(second.json().contains("orders_customer_id_fkey"));
        assert_eq!((second.request(), second.disclosed()), (2, result.len()));
        let server = tokio::spawn(serve(listener, second.json().as_bytes().to_vec(), answer));
        let sent = second.send(Some(KEY), || async { true }, &mut ignore).await;
        let outcome = sent.unwrap();
        let Turned::Answer(text) = outcome.reply else {
            panic!("expected an answer")
        };
        assert_eq!(text, ANSWER);
        assert!(outcome.usage.output_tokens.is_some() || !anthropic_kind);
        let listener = server.await.unwrap();

        // The follow-up question carries the whole history. A table outside the approved set is
        // denied after the reply was received, and nothing is read for it.
        let third = second.follow_up(&text, "And payments?").unwrap();
        assert!(third.json().contains(ANSWER) && third.json().contains("And payments?"));
        assert_eq!((third.request(), tools(&third)), (3, 3));
        let server = tokio::spawn(serve(
            listener,
            third.json().as_bytes().to_vec(),
            call(
                "call_out1",
                "describe_table",
                json!({"table":"public.payments"}),
            ),
        ));
        let refused = third
            .send(Some(KEY), || async { true }, &mut ignore)
            .await
            .err()
            .unwrap();
        assert_eq!(
            (refused.code(), refused.delivery()),
            ("tool_denied", Delivery::Received)
        );
        server.await.unwrap();
    }
}

/// Answer the local model check, then one chat request with the given line-delimited chunks.
async fn ollama_exchange(listener: TcpListener, expected: Vec<u8>, lines: Vec<String>) {
    let (mut s, _) = listener.accept().await.unwrap();
    assert!(
        read_request(&mut s)
            .await
            .head
            .starts_with("POST /api/show ")
    );
    let show = json!({"capabilities":["tools"],"details":{"format":"gguf"},
        "model_info":{"general.architecture":"fixture"}})
    .to_string();
    respond(&mut s, "200 OK", &[], &[&show]).await;
    let (mut s, _) = listener.accept().await.unwrap();
    let seen = read_request(&mut s).await;
    assert!(seen.head.starts_with("POST /api/chat "));
    assert_eq!(seen.body, expected);
    let parts: Vec<&str> = lines.iter().map(String::as_str).collect();
    respond(
        &mut s,
        "200 OK",
        &[("Content-Type", "application/x-ndjson")],
        &parts,
    )
    .await;
}

fn ollama_line(message: Value, done: bool) -> String {
    let mut line = json!({"model":"local-model","message":message,"done":done});
    if done {
        line["done_reason"] = "stop".into();
        line["prompt_eval_count"] = 212.into();
        line["eval_count"] = 9.into();
    }
    format!("{line}\n")
}

#[tokio::test]
async fn ollama_streams_text_lines_a_tool_call_and_usage() {
    let local = |port: u16| {
        Recipient::new(&format!("http://127.0.0.1:{port}"), "local-model", true).unwrap()
    };
    // Reply text arrives in fragments, split across transport chunks and line boundaries.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = Envelope::first(
        &local(listener.local_addr().unwrap().port()),
        "Explain",
        scope(),
    )
    .unwrap();
    assert!(first.json().contains("\"stream\":true"));
    let mut lines = vec![
        ollama_line(json!({"role":"assistant","content":"Both "}), false),
        ollama_line(json!({"role":"assistant","content":"columns "}), false),
    ];
    let last = ollama_line(json!({"role":"assistant","content":"exist."}), false)
        + &ollama_line(json!({"role":"assistant","content":""}), true);
    let (head, tail) = last.split_at(40);
    lines.extend([head.to_owned(), tail.to_owned()]);
    let server = tokio::spawn(ollama_exchange(
        listener,
        first.json().as_bytes().to_vec(),
        lines,
    ));
    let mut seen = vec![];
    let outcome = first
        .send(None, || std::future::ready(true), &mut |e| seen.push(e))
        .await
        .unwrap();
    server.await.unwrap();
    let Reply::Answer(answer) = outcome.reply else {
        panic!("expected text")
    };
    assert_eq!(answer, "Both columns exist.");
    assert_eq!(
        (outcome.usage.input_tokens, outcome.usage.output_tokens),
        (Some(212), Some(9))
    );
    let text: Vec<_> = seen
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, ["Both ", "columns ", "exist."]);
    assert!(seen.iter().any(|e| matches!(e, StreamEvent::Usage(_))));

    // A tool call arrives in a chunk of its own. A single unterminated object is still a reply.
    for single in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let first = Envelope::first(
            &local(listener.local_addr().unwrap().port()),
            "Explain",
            scope(),
        )
        .unwrap();
        let call = json!({"role":"assistant","content":"","tool_calls":[{"function":{"name":"describe_object","arguments":scope()}}]});
        let lines = if single {
            vec![ollama_line(call, true).trim_end().to_owned()]
        } else {
            vec![
                ollama_line(call, false),
                ollama_line(json!({"role":"assistant","content":""}), true),
            ]
        };
        let server = tokio::spawn(ollama_exchange(
            listener,
            first.json().as_bytes().to_vec(),
            lines,
        ));
        let outcome = first
            .send(None, || std::future::ready(true), &mut |_| {})
            .await
            .unwrap();
        server.await.unwrap();
        assert!(matches!(outcome.reply, Reply::Tool(_)));
    }

    // A stream that ends early, continues after its end, or exceeds the reply bound is refused.
    let long = "x".repeat(MAX_ANSWER + 1);
    for (lines, code) in [
        (
            vec![ollama_line(
                json!({"role":"assistant","content":"Both"}),
                false,
            )],
            "provider_protocol",
        ),
        (
            vec![
                ollama_line(json!({"role":"assistant","content":"Both"}), true),
                ollama_line(json!({"role":"assistant","content":" more"}), false),
            ],
            "provider_protocol",
        ),
        (
            vec![ollama_line(
                json!({"role":"assistant","content":long}),
                true,
            )],
            "provider_protocol",
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let first = Envelope::first(
            &local(listener.local_addr().unwrap().port()),
            "Explain",
            scope(),
        )
        .unwrap();
        let server = tokio::spawn(ollama_exchange(
            listener,
            first.json().as_bytes().to_vec(),
            lines,
        ));
        let error = first
            .send(None, || std::future::ready(true), &mut |_| {})
            .await
            .err()
            .unwrap();
        let _ = server.await;
        assert_eq!(error.code(), code);
        assert_eq!(error.delivery(), Delivery::Received);
    }
}
