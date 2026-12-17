//! The endpoint switch, the installation's port and revocation while off.
use super::{AssistantTrust, store::TrustStore, tests::record};
use datastratum_assistant_endpoint::Store;
use datastratum_core::{McpAssistantEndpointStatus as Status, McpAssistantsState};
use std::{net::TcpListener, path::Path};

const A: &str = "0123456789abcdef0123456789abcdef";

fn port_of(state: &McpAssistantsState) -> u16 {
    state.endpoint.port.unwrap()
}

async fn launched(dir: &Path) -> AssistantTrust {
    let host = AssistantTrust::new(dir.to_owned());
    host.launch().await;
    host
}

#[tokio::test]
async fn never_enabled_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    let state = host.state().await;
    assert_eq!(state.endpoint.status, Status::Off);
    assert!(state.endpoint.port.is_none() && state.trusts.is_empty());
    assert!(!host.end_session("x").await);
    assert!(host.revoke_trust(A).await.is_ok());
    host.set_enabled(false).await;
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn the_first_enable_keeps_its_port_and_off_closes_the_listener() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    let on = host.set_enabled(true).await;
    assert_eq!(on.status, Status::On);
    let port = on.port.unwrap();
    assert!((49152..=65535).contains(&port));
    assert_eq!(
        on.url.as_deref(),
        Some(&*format!("http://127.0.0.1:{port}/mcp"))
    );
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
    let off = host.set_enabled(false).await;
    assert_eq!(off.status, Status::Off);
    assert!(off.url.is_none());
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    assert_eq!(host.set_enabled(true).await.port, Some(port));
    host.shutdown().await;
    drop(host);
    // A relaunch keeps the operator's choice and the port.
    let host = launched(dir.path()).await;
    let state = host.state().await;
    assert_eq!(state.endpoint.status, Status::On);
    assert_eq!(port_of(&state), port);
    host.set_enabled(false).await;
    host.shutdown().await;
    drop(host);
    let host = launched(dir.path()).await;
    assert_eq!(host.state().await.endpoint.status, Status::Off);
}

#[tokio::test]
async fn a_taken_port_keeps_the_endpoint_off_with_the_impostor_warning() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    let port = host.set_enabled(true).await.port.unwrap();
    host.shutdown().await;
    drop(host);
    let squatter = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let host = launched(dir.path()).await;
    let state = host.state().await;
    assert_eq!(state.endpoint.status, Status::PortInUse);
    assert!(state.endpoint.message.is_some() && state.endpoint.warning.is_some());
    assert!(state.endpoint.url.is_none());
    // The port is kept: switching on again tries the same one.
    let again = host.set_enabled(true).await;
    assert_eq!((again.status, again.port), (Status::PortInUse, Some(port)));
    drop(squatter);
    assert_eq!(host.set_enabled(true).await.status, Status::On);
}

#[tokio::test]
async fn stored_trust_is_listed_and_revocable_while_off() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    host.set_enabled(true).await;
    host.set_enabled(false).await;
    host.shutdown().await;
    drop(host);
    TrustStore::open(dir.path())
        .unwrap()
        .save(&record(A))
        .unwrap();
    let host = launched(dir.path()).await;
    let state = host.state().await;
    assert_eq!(state.endpoint.status, Status::Off);
    assert_eq!(state.trusts.len(), 1);
    assert_eq!(state.trusts[0].id, A);
    host.revoke_trust(A).await.unwrap();
    let state = host.state().await;
    assert!(state.trusts.is_empty());
    assert_eq!(state.ended[0].trust_id, A);
    host.shutdown().await;
    drop(host);
    assert!(
        TrustStore::open(dir.path())
            .unwrap()
            .load()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn an_unsaved_revocation_while_off_blocks_the_endpoint_until_saved() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    host.set_enabled(true).await;
    host.set_enabled(false).await;
    host.shutdown().await;
    drop(host);
    TrustStore::open(dir.path())
        .unwrap()
        .save(&record(A))
        .unwrap();
    let host = launched(dir.path()).await;
    assert_eq!(host.state().await.trusts.len(), 1);
    // Only the journal fails: its temporary file cannot be created.
    let blocker = dir
        .path()
        .join("assistant-trust")
        .join("revocations.journal.tmp");
    std::fs::create_dir(&blocker).unwrap();
    assert!(host.revoke_trust(A).await.is_err());
    let view = host.state().await.trusts[0].clone();
    assert!(view.disabled && view.removal_pending && view.restart_restores);
    let refused = host.set_enabled(true).await;
    assert_eq!(refused.status, Status::Failed);
    assert!(
        refused
            .message
            .unwrap()
            .contains("could not save the revocation")
    );
    assert!(refused.url.is_none());
    std::fs::remove_dir(&blocker).unwrap();
    // The next read retries and saves the revocation.
    assert!(host.state().await.trusts.is_empty());
    assert_eq!(host.set_enabled(true).await.status, Status::On);
    assert!(host.state().await.trusts.is_empty());
}

