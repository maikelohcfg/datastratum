#![allow(dead_code)]
use async_trait::async_trait;
use datastratum_assistant_endpoint::*;
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

pub struct ManualClock {
    wall: AtomicU64,
    elapsed: Mutex<Duration>,
}
impl ManualClock {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            wall: AtomicU64::new(1_800_000_000),
            elapsed: Mutex::new(Duration::ZERO),
        })
    }
    pub fn advance(&self, d: Duration) {
        self.wall.fetch_add(d.as_secs(), Ordering::SeqCst);
        *self.elapsed.lock().unwrap() += d;
    }
    pub fn set_back(&self, secs: u64) {
        self.wall.fetch_sub(secs, Ordering::SeqCst);
    }
    pub fn advance_wall(&self, secs: u64) {
        self.wall.fetch_add(secs, Ordering::SeqCst);
    }
}
impl Clock for ManualClock {
    fn wall(&self) -> u64 {
        self.wall.load(Ordering::SeqCst)
    }
    fn elapsed(&self) -> Duration {
        *self.elapsed.lock().unwrap()
    }
}

/// A broker that echoes the session it saw, can block until cancelled and can
/// return an oversized reply.
#[derive(Default)]
pub struct TestBroker {
    pub opened: Mutex<Vec<SessionInfo>>,
    pub closed: Mutex<Vec<(String, Ended)>>,
    pub events: Mutex<Vec<Event>>,
    pub cancelled: AtomicUsize,
    pub notifications: AtomicUsize,
    pub refuse: std::sync::atomic::AtomicBool,
    /// `open` waits 30 seconds before answering.
    pub open_slow: std::sync::atomic::AtomicBool,
    /// `open` answers with a response over the limit.
    pub open_big: std::sync::atomic::AtomicBool,
    /// `open` answers with a JSON-RPC error.
    pub open_error: std::sync::atomic::AtomicBool,
    /// What each answered request reported about its delivery, in order of report.
    pub deliveries: Arc<Mutex<Vec<(String, bool)>>>,
}
impl TestBroker {
    fn answer(&self, method: &str, body: String) -> Option<Answer> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let log = self.deliveries.clone();
        let name = method.to_owned();
        tokio::spawn(async move {
            let delivered = rx.await.unwrap_or(false);
            log.lock().unwrap().push((name, delivered));
        });
        Some(Answer {
            body,
            delivered: Some(tx),
            last: method == "last",
        })
    }
}
struct DropFlag<'a>(&'a AtomicUsize, bool);
impl Drop for DropFlag<'_> {
    fn drop(&mut self) {
        if !self.1 {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}
#[async_trait]
impl Broker for TestBroker {
    async fn open(&self, session: &SessionInfo, initialize: &str) -> Result<String, Refusal> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(Refusal::new("desktop_refused"));
        }
        self.opened.lock().unwrap().push(session.clone());
        let m: Value = serde_json::from_str(initialize).unwrap();
        if self.open_slow.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        if self.open_error.load(Ordering::SeqCst) {
            return Ok(
                json!({"jsonrpc":"2.0","id":m["id"],"error":{"code":-32602,"message":"bad"}})
                    .to_string(),
            );
        }
        if self.open_big.load(Ordering::SeqCst) {
            return Ok(
                json!({"jsonrpc":"2.0","id":m["id"],"result":{"x":"a".repeat(600 * 1024)}})
                    .to_string(),
            );
        }
        Ok(json!({"jsonrpc":"2.0","id":m["id"],"result":{
            "protocolVersion":"2025-11-25","capabilities":{"tools":{}},
            "serverInfo":{"name":"test","version":"0"}}})
        .to_string())
    }
    async fn handle(&self, session: &SessionInfo, message: &str) -> Option<Answer> {
        let m: Value = serde_json::from_str(message).unwrap();
        let Some(id) = m.get("id").filter(|v| !v.is_null()) else {
            self.notifications.fetch_add(1, Ordering::SeqCst);
            return None;
        };
        match m["method"].as_str() {
            Some("slow") => {
                let mut flag = DropFlag(&self.cancelled, false);
                tokio::time::sleep(Duration::from_secs(30)).await;
                flag.1 = true;
            }
            Some("big") => {
                return self.answer(
                    "big",
                    json!({"jsonrpc":"2.0","id":id,"result":{"x":"a".repeat(600 * 1024)}})
                        .to_string(),
                );
            }
            _ => {}
        }
        self.answer(
            m["method"].as_str().unwrap_or(""),
            json!({"jsonrpc":"2.0","id":id,"result":{"session":session.id,"family":session.family}})
                .to_string(),
        )
    }
    fn closed(&self, session: &SessionInfo, reason: Ended) {
        self.closed
            .lock()
            .unwrap()
            .push((session.id.clone(), reason));
    }
    fn notify(&self, event: Event) {
        self.events.lock().unwrap().push(event);
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Send one raw HTTP/1.1 request on a fresh connection. `None` means the server closed
/// the connection without a response.
pub async fn raw(addr: SocketAddr, request: &[u8]) -> Option<Reply> {
    let mut s = TcpStream::connect(addr).await.ok()?;
    s.write_all(request).await.ok()?;
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut buf))
        .await
        .ok()?
        .ok()?;
    parse(&buf)
}

