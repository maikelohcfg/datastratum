//! Cooperating external client proofs, registered grants, and saved profile reattachment.
use crate::{
    editor_commands::test_invoke, mcp_clients::*, profile_fixture::connect_saved_fixture,
    profiles::Profiles, workbench::Workbench,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};

struct External {
    child: Child,
    input: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
}
impl External {
    fn new(config: &str) -> Self {
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../scripts/mcp_reconnect_acceptance.py");
        let mut child = Command::new("python3")
            .args([script.as_os_str(), "--client-agent".as_ref()])
            .env_remove("DS_PROFILE_READER_PASSWORD")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        writeln!(input, "{}", serde_json::from_str::<Value>(config).unwrap()).unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input: Some(input),
            out,
        }
    }
    fn call(&mut self, message: Value) -> Value {
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(
            self.out.read_line(&mut line).unwrap() > 0,
            "External fixture client exited"
        );
        serde_json::from_str(&line).expect("Invalid fixture response")
    }
    fn open(&mut self, signed: bool) {
        assert_eq!(self.call(json!({"op":"open","signed":signed})), true);
    }
    fn denied(&mut self, columns: &[&str]) {
        let r = self.call(json!({"op":"describe","columns":columns}));
        assert_eq!(r["isError"], true);
        assert_eq!(r["content"][0]["text"], "permission_denied");
    }
    /// An unpaired process is told to wait for the operator; it reads nothing.
    fn awaiting(&mut self) {
        let r = self.call(json!({"op":"describe","columns":["id"]}));
        assert_eq!(r["isError"], true);
        let status: Value =
            serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(status["status"], "authorization_required");
        assert_eq!(status["authorization"], "pending");
    }
    fn describe_id(&mut self) {
        let r = self.call(json!({"op":"describe","columns":["id"]}));
        assert_ne!(r["isError"], true);
        let data: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            data,
            json!({"columns":[{"name":"id","native_type":"bigint","nullable":false}]})
        );
    }
    fn finish(mut self) {
        drop(self.input.take());
        assert!(self.child.wait().unwrap().success());
    }
}

#[test]
#[ignore = "Run scripts/mcp_reconnect_acceptance.py with disposable TLS PostgreSQL and a native pairing window"]
fn cooperating_client() {
    let phase = env::var("DS_MCP_PHASE").unwrap();
    let root = PathBuf::from(env::var_os("DS_MCP_ACCEPTANCE_ROOT").unwrap());
    let state = root.join(if phase == "expired" {
        "expired-state"
    } else {
        "state"
    });
    let bridge = env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("datastratum-mcp");
    let app = mock_builder()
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
        .manage(McpClients::with_bridge(state, bridge))
        .invoke_handler(tauri::generate_handler![
            mcp_clients_state,
            mcp_clients_review,
            mcp_clients_confirm,
            mcp_clients_decline,
            mcp_clients_scope,
            mcp_clients_grant,
            mcp_clients_revoke
        ])
        .build(crate::desktop_context())
        .unwrap();
    let host = start_mcp_host(app.handle().clone());
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let desktop = |cmd, args| {
        test_invoke(&window, cmd, args).unwrap_or_else(|_| panic!("Desktop command {cmd} failed"))
    };
    let state = || desktop("mcp_clients_state", json!({}));
    let starting = state();
    let mut external = External::new(
        starting["configuration"]
            .as_str()
            .expect("Missing bridge configuration"),
    );
    let record = root.join("reviewed.json");
    if phase == "grant" {
        let (owner, session) = block_on(connect_saved_fixture(
            &app.state::<crate::workspaces::Workspaces>().sole(),
            &app.state::<Profiles>(),
            None,
        ));
        external.open(true);
        assert!(state()["pending"].as_array().unwrap().is_empty());
        external.awaiting();
        let s = state();
        let pending = s["pending"].as_array().unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0]["clientKeyFingerprint"].is_string());
        let id = &pending[0]["id"];
        external.awaiting();
        assert_eq!(state()["pending"].as_array().unwrap().len(), 1);
        desktop("mcp_clients_review", json!({"requestId":id}));
        let shown = match external.call(json!({"op":"code"})) {
            Value::String(code) => json!({"visible":true,"active":false,"code":code}),
            _ => json!({"visible":true,"active":false}),
        };
        let code = crate::mcp_integration::shown_code(&app, id, shown);
        desktop("mcp_clients_confirm", json!({"requestId":id,"code":code}));
        let scope = desktop(
            "mcp_clients_scope",
            json!({"clientId":id,"sessionId":session,"schema":"public","table":"orders"}),
        );
        let approved = desktop(
            "mcp_clients_grant",
            json!({"clientId":id,"scopeId":scope["id"],"columns":["id"],"minutes":15,"reconnect":true,"consent":true}),
        );
        let client = &approved["clients"][0];
        assert_eq!(client["grant"]["reconnect"], true);
        external.describe_id();
        fs::write(&record,serde_json::to_vec(&json!({"owner":owner,"id":id,"session":session,"grant":client["grant"],"key":client["keyFingerprint"],"signer":client["clientKeyFingerprint"]})).unwrap()).unwrap();
    } else {
        let saved: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        let owner = uuid::Uuid::parse_str(saved["owner"].as_str().unwrap()).unwrap();
        if phase == "resume" {
            assert_eq!(starting["clients"].as_array().unwrap().len(), 1);
            external.open(false);
            assert!(state()["pending"].as_array().unwrap().is_empty());
            external.awaiting();
            let s = state();
            let pending = &s["pending"][0];
            assert_eq!(pending["label"], "Reconnect fixture");
            assert!(pending["clientKeyFingerprint"].is_null());
            desktop("mcp_clients_decline", json!({"requestId":pending["id"]}));
            external.open(true);
            let s = state();
            assert!(s["pending"].as_array().unwrap().is_empty());
            let client = &s["clients"][0];
            assert_eq!(client["id"], saved["id"]);
            assert_eq!(client["clientKeyFingerprint"], saved["signer"]);
            assert_ne!(client["keyFingerprint"], saved["key"]);
            assert_eq!(
                client["grant"], saved["grant"],
                "Reconnect changed the reviewed grant or its expiry"
            );
            external.denied(&["id"]);
            let (reopened, new_session) = block_on(connect_saved_fixture(
                &app.state::<crate::workspaces::Workspaces>().sole(),
                &app.state::<Profiles>(),
                Some(owner),
            ));
            assert_eq!(reopened, owner);
            assert_ne!(new_session, saved["session"]);
            external.describe_id();
            external.denied(&["placed_at"]);
            desktop("mcp_clients_revoke", json!({"clientId":saved["id"]}));
            external.denied(&["id"]);
        } else {
            assert!(matches!(phase.as_str(), "revoked" | "expired"));
            block_on(connect_saved_fixture(
                &app.state::<crate::workspaces::Workspaces>().sole(),
                &app.state::<Profiles>(),
                Some(owner),
            ));
            external.open(true);
            assert!(state()["pending"].as_array().unwrap().is_empty());
            external.awaiting();
            let s = state();
            let pending = s["pending"].as_array().unwrap();
            assert_eq!(pending.len(), 1);
            assert_ne!(pending[0]["id"], saved["id"]);
            assert_eq!(pending[0]["clientKeyFingerprint"], saved["signer"]);
            assert!(
                s["clients"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|c| c["status"] != "active")
            );
            external.awaiting();
            assert_eq!(state()["pending"].as_array().unwrap().len(), 1);
        }
    }
    external.finish();
    host.abort();
    let _ = block_on(host);
    fs::write(root.join(format!("{phase}.passed")), []).unwrap();
}