/// One unreadable record cannot block revoking another while the endpoint is off.
#[tokio::test]
async fn revocation_while_off_reads_nothing_first() {
    const B: &str = "fedcba9876543210fedcba9876543210";
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    host.set_enabled(true).await;
    host.set_enabled(false).await;
    host.shutdown().await;
    drop(host);
    {
        let store = TrustStore::open(dir.path()).unwrap();
        store.save(&record(A)).unwrap();
        store.save(&record(B)).unwrap();
    }
    let path = dir.path().join("assistant-trust").join("trust.sqlite");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE families SET record='{}' WHERE id=?1", [B])
        .unwrap();
    let host = launched(dir.path()).await;
    host.revoke_trust(A).await.unwrap();
    host.shutdown().await;
    drop(host);
    let db = rusqlite::Connection::open(&path).unwrap();
    let left: Vec<String> = db
        .prepare("SELECT id FROM families")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(left, [B]);
}

/// Turning the endpoint off when the setting cannot be saved warns, and the next read
/// saves it, so the endpoint does not come back at the next launch.
#[tokio::test]
async fn an_unsaved_switch_off_warns_until_saved() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    assert_eq!(host.set_enabled(true).await.status, Status::On);
    let blocker = dir.path().join("assistant-trust").join("endpoint.json.tmp");
    std::fs::create_dir(&blocker).unwrap();
    let off = host.set_enabled(false).await;
    assert_eq!(off.status, Status::Off);
    assert!(off.warning.unwrap().contains("could not save"));
    assert!(host.state().await.endpoint.warning.is_some());
    std::fs::remove_dir(&blocker).unwrap();
    assert!(host.state().await.endpoint.warning.is_none());
    host.shutdown().await;
    drop(host);
    let host = launched(dir.path()).await;
    assert_eq!(host.state().await.endpoint.status, Status::Off);
    host.shutdown().await;
}

/// Turning sign-in on replaces an "off" that is still waiting to be saved, so a later
/// read cannot switch it off again or hide the warning about a taken port.
#[tokio::test]
async fn turning_on_replaces_an_unsaved_off() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    let port = host.set_enabled(true).await.port.unwrap();
    let blocker = dir.path().join("assistant-trust").join("endpoint.json.tmp");
    std::fs::create_dir(&blocker).unwrap();
    assert!(host.set_enabled(false).await.warning.is_some());
    let squatter = TcpListener::bind(("127.0.0.1", port)).unwrap();
    assert_eq!(host.set_enabled(true).await.status, Status::PortInUse);
    std::fs::remove_dir(&blocker).unwrap();
    for _ in 0..2 {
        let state = host.state().await;
        assert_eq!(state.endpoint.status, Status::PortInUse);
        assert!(state.endpoint.warning.is_some());
    }
    drop(squatter);
    host.shutdown().await;
    drop(host);
    let host = launched(dir.path()).await;
    assert_eq!(host.state().await.endpoint.status, Status::On);
    host.shutdown().await;
}

/// Without the saved port, the assistants set up for it cannot connect again. The
/// operator is told before and after a new port is chosen, and their trust ends.
#[tokio::test]
async fn an_unreadable_port_is_reported_and_ends_the_trust_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    host.set_enabled(true).await;
    host.shutdown().await;
    drop(host);
    TrustStore::open(dir.path())
        .unwrap()
        .save(&record(A))
        .unwrap();
    let settings = dir.path().join("assistant-trust").join("endpoint.json");
    std::fs::write(&settings, "{").unwrap();
    let host = launched(dir.path()).await;
    let state = host.state().await;
    assert_eq!(state.endpoint.status, Status::Failed);
    let message = state.endpoint.message.unwrap();
    assert!(message.contains("chooses a new port"), "{message}");
    let on = host.set_enabled(true).await;
    assert_eq!(on.status, Status::On);
    assert!(on.warning.unwrap().contains("no longer trusted"));
    assert!(host.state().await.trusts.is_empty());
    host.shutdown().await;
    drop(host);
    let host = launched(dir.path()).await;
    let state = host.state().await;
    assert_eq!(
        (state.endpoint.status, state.endpoint.port),
        (Status::On, on.port)
    );
    assert!(state.endpoint.warning.is_none());
    host.shutdown().await;
}

/// A saved port that can be read again later is used, and "off" is saved to it. Until
/// then the operator is told that "off" may not last.
#[cfg(unix)]
#[tokio::test]
async fn settings_that_become_readable_again_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    let port = host.set_enabled(true).await.port.unwrap();
    host.shutdown().await;
    drop(host);
    let settings = dir.path().join("assistant-trust").join("endpoint.json");
    let saved = std::fs::read(&settings).unwrap();
    let hidden = || std::fs::write(&settings, "{").unwrap();
    let back = || std::fs::write(&settings, &saved).unwrap();

    hidden();
    let host = launched(dir.path()).await;
    let off = host.set_enabled(false).await;
    assert_eq!(off.status, Status::Off);
    assert!(off.warning.unwrap().contains("may turn on again"));
    assert!(host.state().await.endpoint.warning.is_some());
    back();
    assert!(host.state().await.endpoint.warning.is_none());
    host.shutdown().await;
    drop(host);
    let host = launched(dir.path()).await;
    assert_eq!(host.state().await.endpoint.status, Status::Off);
    host.shutdown().await;
    drop(host);

    hidden();
    let host = launched(dir.path()).await;
    assert_eq!(host.state().await.endpoint.status, Status::Failed);
    back();
    let on = host.set_enabled(true).await;
    assert_eq!((on.status, on.port), (Status::On, Some(port)));
    assert!(on.warning.is_none());
    host.shutdown().await;
}