pub fn parse(buf: &[u8]) -> Option<Reply> {
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&buf[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let mut body = buf[end + 4..].to_vec();
    if headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked"))
    {
        body = dechunk(&body);
    }
    Some(Reply {
        status,
        headers,
        body,
    })
}
fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(p) = b.windows(2).position(|w| w == b"\r\n") {
        let n = usize::from_str_radix(std::str::from_utf8(&b[..p]).unwrap_or("0").trim(), 16)
            .unwrap_or(0);
        if n == 0 {
            break;
        }
        out.extend_from_slice(&b[p + 2..p + 2 + n]);
        b = &b[p + 2 + n + 2..];
    }
    out
}

pub struct Http {
    pub addr: SocketAddr,
}
impl Http {
    pub fn host(&self) -> String {
        format!("127.0.0.1:{}", self.addr.port())
    }
    pub async fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Reply {
        let mut r = format!("{method} {path} HTTP/1.1\r\n");
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
            r.push_str(&format!("Host: {}\r\n", self.host()));
        }
        for (k, v) in headers {
            r.push_str(&format!("{k}: {v}\r\n"));
        }
        if !body.is_empty() || method == "POST" {
            r.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        r.push_str("Connection: close\r\n\r\n");
        let mut bytes = r.into_bytes();
        bytes.extend_from_slice(body);
        raw(self.addr, &bytes).await.expect("a response")
    }
    pub async fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &[], b"").await
    }
    pub async fn form(&self, path: &str, body: &str) -> Reply {
        self.send(
            "POST",
            path,
            &[("Content-Type", "application/x-www-form-urlencoded")],
            body.as_bytes(),
        )
        .await
    }
    pub async fn rpc(&self, token: &str, session: Option<&str>, message: Value) -> Reply {
        let auth = format!("Bearer {token}");
        let mut h = vec![
            ("Authorization", auth.as_str()),
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
        ];
        if let Some(s) = session {
            h.push(("Mcp-Session-Id", s));
        }
        self.send("POST", "/mcp", &h, message.to_string().as_bytes())
            .await
    }
}

pub fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

pub const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWXOEjXk";
pub const CHALLENGE: &str = "ixTXRNjcs2t268cvWnWX5VszIOQVHn11amyq8l3uFfA";
pub const REDIRECT: &str = "http://127.0.0.1:45555/callback/x";

pub struct Fixture {
    pub endpoint: Endpoint,
    pub broker: Arc<TestBroker>,
    pub store: Arc<MemoryStore>,
    pub clock: Arc<ManualClock>,
    pub http: Http,
}

pub async fn fixture_with(limits: Limits, store: Arc<MemoryStore>, port: u16) -> Fixture {
    let broker = Arc::new(TestBroker::default());
    let clock = ManualClock::new();
    let endpoint = start(
        Options {
            port,
            limits,
            clock: clock.clone(),
        },
        broker.clone(),
        store.clone(),
    )
    .await
    .expect("endpoint starts");
    let http = Http {
        addr: endpoint.address(),
    };
    Fixture {
        endpoint,
        broker,
        store,
        clock,
        http,
    }
}
pub async fn fixture() -> Fixture {
    fixture_with(Limits::default(), Arc::new(MemoryStore::default()), 0).await
}

#[derive(Clone)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    pub client: String,
    pub body: String,
}

