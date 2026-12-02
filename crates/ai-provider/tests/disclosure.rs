use datastratum_ai_provider::{
    Column, Delivery, Envelope, Recipient, Reply, Scope, dispatch, dispatch_checked,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Duration, timeout};

const MODEL: &str = "fixture:1";
fn scope() -> Scope {
    Scope {
        object: "public.orders".into(),
        columns: vec!["id".into(), "placed_at".into()],
    }
}
fn envelope(port: u16) -> Envelope {
    let recipient = Recipient::new(&format!("http://127.0.0.1:{port}"), MODEL, true).unwrap();
    Envelope::first(&recipient, "Expliquez ces colonnes « publiques ».", scope()).unwrap()
}
fn local_model() -> Value {
    json!({"capabilities":["completion","tools"],"details":{"format":"gguf"},"model_info":{"general.architecture":"qwen2"}})
}
fn tool_call(scope: &Scope) -> Value {
    json!({"model":MODEL,"done":true,"message":{"role":"assistant","content":"","tool_calls":[{"id":"call_native_123","function":{"index":0,"name":"describe_object","arguments":scope}}]}})
}
async fn request(socket: &mut TcpStream) -> (String, Vec<u8>) {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        bytes.push(socket.read_u8().await.unwrap());
        assert!(bytes.len() < 2048);
    }
    let headers = String::from_utf8(bytes).unwrap();
    let len = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap();
    let mut body = vec![0; len];
    socket.read_exact(&mut body).await.unwrap();
    (headers, body)
}
async fn exchange(listener: &TcpListener, path: &str, expected: &[u8], status: &str, body: &[u8]) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let (headers, actual) = request(&mut socket).await;
    assert!(headers.starts_with(&format!("POST {path} HTTP/1.1\r\n")));
    assert!(!headers.to_ascii_lowercase().contains("authorization:"));
    assert_eq!(actual, expected);
    socket
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    socket.write_all(body).await.unwrap();
}
async fn show(listener: &TcpListener, model: Value) {
    exchange(
        listener,
        "/api/show",
        json!({"model":MODEL}).to_string().as_bytes(),
        "200 OK",
        model.to_string().as_bytes(),
    )
    .await;
}
async fn listener() -> (TcpListener, u16) {
    let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let p = l.local_addr().unwrap().port();
    (l, p)
}
#[tokio::test]
async fn complete_reviewed_bytes_and_single_bound_tool() {
    let (l, port) = listener().await;
    let first = envelope(port);
    let serve = async {
        show(&l, local_model()).await;
        exchange(
            &l,
            "/api/chat",
            first.json().as_bytes(),
            "200 OK",
            tool_call(&scope()).to_string().as_bytes(),
        )
        .await;
    };
    let (reply, _) = tokio::join!(dispatch(&first, None), serve);
    let Reply::Tool(call) = reply.unwrap() else {
        panic!("expected tool")
    };
    let columns = vec![
        Column {
            name: "id".into(),
            r#type: "bigint".into(),
            nullable: false,
        },
        Column {
            name: "placed_at".into(),
            r#type: "timestamp with time zone".into(),
            nullable: true,
        },
    ];
    assert!(envelope(port).followup(&call, &columns).is_err());
    let second = first.followup(&call, &columns).unwrap();
    let inspected: Value = serde_json::from_str(second.json()).unwrap();
    assert!(inspected.get("tools").is_none());
    let messages = inspected["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[2]["tool_calls"][0]["id"], "call_native_123");
    assert_eq!(messages[3]["tool_call_id"], "call_native_123");
    let result: Value = serde_json::from_str(messages[3]["content"].as_str().unwrap()).unwrap();
    assert_eq!(result["columns"][1]["nullable"], true);
    let serve = async {
        show(&l, local_model()).await;
        let answer = json!({"done":true,"model":MODEL,"message":{"role":"assistant","content":"Two column definitions."}});
        exchange(
            &l,
            "/api/chat",
            second.json().as_bytes(),
            "200 OK",
            answer.to_string().as_bytes(),
        )
        .await;
    };
    let (reply, _) = tokio::join!(dispatch(&second, None), serve);
    assert!(matches!(reply,Ok(Reply::Answer(a)) if a=="Two column definitions."));
}

#[tokio::test]
async fn locally_named_cloud_alias_withheld_and_no_redirect_or_retry() {
    let (l, port) = listener().await;
    let first = envelope(port);
    let (reply, _) = tokio::join!(
        dispatch(&first, None),
        show(
            &l,
            json!({"remote_host":"https://example.invalid","remote_model":"upstream","details":{"format":"gguf"},"capabilities":["tools"],"model_info":{"general.architecture":"claimed"}})
        )
    );
    let error = reply.err().unwrap();
    assert_eq!(
        (error.code(), error.delivery()),
        ("local_model_unavailable", Delivery::Unsent)
    );
    assert!(
        timeout(Duration::from_millis(40), l.accept())
            .await
            .is_err()
    );
    let serve = async {
        show(&l, local_model()).await;
        let (mut s, _) = l.accept().await.unwrap();
        let (_, actual) = request(&mut s).await;
        assert_eq!(actual, first.json().as_bytes());
        s.write_all(format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:{port}/unexpected\r\nContent-Length: 0\r\n\r\n").as_bytes()).await.unwrap();
    };
    let (reply, _) = tokio::join!(dispatch(&first, None), serve);
    assert_eq!(reply.err().unwrap().delivery(), Delivery::Received);
    assert!(
        timeout(Duration::from_millis(40), l.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn stale_admission_closes_chat_socket_without_writing_any_http_bytes() {
    let (l, port) = listener().await;
    let first = envelope(port);
    let serve = async {
        show(&l, local_model()).await;
        let (mut s, _) = l.accept().await.unwrap();
        let mut bytes = Vec::new();
        s.read_to_end(&mut bytes).await.unwrap();
        assert!(bytes.is_empty());
    };
    let (reply, _) = tokio::join!(dispatch_checked(&first, None, || async { false }), serve);
    let e = reply.err().unwrap();
    assert_eq!(
        (e.code(), e.delivery()),
        ("context_changed", Delivery::Unsent)
    );
}

#[tokio::test]
async fn rejects_ungranted_tool_and_reports_lost_response_without_replay() {
    let (l, port) = listener().await;
    let first = envelope(port);
    let serve = async {
        show(&l, local_model()).await;
        let mut wrong = tool_call(&scope());
        wrong["message"]["tool_calls"][0]["function"] =
            json!({"name":"read_rows","arguments":{"table":"private"}});
        exchange(
            &l,
            "/api/chat",
            first.json().as_bytes(),
            "200 OK",
            wrong.to_string().as_bytes(),
        )
        .await;
    };
    let (reply, _) = tokio::join!(dispatch(&first, None), serve);
    assert_eq!(reply.err().unwrap().code(), "tool_denied");
    let serve = async {
        show(&l, local_model()).await;
        let (mut s, _) = l.accept().await.unwrap();
        assert_eq!(request(&mut s).await.1, first.json().as_bytes());
    };
    let (reply, _) = tokio::join!(dispatch(&first, None), serve);
    assert_eq!(reply.err().unwrap().delivery(), Delivery::Unconfirmed);
    assert!(
        timeout(Duration::from_millis(40), l.accept())
            .await
            .is_err()
    );
}

#[test]
fn requires_loopback_or_explicit_tls_and_bounded_context() {
    for base in [
        "http://localhost",
        "http://2130706433",
        "http://127.1",
        "http://192.0.2.1",
        "https://service.example",
        "http://127.0.0.1/?x=y",
        "http://key@127.0.0.1",
        "http://127.0.0.1/api/other",
    ] {
        assert!(Recipient::new(base, MODEL, true).is_err(), "{base}");
    }
    assert!(Recipient::new("https://service.example", MODEL, false).is_ok());
    assert!(Recipient::new("http://service.example", MODEL, false).is_err());
    assert!(Recipient::new("http://[::1]:11434", MODEL, true).is_ok());
    assert!(Recipient::new("http://127.0.0.1", "model:cloud", true).is_err());
    let recipient = Recipient::new("http://127.0.0.1", MODEL, true).unwrap();
    assert!(Envelope::first(&recipient, &"x".repeat(4097), scope()).is_err());
    let mut duplicate = scope();
    duplicate.columns.push("id".into());
    assert!(Envelope::first(&recipient, "Review", duplicate).is_err());
}

#[tokio::test]
async fn dropping_inflight_request_closes_socket_and_starts_no_second_exchange() {
    let (l, port) = listener().await;
    let first = envelope(port);
    let (sent, seen) = tokio::sync::oneshot::channel();
    let observe = async {
        show(&l, local_model()).await;
        let (mut socket, _) = l.accept().await.unwrap();
        assert_eq!(request(&mut socket).await.1, first.json().as_bytes());
        sent.send(()).unwrap();
        let mut unexpected = Vec::new();
        timeout(Duration::from_secs(3), socket.read_to_end(&mut unexpected))
            .await
            .unwrap()
            .unwrap();
        assert!(unexpected.is_empty());
    };
    let cancel = async {
        tokio::select! {
            _=dispatch(&first,None)=>panic!("the provider sent no response"),
            result=seen=>result.unwrap(),
        }
    };
    tokio::join!(observe, cancel);
    assert!(
        timeout(Duration::from_millis(40), l.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn refuses_excessive_result_and_second_provider_tool_call() {
    let (l, port) = listener().await;
    let first = envelope(port);
    let serve = async {
        show(&l, local_model()).await;
        exchange(
            &l,
            "/api/chat",
            first.json().as_bytes(),
            "200 OK",
            tool_call(&scope()).to_string().as_bytes(),
        )
        .await;
    };
    let (reply, _) = tokio::join!(dispatch(&first, None), serve);
    let Reply::Tool(call) = reply.unwrap() else {
        panic!("expected tool")
    };
    let mut columns = vec![
        Column {
            name: "id".into(),
            r#type: "é".repeat(2000),
            nullable: false,
        },
        Column {
            name: "placed_at".into(),
            r#type: "timestamp".into(),
            nullable: false,
        },
    ];
    let error = first.followup(&call, &columns).err().unwrap();
    assert_eq!(
        (error.code(), error.delivery()),
        ("result_too_large", Delivery::Unsent)
    );
    columns[0].r#type = "bigint".into();
    let second = first.followup(&call, &columns).unwrap();
    let serve = async {
        show(&l, local_model()).await;
        exchange(
            &l,
            "/api/chat",
            second.json().as_bytes(),
            "200 OK",
            tool_call(&scope()).to_string().as_bytes(),
        )
        .await;
    };
    let (reply, _) = tokio::join!(dispatch(&second, None), serve);
    assert_eq!(reply.err().unwrap().code(), "tool_denied");
}