/// The report that stored trust could not be read goes away once it can be.
#[tokio::test]
async fn a_repaired_store_is_no_longer_reported() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    host.set_enabled(true).await;
    host.set_enabled(false).await;
    host.shutdown().await;
    drop(host);
    TrustStore::open(dir.path())
        .unwrap()
        .save(&record(A))
        .unwrap();
    let path = dir.path().join("assistant-trust").join("trust.sqlite");
    let run = |sql: &str| {
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(sql, [])
            .unwrap()
    };
    run("UPDATE families SET record='x'||record");
    let host = launched(dir.path()).await;
    assert!(host.state().await.store_error.is_some());
    run("UPDATE families SET record=substr(record, 2)");
    let state = host.state().await;
    assert!(state.store_error.is_none());
    assert_eq!(state.trusts.len(), 1);
    host.shutdown().await;
}

/// A revocation that could not reach the store is an error, not a success.
#[tokio::test]
async fn revoking_without_the_store_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    host.set_enabled(true).await;
    host.set_enabled(false).await;
    host.shutdown().await;
    // Another process owns the store.
    let owner = TrustStore::open(dir.path()).unwrap();
    owner.save(&record(A)).unwrap();
    assert!(host.revoke_trust(A).await.is_err());
    drop(owner);
    // The revocation is kept and saved once the store opens.
    assert!(host.state().await.trusts.is_empty());
    host.shutdown().await;
    drop(host);
    assert!(
        TrustStore::open(dir.path())
            .unwrap()
            .load()
            .unwrap()
            .is_empty()
    );
}

const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWXOEjXk";
const CHALLENGE: &str = "ixTXRNjcs2t268cvWnWX5VszIOQVHn11amyq8l3uFfA";
const REDIRECT: &str = "http://127.0.0.1:45555/callback/x";

fn enc(s: &str) -> String {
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

/// One loopback HTTP/1.1 exchange from this process, as a client of the same user.
/// Returns the status, the head and the body.
async fn http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    use std::io::{Read, Write};
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        request.push_str(&format!("{k}: {v}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    tokio::task::spawn_blocking(move || {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head.to_owned(), body.to_owned())
    })
    .await
    .unwrap()
}

fn field(text: &str, after: &str, until: char) -> String {
    text.split(after)
        .nth(1)
        .unwrap()
        .split(until)
        .next()
        .unwrap()
        .to_owned()
}

/// Through the desktop host: a client registers and opens its sign-in page, the
/// operator types the code and chooses the trust, the client gets its tokens, and its
/// session is refused because trust alone opens no database. Then the operator revokes.
#[tokio::test(flavor = "multi_thread")]
async fn the_operator_signs_in_an_assistant_with_the_typed_code() {
    use datastratum_core::{McpAssistantApproveResult as Result_, McpAssistantTrust};
    let dir = tempfile::tempdir().unwrap();
    let host = launched(dir.path()).await;
    let port = host.set_enabled(true).await.port.unwrap();
    let resource = format!("http://127.0.0.1:{port}/mcp");
    let json = [("Content-Type", "application/json")];
    let registration = format!(
        r#"{{"client_name":"Codex","redirect_uris":["{REDIRECT}"],"token_endpoint_auth_method":"none","grant_types":["authorization_code","refresh_token"],"response_types":["code"],"application_type":"native"}}"#
    );
    let (status, _, body) = http(port, "POST", "/register", &json, &registration).await;
    assert_eq!(status, 201, "{body}");
    let client = field(&body, "\"client_id\":\"", '"');
    let authorize = format!(
        "/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={CHALLENGE}&code_challenge_method=S256&state=st-1&scope=mcp&resource={}",
        enc(&client),
        enc(REDIRECT),
        enc(&resource)
    );
    let (status, _, page) = http(port, "GET", &authorize, &[], "").await;
    assert_eq!(status, 200);
    let shown: String = field(&field(&page, "letter-spacing", '<'), ">", '<')
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    assert_eq!(shown.len(), 6);

    // The operator sees the request without its code.
    let state = host.state().await;
    assert_eq!(state.logins.len(), 1);
    let login = state.logins[0].clone();
    assert_eq!(
        (login.client_name.as_str(), login.attempts_left),
        ("Codex", 3)
    );
    assert_eq!(login.redirect_port, 45555);
    let listed = serde_json::to_string(&state).unwrap();
    assert!(!listed.contains(&shown));
    let wrong = if shown == "000000" {
        "111111"
    } else {
        "000000"
    };
    assert_eq!(
        host.approve(&login.id, wrong, McpAssistantTrust::UntilRevoked)
            .await,
        Result_::WrongCode { attempts_left: 2 }
    );
    assert_eq!(
        host.approve(&login.id, &shown, McpAssistantTrust::UntilRevoked)
            .await,
        Result_::Approved
    );
    assert!(host.state().await.logins.is_empty());

    let (status, head, _) = http(
        port,
        "GET",
        &format!("/authorize/status?login={}", login.id),
        &[],
        "",
    )
    .await;
    assert_eq!(status, 302);
    let code = field(&head, "code=", '&');
    let form = format!(
        "grant_type=authorization_code&code={code}&code_verifier={VERIFIER}&client_id={}&redirect_uri={}&resource={}",
        enc(&client),
        enc(REDIRECT),
        enc(&resource)
    );
    let (status, _, tokens) = http(
        port,
        "POST",
        "/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        &form,
    )
    .await;
    assert_eq!(status, 200, "{tokens}");
    let access = field(&tokens, "\"access_token\":\"", '"');
    let trusts = host.state().await.trusts;
    assert_eq!(trusts.len(), 1);
    assert_eq!(trusts[0].trust, McpAssistantTrust::UntilRevoked);
    assert_eq!(trusts[0].client_name, "Codex");

    // Trust alone opens nothing: the session is refused until the broker is connected.
    let bearer = format!("Bearer {access}");
    let initialize = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
    let (status, head, body) = http(
        port,
        "POST",
        "/mcp",
        &[
            ("Authorization", &bearer),
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
        ],
        initialize,
    )
    .await;
    assert_ne!(status, 200);
    assert!(body.contains("broker_unavailable"), "{status} {body}");
    assert!(!head.to_ascii_lowercase().contains("mcp-session-id"));
    assert!(host.state().await.trusts[0].sessions.is_empty());

    host.revoke_trust(&trusts[0].id).await.unwrap();
    let state = host.state().await;
    assert!(state.trusts.is_empty());
    assert_eq!(state.ended[0].client_name, "Codex");
    host.shutdown().await;
    drop(host);
    // Revoked trust does not return after a restart.
    let host = launched(dir.path()).await;
    assert!(host.state().await.trusts.is_empty());
    host.shutdown().await;
}