impl Fixture {
    pub fn resource(&self) -> String {
        self.endpoint.resource().to_owned()
    }
    pub async fn register(&self) -> String {
        let r = self
            .http
            .send(
                "POST",
                "/register",
                &[("Content-Type", "application/json")],
                json!({"client_name":"Codex","redirect_uris":[REDIRECT],
                       "token_endpoint_auth_method":"none",
                       "grant_types":["authorization_code","refresh_token"],
                       "response_types":["code"],"application_type":"native"})
                .to_string()
                .as_bytes(),
            )
            .await;
        assert_eq!(r.status, 201, "{}", r.text());
        r.json()["client_id"].as_str().unwrap().to_owned()
    }
    pub fn authorize_path(&self, client: &str, extra: &str) -> String {
        format!(
            "/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={CHALLENGE}&code_challenge_method=S256&state=st-1&scope=mcp&resource={}{extra}",
            enc(client),
            enc(REDIRECT),
            enc(&self.resource())
        )
    }
    /// Open the browser page, returning the login id from the page and the code shown.
    pub async fn browser(&self, client: &str) -> (String, String, Reply) {
        let r = self.http.get(&self.authorize_path(client, "")).await;
        assert_eq!(r.status, 200, "{}", r.text());
        let page = r.text();
        let login = page
            .split("login=")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
            .to_owned();
        let digits: String = page
            .split("letter-spacing")
            .nth(1)
            .unwrap()
            .split('>')
            .nth(1)
            .unwrap()
            .split('<')
            .next()
            .unwrap()
            .chars()
            .filter(char::is_ascii_digit)
            .collect();
        assert_eq!(digits.len(), 6);
        (login, digits, r)
    }
    pub async fn code_for(&self, client: &str, trust: Trust) -> String {
        let (login, code, _) = self.browser(client).await;
        self.endpoint.approve(&login, &code, trust).unwrap();
        let r = self
            .http
            .get(&format!("/authorize/status?login={login}"))
            .await;
        assert_eq!(r.status, 302);
        let loc = r.header("location").unwrap().to_owned();
        assert!(loc.starts_with(REDIRECT));
        assert!(loc.contains("state=st-1"));
        loc.split("code=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap()
            .to_owned()
    }
    pub async fn exchange(&self, client: &str, code: &str) -> Reply {
        self.http
            .form(
                "/token",
                &format!(
                    "grant_type=authorization_code&code={code}&code_verifier={VERIFIER}&client_id={}&redirect_uri={}&resource={}",
                    enc(client),
                    enc(REDIRECT),
                    enc(&self.resource())
                ),
            )
            .await
    }
    pub async fn login(&self, trust: Trust) -> Tokens {
        let client = self.register().await;
        let code = self.code_for(&client, trust).await;
        let r = self.exchange(&client, &code).await;
        assert_eq!(r.status, 200, "{}", r.text());
        let v = r.json();
        Tokens {
            access: v["access_token"].as_str().unwrap().into(),
            refresh: v["refresh_token"].as_str().unwrap().into(),
            client,
            body: r.text(),
        }
    }
    pub async fn refresh(&self, client: &str, refresh: &str) -> Reply {
        self.http
            .form(
                "/token",
                &format!(
                    "grant_type=refresh_token&refresh_token={}&client_id={}&resource={}&scope=mcp",
                    enc(refresh),
                    enc(client),
                    enc(&self.resource())
                ),
            )
            .await
    }
    pub async fn initialize(&self, token: &str) -> Reply {
        self.http
            .rpc(
                token,
                None,
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                    "protocolVersion":"2025-06-18","capabilities":{},
                    "clientInfo":{"name":"t","version":"1"}}}),
            )
            .await
    }
    pub async fn session(&self, token: &str) -> String {
        let r = self.initialize(token).await;
        assert_eq!(r.status, 200, "{}", r.text());
        r.header("mcp-session-id").unwrap().to_owned()
    }
    pub async fn call(&self, token: &str, session: &str, method: &str) -> Reply {
        self.http
            .rpc(
                token,
                Some(session),
                json!({"jsonrpc":"2.0","id":7,"method":method,"params":{}}),
            )
            .await
    }
    /// Wait until revoked families are durably removed and gone from the list.
    pub async fn until_no_families(&self) {
        for _ in 0..300 {
            if self.endpoint.families().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{} families remain", self.endpoint.families().len());
    }
    /// Let the endpoint's one-second sweep run.
    pub async fn sweep(&self) {
        tokio::time::sleep(Duration::from_millis(1300)).await;
    }
}

/// The SHA-256 hex digest the endpoint stores for a token.
pub fn text_digest(secret: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, secret.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
