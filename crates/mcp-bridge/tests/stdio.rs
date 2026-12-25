use datastratum_mcp_bridge::*;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Notify,
    time::timeout,
};

const GRANT: &str = "117faab7-76d0-40ad-8db5-92f86887a22b";
const RESULT: &str = "2a4f3b8e-1c9d-4e6f-8a7b-5c3d2e1f0a9b";
const PENDING: &str = "3b5e4c9f-2d0e-4f70-9b8c-6d4e3f2a1b0c";

/// A released SQL result far larger than one nonblocking socket write.
fn large_sql_result() -> String {
    let cell = "x".repeat(1000);
    let rows: Vec<Value> = (0..250)
        .map(|i| {
            json!([
                {"kind":"text","value":format!("{i}{cell}")},
                {"kind":"int64","value":"9007199254740993"},
                {"kind":"decimal","value":"12345678901234567890.123456789012345678"}
            ])
        })
        .collect();
    json!({"result":RESULT,"status":"released","rows":rows}).to_string()
}

fn reviewed_json() -> String {
    // The complete UTF-8 payload fits the budget even when quoting it again would exceed it.
    let mut data = r#"{"schema":"é","name":""#.to_owned();
    let available = 4096 - data.len() - 2;
    data.push_str(&r#"\""#.repeat(available / 2));
    if !available.is_multiple_of(2) {
        data.push('x');
    }
    data.push_str(r#""}"#);
    data
}
fn comparison_id() -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, reviewed_json().as_bytes()).as_ref())
}