/// Register, show the sign-in page, approve with the shown code and fetch the tokens.
/// Returns the access token.
async fn sign_in(host: &AssistantTrust, port: u16) -> String {
    sign_in_as(
        host,
        port,
        "Codex",
        datastratum_core::McpAssistantTrust::UntilRevoked,
    )
    .await
}
async fn sign_in_as(
    host: &AssistantTrust,
    port: u16,
    name: &str,
    trust: datastratum_core::McpAssistantTrust,
) -> String {
    let resource = format!("http://127.0.0.1:{port}/mcp");
    let registration = format!(
        r#"{{"client_name":"{name}","redirect_uris":["{REDIRECT}"],"token_endpoint_auth_method":"none","grant_types":["authorization_code","refresh_token"],"response_types":["code"],"application_type":"native"}}"#
    );
    let json = [("Content-Type", "application/json")];
    let (_, _, body) = http(port, "POST", "/register", &json, &registration).await;
    let client = field(&body, "\"client_id\":\"", '"');
    let authorize = format!(
        "/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={CHALLENGE}&code_challenge_method=S256&state=st-1&scope=mcp&resource={}",
        enc(&client),
        enc(REDIRECT),
        enc(&resource)
    );
    let (_, _, page) = http(port, "GET", &authorize, &[], "").await;
    let shown: String = field(&field(&page, "letter-spacing", '<'), ">", '<')
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    let login = host.state().await.logins[0].id.clone();
    host.approve(&login, &shown, trust).await;
    let (_, head, _) = http(
        port,
        "GET",
        &format!("/authorize/status?login={login}"),
        &[],
        "",
    )
    .await;
    let code = field(&head, "code=", '&');
    let form = format!(
        "grant_type=authorization_code&code={code}&code_verifier={VERIFIER}&client_id={}&redirect_uri={}&resource={}",
        enc(&client),
        enc(REDIRECT),
        enc(&resource)
    );
    let (status, _, tokens) = http(
        port,
        "POST",
        "/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        &form,
    )
    .await;
    assert_eq!(status, 200, "{tokens}");
    field(&tokens, "\"access_token\":\"", '"')
}

