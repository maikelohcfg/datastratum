//! Exercise the public-key challenge, desktop grant IPC, and actual authenticated
//! socket. No synthetic Peer or test-only bypass is involved.
use super::*;
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use std::fmt::Write;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").unwrap();
        text
    })
}

fn connect(e: &Explorer, signer: &Ed25519KeyPair) -> (Client, Pairing) {
    let endpoint = Endpoint::for_state(e._state.path()).unwrap();
    let public = hex(signer.public_key().as_ref());
    let challenge = block_on(Challenge::begin(
        &endpoint,
        "Fixture assistant".into(),
        Some(public),
    ))
    .unwrap();
    let proof = hex(signer.sign(challenge.message().as_bytes()).as_ref());
    block_on(challenge.prove(Some(proof))).unwrap()
}

fn resume(e: &Explorer, signer: &Ed25519KeyPair) -> Client {
    let (client, state) = connect(e, signer);
    assert!(matches!(state, Pairing::Resumed));
    client
}

fn wait_for_close(e: &Explorer, id: &str) {
    let start = Instant::now();
    loop {
        let state = e.ipc(&e.root, "mcp_clients_state", json!({})).unwrap();
        let registered = state["clients"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == id)
            .unwrap();
        if registered["connected"] == false {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn pair_signed(e: &Explorer) -> (Ed25519KeyPair, Client, String) {
    let key_data = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let signer = Ed25519KeyPair::from_pkcs8(key_data.as_ref()).unwrap();
    let (client, Pairing::Code(code)) = connect(e, &signer) else {
        panic!("Expected first use to pair")
    };
    let ipc = |cmd: &str, args: Value| {
        e.ipc(&e.root, cmd, args)
            .unwrap_or_else(|error| panic!("{cmd} failed: {error}"))
    };
    let state = ipc("mcp_clients_state", json!({}));
    let id = state["pending"][0]["id"].as_str().unwrap().to_owned();
    ipc("mcp_clients_confirm", json!({"requestId":id,"code":code}));
    (signer, client, id)
}

/// PostgreSQL's native OID can distinguish a new database with the same name.
pub(super) fn replaced_database(e: &Explorer, server: &Value, replace: impl FnOnce()) {
    let (signer, mut client, id) = pair_signed(e);
    let root = &e.root;
    let ipc = |cmd: &str, args: Value| {
        e.ipc(root, cmd, args)
            .unwrap_or_else(|error| panic!("{cmd} failed: {error}"))
    };
    let scope = ipc(
        "mcp_access_set_inspect",
        json!({"clientId":id, "workspaceId":root, "sessionId":server["sessionId"]}),
    );
    let mut defaults = options(&["schema"], Value::Null);
    defaults["minutes"] = json!("persistent");
    let review = ipc(
        "mcp_access_set_review",
        json!({
            "clientId":id,"workspaceId":root,"scopeId":scope["server"]["id"],
            "selection":{"mode":"selected","databases":["explorer_replaced"],"defaults":defaults,"overrides":[]}
        }),
    );
    let set = ipc(
        "mcp_access_set_grant",
        json!({
            "clientId":id,"workspaceId":root,"reviewId":review["id"],
            "consent":true,"acknowledgeWrite":false,"acknowledgeFuture":false
        }),
    );
    assert_eq!(
        context(&mut client)["connections"][0]["database"],
        "explorer_replaced"
    );
    drop(client);
    wait_for_close(e, &id);
    replace();
    let mut client = resume(e, &signer);
    let stale = context(&mut client);
    assert_eq!(stale["connections"], json!([]));
    assert!(stale["nextStep"].as_str().unwrap().contains("Restore"));
    assert!(!stale.to_string().contains("explorer_replaced"));
    let args = json!({"clientId":id,"id":set["id"]});
    assert!(e.ipc(root, "mcp_access_restore", args.clone()).is_err());
    ipc("mcp_access_forget", args);
    assert!(
        ipc("mcp_clients_state", json!({}))["persistent"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

pub(super) fn exercise(e: &Explorer, key: &str, target: &Value, server: &Value, engine: &str) {
    let (signer, client, id) = pair_signed(e);
    let ipc = |cmd: &str, args: Value| {
        e.ipc(key, cmd, args)
            .unwrap_or_else(|error| panic!("{cmd} failed: {error}"))
    };
    let state = || ipc("mcp_clients_state", json!({}));
    let inspect = || {
        ipc(
            "mcp_access_inspect",
            json!({"clientId":id,"workspaceId":key,"sessionId":target["sessionId"]}),
        )
    };
    let sql = matches!(engine, "mysql" | "mariadb" | "postgresql");
    let mut settings = options(
        if sql { &["schema", "sql"] } else { &["schema"] },
        Value::Null,
    );
    settings["minutes"] = json!("session");
    settings["automaticRelease"] = json!(sql);
    let original = share(e, key, &id, &inspect(), settings);
    let upgraded = ipc(
        "mcp_access_duration",
        json!({"clientId":id,"grantId":original,"minutes":"persistent"}),
    );
    assert_eq!(upgraded["id"], original);
    assert!(upgraded["expiresAt"].is_null());
    assert_eq!(state()["persistent"][0]["active"], true);
    ipc("mcp_client_pause", json!({"clientId":id,"paused":true}));
    drop(client);
    wait_for_close(e, &id);
    assert_eq!(state()["persistent"][0]["active"], false);
    assert_eq!(state()["persistent"][0]["paused"], true);
    // An identically named assistant presenting a different key must pair.
    let data = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let different = Ed25519KeyPair::from_pkcs8(data.as_ref()).unwrap();
    let (stranger, pairing) = connect(e, &different);
    assert!(matches!(pairing, Pairing::Code(_)));
    drop(stranger);
    let mut client = resume(e, &signer);
    assert!(
        block_on(client.assistant(AssistantTool::GetSessionContext {
            after: None,
            limit: None
        }))
        .unwrap()
        .is_err()
    );
    ipc("mcp_client_pause", json!({"clientId":id,"paused":false}));
    // While the old approval is dormant a narrower short grant cannot
    // silently expire back to broader access.
    let scope = inspect();
    assert!(
        e.ipc(
            key,
            "mcp_access_review",
            json!({"clientId":id,"scopeId":scope["id"],"options":options(&["schema"],Value::Null)})
        )
        .is_err()
    );
    let ctx = context(&mut client);
    assert_eq!(
        ctx["connections"].as_array().unwrap().len(),
        1,
        "Restored single {engine}"
    );
    let active = &ctx["connections"][0];
    assert_ne!(active["connection"], original);
    assert_eq!(active["database"], target["database"]);
    assert_eq!(active["duration"], "persistent");
    assert!(active["expiresAt"].is_null());
    assert!(
        block_on(client.catalog(CatalogTool::Objects {
            connection: original
        }))
        .unwrap()
        .is_err()
    );
    if sql {
        let grant = active["sqlGrant"].as_str().unwrap();
        assert_ne!(grant, upgraded["sqlGrantId"]);
        let result = payload(block_on(client.sql(SqlTool::Execute {
            grant: grant.into(),
            sql: "SELECT marker FROM activity".into(),
        })));
        assert!(result["rows"].to_string().contains("beta"));
        block_on(
            client.confirm_stdout(FlushReceipt::Sql(result["result"].as_str().unwrap().into())),
        )
        .unwrap();
        ipc("mcp_sql_revoke", json!({"grantId":grant}));
        drop(client);
        wait_for_close(e, &id);
        client = resume(e, &signer);
        let narrowed = context(&mut client);
        assert_eq!(narrowed["connections"].as_array().unwrap().len(), 1);
        assert!(narrowed["connections"][0]["sqlGrant"].is_null());
        assert_eq!(narrowed["sqlGrants"].as_array().map_or(0, Vec::len), 0);
    }
    let current = state()["persistent"][0]["id"].clone();
    ipc(
        "mcp_access_revoke",
        json!({"clientId":id,"grantId":current}),
    );
    assert_eq!(state()["persistent"], json!([]));

    // A selected set also rebinds as one unit, preserving an exact exclusion.
    let root = &e.root;
    let server_ipc = |cmd: &str, args: Value| {
        e.ipc(root, cmd, args)
            .unwrap_or_else(|error| panic!("{cmd} failed: {error}"))
    };
    let scope = server_ipc(
        "mcp_access_set_inspect",
        json!({"clientId":id,"workspaceId":root,"sessionId":server["sessionId"]}),
    );
    let names = if matches!(engine, "redis" | "valkey") {
        ["0", "3"]
    } else {
        ["explorer_alpha", "explorer_beta"]
    };
    let mut defaults = options(&["schema"], Value::Null);
    defaults["minutes"] = json!("persistent");
    let review = server_ipc(
        "mcp_access_set_review",
        json!({
            "clientId":id,"workspaceId":root,"scopeId":scope["server"]["id"],
            "selection":{"mode":"selected","databases":names,"defaults":defaults,"overrides":[]}
        }),
    );
    let set = server_ipc(
        "mcp_access_set_grant",
        json!({
            "clientId":id,"workspaceId":root,"reviewId":review["id"],
            "consent":true,"acknowledgeWrite":true,"acknowledgeFuture":false
        }),
    );
    let first = context(&mut client);
    assert_eq!(first["connections"].as_array().unwrap().len(), 2);
    let removed = &first["connections"][0];
    server_ipc(
        "mcp_access_revoke",
        json!({"clientId":id,"grantId":removed["connection"]}),
    );
    drop(client);
    wait_for_close(e, &id);
    let mut client = resume(e, &signer);
    let restored = context(&mut client);
    assert_eq!(restored["connections"].as_array().unwrap().len(), 1);
    assert_ne!(restored["connections"][0]["database"], removed["database"]);
    let restored_id = state()["persistent"][0]["id"].clone();
    assert_ne!(restored_id, set["id"]);
    drop(client);
    wait_for_close(e, &id);
    server_ipc("mcp_access_forget", json!({"clientId":id,"id":restored_id}));
    assert_eq!(state()["persistent"], json!([]));
    assert!(matches!(connect(e, &signer).1, Pairing::Code(_)));
}
