use datastratum_mcp_bridge::*;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use std::{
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
        .map(|i| json!([{"kind":"text","value":format!("{i}{cell}")}]))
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
        }
    }
}
#[async_trait::async_trait]
impl Broker for Fixture {
    fn opened(&self, peer: &Peer) -> Result<Pairing, Denial> {
        self.peers.lock().unwrap().push(peer.clone());
        Ok(Pairing::Resumed)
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
        _: &str,
        tool: CatalogTool,
        send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
    ) -> Result<(), Denial> {
        if matches!(tool, CatalogTool::Connections) && send("{\"connections\":[]}") {
            Ok(())
        } else {
            Err(Denial::new("permission_denied"))
        }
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
        let mut proc = Command::new(env!("CARGO_BIN_EXE_datastratum-mcp"))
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
    assert_eq!(tools.len(), 20);
    for name in [
        "list_connections",
        "get_connection_capabilities",
        "list_objects",
        "get_relationships",
    ] {
        assert!(tools.iter().any(|t| t["name"] == name));
    }
    assert_eq!(tools[0]["name"], "describe_object");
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
async fn absent_desktop_returns_a_protocol_error_and_stderr_is_empty() {
    let mut c = Stdio::open(&state_path());
    assert_eq!(
        c.initialize(json!({})).await["error"]["message"],
        "application_not_running"
    );
    c.close().await;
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