/// A trusted session runs the bridge's MCP server in the desktop against the real
/// client registry: it is admitted as a paired client with no grant, lists the same
/// tools, asks the broker for its context, and ends when the operator revokes trust.
#[tokio::test(flavor = "multi_thread")]
async fn a_trusted_session_reaches_the_broker_with_no_grant() {
    use crate::mcp_clients::{McpClients, trusted_links};
    use tauri::Manager;
    let dir = tempfile::tempdir().unwrap();
    let app = tauri::test::mock_builder()
        .manage(crate::workspaces::Workspaces::single(
            crate::Workbench::new(None),
        ))
        .manage(McpClients::new(dir.path().join("clients")))
        .build(crate::desktop_context())
        .unwrap();
    let host = AssistantTrust::new(dir.path().join("private"));
    host.link(trusted_links(app.handle().clone()));
    host.launch().await;
    let port = host.set_enabled(true).await.port.unwrap();
    let access = sign_in(&host, port).await;
    let bearer = format!("Bearer {access}");
    let post = |session: Option<String>, body: &'static str| {
        let bearer = bearer.clone();
        async move {
            let mut headers = vec![
                ("Authorization", bearer.clone()),
                ("Content-Type", "application/json".to_owned()),
                ("Accept", "application/json, text/event-stream".to_owned()),
                ("MCP-Protocol-Version", "2025-06-18".to_owned()),
            ];
            if let Some(s) = session {
                headers.push(("Mcp-Session-Id", s));
            }
            let headers: Vec<(&str, &str)> =
                headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
            http(port, "POST", "/mcp", &headers, body).await
        }
    };
    let (status, head, body) = post(
        None,
        // Signed in as "Codex", but calls itself something else here.
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Claude Code","version":"1"}}}"#,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("datastratum-mcp"), "{body}");
    let session = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("mcp-session-id")
                .then(|| v.trim().to_owned())
        })
        .unwrap();
    let (status, _, _) = post(
        Some(session.clone()),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    )
    .await;
    assert_eq!(status, 202);
    let (status, _, tools) = post(
        Some(session.clone()),
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    )
    .await;
    assert_eq!(status, 200);
    assert!(tools.contains("get_session_context"), "{tools}");
    let (status, _, context) = post(
        Some(session.clone()),
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_session_context","arguments":{}}}"#,
    )
    .await;
    assert_eq!(status, 200, "{context}");
    assert!(context.contains("\"id\":3"), "{context}");

    // Admitted as a paired client with no grant: trust alone opens no database.
    let clients = app.state::<McpClients>();
    let listed = clients.listed_clients();
    assert_eq!(listed.len(), 1, "{context}");
    assert_eq!(listed[0].status, "paired");
    // The operator sees the name approved at sign-in.
    assert_eq!(listed[0].label, "Codex");
    assert!(listed[0].connected && listed[0].grant.is_none());
    assert_eq!(host.state().await.trusts[0].sessions.len(), 1);

    // Revoking the trust ends the session and its desktop link.
    let trust = host.state().await.trusts[0].id.clone();
    host.revoke_trust(&trust).await.unwrap();
    let mut connected = true;
    for _ in 0..200 {
        connected = clients.listed_clients().iter().any(|c| c.connected);
        if !connected {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(!connected);
    let (status, _, _) = post(
        Some(session),
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    )
    .await;
    assert_eq!(status, 401);
    host.shutdown().await;
}

/// An assistant's name in the sign-in approval refuses every character a paired
/// assistant's label refuses (one list, extended by the endpoint).
#[test]
fn assistant_names_refuse_what_paired_labels_refuse() {
    for c in (0..=0x10FFFF).filter_map(char::from_u32) {
        if datastratum_mcp_bridge::deceptive(c) {
            assert!(datastratum_assistant_endpoint::deceptive(c), "{c:?}");
        }
    }
}

/// An assistant's HTTP side: its access token and, once open, its session.
struct Assistant {
    port: u16,
    bearer: String,
    session: Option<String>,
}
impl Assistant {
    async fn post(&self, body: &str) -> (u16, String, String) {
        let mut headers = vec![
            ("Authorization", self.bearer.as_str()),
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
            ("MCP-Protocol-Version", "2025-06-18"),
        ];
        if let Some(session) = &self.session {
            headers.push(("Mcp-Session-Id", session));
        }
        http(self.port, "POST", "/mcp", &headers, body).await
    }
    /// A new conversation with an access token from an earlier sign-in. No code.
    async fn open(port: u16, access: &str) -> Self {
        let mut new = Self {
            port,
            bearer: format!("Bearer {access}"),
            session: None,
        };
        let (status, head, body) = new
            .post(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#)
            .await;
        assert_eq!(status, 200, "{body}");
        new.session = head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("mcp-session-id")
                .then(|| v.trim().to_owned())
        });
        assert!(new.session.is_some());
        let (status, _, _) = new
            .post(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .await;
        assert_eq!(status, 202);
        new
    }
    /// The HTTP status, and the tool's own JSON answer with 200.
    async fn call(&self, tool: &str, arguments: serde_json::Value) -> (u16, serde_json::Value) {
        let request = serde_json::json!({"jsonrpc":"2.0","id":7,"method":"tools/call",
            "params":{"name":tool,"arguments":arguments}});
        let (status, _, body) = self.post(&request.to_string()).await;
        let answer: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
        let content = answer["result"]["content"][0]["text"].as_str();
        (
            status,
            content.map_or(answer.clone(), |t| {
                serde_json::from_str(t).unwrap_or_else(|_| t.into())
            }),
        )
    }
}

/// Trust and database access end to end, on a real SQLite file through the operator's
/// own commands: trust opens no database, a grant belongs to one session, an expired
/// grant ends access but not trust, ending one session leaves the others, and revoking
/// trust ends every session of that assistant only.
#[test]
fn trust_never_widens_database_access() {
    use crate::{
        editor_commands::test_invoke,
        mcp_clients::{self as mcp, McpClients, trusted_links},
        sqlite_file_ipc_tests::{Desktop, request},
        workbench::Workbench,
        workspaces::{Scoped, Workspaces},
    };
    use datastratum_core::{
        McpAccessOptions, McpAssistantTrust, RestrictedReadCaps, SqliteFileIntent,
    };
    use serde_json::json;
    use tauri::Manager;

    let desktop = Desktop::new();
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("trusted-fixture.sqlite");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY); INSERT INTO items VALUES(73);")
        .unwrap();
    let pick = desktop.capture(&path, SqliteFileIntent::Open);
    let opened = test_invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&pick, "read_only"),
    )
    .unwrap();
    let database = opened["receipt"]["sessionId"].as_str().unwrap().to_owned();
    desktop
        .app
        .manage(McpClients::new(desktop.private.path().to_owned()));
    let clients = desktop.app.state::<McpClients>();
    let workspace = desktop.app.state::<Workspaces>().sole().key();
    let app = || desktop.app.handle().clone();
    let workbench = || Scoped::<Workbench>::sole(&desktop.app);
    let trust_dir = desktop.private.path().join("trust");

    tauri::async_runtime::block_on(async {
        let host = AssistantTrust::new(trust_dir);
        host.link(trusted_links(app()));
        host.launch().await;
        let port = host.set_enabled(true).await.port.unwrap();
        let codex = sign_in_as(&host, port, "Codex", McpAssistantTrust::UntilRevoked).await;
        // Another app that signs in under the same name is a separate trust.
        let imitator = sign_in_as(&host, port, "Codex", McpAssistantTrust::Day).await;
        assert_eq!(host.state().await.trusts.len(), 2);

        let a = Assistant::open(port, &codex).await;
        let (status, context) = a.call("get_session_context", json!({})).await;
        assert_eq!(status, 200);
        assert_eq!(context["connections"], json!([]), "{context}");
        let listed = clients.listed_clients();
        assert_eq!(listed.len(), 1);
        let client = listed[0].id.clone();
        let signed_in = listed[0].signed_in.clone().unwrap();
        let state = host.state().await;
        let trust = state
            .trusts
            .iter()
            .find(|t| t.id == signed_in.trust_id)
            .unwrap();
        // The registry and the trust list name the same session.
        assert_eq!(trust.sessions.len(), 1);
        assert_eq!(trust.sessions[0].id, signed_in.session_id);

        // The operator reviews and grants one database to this session.
        let scope = mcp::mcp_access_inspect(
            app(),
            workbench(),
            client.clone(),
            workspace.to_string(),
            database.clone(),
        )
        .await
        .unwrap();
        let options = |minutes| McpAccessOptions {
            permissions: None,
            capabilities: vec!["schema".into(), "sql".into()],
            objects: None,
            minutes,
            caps: RestrictedReadCaps::default(),
            automatic_release: false,
        };
        let review = mcp::mcp_access_review(
            app(),
            workbench(),
            client.clone(),
            scope.id,
            options(15.into()),
            None,
        )
        .await
        .unwrap();
        let grant = mcp::mcp_access_grant(app(), workbench(), client, review.id, true, false)
            .await
            .unwrap();
        let sql = json!({"grant":grant.sql_grant_id.clone().unwrap(),"sql":"SELECT id FROM items"});
        let (_, context) = a.call("get_session_context", json!({})).await;
        assert_eq!(
            context["connections"].as_array().unwrap().len(),
            1,
            "{context}"
        );
        // Trust does not skip the review of a result either.
        let (_, held) = a.call("execute_read_query", sql.clone()).await;
        assert_eq!(held["status"], "pending_review", "{held}");
        assert!(held["rows"].is_null());
        let result = held["result"].as_str().unwrap().to_owned();
        mcp::mcp_sql_release(app(), result.clone()).await.unwrap();
        let (_, released) = a.call("get_query_result", json!({"result": result})).await;
        assert_eq!(released["status"], "released", "{released}");
        assert!(released["rows"].to_string().contains("73"));

        // Neither another conversation of the same trust nor the app with the same
        // name can use it.
        let b = Assistant::open(port, &codex).await;
        let c = Assistant::open(port, &imitator).await;
        for other in [&b, &c] {
            let (_, context) = other.call("get_session_context", json!({})).await;
            assert_eq!(context["connections"], json!([]), "{context}");
            let (status, refused) = other.call("execute_read_query", sql.clone()).await;
            assert_eq!(status, 200);
            assert!(refused["status"].is_null(), "{refused}");
            assert!(!refused.to_string().contains("73"), "{refused}");
        }

        // The grant expires: access stops, the session and its trust stay.
        clients.expire_access(&grant.id);
        let (_, refused) = a.call("execute_read_query", sql.clone()).await;
        assert!(refused["status"].is_null(), "{refused}");
        let (status, context) = a.call("get_session_context", json!({})).await;
        assert_eq!(status, 200);
        assert_eq!(context["connections"], json!([]), "{context}");
        let state = host.state().await;
        let trust = state
            .trusts
            .iter()
            .find(|t| t.id == signed_in.trust_id)
            .unwrap();
        assert!(!trust.disabled);
        assert_eq!(trust.sessions.len(), 2);

        // End one session. The other conversation and the other trust continue.
        assert!(host.end_session(&signed_in.session_id).await);
        assert_eq!(a.call("get_session_context", json!({})).await.0, 404);
        assert_eq!(b.call("get_session_context", json!({})).await.0, 200);
        assert_eq!(c.call("get_session_context", json!({})).await.0, 200);
        // Codex reconnects with what it stored: no sign-in request, and no database.
        let again = Assistant::open(port, &codex).await;
        assert!(host.state().await.logins.is_empty());
        let (_, context) = again.call("get_session_context", json!({})).await;
        assert_eq!(context["connections"], json!([]), "{context}");

        // Revoke the trust: all its sessions end and its token opens nothing. The
        // imitator keeps its own.
        host.revoke_trust(&signed_in.trust_id).await.unwrap();
        assert_eq!(b.call("get_session_context", json!({})).await.0, 401);
        assert_eq!(again.call("get_session_context", json!({})).await.0, 401);
        assert_eq!(c.call("get_session_context", json!({})).await.0, 200);
        for _ in 0..200 {
            if clients.listed_clients().len() == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let left = clients.listed_clients();
        assert_eq!(left.len(), 1);
        assert_ne!(
            left[0].signed_in.as_ref().unwrap().trust_id,
            signed_in.trust_id
        );
        host.shutdown().await;
    });
}

