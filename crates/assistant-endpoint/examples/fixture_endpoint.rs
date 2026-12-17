//! Test fixture: the endpoint with an echo broker, a JSON file store and operator commands
//! on stdin. Used by `tests/codex/codex_acceptance.py`. It prints no secrets: the
//! verification code is typed in by the harness after reading the browser page, as an
//! operator would.
//!
//! Usage: fixture_endpoint --port N --store FILE [--access-ttl SECONDS]
use async_trait::async_trait;
use datastratum_assistant_endpoint::*;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

struct FileStore(PathBuf, Mutex<()>);
impl FileStore {
    fn read(&self) -> Vec<FamilyRecord> {
        std::fs::read(&self.0)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    fn write(&self, all: &[FamilyRecord]) -> io::Result<()> {
        let tmp = self.0.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(all)?)?;
        std::fs::rename(tmp, &self.0)
    }
}
impl Store for FileStore {
    fn load(&self) -> io::Result<Vec<FamilyRecord>> {
        Ok(self.read())
    }
    fn save(&self, record: &FamilyRecord) -> io::Result<()> {
        let _g = self.1.lock().unwrap();
        let mut all = self.read();
        all.retain(|r| r.id != record.id);
        all.push(record.clone());
        self.write(&all)
    }
    fn remove(&self, family: &str) -> io::Result<()> {
        let _g = self.1.lock().unwrap();
        let mut all = self.read();
        all.retain(|r| r.id != family);
        self.write(&all)
    }
}

struct Echo;
fn emit(v: Value) {
    println!("{v}");
}
#[async_trait]
impl Broker for Echo {
    async fn open(&self, session: &SessionInfo, initialize: &str) -> Result<String, Refusal> {
        let m: Value = serde_json::from_str(initialize).map_err(|_| Refusal::new("bad"))?;
        emit(
            json!({"event":"open","session":session.id,"family":session.family,
                    "client":m["params"]["clientInfo"]["name"],"protocol":m["params"]["protocolVersion"]}),
        );
        Ok(json!({"jsonrpc":"2.0","id":m["id"],"result":{
            "protocolVersion": m["params"]["protocolVersion"].as_str().filter(|v| *v == "2025-06-18" || *v == "2025-11-25").unwrap_or("2025-11-25"),
            "capabilities":{"tools":{}},"serverInfo":{"name":"datastratum-fixture","version":"0"}}}).to_string())
    }
    async fn handle(&self, session: &SessionInfo, message: &str) -> Option<Answer> {
        let m: Value = serde_json::from_str(message).ok()?;
        let method = m["method"].as_str().unwrap_or("");
        emit(json!({"event":"message","session":session.id,"method":method}));
        let id = m.get("id").filter(|v| !v.is_null())?.clone();
        let result = match method {
            "tools/list" => json!({"tools":[
                {"name":"whoami","description":"Fixture: report the session","inputSchema":{"type":"object","properties":{}}},
                {"name":"slow","description":"Fixture: wait until cancelled","inputSchema":{"type":"object","properties":{}}}]}),
            "tools/call" => {
                if m["params"]["name"] == "slow" {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                }
                json!({"content":[{"type":"text","text":json!({"session":session.id,"family":session.family,"trust":session.trust}).to_string()}]})
            }
            "resources/list" => json!({"resources":[]}),
            "resources/templates/list" => json!({"resourceTemplates":[]}),
            "prompts/list" => json!({"prompts":[]}),
            "ping" => json!({}),
            _ => {
                return Some(
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"not found"}})
                        .to_string()
                        .into(),
                );
            }
        };
        Some(
            json!({"jsonrpc":"2.0","id":id,"result":result})
                .to_string()
                .into(),
        )
    }
    fn closed(&self, session: &SessionInfo, reason: Ended) {
        emit(json!({"event":"closed","session":session.id,"reason":format!("{reason:?}")}));
    }
    fn notify(&self, event: Event) {
        emit(json!({"event":"audit","detail":format!("{event:?}")}));
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let mut options = Options::new(arg("--port").and_then(|p| p.parse().ok()).unwrap_or(0));
    if let Some(ttl) = arg("--access-ttl").and_then(|t| t.parse().ok()) {
        options.limits.access_ttl = Duration::from_secs(ttl);
    }
    let store = Arc::new(FileStore(
        PathBuf::from(arg("--store").expect("--store FILE")),
        Mutex::new(()),
    ));
    let endpoint = match start(options, Arc::new(Echo), store).await {
        Ok(e) => e,
        Err(e) => {
            emit(json!({"event":"error","message":e.to_string()}));
            std::process::exit(1);
        }
    };
    emit(json!({"event":"ready","resource":endpoint.resource()}));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    while let Some(line) = rx.recv().await {
        let Ok(c) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let s = |k: &str| c[k].as_str().unwrap_or("").to_owned();
        let reply = match s("cmd").as_str() {
            "pending" => json!(
                endpoint
                    .pending()
                    .iter()
                    .map(|p| json!({"id":p.id,"name":p.client_name,"port":p.redirect_port,"attempts":p.attempts_left}))
                    .collect::<Vec<_>>()
            ),
            "approve" => {
                let trust = match s("trust").as_str() {
                    "session" => Trust::SessionOnly,
                    "day" => Trust::Day,
                    _ => Trust::UntilRevoked,
                };
                json!(format!("{:?}", endpoint.approve(&s("login"), &s("code"), trust)))
            }
            "families" => json!(
                endpoint
                    .families()
                    .iter()
                    .map(|f| json!({"id":f.id,"trust":f.trust,"sessions":f.sessions,"disabled":f.disabled}))
                    .collect::<Vec<_>>()
            ),
            "sessions" => json!(
                endpoint
                    .sessions()
                    .iter()
                    .map(|x| json!({"id":x.id,"family":x.family}))
                    .collect::<Vec<_>>()
            ),
            "revoke_family" => json!(endpoint.revoke_family(&s("id")).await.is_ok()),
            "revoke_session" => json!(endpoint.revoke_session(&s("id"))),
            "stop" => break,
            _ => json!(null),
        };
        emit(json!({"reply":s("cmd"),"value":reply}));
    }
    endpoint.stop().await;
}