struct Fixture {
    peers: Mutex<Vec<Peer>>,
    comparison_session: Mutex<Option<String>>,
    close_count: AtomicUsize,
    row_used: AtomicBool,
    row_receipts: AtomicUsize,
    query_phase: AtomicUsize,
    receipt_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    flushing: Notify,
    allow: AtomicBool,
    held: AtomicBool,
    pending: Notify,
    release: Notify,
    sql_receipts: Mutex<Vec<String>>,
    sql_discovery_calls: Mutex<Vec<(Option<String>, Option<u16>)>>,
    assistant_calls: Mutex<Vec<Value>>,
    // On-demand pairing: sessions start unpaired unless their key is trusted.
    unpaired: AtomicBool,
    trusted: Mutex<Option<String>>,
    requests: Mutex<Vec<String>>,
    request_limit: AtomicUsize,
    notices: Mutex<HashMap<String, VecDeque<Notice>>>,
    signal: tokio::sync::watch::Sender<()>,
}
impl Fixture {
    fn pairing() -> Self {
        let fixture = Self::default();
        fixture.unpaired.store(true, Ordering::SeqCst);
        fixture
    }
    fn notify(&self, session: &str, notice: Notice) {
        self.notices
            .lock()
            .unwrap()
            .entry(session.into())
            .or_default()
            .push_back(notice);
        self.signal.send_replace(());
    }
    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
    fn session(&self, index: usize) -> String {
        self.peers.lock().unwrap()[index].session.clone()
    }
}
impl Default for Fixture {
    fn default() -> Self {
        Self {
            peers: Mutex::default(),
            comparison_session: Mutex::default(),
            close_count: AtomicUsize::new(0),
            row_used: AtomicBool::default(),
            row_receipts: AtomicUsize::default(),
            query_phase: AtomicUsize::default(),
            receipt_gate: Mutex::default(),
            flushing: Notify::new(),
            allow: AtomicBool::new(true),
            held: AtomicBool::new(false),
            pending: Notify::new(),
            release: Notify::new(),
            sql_receipts: Mutex::default(),
            sql_discovery_calls: Mutex::default(),
            assistant_calls: Mutex::default(),
            unpaired: AtomicBool::new(false),
            trusted: Mutex::default(),
            requests: Mutex::default(),
            request_limit: AtomicUsize::new(16),
            notices: Mutex::default(),
            signal: tokio::sync::watch::Sender::new(()),
        }
    }
}
#[async_trait::async_trait]
impl Broker for Fixture {
    fn opened(&self, peer: &Peer) -> Result<Pairing, Denial> {
        self.peers.lock().unwrap().push(peer.clone());
        let trusted = peer.client_key.is_some() && *self.trusted.lock().unwrap() == peer.client_key;
        if self.unpaired.load(Ordering::SeqCst) && !trusted {
            Ok(Pairing::Unpaired)
        } else {
            Ok(Pairing::Resumed)
        }
    }
    fn request_pairing(&self, session: &str) -> Result<(), Denial> {
        let mut requests = self.requests.lock().unwrap();
        if requests.iter().any(|s| s == session) {
            return Ok(());
        }
        if requests.len() >= self.request_limit.load(Ordering::SeqCst) {
            return Err(Denial::new("pairing_limit"));
        }
        requests.push(session.into());
        Ok(())
    }
    fn pairing_signal(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        Some(self.signal.subscribe())
    }
    fn pairing_notice(&self, session: &str) -> Option<Notice> {
        self.notices.lock().unwrap().get_mut(session)?.pop_front()
    }
    fn check_session(&self, _: &str) -> Result<(), Denial> {
        if self.allow.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(Denial::new("permission_denied"))
        }
    }
    fn closed(&self, _: &str) {
        self.close_count.fetch_add(1, Ordering::SeqCst);
    }
    async fn catalog(
        &self,
        session: &str,
        tool: CatalogTool,
        send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> Result<(), Denial> {
        self.check_session(session)?;
        let body = match tool {
            CatalogTool::Connections => r#"{"connections":[]}"#.to_owned(),
            CatalogTool::Capabilities { connection }
            | CatalogTool::Objects { connection }
            | CatalogTool::Relationships { connection }
                if connection == GRANT =>
            {
                r#"{"route":"legacy_catalog"}"#.to_owned()
            }
            _ => return Err(Denial::new("permission_denied")),
        };
        send(&body)
            .then_some(())
            .ok_or(Denial::new("delivery_failed"))
    }
    async fn assistant(
        &self,
        session: &str,
        tool: AssistantTool,
        send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> Result<(), Denial> {
        self.check_session(session)?;
        if tool
            .connection()
            .is_some_and(|connection| connection != GRANT)
        {
            return Err(Denial::new("permission_denied"));
        }
        let name = tool.name();
        self.assistant_calls
            .lock()
            .unwrap()
            .push(serde_json::to_value(&tool).unwrap());
        let body = match tool {
            AssistantTool::GetSessionContext { after, limit } => {
                if after.as_deref().is_some_and(|id| id != GRANT) {
                    return Err(Denial::new("scope_changed"));
                }
                let mut body = json!({
                    "connections":[{
                        "connection":if after.is_some() { RESULT } else { GRANT },
                        "operations":["list_objects","propose_index"],
                        "catalogScope":{"policy":"selectedObjects","namespaces":["sample"]},"sqlGrant":null
                    }],
                    "sqlGrants":[{"grant":RESULT,"database":"reporting"}],
                    "legacyDiscovery":["list_row_read_grants","list_query_grants","list_comparison_grants","list_change_grants"],
                    "legacyOperations":["describe_object","execute_read_query","explain_query","compare_schemas","propose_data_changes"]
                });
                if after.is_none() && limit == Some(1) {
                    body["nextAfter"] = json!(GRANT);
                    body["truncated"] = json!(true);
                }
                body.to_string()
            }
            AssistantTool::ListDatabases { connection, after, limit } => {
                if after.as_deref().is_some_and(|id| id != GRANT) {
                    return Err(Denial::new("scope_changed"));
                }
                let mut body = json!({
                    "operation":name,
                    "databases":[{"connection":if after.is_some() { RESULT } else { GRANT }}]
                });
                if connection.is_none() && after.is_none() && limit == Some(1) {
                    body["nextAfter"] = json!(GRANT);
                    body["truncated"] = json!(true);
                }
                body.to_string()
            }
            AssistantTool::SearchSchema { query, .. } if query == "oversized" => {
                json!({"items":["A".repeat(MAX_ASSISTANT_RESPONSE)]}).to_string()
            }
            AssistantTool::SearchSchema { query, .. } if query == "stale" => {
                return Err(Denial::new("scope_changed"));
            }
            AssistantTool::SearchSchema { query, .. } if query == "paused" => {
                return Err(Denial::new("client_paused"));
            }
            AssistantTool::SearchSchema { query, .. } if query == "different-window" => {
                return Err(Denial::new("approval_wrong_window"));
            }
            AssistantTool::SearchSchema { query, .. } if query == "large-page" => {
                return Err(Denial::new("result_too_large"));
            }
            AssistantTool::SearchSchema { query, .. } if query == "unsupported" => {
                return Err(Denial::new("operation_unsupported"));
            }
            AssistantTool::ListObjects { .. } => {
                r#"{"items":[{"namespace":"sample","name":"order.é","kind":"table","estimatedRows":"18446744073709551615"}],"nextAfter":"next-fixture"}"#.into()
            }
            AssistantTool::ProposeIndex { .. }
            | AssistantTool::ProposeMigration(_)
            | AssistantTool::ProposeDataChanges(_)
            | AssistantTool::OpenInEditor(_)
            | AssistantTool::OpenTable(_)
            | AssistantTool::OpenDiagram { .. } => {
                json!({"request":PENDING,"status":"pending","operation":name}).to_string()
            }
            _ => json!({"operation":name}).to_string(),
        };
        send(&body)
            .then_some(())
            .ok_or(Denial::new("delivery_failed"))
    }
    async fn describe(&self, _: &str, request: Describe) -> Result<Pending, Denial> {
        if request.object != "\"odd.schema\".records"
            || request.columns != ["id"]
            || !self.allow.load(Ordering::SeqCst)
        {
            return Err(Denial::new("permission_denied"));
        }
        Ok(Pending {
            ticket: "fixture".into(),
            columns: vec![Column {
                name: "id".into(),
                native_type: "bigint".into(),
                nullable: false,
            }],
        })
    }
    async fn comparison(
        &self,
        session: &str,
        request: ComparisonTool,
        send: &mut (dyn for<'json> FnMut(&'json str) -> bool + Send),
    ) -> Result<(), Denial> {
        if self.held.load(Ordering::SeqCst) {
            self.pending.notify_one();
            self.release.notified().await;
        }
        self.check_session(session)?;
        let mut observed = self.comparison_session.lock().unwrap();
        let result = match request {
            ComparisonTool::Discover => json!({"grants":[{"grant":GRANT,"operations":["compare_schemas","propose_migration"]}]}).to_string(),
            ComparisonTool::Compare{grant} if grant == GRANT => {
                if send(&reviewed_json()) {
                    *observed = Some(session.into());
                    return Ok(());
                }
                return Err(Denial::new("delivery_failed"));
            }
            ComparisonTool::Propose{grant, comparison} if grant == GRANT && observed.as_deref() == Some(session) && comparison == comparison_id() => json!({"opened":true}).to_string(),
            _=>return Err(Denial::new("permission_denied")),
        };
        if send(&result) {
            Ok(())
        } else {
            Err(Denial::new("delivery_failed"))
        }
    }
    async fn change(
        &self,
        session: &str,
        request: ChangeTool,
        send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> Result<(), Denial> {
        self.check_session(session)?;
        let reply = match request {
            ChangeTool::Discover => {
                json!({"grants":[{"grant":GRANT,"type":"text","operations":["propose_data_changes"]}]})
            }
            ChangeTool::Propose { grant, replacement }
                if grant == GRANT && replacement.value.is_empty() =>
            {
                json!({"proposal":GRANT,"status":"proposed"})
            }
            ChangeTool::Request { proposal } if proposal == GRANT => {
                json!({"approval":GRANT,"status":"pending"})
            }
            ChangeTool::Approval { approval } if approval == GRANT => {
                json!({"job":GRANT,"status":"approved"})
            }
            ChangeTool::Job { job } if job == GRANT => json!({"status":"commit_unknown"}),
            _ => return Err(Denial::new("permission_denied")),
        };
        if send(&reply.to_string()) {
            Ok(())
        } else {
            Err(Denial::new("delivery_failed"))
        }
    }
    async fn row(
        &self,
        session: &str,
        request: RowTool,
        send: &mut (dyn for<'json> FnMut(&'json str) -> bool + Send),
    ) -> Result<(), Denial> {
        self.check_session(session)?;
        let json = match request {
            RowTool::Discover if self.row_used.load(Ordering::SeqCst) => r#"{"grants":[]}"#.into(),
            RowTool::Discover => {
                json!({"grants":[{"grant":GRANT,"operations":["execute_read_query"]}]}).to_string()
            }
            RowTool::Read { grant }
                if grant == GRANT && !self.row_used.swap(true, Ordering::SeqCst) =>
            {
                if self.held.load(Ordering::SeqCst) {
                    self.pending.notify_one();
                    self.release.notified().await;
                }
                reviewed_json()
            }
            _ => return Err(Denial::new("permission_denied")),
        };
        if send(&json) {
            Ok(())
        } else {
            Err(Denial::new("delivery_failed"))
        }
    }
    async fn sql(&self, session: &str, request: SqlTool) -> Result<String, Denial> {
        self.check_session(session)?;
        Ok(match request {
            SqlTool::Discover => json!({"grants":[{"grant":GRANT,"engine":"postgresql"}]}).to_string(),
            SqlTool::DiscoverPage { after, limit } => {
                self.sql_discovery_calls.lock().unwrap().push((after.clone(), limit));
                if after.as_deref().is_some_and(|id| id != GRANT) {
                    return Err(Denial::new("scope_changed"));
                }
                let mut body = json!({
                    "grants":[{"grant":if after.is_some() { RESULT } else { GRANT },"engine":"postgresql"}]
                });
                if after.is_none() && limit == Some(1) {
                    body["nextAfter"] = json!(GRANT);
                    body["truncated"] = json!(true);
                }
                body.to_string()
            }
            SqlTool::Execute { grant, sql } if grant == GRANT && sql == "SELECT large" => {
                large_sql_result()
            }
            SqlTool::Execute { grant, sql } if grant == GRANT && sql == "SELECT reviewed" => {
                json!({"result":PENDING,"status":"pending_review"}).to_string()
            }
            SqlTool::Explain { grant, sql } if grant == GRANT && sql.starts_with("INSERT") => {
                json!({"result":RESULT,"status":"failed","error":{"code":"native_refusal","sqlstate":"25006"}}).to_string()
            }
            SqlTool::Result { result } if result == PENDING => {
                json!({"result":PENDING,"status":"released","rows":[]}).to_string()
            }
            _ => return Err(Denial::new("permission_denied")),
        })
    }
    fn sql_flushed(&self, _: &str, result: &str) -> Result<(), Denial> {
        self.sql_receipts.lock().unwrap().push(result.into());
        Ok(())
    }
    fn row_flushed(&self, _: &str, grant: &str) -> Result<(), Denial> {
        assert_eq!(grant, GRANT);
        self.row_receipts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn query(
        &self,
        session: &str,
        request: QueryTool,
        send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> Result<(), Denial> {
        self.check_session(session)?;
        let contents = match request {
            QueryTool::Discover => r#"{"grants":[]}"#.to_owned(),
            QueryTool::Estimate { grant }
                if grant == GRANT
                    && self
                        .query_phase
                        .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok() =>
            {
                if self.held.load(Ordering::SeqCst) {
                    self.pending.notify_one();
                    self.release.notified().await;
                }
                reviewed_json()
            }
            QueryTool::Open { grant }
                if grant == GRANT
                    && self
                        .query_phase
                        .compare_exchange(2, 3, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok() =>
            {
                r#"{"opened":true}"#.to_owned()
            }
            _ => return Err(Denial::new("permission_denied")),
        };
        if send(&contents) {
            Ok(())
        } else {
            Err(Denial::new("delivery_failed"))
        }
    }
    fn query_flushed(&self, _: &str, grant: &str, editor: bool) -> Result<(), Denial> {
        assert_eq!(grant, GRANT);
        let gate = self.receipt_gate.lock().unwrap().take();
        if let Some(wait) = gate {
            self.flushing.notify_one();
            tokio::task::block_in_place(|| wait.recv_timeout(Duration::from_secs(4)))
                .expect("receipt released by test");
        }
        let expected = if editor { 3 } else { 1 };
        self.query_phase
            .compare_exchange(expected, expected + 1, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| ())
            .map_err(|_| Denial::new("permission_denied"))
    }
    async fn deliver(
        &self,
        _: &str,
        p: Pending,
        send: &mut (dyn for<'col> FnMut(&'col [Column]) -> bool + Send),
    ) -> Result<(), Denial> {
        if self.held.load(Ordering::SeqCst) {
            self.pending.notify_one();
            self.release.notified().await;
        }
        if !self.allow.load(Ordering::SeqCst) || !send(&p.columns) {
            return Err(Denial::new("permission_denied"));
        }
        Ok(())
    }
}
fn state_path() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("ds-stdio-{}-{id}-{serial}", std::process::id()))
}
struct Stdio {
    proc: Child,
    input: Option<ChildStdin>,
    lines: Lines<BufReader<ChildStdout>>,
}
impl Stdio {
    fn open(path: &std::path::Path) -> Self {
        Self::open_with(path, &std::env::temp_dir().join("ds-stdio-no-windows"))
    }
    /// Pairing helpers record their process id in `windows` instead of drawing.
    fn open_with(path: &std::path::Path, windows: &std::path::Path) -> Self {
        let mut proc = Command::new(env!("CARGO_BIN_EXE_datastratum-mcp"))
            .env("DATASTRATUM_MCP_TEST_WINDOW_DIR", windows)
            .args(["serve", "--transport", "stdio", "--state-dir"])
            .arg(path)
            .stdin(StdioPipe::piped())
            .stdout(StdioPipe::piped())
            .stderr(StdioPipe::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = proc.stdin.take();
        let lines = BufReader::new(proc.stdout.take().unwrap()).lines();
        Self { proc, input, lines }
    }
    async fn send(&mut self, value: Value) {
        let mut bytes = serde_json::to_vec(&value).unwrap();
        bytes.push(b'\n');
        self.input
            .as_mut()
            .unwrap()
            .write_all(&bytes)
            .await
            .unwrap();
    }
    async fn rpc(&mut self, method: &str, params: Value, id: u32) {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":params,"id":id}))
            .await;
    }
    async fn read(&mut self) -> Value {
        let line = timeout(Duration::from_secs(5), self.lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("protocol response");
        serde_json::from_str(&line).unwrap()
    }
    async fn initialize(&mut self, caps: Value) -> Value {
        self.rpc("initialize",json!({"protocolVersion":"2025-11-25","clientInfo":{"name":"Fixture","version":"1"},"capabilities":caps}),1).await;
        self.read().await
    }
    async fn initialized(&mut self) {
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
    }
    async fn tool(&mut self, name: &str, arguments: Value) -> Value {
        self.rpc("tools/call", json!({"name":name,"arguments":arguments}), 11)
            .await;
        self.read().await["result"].clone()
    }
    async fn close(mut self) {
        drop(self.input.take());
        timeout(Duration::from_secs(5), self.proc.wait())
            .await
            .unwrap()
            .unwrap();
        let mut stderr = Vec::new();
        self.proc
            .stderr
            .take()
            .unwrap()
            .read_to_end(&mut stderr)
            .await
            .unwrap();
        assert!(stderr.is_empty());
    }
    async fn describe(&mut self, id: u32) {
        self.rpc("tools/call",json!({"name":"describe_object","arguments":{"object":"\"odd.schema\".records","columns":["id"]}}),id).await;
    }
}
use std::process::Stdio as StdioPipe;
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_process_scoped_reads_new_keys_and_withheld_revoked_result() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut client = Stdio::open(&path);
    assert!(client.initialize(json!({})).await["result"].is_object());
    client.initialized().await;
    client.rpc("tools/list", json!({}), 2).await;
    let tools = client.read().await;
    let tools = tools["result"]["tools"].as_array().unwrap();
    for name in [
        "describe_object",
        "list_comparison_grants",
        "compare_schemas",
        "propose_migration",
        "list_row_read_grants",
        "execute_read_query",
        "list_query_grants",
        "explain_query",
        "list_sql_grants",
        "get_query_result",
        "open_in_editor",
        "list_change_grants",
        "propose_data_changes",
        "request_execution",
        "get_approval_status",
        "get_job_status",
        "list_connections",
        "get_connection_capabilities",
        "list_objects",
        "get_relationships",
    ] {
        assert!(tools.iter().any(|t| t["name"] == name));
    }
    let catalog = client.tool("list_connections", json!({})).await;
    assert_eq!(catalog["content"][0]["text"], "{\"connections\":[]}");
    assert_eq!(
        client
            .tool("list_connections", json!({"scope":"other"}))
            .await["isError"],
        true
    );

    client.describe(3).await;
    let result = client.read().await;
    assert_eq!(
        serde_json::from_str::<Value>(result["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()["columns"][0]["native_type"],
        "bigint"
    );
    client
        .rpc("tools/call", json!({"name":"rows","arguments":{}}), 4)
        .await;
    assert_eq!(client.read().await["result"]["isError"], true);
    broker.held.store(true, Ordering::SeqCst);
    client.describe(5).await;
    timeout(Duration::from_secs(5), broker.pending.notified())
        .await
        .unwrap();
    broker.allow.store(false, Ordering::SeqCst);
    broker.release.notify_one();
    let result = client.read().await;
    assert_eq!(result["result"]["content"][0]["text"], "permission_denied");
    client.close().await;
    let mut next = Stdio::open(&path);
    assert!(next.initialize(json!({})).await["result"].is_object());
    next.initialized().await;
    next.tool("list_connections", json!({})).await;
    next.close().await;
    let peers = broker.peers.lock().unwrap();
    assert_eq!(peers.len(), 2);
    assert_ne!(peers[0].bridge_key, peers[1].bridge_key);
    assert_ne!(peers[0].session, peers[1].session);
    assert_eq!(peers[0].label, peers[1].label);
    server.abort();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scoped_comparison_preserves_reviewed_bytes_and_requires_delivery_before_handoff() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut client = Stdio::open(&path);
    assert!(client.initialize(json!({})).await["result"].is_object());
    client.initialized().await;
    let payload = reviewed_json();
    assert_eq!(payload.len(), 4096);
    let args = json!({"grant":GRANT,"comparison":comparison_id()});
    assert_eq!(
        client.tool("propose_migration", args.clone()).await["isError"],
        true
    );
    assert_eq!(
        client
            .tool("list_comparison_grants", json!({"profile":"other"}))
            .await["isError"],
        true
    );
    let discovery = client.tool("list_comparison_grants", json!({})).await;
    let found: Value =
        serde_json::from_str(discovery["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(found["grants"][0]["grant"], GRANT);
    for invalid in [
        json!({"grant":"not-a-grant"}),
        json!({"grant":GRANT,"reference":"changed"}),
    ] {
        assert_eq!(
            client.tool("compare_schemas", invalid).await["isError"],
            true
        );
    }
    let compared = client.tool("compare_schemas", json!({"grant":GRANT})).await;
    assert_eq!(compared["content"][0]["text"], payload);
    assert_eq!(
        compared["_meta"]["io.datastratum/comparison"],
        comparison_id()
    );
    assert_eq!(
        client
            .tool(
                "propose_migration",
                json!({"grant":GRANT,"comparison":"0".repeat(64)})
            )
            .await["isError"],
        true
    );
    assert_eq!(
        client.tool("propose_migration", args).await["content"][0]["text"],
        r#"{"opened":true}"#
    );
    broker.held.store(true, Ordering::SeqCst);
    client
        .rpc(
            "tools/call",
            json!({"name":"compare_schemas","arguments":{"grant":GRANT}}),
            12,
        )
        .await;
    timeout(Duration::from_secs(3), broker.pending.notified())
        .await
        .unwrap();
    broker.allow.store(false, Ordering::SeqCst);
    broker.release.notify_one();
    assert_eq!(
        client.read().await["result"]["content"][0]["text"],
        "permission_denied"
    );
    client.close().await;
    server.abort();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_tool_requires_one_handle_and_confirms_only_flushed_stdout() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut client = Stdio::open(&path);
    assert!(client.initialize(json!({})).await["result"].is_object());
    client.initialized().await;
    let list = client.tool("list_row_read_grants", json!({})).await;
    assert!(list["content"][0]["text"].as_str().unwrap().contains(GRANT));
    for args in [
        json!({"grant":GRANT,"sql":"select 1"}),
        json!({"grant":GRANT,"afterKey":"4"}),
        json!({"grant":"bad"}),
    ] {
        assert_eq!(
            client.tool("execute_read_query", args).await["isError"],
            true
        );
    }
    let page = client
        .tool("execute_read_query", json!({"grant":GRANT}))
        .await;
    assert_eq!(page["content"][0]["text"], reviewed_json());
    assert!(
        page.get("_meta").is_none(),
        "an internal receipt must never reach client output"
    );
    timeout(Duration::from_secs(2), async {
        while broker.row_receipts.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    assert_eq!(
        client
            .tool("execute_read_query", json!({"grant":GRANT}))
            .await["isError"],
        true
    );
    assert_eq!(
        client.tool("list_row_read_grants", json!({})).await["content"][0]["text"],
        r#"{"grants":[]}"#
    );
    client.close().await;
    // A page forwarded over authenticated IPC can still fail at the client's output pipe.
    broker.held.store(true, Ordering::SeqCst);
    broker.row_used.store(false, Ordering::SeqCst);
    let mut broken = Stdio::open(&path);
    assert!(broken.initialize(json!({})).await["result"].is_object());
    broken.initialized().await;
    broken
        .rpc(
            "tools/call",
            json!({"name":"execute_read_query","arguments":{"grant":GRANT}}),
            17,
        )
        .await;
    timeout(Duration::from_secs(3), broker.pending.notified())
        .await
        .unwrap();
    drop(broken.lines);
    broker.release.notify_one();
    // Signal EOF after giving the SDK a chance to attempt the write.
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(broken.input);
    timeout(Duration::from_secs(5), broken.proc.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        broker.row_receipts.load(Ordering::SeqCst),
        1,
        "failed STDIO must leave delivery uncertain"
    );
    server.abort();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn query_plan_and_editor_use_separate_confirmed_one_shot_receipts() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut client = Stdio::open(&path);
    assert!(client.initialize(json!({})).await["result"].is_object());
    client.initialized().await;
    for (name, args) in [
        ("explain_query", json!({"grant":GRANT,"sql":"select 1"})),
        ("explain_query", json!({"grant":GRANT,"analyze":true})),
        ("open_in_editor", json!({"grant":GRANT})),
        ("list_query_grants", json!({"table":"orders"})),
    ] {
        assert_eq!(client.tool(name, args).await["isError"], true);
    }
    let (release, wait) = std::sync::mpsc::channel();
    *broker.receipt_gate.lock().unwrap() = Some(wait);
    let body = client.tool("explain_query", json!({"grant":GRANT})).await;
    assert_eq!(body["content"][0]["text"], reviewed_json());
    assert!(body.get("_meta").is_none());
    timeout(Duration::from_secs(2), broker.flushing.notified())
        .await
        .unwrap();
    // The client has read the complete estimate, but its matching private receipt
    // is still blocked at the desktop. The next legitimate call must wait.
    client
        .rpc(
            "tools/call",
            json!({"name":"open_in_editor","arguments":{"grant":GRANT}}),
            81,
        )
        .await;
    assert!(
        timeout(Duration::from_millis(100), client.lines.next_line())
            .await
            .is_err()
    );
    release.send(()).unwrap();
    let opened = client.read().await;
    assert_eq!(opened["id"], 81);
    assert_eq!(opened["result"]["content"][0]["text"], r#"{"opened":true}"#);
    assert_eq!(
        client.tool("explain_query", json!({"grant":GRANT})).await["isError"],
        true
    );
    assert_eq!(
        client
            .tool("open_in_editor", json!({"grant":GRANT,"editor":"other"}))
            .await["isError"],
        true
    );
    timeout(Duration::from_secs(2), async {
        while broker.query_phase.load(Ordering::SeqCst) != 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        client.tool("open_in_editor", json!({"grant":GRANT})).await["isError"],
        true
    );
    broker.query_phase.store(0, Ordering::SeqCst);
    broker.held.store(true, Ordering::SeqCst);
    client
        .rpc(
            "tools/call",
            json!({"name":"explain_query","arguments":{"grant":GRANT}}),
            84,
        )
        .await;
    timeout(Duration::from_secs(3), broker.pending.notified())
        .await
        .unwrap();
    client
        .rpc(
            "tools/call",
            json!({"name":"open_in_editor","arguments":{"grant":GRANT}}),
            85,
        )
        .await;
    let overlapping = client.read().await;
    assert_eq!(overlapping["id"], 85);
    assert_eq!(
        overlapping["result"]["content"][0]["text"],
        "request_in_progress"
    );
    client
        .send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":84}}))
        .await;
    timeout(Duration::from_secs(3), async {
        while broker.close_count.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(broker.query_phase.load(Ordering::SeqCst), 1);
    client.close().await;
    server.abort();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cooperating_client_proves_independent_key_on_each_new_process() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    let key = Ed25519KeyPair::from_seed_unchecked(&[57; 32]).unwrap();
    let public = hex(key.public_key().as_ref());
    let caps = json!({"experimental":{"io.datastratum/pairing":{"publicKey":public}}});
    wait_for_listener(&endpoint).await;
    let mut old_proof = None;
    for replay in [false, true, false] {
        let mut client = Stdio::open(&path);
        let init = client.initialize(caps.clone()).await;
        let challenge =
            init["result"]["capabilities"]["experimental"]["io.datastratum/pairing"]["challenge"]
                .as_str()
                .unwrap();
        let proof = hex(key.sign(challenge.as_bytes()).as_ref());
        client.initialized().await;
        client
            .rpc(
                "io.datastratum/prove",
                json!({"signature":if replay{old_proof.as_ref().unwrap()}else{&proof}}),
                2,
            )
            .await;
        let result = client.read().await;
        if replay {
            assert_eq!(result["error"]["message"], "unverified_peer");
        } else {
            assert!(result["result"].is_object(), "extension result missing");
        };
        old_proof = Some(proof);
        client.close().await;
    }
    let peers = broker.peers.lock().unwrap();
    assert_eq!(peers.len(), 2);
    assert!(
        peers
            .iter()
            .all(|p| p.client_key.as_deref() == Some(&public))
    );
    assert_ne!(peers[0].bridge_key, peers[1].bridge_key);
    server.abort();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn submitted_sql_crosses_large_frames_and_confirms_released_results() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut client = Stdio::open(&path);
    assert!(client.initialize(json!({})).await["result"].is_object());
    client.initialized().await;
    let list = client.tool("list_sql_grants", json!({})).await;
    assert!(list["content"][0]["text"].as_str().unwrap().contains(GRANT));
    // Malformed SQL requests never reach the desktop or fall back to row reads.
    for (name, args) in [
        ("execute_read_query", json!({"grant":GRANT,"sql":""})),
        (
            "execute_read_query",
            json!({"grant":GRANT,"sql":"x".repeat(16 * 1024 + 1)}),
        ),
        (
            "execute_read_query",
            json!({"grant":GRANT,"sql":"SELECT 1","limit":5}),
        ),
        (
            "execute_read_query",
            json!({"grant":"bad","sql":"SELECT 1"}),
        ),
        ("explain_query", json!({"grant":GRANT,"sql":"SELECT\u{0}"})),
        ("get_query_result", json!({"result":"bad"})),
        ("list_sql_grants", json!({"grant":GRANT})),
        (
            "execute_read_query",
            json!({"grant":GRANT,"sql":"SELECT denied"}),
        ),
    ] {
        assert_eq!(client.tool(name, args).await["isError"], true, "{name}");
    }
    let large = client
        .tool(
            "execute_read_query",
            json!({"grant":GRANT,"sql":"SELECT large"}),
        )
        .await;
    assert_eq!(large["content"][0]["text"], large_sql_result());
    assert!(large_sql_result().len() > 200 * 1024);
    assert!(large.get("_meta").is_none());
    let pending = client
        .tool(
            "execute_read_query",
            json!({"grant":GRANT,"sql":"SELECT reviewed"}),
        )
        .await;
    assert_eq!(
        pending["content"][0]["text"],
        json!({"result":PENDING,"status":"pending_review"}).to_string()
    );
    let failed = client
        .tool(
            "explain_query",
            json!({"grant":GRANT,"sql":"INSERT INTO t VALUES (1)"}),
        )
        .await;
    assert!(
        failed["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("25006")
    );
    let released = client
        .tool("get_query_result", json!({"result":PENDING}))
        .await;
    assert!(
        released["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("released")
    );
    timeout(Duration::from_secs(2), async {
        while broker.sql_receipts.lock().unwrap().len() < 2 {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    // Only released deliveries carry a receipt; pending and failed answers do not.
    assert_eq!(*broker.sql_receipts.lock().unwrap(), [RESULT, PENDING]);
    // A desktop that stops mid-session answers every later call with this code.
    server.abort();
    let _ = server.await;
    let after = client
        .tool(
            "execute_read_query",
            json!({"grant":GRANT,"sql":"SELECT large"}),
        )
        .await;
    assert_eq!(after["content"][0]["text"], "application_not_running");
    client.close().await;
}

#[tokio::test]
async fn credential_requests_have_no_tool_and_are_refused() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut client = Stdio::open(&path);
    assert!(client.initialize(json!({})).await["result"].is_object());
    client.initialized().await;
    client.rpc("tools/list", json!({}), 2).await;
    let listed = client.read().await["result"]["tools"]
        .to_string()
        .to_lowercase();
    for word in [
        "password",
        "credential",
        "secret",
        "token",
        "private_key",
        "keychain",
    ] {
        assert!(!listed.contains(word), "tool list mentions {word}");
    }
    // No tool returns or accepts connection secrets.
    for (name, args) in [
        ("get_connection_credentials", json!({"connection":"any"})),
        ("reveal_password", json!({})),
        ("list_connections", json!({"includeSecrets":true})),
        (
            "get_connection_capabilities",
            json!({"connection":"any","password":"guess"}),
        ),
        (
            "execute_read_query",
            json!({"grant":GRANT,"sql":"SELECT 1","password":"guess"}),
        ),
    ] {
        client
            .rpc("tools/call", json!({"name":name,"arguments":args}), 12)
            .await;
        let reply = client.read().await;
        assert!(
            reply["error"].is_object() || reply["result"]["isError"] == true,
            "{name}: {reply}"
        );
        assert!(!reply.to_string().contains("guess"), "{name} echoed input");
    }
    client.close().await;
    server.abort();
}

#[tokio::test]
async fn absent_desktop_still_initializes_and_reports_how_to_continue() {
    let windows = window_dir();
    let mut c = Stdio::open_with(&state_path(), &windows);
    assert!(c.initialize(json!({})).await["result"].is_object());
    c.initialized().await;
    c.rpc("tools/list", json!({}), 2).await;
    assert!(c.read().await["result"]["tools"].is_array());
    c.rpc("ping", json!({}), 3).await;
    assert!(c.read().await["result"].is_object());
    let context = c.tool("get_session_context", json!({})).await;
    assert_eq!(context["isError"], false);
    let status = &context["structuredContent"];
    assert_eq!(status["status"], "authorization_required");
    assert_eq!(status["authorization"], "unavailable");
    assert_eq!(status["desktopReachable"], false);
    assert!(
        status["nextStep"]
            .as_str()
            .unwrap()
            .contains("open DataStratum")
    );
    let request = c.tool("request_access", json!({})).await;
    assert_eq!(request["isError"], true);
    assert_eq!(request["structuredContent"]["authorization"], "unavailable");
    let protected = c.tool("list_connections", json!({})).await;
    assert_eq!(
        protected["structuredContent"]["code"],
        "authorization_required"
    );
    // A signing client still starts; it continues as an unpaired client.
    let mut signer = Stdio::open_with(&state_path(), &windows);
    let caps = json!({"experimental":{"io.datastratum/pairing":{"publicKey":"11".repeat(32)}}});
    let init = signer.initialize(caps).await;
    assert!(init["result"]["capabilities"]["experimental"].is_null());
    signer.close().await;
    c.close().await;
    assert!(open_windows(&windows).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_held_tool_call_retires_the_ipc_session() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    broker.held.store(true, Ordering::SeqCst);
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut client = Stdio::open(&path);
    assert!(client.initialize(json!({})).await["result"].is_object());
    client.initialized().await;
    client.describe(23).await;
    timeout(Duration::from_secs(5), broker.pending.notified())
        .await
        .unwrap();
    client
        .send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":23}}))
        .await;
    timeout(Duration::from_secs(5), async {
        while broker.close_count.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    client.close().await;
    server.abort();
}

async fn wait_for_listener(endpoint: &Endpoint) {
    timeout(Duration::from_secs(2), async {
        loop {
            if Challenge::begin(endpoint, "readiness".into(), None)
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("local IPC listener must be available");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_retired_connections_release_all_peer_slots() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut peers = Vec::new();
    for _ in 0..32 {
        let challenge = Challenge::begin(&endpoint, "Fixture".into(), None)
            .await
            .unwrap();
        peers.push(challenge.prove(None).await.unwrap().0);
    }
    assert!(
        Challenge::begin(&endpoint, "At capacity".into(), None)
            .await
            .is_err()
    );
    broker.allow.store(false, Ordering::SeqCst);
    timeout(Duration::from_secs(6), async {
        while broker.close_count.load(Ordering::SeqCst) < 32 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("retired idle peers must release listener permits without sending a request");
    for mut client in peers {
        assert!(matches!(client.call(None).await,Ok(Err(reason)) if reason == "permission_denied"));
    }
    broker.allow.store(true, Ordering::SeqCst);
    let mut fresh = Stdio::open(&path);
    assert!(fresh.initialize(json!({})).await["result"].is_object());
    fresh.initialized().await;
    fresh.close().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proposal_tools_only_forward_typed_values_and_opaque_receipts() {
    let path = state_path();
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), Arc::new(Fixture::default())));
    wait_for_listener(&endpoint).await;
    let mut client = Stdio::open(&path);
    assert!(client.initialize(json!({})).await["result"].is_object());
    client.initialized().await;
    for (name, args) in [
        (
            "propose_data_changes",
            json!({"grant":GRANT,"replacement":{"type":"text","value":""},"sql":"extra"}),
        ),
        (
            "propose_data_changes",
            json!({"grant":GRANT,"replacement":{"type":"text","value":"é".repeat(129)}}),
        ),
        (
            "propose_data_changes",
            json!({"grant":GRANT,"replacement":{"type":"text","value":"a\u{0}"}}),
        ),
        (
            "propose_data_changes",
            json!({"grant":GRANT,"replacement":{"type":"text","value":"","expected":"x"}}),
        ),
        (
            "request_execution",
            json!({"proposal":GRANT,"approve":true}),
        ),
        ("get_approval_status", json!({"approval":GRANT,"job":GRANT})),
        ("get_job_status", json!({"job":"wrong"})),
        ("approve", json!({"approval":GRANT})),
    ] {
        assert_eq!(client.tool(name, args).await["isError"], true)
    }
    for (name, args, reply) in [
        (
            "list_change_grants",
            json!({}),
            json!({"grants":[{"grant":GRANT,"type":"text","operations":["propose_data_changes"]}]}),
        ),
        (
            "propose_data_changes",
            json!({"grant":GRANT,"replacement":{"type":"text","value":""}}),
            json!({"proposal":GRANT,"status":"proposed"}),
        ),
        (
            "request_execution",
            json!({"proposal":GRANT}),
            json!({"approval":GRANT,"status":"pending"}),
        ),
        (
            "get_approval_status",
            json!({"approval":GRANT}),
            json!({"job":GRANT,"status":"approved"}),
        ),
        (
            "get_job_status",
            json!({"job":GRANT}),
            json!({"status":"commit_unknown"}),
        ),
    ] {
        let contents = client.tool(name, args).await;
        assert_eq!(
            serde_json::from_str::<Value>(contents["content"][0]["text"].as_str().unwrap())
                .unwrap(),
            reply
        );
    }
    client.close().await;
    server.abort();
}

#[tokio::test]
async fn assistant_discovery_navigation_and_approval_boundaries_over_stdio() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut client = Stdio::open(&path);

    let init = client.initialize(json!({})).await;
    let instructions = init["result"]["instructions"].as_str().unwrap();
    for required in [
        "get_session_context",
        "{grant, sql}",
        "get_query_result",
        "pending_approval",
        "get_approval_status",
        "pending_review",
        "identical arguments once",
        "human decision",
        "default database",
        "queryMode",
        "restrictedSelect",
        "rediscover handles on reconnect",
        "legacyDiscovery",
    ] {
        assert!(instructions.contains(required));
    }
    client.initialized().await;
    client.rpc("tools/list", json!({}), 2).await;
    let listed = client.read().await;
    let listed = listed["result"]["tools"].as_array().unwrap();
    let tools: std::collections::BTreeSet<_> = listed
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(tools.len(), listed.len());
    assert!(!tools.contains("approve") && !tools.contains("approve_request"));
    assert!(listed.iter().all(|tool| {
        tool["inputSchema"]["type"] == "object"
            && tool["inputSchema"]["additionalProperties"] == false
            && tool["annotations"]["readOnlyHint"].is_boolean()
    }));

    let context = client.tool("get_session_context", json!({})).await;
    assert_eq!(
        context["structuredContent"]["connections"][0]["connection"],
        GRANT
    );
    assert!(context["structuredContent"]["connections"][0]["sqlGrant"].is_null());
    assert_eq!(
        context["structuredContent"]["connections"][0]["catalogScope"]["namespaces"],
        json!(["sample"])
    );
    assert_eq!(
        context["structuredContent"]["sqlGrants"][0]["grant"],
        RESULT
    );
    assert_eq!(
        context["structuredContent"]["sqlGrants"][0]["database"],
        "reporting"
    );
    assert_eq!(
        context["structuredContent"]["legacyDiscovery"][0],
        "list_row_read_grants"
    );
    assert_eq!(
        context["structuredContent"]["legacyOperations"][0],
        "describe_object"
    );

    for legacy in [
        "get_connection_capabilities",
        "list_objects",
        "get_relationships",
    ] {
        let response = client.tool(legacy, json!({"connection":GRANT})).await;
        assert_eq!(response["structuredContent"]["route"], "legacy_catalog");
        assert_eq!(
            response["content"][0]["text"],
            r#"{"route":"legacy_catalog"}"#
        );
    }
    let page = client
        .tool(
            "list_objects",
            json!({"connection":GRANT,"namespace":"sample","limit":25}),
        )
        .await;
    assert_eq!(
        page["structuredContent"]["items"][0]["estimatedRows"],
        "18446744073709551615"
    );
    assert_eq!(page["structuredContent"]["nextAfter"], "next-fixture");
    let next = client
        .tool(
            "list_objects",
            json!({"connection":GRANT,"namespace":"sample","limit":25,"after":"next-fixture"}),
        )
        .await;
    assert!(next["structuredContent"]["items"].is_array());

    let object = json!({"namespace":"sample","name":"order.é","kind":"table"});
    let target = json!({"connection":GRANT,"object":object});
    for (name, arguments) in [
        ("list_databases", json!({})),
        ("describe_object", target.clone()),
        ("get_indexes", target.clone()),
        ("get_relationships", target.clone()),
        ("get_index_usage", target.clone()),
        ("get_table_statistics", target.clone()),
        (
            "get_object_ddl",
            json!({"connection":GRANT,"object":object,"limit":3,"after":"2"}),
        ),
        ("get_table_health", target.clone()),
        (
            "get_active_queries",
            json!({"connection":GRANT,"limit":null}),
        ),
        ("get_lock_waits", json!({"connection":GRANT,"limit":1})),
        (
            "search_schema",
            json!({"connection":GRANT,"query":"order."}),
        ),
        (
            "compare_schemas",
            json!({"connection":GRANT,"reference":RESULT,"referenceNamespace":"other","object":object}),
        ),
    ] {
        assert!(tools.contains(name));
        let result = client.tool(name, arguments).await;
        assert_eq!(
            result["structuredContent"]["operation"], name,
            "{name}: {result}"
        );
    }

    let draft =
        json!({"connection":GRANT,"sql":"SELECT 9007199254740993","reason":"Operator review"});
    for (name, arguments) in [
        ("open_table", target.clone()),
        ("open_diagram", target.clone()),
        ("open_in_editor", draft.clone()),
        ("propose_migration", draft.clone()),
        ("propose_data_changes", draft),
        (
            "propose_index",
            json!({"connection":GRANT,"object":object,"name":"sample_index","columns":["id"],"reason":"Operator review"}),
        ),
    ] {
        assert!(tools.contains(name));
        let result = client.tool(name, arguments).await;
        assert_eq!(
            result["structuredContent"]["request"], PENDING,
            "{name}: {result}"
        );
        assert_eq!(result["structuredContent"]["status"], "pending");
        assert_eq!(result["structuredContent"]["operation"], name);
    }
    let approval = client
        .tool("get_approval_status", json!({"approval":GRANT}))
        .await;
    assert!(
        approval["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("approved")
    );

    let calls = broker.assistant_calls.lock().unwrap().len();
    for (name, args) in [
        ("get_session_context", json!({"client":"other"})),
        ("list_objects", json!({"connection":GRANT,"limit":26})),
        (
            "list_objects",
            json!({"connection":GRANT,"workspace":"other"}),
        ),
        (
            "describe_object",
            json!({"connection":GRANT,"object":object,"columns":["id"]}),
        ),
        (
            "get_relationships",
            json!({"connection":GRANT,"after":"missing_object"}),
        ),
        (
            "compare_schemas",
            json!({"connection":GRANT,"reference":GRANT}),
        ),
        (
            "compare_schemas",
            json!({"grant":GRANT,"connection":GRANT,"reference":RESULT}),
        ),
        (
            "open_in_editor",
            json!({"grant":GRANT,"connection":GRANT,"sql":"SELECT 1","reason":"draft"}),
        ),
        (
            "propose_migration",
            json!({"connection":GRANT,"sql":"SELECT 1","reason":"draft","approve":true}),
        ),
        (
            "propose_data_changes",
            json!({"grant":GRANT,"replacement":{"type":"text","value":""},"connection":GRANT}),
        ),
        (
            "open_table",
            json!({"connection":GRANT,"object":{"namespace":"sample","name":"orders","kind":"table","catalog":"other"}}),
        ),
    ] {
        let result = client.tool(name, args).await;
        assert_eq!(result["isError"], true, "{name}: {result}");
        assert_eq!(result["structuredContent"]["code"], "invalid_arguments");
        assert!(
            result["structuredContent"]["nextStep"]
                .as_str()
                .unwrap()
                .contains("tools/list")
        );
    }
    assert_eq!(broker.assistant_calls.lock().unwrap().len(), calls);
    let oversized = client
        .tool(
            "search_schema",
            json!({"connection":GRANT,"query":"oversized"}),
        )
        .await;
    assert_eq!(oversized["isError"], true);
    assert_eq!(oversized["content"][0]["text"], "delivery_failed");
    for (query, code, next_step) in [
        ("stale", "scope_changed", "get_session_context"),
        ("paused", "client_paused", "resume this assistant"),
        (
            "different-window",
            "approval_wrong_window",
            "same DataStratum window",
        ),
        ("large-page", "result_too_large", "smaller limit"),
        (
            "unsupported",
            "operation_unsupported",
            "get_connection_capabilities",
        ),
    ] {
        let failure = client
            .tool("search_schema", json!({"connection":GRANT,"query":query}))
            .await;
        assert_eq!(failure["content"][0]["text"], code);
        assert!(
            failure["structuredContent"]["nextStep"]
                .as_str()
                .unwrap()
                .contains(next_step)
        );
    }
    assert!(client.tool("get_session_context", json!({})).await["structuredContent"].is_object());
    client.close().await;
    server.abort();
}

#[tokio::test]
async fn discovery_pages_keep_legacy_defaults_and_reject_invalid_arguments() {
    let path = state_path();
    let broker = Arc::new(Fixture::default());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut client = Stdio::open(&path);

    let init = client.initialize(json!({})).await;
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("first page of unfiltered list_databases"));
    assert!(instructions.contains("explicitly consented"));
    client.initialized().await;
    client.rpc("tools/list", json!({}), 2).await;
    let registration = client.read().await;
    let tools = registration["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 34);
    let tool_info = |name| tools.iter().find(|t| t["name"] == name).unwrap();
    let schema = |name| &tool_info(name)["inputSchema"];
    assert_eq!(
        tool_info("get_session_context")["annotations"]["readOnlyHint"],
        false
    );
    assert_eq!(
        tool_info("list_databases")["annotations"]["readOnlyHint"],
        false
    );
    assert_eq!(
        tool_info("list_sql_grants")["annotations"]["readOnlyHint"],
        true
    );

    for (tool, items, id) in [
        ("get_session_context", "connections", "connection"),
        ("list_databases", "databases", "connection"),
        ("list_sql_grants", "grants", "grant"),
    ] {
        let input = schema(tool);
        assert_eq!(input["additionalProperties"], false);
        assert_eq!(input["required"], json!([]));
        assert_eq!(input["properties"]["after"]["anyOf"][0]["format"], "uuid");
        assert_eq!(input["properties"]["limit"]["anyOf"][0]["minimum"], 1);
        assert_eq!(input["properties"]["limit"]["anyOf"][0]["maximum"], 25);
        let full = client.tool(tool, json!({})).await;
        assert_eq!(full["structuredContent"][items][0][id], GRANT);
        assert!(full["structuredContent"].get("nextAfter").is_none());
        assert!(full["structuredContent"].get("truncated").is_none());

        let first = client.tool(tool, json!({"limit":1})).await;
        let page = &first["structuredContent"];
        assert_eq!(page[items][0][id], GRANT);
        assert_eq!(page["nextAfter"], GRANT);
        assert_eq!(page["truncated"], true);
        assert_eq!(
            serde_json::from_str::<Value>(first["content"][0]["text"].as_str().unwrap()).unwrap(),
            *page,
        );
        let continuation = client
            .tool(tool, json!({"after":page["nextAfter"],"limit":1}))
            .await;
        assert_eq!(continuation["structuredContent"][items][0][id], RESULT);
        let bad_anchor = client.tool(tool, json!({"after":PENDING})).await;
        assert_eq!(bad_anchor["structuredContent"]["code"], "scope_changed");

        let before = (
            broker.assistant_calls.lock().unwrap().len(),
            broker.sql_discovery_calls.lock().unwrap().len(),
        );
        for arguments in [
            json!({"after":"not-a-uuid"}),
            json!({"after":GRANT.to_uppercase()}),
            json!({"after":4}),
            json!({"limit":0}),
            json!({"limit":26}),
            json!({"limit":-1}),
            json!({"limit":1.5}),
            json!({"limit":"1"}),
            json!({"includeFuture":true}),
        ] {
            let denied = client.tool(tool, arguments).await;
            assert_eq!(denied["isError"], true, "{tool}: {denied}");
            assert_eq!(denied["structuredContent"]["code"], "invalid_arguments");
        }
        assert_eq!(
            (
                broker.assistant_calls.lock().unwrap().len(),
                broker.sql_discovery_calls.lock().unwrap().len(),
            ),
            before,
        );
    }
    let filtered = client
        .tool(
            "list_databases",
            json!({"connection":GRANT,"after":null,"limit":25}),
        )
        .await;
    assert_eq!(
        filtered["structuredContent"]["databases"][0]["connection"],
        GRANT
    );
    assert!(filtered["structuredContent"].get("nextAfter").is_none());
    let default_sql_page = client
        .tool("list_sql_grants", json!({"after":null,"limit":null}))
        .await;
    assert_eq!(
        default_sql_page["structuredContent"]["grants"][0]["grant"],
        GRANT
    );
    assert_eq!(
        *broker.sql_discovery_calls.lock().unwrap(),
        vec![
            (None, Some(1)),
            (Some(GRANT.into()), Some(1)),
            (Some(PENDING.into()), None),
            (None, None)
        ],
    );
    assert_eq!(schema("list_connections")["properties"], json!({}));
    assert_eq!(
        client.tool("list_connections", json!({"limit":1})).await["isError"],
        true
    );
    client.close().await;
    server.abort();
}

fn window_dir() -> PathBuf {
    let dir = state_path().with_extension("windows");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
/// Every pairing helper started for this directory, by process id.
fn open_windows(dir: &std::path::Path) -> Vec<i32> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_str().unwrap().parse().unwrap())
        .collect()
}
fn alive(pid: i32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}
async fn wait_for(what: &str, check: impl Fn() -> bool) {
    timeout(Duration::from_secs(2), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}
/// Wait for exactly `count` helpers and return the newest one.
async fn shown_window(dir: &std::path::Path, count: usize) -> i32 {
    wait_for("pairing helper started", || {
        open_windows(dir).len() == count
    })
    .await;
    let pids = open_windows(dir);
    *pids.iter().find(|pid| alive(**pid)).expect("a live helper")
}
async fn closed(pid: i32) {
    // The bridge kills its helper as soon as the outcome arrives.
    timeout(Duration::from_millis(1500), async {
        while alive(pid) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("pairing window closed at once");
}
fn authorization(result: &Value) -> &str {
    result["structuredContent"]["authorization"]
        .as_str()
        .unwrap_or("")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starting_conversations_and_discovery_never_ask_the_operator() {
    let path = state_path();
    let windows = window_dir();
    let broker = Arc::new(Fixture::pairing());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let readiness = broker.peers.lock().unwrap().len();
    let mut clients = Vec::new();
    for _ in 0..10 {
        let mut client = Stdio::open_with(&path, &windows);
        assert!(client.initialize(json!({})).await["result"].is_object());
        client.initialized().await;
        client.rpc("tools/list", json!({}), 2).await;
        let tools = client.read().await;
        assert!(
            tools["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "request_access")
        );
        client.rpc("ping", json!({}), 3).await;
        assert!(client.read().await["result"].is_object());
        clients.push(client);
    }
    // An unregistered signing client receives its challenge and proves its key.
    let key = Ed25519KeyPair::from_seed_unchecked(&[58; 32]).unwrap();
    let caps = json!({"experimental":{"io.datastratum/pairing":{"publicKey":hex(key.public_key().as_ref())}}});
    let mut signer = Stdio::open_with(&path, &windows);
    let init = signer.initialize(caps).await;
    let challenge =
        init["result"]["capabilities"]["experimental"]["io.datastratum/pairing"]["challenge"]
            .as_str()
            .unwrap()
            .to_owned();
    signer.initialized().await;
    signer
        .rpc(
            "io.datastratum/prove",
            json!({"signature":hex(key.sign(challenge.as_bytes()).as_ref())}),
            2,
        )
        .await;
    assert!(signer.read().await["result"].is_object());
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Only the signer connected. Nobody created a request or a window.
    assert_eq!(broker.peers.lock().unwrap().len(), readiness + 1);
    assert_eq!(broker.request_count(), 0);
    assert!(open_windows(&windows).is_empty());
    // Session context explains the next step without asking either.
    let context = clients[0].tool("get_session_context", json!({})).await;
    assert_eq!(context["isError"], false);
    assert_eq!(authorization(&context), "not_requested");
    assert_eq!(context["structuredContent"]["desktopReachable"], true);
    assert_eq!(
        authorization(&signer.tool("get_session_context", json!({})).await),
        "not_requested"
    );
    assert_eq!(broker.request_count(), 0);
    assert!(open_windows(&windows).is_empty());
    for client in clients {
        client.close().await;
    }
    signer.close().await;
    server.abort();
}

/// The SDK decides this, not the bridge: 3.1.2 took null for no arguments and
/// 3.13.0 and 3.16.0 refuse it. An SDK update that changes it again must fail here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn null_arguments_are_refused_before_the_bridge() {
    let path = state_path();
    let windows = window_dir();
    let broker = Arc::new(Fixture::pairing());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let readiness = broker.peers.lock().unwrap().len();
    let closed = broker.close_count.load(Ordering::SeqCst);
    let mut client = Stdio::open_with(&path, &windows);
    client.initialize(json!({})).await;
    client.initialized().await;
    for (id, name) in [(2, "get_session_context"), (3, "request_access")] {
        client
            .rpc("tools/call", json!({"name":name,"arguments":null}), id)
            .await;
        let reply = client.read().await;
        assert_eq!(reply["id"], id);
        assert_eq!(reply["error"]["code"], -32602, "{name}: {reply}");
        assert!(reply["result"].is_null());
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    // The desktop saw no connection, so it has nothing to show or record.
    assert_eq!(broker.peers.lock().unwrap().len(), readiness);
    assert_eq!(broker.close_count.load(Ordering::SeqCst), closed);
    assert_eq!(broker.request_count(), 0);
    assert!(broker.assistant_calls.lock().unwrap().is_empty());
    assert!(open_windows(&windows).is_empty());
    // The refusal left no pairing state behind, and the session still works.
    let context = client.tool("get_session_context", json!({})).await;
    assert_eq!(authorization(&context), "not_requested");
    assert_eq!(broker.request_count(), 0);
    client.close().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn omitted_arguments_still_reach_the_bridge() {
    let path = state_path();
    let windows = window_dir();
    let broker = Arc::new(Fixture::pairing());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let readiness = broker.peers.lock().unwrap().len();
    let mut client = Stdio::open_with(&path, &windows);
    client.initialize(json!({})).await;
    client.initialized().await;
    for (id, name, status, requests) in [
        (2, "get_session_context", "not_requested", 0),
        (3, "request_access", "pending", 1),
    ] {
        client.rpc("tools/call", json!({"name":name}), id).await;
        let reply = client.read().await;
        assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
        assert_eq!(authorization(&reply["result"]), status);
        assert_eq!(broker.request_count(), requests);
    }
    assert_eq!(broker.peers.lock().unwrap().len(), readiness + 1);
    client.close().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_calls_share_one_request_and_approval_unlocks_the_same_process() {
    let path = state_path();
    let windows = window_dir();
    let broker = Arc::new(Fixture::pairing());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let readiness = broker.peers.lock().unwrap().len();
    let mut client = Stdio::open_with(&path, &windows);
    client.initialize(json!({})).await;
    client.initialized().await;
    let started = std::time::Instant::now();
    let first = client.tool("list_connections", json!({})).await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "never waits for the operator"
    );
    assert_eq!(first["isError"], true);
    assert_eq!(first["structuredContent"]["code"], "authorization_required");
    assert_eq!(authorization(&first), "pending");
    for _ in 0..20 {
        assert_eq!(
            authorization(&client.tool("list_connections", json!({})).await),
            "pending"
        );
    }
    let asked = client.tool("request_access", json!({})).await;
    assert_eq!(asked["isError"], false);
    assert_eq!(authorization(&asked), "pending");
    client.describe(4).await;
    assert_eq!(authorization(&client.read().await["result"]), "pending");
    assert_eq!(
        authorization(&client.tool("get_session_context", json!({})).await),
        "pending"
    );
    assert_eq!(broker.request_count(), 1);
    assert!(open_windows(&windows).is_empty(), "no code before review");
    assert!(!first.to_string().contains("123456"));
    // Review request shows the code in this process's own helper.
    let session = broker.session(readiness);
    broker.notify(&session, Notice::Show("123456".into()));
    let window = shown_window(&windows, 1).await;
    // A second review replaces the window.
    broker.notify(&session, Notice::Show("654321".into()));
    let replacement = shown_window(&windows, 2).await;
    closed(window).await;
    broker.notify(&session, Notice::Approved);
    closed(replacement).await;
    wait_for("approved session works", || true).await;
    let mut works = Value::Null;
    for _ in 0..50 {
        works = client.tool("list_connections", json!({})).await;
        if works["isError"].is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(works["content"][0]["text"], "{\"connections\":[]}");
    assert_eq!(
        client.tool("request_access", json!({})).await["structuredContent"]["status"],
        "authorized"
    );
    assert_eq!(broker.request_count(), 1);
    assert_eq!(broker.peers.lock().unwrap().len(), readiness + 1);
    client.close().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_outcome_closes_the_code_window_at_once() {
    let path = state_path();
    let windows = window_dir();
    let broker = Arc::new(Fixture::pairing());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let base = broker.peers.lock().unwrap().len();
    let mut shown = 0;
    // Rejection ends the request and this process never asks again.
    let mut rejected = Stdio::open_with(&path, &windows);
    rejected.initialize(json!({})).await;
    rejected.initialized().await;
    assert_eq!(
        authorization(&rejected.tool("request_access", json!({})).await),
        "pending"
    );
    let session = broker.session(base);
    broker.notify(&session, Notice::Show("111111".into()));
    shown += 1;
    let window = shown_window(&windows, shown).await;
    broker.notify(&session, Notice::Ended("rejected".into()));
    closed(window).await;
    let mut status = String::new();
    for _ in 0..50 {
        status = authorization(&rejected.tool("request_access", json!({})).await).to_owned();
        if status == "rejected" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(status, "rejected");
    assert_eq!(
        authorization(&rejected.tool("list_connections", json!({})).await),
        "rejected"
    );
    assert_eq!(broker.request_count(), 1);
    // Hide (code expired) closes the window but keeps the request; expiry ends it.
    let mut expiring = Stdio::open_with(&path, &windows);
    expiring.initialize(json!({})).await;
    expiring.initialized().await;
    assert_eq!(
        authorization(&expiring.tool("list_connections", json!({})).await),
        "pending"
    );
    let session = broker.session(base + 1);
    broker.notify(&session, Notice::Show("222222".into()));
    shown += 1;
    let window = shown_window(&windows, shown).await;
    broker.notify(&session, Notice::Hide);
    closed(window).await;
    assert_eq!(
        authorization(&expiring.tool("request_access", json!({})).await),
        "pending"
    );
    broker.notify(&session, Notice::Show("333333".into()));
    shown += 1;
    let window = shown_window(&windows, shown).await;
    broker.notify(&session, Notice::Ended("expired".into()));
    closed(window).await;
    // After expiry the next deliberate call asks again on the same link.
    broker.requests.lock().unwrap().retain(|s| s != &session);
    for _ in 0..50 {
        let again = authorization(&expiring.tool("request_access", json!({})).await).to_owned();
        if again == "pending" && broker.requests.lock().unwrap().contains(&session) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(broker.requests.lock().unwrap().contains(&session));
    // Wrong-code exhaustion ends the request too.
    broker.notify(&session, Notice::Show("444444".into()));
    shown += 1;
    let window = shown_window(&windows, shown).await;
    broker.notify(&session, Notice::Ended("attempts_exhausted".into()));
    closed(window).await;
    // The bridge process ending closes its helper.
    let mut leaving = Stdio::open_with(&path, &windows);
    leaving.initialize(json!({})).await;
    leaving.initialized().await;
    leaving.tool("request_access", json!({})).await;
    broker.notify(&broker.session(base + 2), Notice::Show("555555".into()));
    shown += 1;
    let window = shown_window(&windows, shown).await;
    leaving.close().await;
    closed(window).await;
    // The desktop ending closes every helper.
    let mut orphan = Stdio::open_with(&path, &windows);
    orphan.initialize(json!({})).await;
    orphan.initialized().await;
    orphan.tool("request_access", json!({})).await;
    broker.notify(&broker.session(base + 3), Notice::Show("666666".into()));
    shown += 1;
    let window = shown_window(&windows, shown).await;
    server.abort();
    closed(window).await;
    let after = orphan.tool("get_session_context", json!({})).await;
    assert_eq!(after["isError"], false);
    assert_eq!(after["structuredContent"]["desktopReachable"], false);
    for client in [rejected, expiring, orphan] {
        client.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_is_bound_to_one_process_not_its_name() {
    let path = state_path();
    let windows = window_dir();
    let broker = Arc::new(Fixture::pairing());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let base = broker.peers.lock().unwrap().len();
    let mut genuine = Stdio::open_with(&path, &windows);
    let mut impostor = Stdio::open_with(&path, &windows);
    for client in [&mut genuine, &mut impostor] {
        client.initialize(json!({})).await;
        client.initialized().await;
        assert_eq!(
            authorization(&client.tool("request_access", json!({})).await),
            "pending"
        );
    }
    let peers = broker.peers.lock().unwrap().clone();
    assert_eq!(peers[base].label, peers[base + 1].label);
    assert_ne!(peers[base].session, peers[base + 1].session);
    broker.notify(&peers[base].session, Notice::Approved);
    let mut works = Value::Null;
    for _ in 0..50 {
        works = genuine.tool("list_connections", json!({})).await;
        if works["structuredContent"]["connections"].is_array() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(works["isError"], false, "{works}");
    // The same name in another process gets nothing.
    let other = impostor.tool("list_connections", json!({})).await;
    assert_eq!(other["structuredContent"]["code"], "authorization_required");
    assert!(!other.to_string().contains("connections\":["));
    // Ending one process leaves the other untouched.
    impostor.close().await;
    assert_eq!(
        genuine.tool("list_connections", json!({})).await["isError"],
        false
    );
    genuine.close().await;
    assert_eq!(broker.request_count(), 2);
    assert!(open_windows(&windows).is_empty());
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trusted_signing_client_resumes_without_pairing() {
    let path = state_path();
    let windows = window_dir();
    let broker = Arc::new(Fixture::pairing());
    let key = Ed25519KeyPair::from_seed_unchecked(&[59; 32]).unwrap();
    let public = hex(key.public_key().as_ref());
    *broker.trusted.lock().unwrap() = Some(public.clone());
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    for _ in 0..2 {
        let mut client = Stdio::open_with(&path, &windows);
        let init = client
            .initialize(json!({"experimental":{"io.datastratum/pairing":{"publicKey":public}}}))
            .await;
        let challenge =
            init["result"]["capabilities"]["experimental"]["io.datastratum/pairing"]["challenge"]
                .as_str()
                .unwrap()
                .to_owned();
        client.initialized().await;
        client
            .rpc(
                "io.datastratum/prove",
                json!({"signature":hex(key.sign(challenge.as_bytes()).as_ref())}),
                2,
            )
            .await;
        assert!(client.read().await["result"].is_object());
        let result = client.tool("list_connections", json!({})).await;
        assert_eq!(result["content"][0]["text"], "{\"connections\":[]}");
        client.close().await;
    }
    assert_eq!(broker.request_count(), 0);
    assert!(open_windows(&windows).is_empty());
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_looping_client_cannot_flood_the_operator() {
    let path = state_path();
    let windows = window_dir();
    let broker = Arc::new(Fixture::pairing());
    broker.request_limit.store(3, Ordering::SeqCst);
    let endpoint = Endpoint::for_state(&path).unwrap();
    let server = tokio::spawn(serve(endpoint.clone(), broker.clone()));
    wait_for_listener(&endpoint).await;
    let mut clients = Vec::new();
    for n in 0..5 {
        let mut client = Stdio::open_with(&path, &windows);
        client.initialize(json!({})).await;
        client.initialized().await;
        for _ in 0..10 {
            let result = client.tool("request_access", json!({})).await;
            if n < 3 {
                assert_eq!(authorization(&result), "pending");
            } else {
                assert_eq!(authorization(&result), "refused");
                // Neutral: nothing about other processes or the limit.
                assert!(result["structuredContent"].get("reason").is_none());
                assert!(!result.to_string().contains("pairing_limit"));
            }
        }
        clients.push(client);
    }
    assert_eq!(broker.request_count(), 3);
    assert!(open_windows(&windows).is_empty());
    for client in clients {
        client.close().await;
    }
    server.abort();
}