/// The installed Codex CLI and the real companion against this host and the real client
/// registry. The test types the code; the desktop's own window is not involved.
#[cfg(unix)]
#[test]
#[ignore = "Run scripts/mcp_trust_acceptance.py with the Codex CLI installed"]
fn stock_codex_reconnects_on_trust() {
    use crate::{
        editor_commands::test_invoke,
        mcp_clients::{self as mcp, McpClients, trusted_links},
        sqlite_file_ipc_tests::{Desktop, request},
        workbench::Workbench,
        workspaces::{Scoped, Workspaces},
    };
    use datastratum_core::{
        McpAccessOptions, McpAssistantTrust, RestrictedReadCaps, SqliteFileIntent,
    };
    use serde_json::{Value, json};
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Command, Stdio},
    };
    use tauri::Manager;

    let root = std::path::PathBuf::from(std::env::var_os("DS_MCP_ACCEPTANCE_ROOT").unwrap());
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../scripts/mcp_trust_acceptance.py");
    let mut child = Command::new("python3")
        .arg(script)
        .arg("--agent")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut agent = |request: Value| {
        writeln!(input, "{request}").unwrap();
        let mut line = String::new();
        assert!(
            output.read_line(&mut line).unwrap() > 0,
            "The agent stopped"
        );
        serde_json::from_str::<Value>(&line).unwrap()
    };
    macro_rules! call {
        ($thread:expr, $tool:expr, $arguments:expr) => {
            agent(json!({"op":"call","thread":$thread,"tool":$tool,"arguments":$arguments}))
        };
        ($thread:expr) => {
            call!($thread, "get_session_context", json!({}))
        };
    }

    let desktop = Desktop::new();
    let path = root.join("trusted-fixture.sqlite");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY); INSERT INTO items VALUES(73);")
        .unwrap();
    let pick = desktop.capture(&path, SqliteFileIntent::Open);
    let opened = test_invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&pick, "read_only"),
    )
    .unwrap();
    let database = opened["receipt"]["sessionId"].as_str().unwrap().to_owned();
    let state = root.join("state");
    std::fs::create_dir(&state).unwrap();
    desktop.app.manage(McpClients::new(state.clone()));
    let app = || desktop.app.handle().clone();
    mcp::start_mcp_host(app());
    let clients = desktop.app.state::<McpClients>();
    let workspace = desktop.app.state::<Workspaces>().sole().key();
    let workbench = || Scoped::<Workbench>::sole(&desktop.app);

    tauri::async_runtime::block_on(async {
        let start = || async {
            let host = AssistantTrust::new(state.clone());
            host.link(trusted_links(app()));
            host.launch().await;
            host
        };
        let host = start().await;
        let port = host.set_enabled(true).await.port.unwrap();

        // Sign in once. Two conversations then connect without a code or a database.
        let shown = agent(json!({"op":"login","port":port}));
        let login = shown["login"].as_str().unwrap();
        host.approve(
            login,
            shown["code"].as_str().unwrap(),
            McpAssistantTrust::Day,
        )
        .await;
        assert_eq!(agent(json!({"op":"finish"}))["signedIn"], true);
        agent(json!({"op":"start","name":"one","home":"trusted"}));
        for thread in ["a", "b"] {
            agent(json!({"op":"thread","name":"one","thread":thread}));
            assert_eq!(call!(thread)["connections"], json!([]));
        }
        let trusts = host.state().await.trusts;
        assert_eq!((trusts.len(), trusts[0].sessions.len()), (1, 2));
        let trust = trusts[0].id.clone();

        // Grant one database to one conversation. The session that can use it is A or B.
        let client = clients.listed_clients()[0].clone();
        let scope = mcp::mcp_access_inspect(
            app(),
            workbench(),
            client.id.clone(),
            workspace.to_string(),
            database,
        )
        .await
        .unwrap();
        let options = McpAccessOptions {
            permissions: None,
            capabilities: vec!["schema".into(), "sql".into()],
            objects: None,
            minutes: 15.into(),
            caps: RestrictedReadCaps::default(),
            automatic_release: false,
        };
        let review = mcp::mcp_access_review(
            app(),
            workbench(),
            client.id.clone(),
            scope.id,
            options,
            None,
        )
        .await
        .unwrap();
        let grant = mcp::mcp_access_grant(app(), workbench(), client.id, review.id, true, false)
            .await
            .unwrap();
        let sql = json!({"grant":grant.sql_grant_id.clone().unwrap(),"sql":"SELECT id FROM items"});
        let has_access = |context: &Value| context["connections"].as_array().unwrap().len() == 1;
        let (with, without) = if has_access(&call!("a")) {
            ("a", "b")
        } else {
            ("b", "a")
        };
        assert!(has_access(&call!(with)) && !has_access(&call!(without)));
        let held = call!(with, "execute_read_query", sql.clone());
        assert_eq!(held["status"], "pending_review", "{held}");
        let result = held["result"].as_str().unwrap().to_owned();
        mcp::mcp_sql_release(app(), result.clone()).await.unwrap();
        let released = call!(with, "get_query_result", json!({"result":result}));
        assert!(released["rows"].to_string().contains("73"), "{released}");
        let refused = call!(without, "execute_read_query", sql.clone());
        assert!(refused["status"].is_null() && refused["rows"].is_null());

        // The grant expires. The conversation stays connected and trusted.
        clients.expire_access(&grant.id);
        let refused = call!(with, "execute_read_query", sql);
        assert!(refused["status"].is_null() && refused["rows"].is_null());
        assert_eq!(call!(with)["connections"], json!([]));
        assert_eq!(host.state().await.trusts[0].sessions.len(), 2);

        // End one session. The other one is the same session as before.
        let ended = client.signed_in.unwrap().session_id;
        let sessions = host.state().await.trusts[0].sessions.clone();
        let kept = sessions.iter().find(|s| s.id != ended).unwrap().id.clone();
        assert!(host.end_session(&ended).await);
        let left = host.state().await.trusts[0].sessions.clone();
        assert_eq!((left.len(), &left[0].id), (1, &kept));
        assert_eq!(call!(without)["connections"], json!([]));
        assert!(
            host.state().await.trusts[0]
                .sessions
                .iter()
                .any(|s| s.id == kept)
        );

        // The same name through the companion earns nothing: it still has to pair.
        let companion = std::env::current_exe().unwrap();
        let companion = companion
            .ancestors()
            .nth(2)
            .unwrap()
            .join("datastratum-mcp");
        agent(json!({"op":"companion","command":companion,
            "args":["serve","--transport","stdio","--state-dir",state]}));
        agent(json!({"op":"start","name":"pairs","home":"paired"}));
        agent(json!({"op":"thread","name":"pairs","thread":"p"}));
        let asked = call!("p", "list_connections", json!({}));
        assert!(asked["connections"].is_null(), "{asked}");
        let pending = mcp::mcp_clients_state(app().state(), app().state(), app().state())
            .await
            .unwrap()
            .pending;
        assert_eq!(pending.len(), 1, "{asked}");
        assert_eq!(host.state().await.trusts.len(), 1);
        agent(json!({"op":"stop","name":"pairs"}));

        // Codex and the endpoint start again. No new sign-in and no database.
        agent(json!({"op":"stop","name":"one"}));
        host.shutdown().await;
        let host = start().await;
        assert_eq!(host.state().await.endpoint.port, Some(port));
        agent(json!({"op":"start","name":"two","home":"trusted"}));
        for thread in ["c", "d"] {
            agent(json!({"op":"thread","name":"two","thread":thread}));
            assert_eq!(call!(thread)["connections"], json!([]));
        }
        let after = host.state().await;
        assert!(after.logins.is_empty());
        assert_eq!((after.trusts.len(), &after.trusts[0].id), (1, &trust));
        assert_eq!(after.trusts[0].sessions.len(), 2);

        // Revoking the trust ends both, and Codex cannot come back without signing in.
        host.revoke_trust(&trust).await.unwrap();
        assert!(host.state().await.trusts.is_empty());
        for thread in ["c", "d"] {
            assert!(call!(thread)["connections"].is_null());
        }
        agent(json!({"op":"stop","name":"two"}));
        agent(json!({"op":"start","name":"three","home":"trusted"}));
        agent(json!({"op":"thread","name":"three","thread":"e"}));
        assert!(call!("e")["connections"].is_null());
        assert!(host.state().await.trusts.is_empty());
        agent(json!({"op":"stop","name":"three"}));
        host.shutdown().await;
    });
    drop(input);
    assert!(child.wait().unwrap().success());
    std::fs::write(root.join("passed"), b"").unwrap();
}
