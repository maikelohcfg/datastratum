//! Every limit and rejection of ADR-027, exercised over real loopback connections with the
//! native peer-owner check unless a test says otherwise.
mod common;
use common::*;
use datastratum_assistant_endpoint::*;
use serde_json::json;
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{io::AsyncReadExt, io::AsyncWriteExt, net::TcpStream};

#[tokio::test]
async fn publishes_metadata_without_client_id_metadata_documents() {
    let f = fixture().await;
    for path in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
    ] {
        let r = f.http.get(path).await;
        assert_eq!(r.status, 200);
        assert_eq!(r.json()["resource"], f.resource());
        assert_eq!(
            r.json()["authorization_servers"][0],
            format!("http://{}", f.http.host())
        );
    }
    let m = f
        .http
        .get("/.well-known/oauth-authorization-server")
        .await
        .json();
    assert_eq!(m["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(m["token_endpoint_auth_methods_supported"], json!(["none"]));
    assert!(m.get("client_id_metadata_document_supported").is_none());
    assert_eq!(
        f.http.get("/.well-known/openid-configuration").await.status,
        404
    );
    assert!(f.resource().starts_with("http://127.0.0.1:"));
}

#[tokio::test]
async fn rejects_wrong_host_origin_preflight_and_absolute_targets() {
    let f = fixture().await;
    let host = f.http.host();
    let rebinding = f
        .http
        .send(
            "GET",
            "/.well-known/oauth-authorization-server",
            &[("Host", "attacker.example")],
            b"",
        )
        .await;
    assert_eq!(rebinding.status, 421);
    let localhost = f
        .http
        .send(
            "GET",
            "/.well-known/oauth-authorization-server",
            &[("Host", &host.replace("127.0.0.1", "localhost"))],
            b"",
        )
        .await;
    assert_eq!(localhost.status, 421);
    for path in [
        "/mcp",
        "/register",
        "/token",
        "/authorize",
        "/.well-known/oauth-authorization-server",
    ] {
        for origin in ["https://evil.example", "null", &format!("http://{host}")] {
            let r = f
                .http
                .send("POST", path, &[("Origin", origin)], b"{}")
                .await;
            assert_eq!(r.status, 403, "{path} {origin}");
            assert!(r.header("access-control-allow-origin").is_none());
        }
    }
    let pre = f
        .http
        .send(
            "OPTIONS",
            "/mcp",
            &[("Access-Control-Request-Method", "POST")],
            b"",
        )
        .await;
    assert_eq!(pre.status, 405);
    assert!(pre.header("access-control-allow-origin").is_none());
    let absolute = raw(
        f.http.addr,
        format!("GET http://{host}/.well-known/oauth-authorization-server HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    assert_eq!(absolute.status, 400);
    let duplicate = raw(
        f.http.addr,
        format!("GET /.well-known/oauth-authorization-server HTTP/1.1\r\nHost: {host}\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await;
    assert!(duplicate.is_none_or(|r| r.status >= 400));
    assert_eq!(f.http.get("/nothing").await.status, 404);
    assert_eq!(f.http.send("PUT", "/token", &[], b"x").await.status, 405);
}

#[tokio::test]
async fn bounds_request_head_and_body() {
    let f = fixture().await;
    let big = "a".repeat(9 * 1024);
    let r = raw(
        f.http.addr,
        format!("GET /.well-known/oauth-authorization-server HTTP/1.1\r\nHost: {}\r\nX-Pad: {big}\r\nConnection: close\r\n\r\n", f.http.host()).as_bytes(),
    )
    .await;
    assert!(r.is_none_or(|r| r.status == 431), "oversized head accepted");
    let declared = raw(
        f.http.addr,
        format!("POST /register HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", f.http.host(), 256 * 1024 + 1).as_bytes(),
    )
    .await
    .unwrap();
    assert_eq!(declared.status, 413);
    // A chunked body without Content-Length is cut off at the same limit.
    let mut req = format!("POST /token HTTP/1.1\r\nHost: {}\r\nTransfer-Encoding: chunked\r\nContent-Type: application/x-www-form-urlencoded\r\nConnection: close\r\n\r\n", f.http.host()).into_bytes();
    for _ in 0..5 {
        req.extend_from_slice(format!("{:x}\r\n", 64 * 1024).as_bytes());
        req.extend_from_slice(&vec![b'a'; 64 * 1024]);
        req.extend_from_slice(b"\r\n");
    }
    req.extend_from_slice(b"0\r\n\r\n");
    let chunked = raw(f.http.addr, &req).await;
    assert!(chunked.is_none_or(|r| r.status == 413));
}

#[tokio::test]
async fn closes_connections_that_do_not_send_a_head_in_time() {
    let limits = Limits {
        header_timeout: Duration::from_secs(1),
        ..Limits::default()
    };
    let f = fixture_with(limits, Arc::new(MemoryStore::default()), 0).await;
    let mut s = TcpStream::connect(f.http.addr).await.unwrap();
    s.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    let started = std::time::Instant::now();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut buf))
        .await
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(4));
    // An idle kept-alive connection is closed by the same timer.
    let mut s = TcpStream::connect(f.http.addr).await.unwrap();
    s.write_all(
        format!(
            "GET /.well-known/oauth-authorization-server HTTP/1.1\r\nHost: {}\r\n\r\n",
            f.http.host()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let started = std::time::Instant::now();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut buf))
        .await
        .unwrap();
    assert!(buf.starts_with(b"HTTP/1.1 200"));
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[tokio::test]
async fn limits_concurrent_connections() {
    let limits = Limits {
        connections: 4,
        header_timeout: Duration::from_secs(10),
        ..Limits::default()
    };
    let f = fixture_with(limits, Arc::new(MemoryStore::default()), 0).await;
    let mut held = Vec::new();
    for _ in 0..4 {
        let mut s = TcpStream::connect(f.http.addr).await.unwrap();
        s.write_all(b"G").await.unwrap();
        held.push(s);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(raw(f.http.addr, format!("GET /.well-known/oauth-authorization-server HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", f.http.host()).as_bytes()).await.is_none());
    drop(held);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        f.http
            .get("/.well-known/oauth-authorization-server")
            .await
            .status,
        200
    );
}

#[tokio::test]
async fn refuses_a_taken_port() {
    let f = fixture().await;
    let err = start(
        Options::new(f.http.addr.port()),
        Arc::new(TestBroker::default()),
        Arc::new(MemoryStore::default()),
    )
    .await
    .err()
    .unwrap();
    assert!(matches!(err, StartError::PortInUse));
    assert!(err.to_string().contains("Another program"));
}

#[tokio::test]
async fn registration_accepts_only_public_loopback_clients() {
    let f = fixture().await;
    let post = |body: serde_json::Value| {
        let http = &f.http;
        async move {
            http.send(
                "POST",
                "/register",
                &[("Content-Type", "application/json")],
                body.to_string().as_bytes(),
            )
            .await
        }
    };
    assert_eq!(post(json!({"redirect_uris":[REDIRECT]})).await.status, 201);
    for bad in [
        json!({"redirect_uris":["https://example.com/cb"]}),
        json!({"redirect_uris":["http://127.0.0.1/cb"]}),
        json!({"redirect_uris":[]}),
        json!({"redirect_uris":[REDIRECT,REDIRECT,REDIRECT,REDIRECT,REDIRECT]}),
        json!({"redirect_uris":[REDIRECT],"token_endpoint_auth_method":"client_secret_basic"}),
        json!({"redirect_uris":[REDIRECT],"grant_types":["client_credentials"]}),
        json!({"redirect_uris":[REDIRECT],"response_types":["token"]}),
        json!({"redirect_uris":[REDIRECT],"client_name":"bad\u{7}name"}),
        json!({"redirect_uris":[REDIRECT],"client_name":"x".repeat(129)}),
        json!([REDIRECT]),
    ] {
        assert_eq!(post(bad.clone()).await.status, 400, "{bad}");
    }
    let wrong_type = f
        .http
        .send(
            "POST",
            "/register",
            &[("Content-Type", "text/plain")],
            json!({"redirect_uris":[REDIRECT]}).to_string().as_bytes(),
        )
        .await;
    assert_eq!(wrong_type.status, 400);
}

#[tokio::test]
async fn bounds_and_expires_unused_registrations() {
    let limits = Limits {
        registrations: 3,
        ..Limits::default()
    };
    let f = fixture_with(limits, Arc::new(MemoryStore::default()), 0).await;
    for _ in 0..3 {
        f.register().await;
    }
    let r = f
        .http
        .send(
            "POST",
            "/register",
            &[("Content-Type", "application/json")],
            json!({"redirect_uris":[REDIRECT]}).to_string().as_bytes(),
        )
        .await;
    assert_eq!(r.status, 429);
    f.clock.advance(Duration::from_secs(10 * 60 + 1));
    f.sweep().await;
    f.register().await;
}

#[tokio::test]
async fn authorization_requests_are_strict() {
    let f = fixture().await;
    let client = f.register().await;
    let ok = f.authorize_path(&client, "");
    let cases = [
        ok.replace(&enc(&client), "unknown"),
        ok.replace(&enc(REDIRECT), &enc("http://127.0.0.1:45556/callback/x")),
        ok.replace("code_challenge_method=S256", "code_challenge_method=plain"),
        ok.replace(&format!("&code_challenge={CHALLENGE}"), ""),
        ok.replace("response_type=code", "response_type=token"),
        ok.replace(&format!("&resource={}", enc(&f.resource())), ""),
        ok.replace(&enc(&f.resource()), &enc("http://127.0.0.1:1/mcp")),
        ok.replace("scope=mcp", "scope=admin"),
        format!("{ok}&state=again"),
        format!("{ok}&code_challenge=%zz"),
    ];
    for path in cases {
        let r = f.http.get(&path).await;
        assert_eq!(r.status, 400, "{path}");
        assert!(r.header("location").is_none());
    }
    assert!(f.endpoint.pending().is_empty());
}

#[tokio::test]
async fn sign_in_page_is_static_and_the_code_stays_native() {
    let f = fixture().await;
    let client = f.register().await;
    let (login, code, page) = f.browser(&client).await;
    let csp = page.header("content-security-policy").unwrap();
    assert!(csp.contains("default-src 'none'") && csp.contains("frame-ancestors 'none'"));
    assert_eq!(page.header("x-frame-options"), Some("DENY"));
    assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
    assert!(!page.text().to_lowercase().contains("<script"));
    let pending = f.endpoint.pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, login);
    assert_eq!(pending[0].client_name, "Codex");
    assert_eq!(pending[0].redirect_port, 45555);
    assert!(!format!("{pending:?}").contains(&code));
    let events = format!("{:?}", f.broker.events.lock().unwrap());
    assert!(!events.contains(&code));
    // Until a decision the browser keeps waiting on the same code.
    let again = f
        .http
        .get(&format!("/authorize/status?login={login}"))
        .await;
    assert_eq!(again.status, 200);
    assert!(
        again
            .text()
            .contains(&format!("{} {}", &code[..3], &code[3..]))
    );
}

#[tokio::test]
async fn a_wrong_code_cancels_only_that_request() {
    let f = fixture().await;
    let client = f.register().await;
    let (rogue, rogue_code, _) = f.browser(&client).await;
    let (real, real_code, _) = f.browser(&client).await;
    let wrong = if rogue_code == "000000" {
        "000001"
    } else {
        "000000"
    };
    assert_eq!(
        f.endpoint
            .approve(&rogue, &real_code.replace(&real_code, wrong), Trust::Day),
        Err(ApproveError::WrongCode { attempts_left: 2 })
    );
    assert_eq!(
        f.endpoint.approve(&rogue, wrong, Trust::Day),
        Err(ApproveError::WrongCode { attempts_left: 1 })
    );
    assert_eq!(
        f.endpoint.approve(&rogue, wrong, Trust::Day),
        Err(ApproveError::Cancelled)
    );
    assert_eq!(
        f.endpoint.approve(&rogue, &rogue_code, Trust::Day),
        Err(ApproveError::Ended)
    );
    let cancelled = f
        .http
        .get(&format!("/authorize/status?login={rogue}"))
        .await;
    assert_eq!(cancelled.status, 302);
    assert!(
        cancelled
            .header("location")
            .unwrap()
            .contains("error=access_denied")
    );
    assert!(cancelled.header("location").unwrap().contains("state=st-1"));
    // The other request is untouched.
    assert_eq!(f.endpoint.pending().len(), 1);
    f.endpoint.approve(&real, &real_code, Trust::Day).unwrap();
    let approved = f.http.get(&format!("/authorize/status?login={real}")).await;
    assert!(approved.header("location").unwrap().contains("code="));
    assert!(approved.header("location").unwrap().contains(&format!(
        "iss={}",
        enc(&format!("http://{}", f.http.host()))
    )));
}

#[tokio::test]
async fn deny_expiry_and_pending_limit() {
    let f = fixture().await;
    let client = f.register().await;
    let (a, _, _) = f.browser(&client).await;
    f.endpoint.deny(&a);
    let denied = f.http.get(&format!("/authorize/status?login={a}")).await;
    assert!(
        denied
            .header("location")
            .unwrap()
            .contains("error=access_denied")
    );
    assert_eq!(
        f.http
            .get(&format!("/authorize/status?login={a}"))
            .await
            .status,
        400
    );
    for _ in 0..4 {
        f.browser(&client).await;
    }
    let fifth = f.http.get(&f.authorize_path(&client, "")).await;
    assert_eq!(fifth.status, 400);
    assert!(fifth.text().contains("Too many"));
    let (_, _, _) = (0, 0, 0);
    let first = f.endpoint.pending()[0].clone();
    f.clock.advance(Duration::from_secs(5 * 60));
    assert_eq!(
        f.endpoint.approve(&first.id, "123456", Trust::Day),
        Err(ApproveError::Ended)
    );
    let expired = f
        .http
        .get(&format!("/authorize/status?login={}", first.id))
        .await;
    assert!(
        expired
            .header("location")
            .unwrap()
            .contains("error=access_denied")
    );
    f.sweep().await;
    assert!(f.endpoint.pending().is_empty());
}

#[tokio::test]
async fn authorization_codes_are_one_use_pkce_bound_and_short_lived() {
    let f = fixture().await;
    let client = f.register().await;
    let code = f.code_for(&client, Trust::Day).await;
    let wrong = f
        .http
        .form("/token", &format!("grant_type=authorization_code&code={code}&code_verifier={}&client_id={}&redirect_uri={}&resource={}", "a".repeat(43), enc(&client), enc(REDIRECT), enc(&f.resource())))
        .await;
    assert_eq!(wrong.json()["error"], "invalid_grant");
    // The failed attempt consumed the code.
    assert_eq!(
        f.exchange(&client, &code).await.json()["error"],
        "invalid_grant"
    );

    let code = f.code_for(&client, Trust::Day).await;
    f.clock.advance(Duration::from_secs(61));
    assert_eq!(
        f.exchange(&client, &code).await.json()["error"],
        "invalid_grant"
    );

    let code = f.code_for(&client, Trust::Day).await;
    let other = f.register().await;
    assert_eq!(
        f.exchange(&other, &code).await.json()["error"],
        "invalid_grant"
    );

    let code = f.code_for(&client, Trust::Day).await;
    let no_resource = f
        .http
        .form("/token", &format!("grant_type=authorization_code&code={code}&code_verifier={VERIFIER}&client_id={}&redirect_uri={}", enc(&client), enc(REDIRECT)))
        .await;
    assert_eq!(no_resource.json()["error"], "invalid_target");

    let code = f.code_for(&client, Trust::Day).await;
    let basic = f
        .http
        .send(
            "POST",
            "/token",
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("Authorization", "Basic eDp5"),
            ],
            format!("grant_type=authorization_code&code={code}").as_bytes(),
        )
        .await;
    assert_eq!(basic.status, 401);
    let json_body = f
        .http
        .send(
            "POST",
            "/token",
            &[("Content-Type", "application/json")],
            b"{}",
        )
        .await;
    assert_eq!(json_body.json()["error"], "invalid_request");
    assert_eq!(
        f.http.form("/token", "grant_type=password").await.json()["error"],
        "unsupported_grant_type"
    );
    let t = f.login(Trust::Day).await;
    assert_eq!(t.access.len(), 43);
}

#[tokio::test]
async fn tokens_only_in_the_authorization_header() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    let in_query = f
        .http
        .send(
            "POST",
            &format!("/mcp?access_token={}", t.access),
            &[("Content-Type", "application/json")],
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})
                .to_string()
                .as_bytes(),
        )
        .await;
    assert_eq!(in_query.status, 401);
    let www = in_query.header("www-authenticate").unwrap();
    assert!(www.contains("resource_metadata=") && !www.contains("invalid_token"));
    let wrong = f
        .http
        .rpc(
            "not-a-token",
            None,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
        )
        .await;
    assert_eq!(wrong.status, 401);
    assert!(
        wrong
            .header("www-authenticate")
            .unwrap()
            .contains("invalid_token")
    );
    // Records hold digests only.
    let records = f.store.records();
    let stored = serde_json::to_string(&records).unwrap();
    assert!(!stored.contains(&t.access) && !stored.contains(&t.refresh));
    assert_eq!(records[0].refresh.len(), 64);
}

#[tokio::test]
async fn access_tokens_expire_and_refresh_rotates() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    let sid = f.session(&t.access).await;
    f.clock.advance(Duration::from_secs(15 * 60));
    assert_eq!(f.call(&t.access, &sid, "ping").await.status, 401);
    let r = f.refresh(&t.client, &t.refresh).await;
    assert_eq!(r.status, 200);
    let next = r.json();
    let access = next["access_token"].as_str().unwrap();
    assert_ne!(access, t.access);
    assert_ne!(next["refresh_token"].as_str().unwrap(), t.refresh);
    // The session survives a token refresh.
    assert_eq!(f.call(access, &sid, "ping").await.status, 200);
    assert_eq!(
        f.refresh("dsc-other", next["refresh_token"].as_str().unwrap())
            .await
            .json()["error"],
        "invalid_grant"
    );
    let wrong_resource = f
        .http
        .form(
            "/token",
            &format!(
                "grant_type=refresh_token&refresh_token={}&client_id={}&resource={}",
                enc(next["refresh_token"].as_str().unwrap()),
                enc(&t.client),
                enc("http://127.0.0.1:1/mcp")
            ),
        )
        .await;
    assert_eq!(wrong_resource.json()["error"], "invalid_scope");
}

#[tokio::test]
async fn concurrent_refresh_gets_the_same_successor_and_later_reuse_revokes() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    let first = f.refresh(&t.client, &t.refresh).await;
    let replay = f.refresh(&t.client, &t.refresh).await;
    assert_eq!(first.text(), replay.text());
    f.clock.advance(Duration::from_secs(31));
    let reuse = f.refresh(&t.client, &t.refresh).await;
    assert_eq!(reuse.json()["error"], "invalid_grant");
    // Reuse outside the window revoked the whole family.
    let current = first.json()["refresh_token"].as_str().unwrap().to_owned();
    assert_eq!(
        f.refresh(&t.client, &current).await.json()["error"],
        "invalid_grant"
    );
    let access = first.json()["access_token"].as_str().unwrap().to_owned();
    assert_eq!(f.initialize(&access).await.status, 401);
    assert!(f.store.records().is_empty());
    assert!(f.broker.events.lock().unwrap().iter().any(|e| matches!(
        e,
        Event::FamilyEnded {
            reason: "refresh_reuse",
            ..
        }
    )));
}

#[tokio::test]
async fn previous_access_token_survives_one_rotation() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    let sid = f.session(&t.access).await;
    let first = f.refresh(&t.client, &t.refresh).await.json();
    // Another process still holds the earlier access token until it expires.
    assert_eq!(f.call(&t.access, &sid, "ping").await.status, 200);
    let second = f
        .refresh(&t.client, first["refresh_token"].as_str().unwrap())
        .await
        .json();
    assert_eq!(f.call(&t.access, &sid, "ping").await.status, 401);
    assert_eq!(
        f.call(second["access_token"].as_str().unwrap(), &sid, "ping")
            .await
            .status,
        200
    );
}

#[tokio::test]
async fn failed_rotation_writes_issue_nothing() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    f.store.fail_writes(true);
    assert_eq!(f.refresh(&t.client, &t.refresh).await.status, 503);
    f.store.fail_writes(false);
    assert_eq!(f.refresh(&t.client, &t.refresh).await.status, 200);
    f.store.fail_writes(true);
    let client = f.register().await;
    let code = f.code_for(&client, Trust::Day).await;
    assert_eq!(f.exchange(&client, &code).await.status, 503);
    f.store.fail_writes(false);
}

#[tokio::test]
async fn session_only_trust_is_opened_only_by_an_authenticated_initialize() {
    let f = fixture().await;
    let t = f.login(Trust::SessionOnly).await;
    assert!(
        f.store.records().is_empty(),
        "session-only trust is never stored"
    );
    // Probes and other requests never consume it.
    assert_eq!(f.http.get("/mcp").await.status, 401);
    let auth = format!("Bearer {}", t.access);
    assert_eq!(
        f.http
            .send("GET", "/mcp", &[("Authorization", &auth)], b"")
            .await
            .status,
        405
    );
    assert_eq!(
        f.http
            .send("DELETE", "/mcp", &[("Authorization", &auth)], b"")
            .await
            .status,
        400
    );
    assert_eq!(
        f.http
            .send(
                "DELETE",
                "/mcp",
                &[("Authorization", &auth), ("Mcp-Session-Id", "nope")],
                b""
            )
            .await
            .status,
        404
    );
    assert_eq!(
        f.http
            .rpc(
                &t.access,
                None,
                json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .await
            .status,
        400
    );
    assert_eq!(
        f.http
            .rpc(
                &t.access,
                None,
                json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})
            )
            .await
            .status,
        400
    );
    assert_eq!(
        f.http
            .rpc(
                &t.access,
                None,
                json!({"jsonrpc":"2.0","method":"initialize"})
            )
            .await
            .status,
        400
    );
    assert_eq!(
        f.http
            .rpc(
                &t.access,
                None,
                json!([{"jsonrpc":"2.0","id":1,"method":"initialize"}])
            )
            .await
            .status,
        400
    );
    let r = f.refresh(&t.client, &t.refresh).await.json();
    let access = r["access_token"].as_str().unwrap().to_owned();
    let sid = f.session(&access).await;
    let second = f.initialize(&access).await;
    assert_eq!(second.status, 403);
    assert_eq!(second.json()["error"]["message"], "trust_session_in_use");
    assert_eq!(f.call(&access, &sid, "ping").await.status, 200);
    // Ending the one session ends the trust.
    let auth = format!("Bearer {access}");
    assert_eq!(
        f.http
            .send(
                "DELETE",
                "/mcp",
                &[("Authorization", &auth), ("Mcp-Session-Id", &sid)],
                b""
            )
            .await
            .status,
        204
    );
    assert_eq!(f.initialize(&access).await.status, 401);
    assert_eq!(
        f.refresh(&t.client, r["refresh_token"].as_str().unwrap())
            .await
            .json()["error"],
        "invalid_grant"
    );
    assert!(f.endpoint.families().is_empty());
}

#[tokio::test]
async fn day_trust_ends_on_elapsed_or_wall_time() {
    let f = fixture().await;
    let t = f.login(Trust::Day).await;
    let sid = f.session(&t.access).await;
    assert_eq!(
        f.store.records()[0].expires,
        Some(f.store.records()[0].created + 86_400)
    );
    f.clock.advance(Duration::from_secs(14 * 60));
    let fresh = f.refresh(&t.client, &t.refresh).await.json();
    let access = fresh["access_token"].as_str().unwrap().to_owned();
    // Wall time alone reaching the deadline ends trust.
    f.clock.advance_wall(86_400);
    assert_eq!(f.call(&access, &sid, "ping").await.status, 401);
    f.sweep().await;
    assert!(f.endpoint.families().is_empty());
    assert!(
        f.broker
            .closed
            .lock()
            .unwrap()
            .iter()
            .any(|(_, r)| *r == Ended::TrustEnded)
    );
    assert!(f.store.records().is_empty());
    // A refresh can never extend the deadline.
    let g = fixture().await;
    let t = g.login(Trust::Day).await;
    g.clock.advance(Duration::from_secs(86_400 - 60));
    let near = g.refresh(&t.client, &t.refresh).await.json();
    assert!(near["expires_in"].as_u64().unwrap() <= 60);
}

#[tokio::test]
async fn sessions_are_separate_and_bound_to_their_family() {
    let f = fixture().await;
    let a = f.login(Trust::UntilRevoked).await;
    let b = f.login(Trust::UntilRevoked).await;
    let a1 = f.session(&a.access).await;
    let a2 = f.session(&a.access).await;
    let b1 = f.session(&b.access).await;
    let s1 = f.call(&a.access, &a1, "ping").await.json()["result"]["session"].clone();
    let s2 = f.call(&a.access, &a2, "ping").await.json()["result"]["session"].clone();
    assert_ne!(s1, s2);
    // A session ID never works with another family's token.
    assert_eq!(f.call(&b.access, &a1, "ping").await.status, 404);
    assert_eq!(f.call(&a.access, &b1, "ping").await.status, 404);
    assert_eq!(
        f.http
            .rpc(
                &a.access,
                None,
                json!({"jsonrpc":"2.0","id":9,"method":"ping"})
            )
            .await
            .status,
        400
    );
    // Session IDs are not internal IDs.
    assert!(
        f.endpoint
            .sessions()
            .iter()
            .all(|s| s.id != a1 && s.id != a2)
    );
    let notified = f
        .http
        .rpc(
            &a.access,
            Some(&a1),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        )
        .await;
    assert_eq!(notified.status, 202);
    assert_eq!(
        f.broker
            .notifications
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    // Revoking one session leaves the other.
    assert!(f.endpoint.revoke_session(s1.as_str().unwrap()));
    assert_eq!(f.call(&a.access, &a1, "ping").await.status, 404);
    assert_eq!(f.call(&a.access, &a2, "ping").await.status, 200);
    assert!(
        f.broker
            .closed
            .lock()
            .unwrap()
            .contains(&(s1.as_str().unwrap().to_owned(), Ended::Revoked))
    );
    // The client may open a fresh session, which the broker sees as new.
    let a3 = f.session(&a.access).await;
    assert_ne!(
        f.call(&a.access, &a3, "ping").await.json()["result"]["session"],
        s1
    );
}

#[tokio::test]
async fn revoking_trust_cancels_in_flight_work_in_every_session() {
    let f = Arc::new(fixture().await);
    let t = f.login(Trust::UntilRevoked).await;
    let s1 = f.session(&t.access).await;
    let s2 = f.session(&t.access).await;
    let family = f.endpoint.families()[0].id.clone();
    let (g, token, sid) = (f.clone(), t.access.clone(), s1.clone());
    let slow = tokio::spawn(async move { g.call(&token, &sid, "slow").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    f.endpoint.revoke_family(&family).await.unwrap();
    let r = tokio::time::timeout(Duration::from_secs(5), slow)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(r.status, 401);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        f.broker.cancelled.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(f.call(&t.access, &s2, "ping").await.status, 401);
    let closed = f.broker.closed.lock().unwrap().clone();
    assert_eq!(
        closed
            .iter()
            .filter(|(_, r)| *r == Ended::TrustEnded)
            .count(),
        2
    );
    assert_eq!(
        f.refresh(&t.client, &t.refresh).await.json()["error"],
        "invalid_grant"
    );
    assert!(f.store.records().is_empty());
}

#[tokio::test]
async fn revoking_one_session_cancels_only_its_work() {
    let f = Arc::new(fixture().await);
    let t = f.login(Trust::UntilRevoked).await;
    let s1 = f.session(&t.access).await;
    let s2 = f.session(&t.access).await;
    let internal = f.call(&t.access, &s1, "ping").await.json()["result"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let (g, token, sid) = (f.clone(), t.access.clone(), s1.clone());
    let slow = tokio::spawn(async move { g.call(&token, &sid, "slow").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    f.endpoint.revoke_session(&internal);
    assert_eq!(slow.await.unwrap().status, 404);
    assert_eq!(f.call(&t.access, &s2, "ping").await.status, 200);
}

#[tokio::test]
async fn failed_revocation_write_still_disables_and_retries() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    let family = f.endpoint.families()[0].id.clone();
    f.store.fail_writes(true);
    assert!(f.endpoint.revoke_family(&family).await.is_err());
    assert_eq!(f.initialize(&t.access).await.status, 401);
    assert_eq!(
        f.refresh(&t.client, &t.refresh).await.json()["error"],
        "invalid_grant"
    );
    assert!(f.endpoint.families()[0].disabled);
    assert_eq!(f.store.records().len(), 1);
    f.store.fail_writes(false);
    f.sweep().await;
    assert!(f.store.records().is_empty());
    assert!(f.endpoint.families().is_empty());
}

#[tokio::test]
async fn bounds_responses_versions_and_sessions_per_family() {
    let limits = Limits {
        sessions_per_family: 2,
        ..Limits::default()
    };
    let f = fixture_with(limits, Arc::new(MemoryStore::default()), 0).await;
    let t = f.login(Trust::UntilRevoked).await;
    let sid = f.session(&t.access).await;
    let big = f.call(&t.access, &sid, "big").await;
    assert_eq!(big.json()["error"]["message"], "response_too_large");
    let auth = format!("Bearer {}", t.access);
    let old = f
        .http
        .send(
            "POST",
            "/mcp",
            &[
                ("Authorization", &auth),
                ("Mcp-Session-Id", &sid),
                ("MCP-Protocol-Version", "2024-11-05"),
                ("Content-Type", "application/json"),
            ],
            json!({"jsonrpc":"2.0","id":2,"method":"ping"})
                .to_string()
                .as_bytes(),
        )
        .await;
    assert_eq!(old.status, 400);
    f.session(&t.access).await;
    let third = f.initialize(&t.access).await;
    assert_eq!(third.json()["error"]["message"], "too_many_sessions");
}

#[tokio::test]
async fn broker_refusal_ends_the_session() {
    let f = fixture().await;
    let t = f.login(Trust::SessionOnly).await;
    f.broker
        .refuse
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let r = f.initialize(&t.access).await;
    assert_eq!(r.status, 403);
    assert_eq!(r.json()["error"]["message"], "desktop_refused");
    assert!(f.endpoint.sessions().is_empty());
    // A refused session-only family has been consumed and ended.
    assert!(f.endpoint.families().is_empty());
}

#[tokio::test]
async fn restart_restores_remembered_trust_but_no_session() {
    let store = Arc::new(MemoryStore::default());
    let f = fixture_with(Limits::default(), store.clone(), 0).await;
    let port = f.http.addr.port();
    let keep = f.login(Trust::UntilRevoked).await;
    let once = f.login(Trust::SessionOnly).await;
    let sid = f.session(&keep.access).await;
    f.endpoint.stop().await;
    let g = fixture_with(Limits::default(), store.clone(), port).await;
    assert_eq!(g.call(&keep.access, &sid, "ping").await.status, 404);
    assert_eq!(
        g.refresh(&once.client, &once.refresh).await.json()["error"],
        "invalid_grant"
    );
    let r = g.refresh(&keep.client, &keep.refresh).await;
    assert_eq!(r.status, 200);
    let access = r.json()["access_token"].as_str().unwrap().to_owned();
    g.session(&access).await;
    assert_eq!(g.endpoint.families().len(), 1);
}

#[tokio::test]
async fn dropping_the_endpoint_ends_sessions() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    f.session(&t.access).await;
    let broker = f.broker.clone();
    let addr = f.http.addr;
    drop(f);
    assert!(
        broker
            .closed
            .lock()
            .unwrap()
            .iter()
            .any(|(_, r)| *r == Ended::Shutdown)
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(TcpStream::connect(addr).await.is_err());
}

#[tokio::test]
async fn a_burst_of_rotations_replays_the_latest_successor() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    // Three conversations refresh one after another, each with the token it read.
    let r1 = f.refresh(&t.client, &t.refresh).await.json();
    let r2 = f
        .refresh(&t.client, r1["refresh_token"].as_str().unwrap())
        .await
        .json();
    let r3 = f
        .refresh(&t.client, r2["refresh_token"].as_str().unwrap())
        .await;
    // A process still holding the original token, three rotations old, catches up.
    let stale = f.refresh(&t.client, &t.refresh).await;
    assert_eq!(stale.status, 200);
    assert_eq!(stale.text(), r3.text());
    let events = f.broker.events.lock().unwrap().clone();
    assert!(events.iter().any(|e| matches!(
        e,
        Event::TokenRefresh {
            outcome: "replayed",
            ..
        }
    )));
    assert!(!format!("{events:?}").contains(&t.refresh));
    // Outside the window an old token is reuse.
    f.clock.advance(Duration::from_secs(31));
    assert_eq!(
        f.refresh(&t.client, r1["refresh_token"].as_str().unwrap())
            .await
            .json()["error"],
        "invalid_grant"
    );
    f.until_no_families().await;
}

#[tokio::test]
async fn an_old_listed_token_after_a_new_rotation_revokes() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    // The original token is replaced now and stays in the recent list.
    let r1 = f.refresh(&t.client, &t.refresh).await.json();
    f.clock.advance(Duration::from_secs(60));
    // A legitimate rotation a minute later opens a window for r1's token only.
    let r2 = f
        .refresh(&t.client, r1["refresh_token"].as_str().unwrap())
        .await
        .json();
    assert!(r2["refresh_token"].is_string());
    // The original token, replaced a minute ago, arrives just after that rotation.
    let stolen = f.refresh(&t.client, &t.refresh).await;
    assert_eq!(stolen.json()["error"], "invalid_grant");
    f.until_no_families().await;
    let events = f.broker.events.lock().unwrap().clone();
    assert!(events.iter().any(|e| matches!(
        e,
        Event::TokenRefresh {
            outcome: "reuse",
            ..
        }
    )));
    // Nothing issued to anyone in that family works any more.
    let live = f
        .refresh(&t.client, r2["refresh_token"].as_str().unwrap())
        .await;
    assert_eq!(live.json()["error"], "invalid_grant");
}

/// Sends an authenticated `initialize` and closes the connection before the answer.
async fn abandon_initialize(f: &Fixture, token: &str) {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
        f.http.host(),
        body.len()
    );
    let mut s = TcpStream::connect(f.http.addr).await.unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    // Wait until the broker has the session, then go away.
    for _ in 0..100 {
        if !f.endpoint.sessions().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !f.endpoint.sessions().is_empty(),
        "the initialize never reached the broker"
    );
    drop(s);
}

async fn until_no_sessions(f: &Fixture) {
    for _ in 0..200 {
        if f.endpoint.sessions().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{} sessions remain", f.endpoint.sessions().len());
}

#[tokio::test]
async fn an_abandoned_initialize_leaves_no_session() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    f.broker.open_slow.store(true, Ordering::SeqCst);
    for _ in 0..3 {
        abandon_initialize(&f, &t.access).await;
        until_no_sessions(&f).await;
    }
    let closed = f.broker.closed.lock().unwrap().clone();
    assert_eq!(closed.len(), 3);
    assert!(closed.iter().all(|(_, r)| *r == Ended::Client));
    // Abandoned opens do not use up the per-family session limit, and trust remains.
    f.broker.open_slow.store(false, Ordering::SeqCst);
    assert_eq!(f.endpoint.families().len(), 1);
    f.session(&t.access).await;
}

#[tokio::test]
async fn an_abandoned_initialize_ends_session_only_trust() {
    let f = fixture().await;
    let t = f.login(Trust::SessionOnly).await;
    f.broker.open_slow.store(true, Ordering::SeqCst);
    abandon_initialize(&f, &t.access).await;
    until_no_sessions(&f).await;
    // The one session it allowed has ended, visibly, and so has the trust.
    assert_eq!(f.broker.closed.lock().unwrap().len(), 1);
    assert!(f.endpoint.families().is_empty());
    assert_eq!(f.initialize(&t.access).await.status, 401);
}

#[tokio::test]
async fn an_initialize_answer_over_the_limit_leaves_no_session() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    f.broker.open_big.store(true, Ordering::SeqCst);
    let r = f.initialize(&t.access).await;
    assert_eq!(r.json()["error"]["message"], "response_too_large");
    assert!(r.header("mcp-session-id").is_none());
    assert!(f.endpoint.sessions().is_empty());
    assert_eq!(f.broker.closed.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_failed_revocation_removal_does_not_return_after_restart() {
    let store = Arc::new(MemoryStore::default());
    let f = fixture_with(Limits::default(), store.clone(), 0).await;
    let port = f.http.addr.port();
    let t = f.login(Trust::UntilRevoked).await;
    let family = f.endpoint.families()[0].id.clone();
    store.fail_removals(true);
    // The revocation is durable once marked; only the removal is still owed.
    assert!(f.endpoint.revoke_family(&family).await.is_ok());
    let view = f.endpoint.families()[0].clone();
    assert!(view.disabled && view.removal_pending && !view.restart_restores);
    // The record stays, but marked revoked before the removal was attempted.
    assert!(store.records().iter().all(|r| r.revoked));
    f.endpoint.stop().await;
    let g = fixture_with(Limits::default(), store.clone(), port).await;
    assert!(g.endpoint.families().is_empty());
    assert_eq!(
        g.refresh(&t.client, &t.refresh).await.json()["error"],
        "invalid_grant"
    );
    assert_eq!(g.initialize(&t.access).await.status, 401);
    store.fail_removals(false);
    g.sweep().await;
    assert!(store.records().is_empty());
}

#[tokio::test]
async fn session_only_trust_ends_when_idle() {
    // Access tokens outlive the idle limit here, so only idleness can end the trust.
    let limits = Limits {
        access_ttl: Duration::from_secs(4 * 60 * 60),
        ..Limits::default()
    };
    let f = fixture_with(limits, Arc::new(MemoryStore::default()), 0).await;
    let t = f.login(Trust::SessionOnly).await;
    let sid = f.session(&t.access).await;
    // Requests keep it alive.
    f.clock.advance(Duration::from_secs(25 * 60));
    assert_eq!(f.call(&t.access, &sid, "ping").await.status, 200);
    f.clock.advance(Duration::from_secs(25 * 60));
    f.sweep().await;
    assert_eq!(f.endpoint.families().len(), 1);
    // A refresh is not use.
    let r = f.refresh(&t.client, &t.refresh).await.json();
    let access = r["access_token"].as_str().unwrap().to_owned();
    f.clock.advance(Duration::from_secs(6 * 60));
    f.sweep().await;
    assert!(f.endpoint.families().is_empty());
    let closed = f.broker.closed.lock().unwrap().clone();
    assert_eq!(closed, vec![(closed[0].0.clone(), Ended::Idle)]);
    assert_eq!(f.call(&access, &sid, "ping").await.status, 401);
    assert!(
        f.broker
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::FamilyEnded { reason: "idle", .. }))
    );
}

#[tokio::test]
async fn unused_session_only_trust_ends_when_idle() {
    let f = fixture().await;
    f.login(Trust::SessionOnly).await;
    f.clock.advance(Duration::from_secs(31 * 60));
    f.sweep().await;
    assert!(f.endpoint.families().is_empty());
}

fn slow_store_limits() -> Limits {
    Limits {
        store_timeout: Duration::from_millis(200),
        ..Limits::default()
    }
}

async fn until_store(store: &MemoryStore, check: impl Fn(&[FamilyRecord]) -> bool) {
    for _ in 0..300 {
        if check(&store.records()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the store never settled: {:?}", store.records().len());
}

#[tokio::test]
async fn a_late_rotation_write_is_replaced_by_the_committed_record() {
    let store = Arc::new(MemoryStore::default());
    let f = fixture_with(slow_store_limits(), store.clone(), 0).await;
    let t = f.login(Trust::UntilRevoked).await;
    let committed = store.records()[0].clone();
    store.delay_saves(Duration::from_millis(500));
    let r = f.refresh(&t.client, &t.refresh).await;
    assert_eq!(r.status, 503);
    // The late save lands, then the slot writes back what memory holds.
    tokio::time::sleep(Duration::from_millis(400)).await;
    store.delay_saves(Duration::ZERO);
    until_store(&store, |r| r.len() == 1 && r[0] == committed).await;
    // Nothing was issued, so the client's token is still the current one.
    let again = f.refresh(&t.client, &t.refresh).await;
    assert_eq!(again.status, 200);
    let next = store.records()[0].clone();
    assert_eq!(
        next.refresh,
        text_digest(again.json()["refresh_token"].as_str().unwrap())
    );
}

#[tokio::test]
async fn a_revocation_during_a_late_write_lands_after_it() {
    let store = Arc::new(MemoryStore::default());
    // Without a mark, only the family's write slot orders the revocation after the
    // late save.
    store.without_marks(true);
    let f = fixture_with(slow_store_limits(), store.clone(), 0).await;
    let t = f.login(Trust::UntilRevoked).await;
    let family = f.endpoint.families()[0].id.clone();
    store.delay_saves(Duration::from_millis(500));
    let refresh = f.refresh(&t.client, &t.refresh);
    let revoke = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        // Ends the family in memory at once; the durable write waits for the slot.
        let revoked = f.endpoint.revoke_family(&family).await;
        assert_eq!(f.initialize(&t.access).await.status, 401);
        revoked
    };
    let (r, revoked) = tokio::join!(refresh, revoke);
    assert_eq!(r.status, 503);
    // Waiting for the slot is bounded, so the revocation may not be durable yet. Once
    // the family view says it is, the store never again holds a live record of the
    // family, even for a moment: a crash then would restore it.
    if revoked.is_err() {
        for _ in 0..300 {
            if f.endpoint
                .families()
                .first()
                .is_none_or(|v| !v.restart_restores)
            {
                break;
            }
            f.sweep().await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    assert!(
        f.endpoint
            .families()
            .first()
            .is_none_or(|v| !v.restart_restores)
    );
    for _ in 0..70 {
        assert!(store.records().iter().all(|r| r.revoked));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    store.delay_saves(Duration::ZERO);
    // The late save of the rotation can never overwrite the revocation.
    until_store(&store, |r| r.is_empty()).await;
    f.until_no_families().await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(store.records().is_empty());
    let port = f.http.addr.port();
    f.endpoint.stop().await;
    let g = fixture_with(Limits::default(), store.clone(), port).await;
    assert!(g.endpoint.families().is_empty());
    assert_eq!(
        g.refresh(&t.client, &t.refresh).await.json()["error"],
        "invalid_grant"
    );
    // In the order the writes landed, no live save follows the revocation.
    let writes = store.writes(&family);
    let revoked = writes.iter().position(|w| *w == "revoked").unwrap();
    assert!(!writes[revoked..].contains(&"live"), "{writes:?}");
}

#[tokio::test]
async fn a_late_sign_in_write_is_removed() {
    let store = Arc::new(MemoryStore::default());
    let f = fixture_with(slow_store_limits(), store.clone(), 0).await;
    store.delay_saves(Duration::from_millis(500));
    let client = f.register().await;
    let auth = f.code_for(&client, Trust::UntilRevoked).await;
    let r = f.exchange(&client, &auth).await;
    assert_eq!(r.status, 503);
    assert!(f.endpoint.families().is_empty());
    tokio::time::sleep(Duration::from_millis(400)).await;
    store.delay_saves(Duration::ZERO);
    until_store(&store, |r| r.is_empty()).await;
}

/// Send a token request and hang up while the store still writes.
async fn send_and_leave(f: &Fixture, body: &str) {
    let request = format!(
        "POST /token HTTP/1.1\r\nHost: {}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
        f.http.host(),
        body.len()
    );
    let mut s = tokio::net::TcpStream::connect(f.http.addr).await.unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut s, request.as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
}

fn refresh_body(f: &Fixture, t: &Tokens) -> String {
    format!(
        "grant_type=refresh_token&refresh_token={}&client_id={}&resource={}",
        enc(&t.refresh),
        enc(&t.client),
        enc(&f.resource())
    )
}

/// The client disconnects while its rotation is being saved and the operator then
/// revokes. With and without a store that marks revocations, no live save may follow.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_refresh_cannot_undo_a_revocation() {
    for marks in [true, false] {
        let store = Arc::new(MemoryStore::default());
        store.without_marks(!marks);
        let f = fixture_with(Limits::default(), store.clone(), 0).await;
        let t = f.login(Trust::UntilRevoked).await;
        let family = f.endpoint.families()[0].id.clone();
        store.delay_saves(Duration::from_millis(600));
        send_and_leave(&f, &refresh_body(&f, &t)).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        f.endpoint.revoke_family(&family).await.unwrap();
        assert_eq!(f.initialize(&t.access).await.status, 401);
        f.until_no_families().await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        store.delay_saves(Duration::ZERO);
        assert!(store.records().is_empty());
        // The slot alone kept the order: the store never had to refuse a late save.
        let writes = store.writes(&family);
        assert_eq!(writes.last(), Some(&"removed"), "{writes:?}");
        assert!(!writes.contains(&"late"), "{writes:?}");
        let port = f.http.addr.port();
        f.endpoint.stop().await;
        let g = fixture_with(Limits::default(), store.clone(), port).await;
        assert!(g.endpoint.families().is_empty());
        assert_eq!(g.initialize(&t.access).await.status, 401);
    }
}

/// A rotation whose client went away issues nothing, so the stored record goes back to
/// the one the client still holds tokens for.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_refresh_leaves_the_committed_record() {
    let store = Arc::new(MemoryStore::default());
    let f = fixture_with(Limits::default(), store.clone(), 0).await;
    let t = f.login(Trust::UntilRevoked).await;
    let before = store.records();
    store.delay_saves(Duration::from_millis(300));
    send_and_leave(&f, &refresh_body(&f, &t)).await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    store.delay_saves(Duration::ZERO);
    assert_eq!(store.records(), before);
    assert_eq!(f.refresh(&t.client, &t.refresh).await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_sign_in_leaves_no_stored_trust() {
    let store = Arc::new(MemoryStore::default());
    let f = fixture_with(Limits::default(), store.clone(), 0).await;
    let client = f.register().await;
    let code = f.code_for(&client, Trust::UntilRevoked).await;
    store.delay_saves(Duration::from_millis(400));
    let body = format!(
        "grant_type=authorization_code&code={code}&code_verifier={VERIFIER}&client_id={}&redirect_uri={}&resource={}",
        enc(&client),
        enc(REDIRECT),
        enc(&f.resource())
    );
    send_and_leave(&f, &body).await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(f.endpoint.families().is_empty());
    assert!(store.records().is_empty());
}

/// Turning the endpoint off aborts its connections. Their writes are settled before
/// `stop` returns, so a removal afterwards is the last write.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_settles_running_writes() {
    let store = Arc::new(MemoryStore::default());
    let f = Arc::new(fixture_with(Limits::default(), store.clone(), 0).await);
    let t = f.login(Trust::UntilRevoked).await;
    let family = f.endpoint.families()[0].id.clone();
    let client = f.register().await;
    let code = f.code_for(&client, Trust::UntilRevoked).await;
    let before = store.records();
    store.delay_saves(Duration::from_millis(400));
    let refresh = {
        let (f, t) = (f.clone(), t.clone());
        tokio::spawn(async move { f.http.form("/token", &refresh_body(&f, &t)).await })
    };
    let exchange = {
        let f = f.clone();
        tokio::spawn(async move { f.exchange(&client, &code).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    refresh.abort();
    exchange.abort();
    let _ = (refresh.await, exchange.await);
    let Ok(f) = Arc::try_unwrap(f) else {
        panic!("still in use")
    };
    f.endpoint.stop().await;
    assert_eq!(store.records(), before);
    store.remove(&family).unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(store.records().is_empty());
    assert!(!store.writes(&family).contains(&"late"));
}

#[tokio::test]
async fn an_initialize_error_leaves_no_session() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    f.broker.open_error.store(true, Ordering::SeqCst);
    let r = f.initialize(&t.access).await;
    assert_eq!(r.json()["error"]["message"], "bad");
    assert!(r.header("mcp-session-id").is_none());
    assert!(f.endpoint.sessions().is_empty());
    assert_eq!(f.broker.closed.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_last_answer_is_delivered_and_ends_only_its_session() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    let (one, other) = (f.session(&t.access).await, f.session(&t.access).await);
    let r = f.call(&t.access, &one, "last").await;
    assert_eq!(r.status, 200);
    assert!(r.json().get("result").is_some());
    assert_eq!(f.call(&t.access, &one, "ping").await.status, 404);
    assert_eq!(f.call(&t.access, &other, "ping").await.status, 200);
    assert_eq!(f.broker.closed.lock().unwrap()[0].1, Ended::Disconnected);
    // Trust is untouched: the client opens a new session.
    f.session(&t.access).await;
}

/// After a restart only the wall clock is left, so a clock set back must not extend
/// 24-hour trust. Trust for another address can never be used and is removed.
#[tokio::test]
async fn restart_drops_trust_for_a_reset_clock_or_another_address() {
    for case in ["clock", "address"] {
        let store = Arc::new(MemoryStore::default());
        let f = fixture_with(Limits::default(), store.clone(), 0).await;
        let port = f.http.addr.port();
        f.login(Trust::Day).await;
        f.endpoint.stop().await;
        assert_eq!(store.records().len(), 1);
        let clock = ManualClock::new();
        if case == "clock" {
            clock.set_back(3600);
        }
        let options = Options {
            port: if case == "clock" { port } else { 0 },
            limits: Limits::default(),
            clock,
        };
        let g = start(options, Arc::new(TestBroker::default()), store.clone())
            .await
            .unwrap();
        assert!(g.families().is_empty(), "{case}");
        assert!(store.records().is_empty(), "{case}");
    }
}

#[tokio::test]
async fn every_session_ends_when_idle_but_remembered_trust_remains() {
    let limits = Limits {
        access_ttl: Duration::from_secs(4 * 60 * 60),
        ..Limits::default()
    };
    let f = fixture_with(limits, Arc::new(MemoryStore::default()), 0).await;
    let t = f.login(Trust::UntilRevoked).await;
    let idle = f.session(&t.access).await;
    let used = f.session(&t.access).await;
    f.clock.advance(Duration::from_secs(20 * 60));
    assert_eq!(f.call(&t.access, &used, "ping").await.status, 200);
    f.clock.advance(Duration::from_secs(11 * 60));
    f.sweep().await;
    assert_eq!(f.call(&t.access, &idle, "ping").await.status, 404);
    assert_eq!(f.call(&t.access, &used, "ping").await.status, 200);
    let closed = f.broker.closed.lock().unwrap().clone();
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].1, Ended::Idle);
    // Trust is untouched; the client opens a new session.
    assert_eq!(f.endpoint.families().len(), 1);
    f.session(&t.access).await;
}

#[tokio::test]
async fn nothing_ends_as_idle_while_a_request_runs() {
    let limits = Limits {
        access_ttl: Duration::from_secs(4 * 60 * 60),
        ..Limits::default()
    };
    let f = Arc::new(fixture_with(limits, Arc::new(MemoryStore::default()), 0).await);
    let t = f.login(Trust::SessionOnly).await;
    let sid = f.session(&t.access).await;
    let running = {
        let (f, access, sid) = (f.clone(), t.access.clone(), sid.clone());
        tokio::spawn(async move { f.call(&access, &sid, "slow").await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    f.clock.advance(Duration::from_secs(40 * 60));
    f.sweep().await;
    assert_eq!(f.endpoint.families().len(), 1);
    assert_eq!(f.endpoint.sessions().len(), 1);
    // The request ends (its connection closes); idleness counts from then.
    running.abort();
    let _ = running.await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    f.clock.advance(Duration::from_secs(29 * 60));
    f.sweep().await;
    assert_eq!(f.endpoint.families().len(), 1);
    f.clock.advance(Duration::from_secs(2 * 60));
    f.sweep().await;
    assert!(f.endpoint.families().is_empty());
}

#[tokio::test]
async fn an_unsaved_revocation_stays_disabled_and_visible_until_a_write_succeeds() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    let family = f.endpoint.families()[0].id.clone();
    f.store.fail_writes(true);
    assert!(f.endpoint.revoke_family(&family).await.is_err());
    let view = f.endpoint.families()[0].clone();
    assert!(view.disabled && view.removal_pending && view.restart_restores);
    // Retries keep failing: still disabled, still visible, reported once.
    f.sweep().await;
    f.sweep().await;
    let view = f.endpoint.families()[0].clone();
    assert!(view.disabled && view.restart_restores);
    assert_eq!(
        f.refresh(&t.client, &t.refresh).await.json()["error"],
        "invalid_grant"
    );
    assert_eq!(f.initialize(&t.access).await.status, 401);
    let warnings = f
        .broker
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, Event::RevocationNotDurable { .. }))
        .count();
    assert_eq!(warnings, 1);
    // Only the removal fails now: the marker is stored, so a restart no longer restores.
    f.store.fail_writes(false);
    f.store.fail_removals(true);
    f.sweep().await;
    let view = f.endpoint.families()[0].clone();
    assert!(view.removal_pending && !view.restart_restores);
    f.store.fail_removals(false);
    f.sweep().await;
    assert!(f.endpoint.families().is_empty());
    assert!(f.store.records().is_empty());
}

#[tokio::test]
async fn a_revocation_is_durable_at_once_while_a_slow_write_holds_the_slot() {
    let store = Arc::new(MemoryStore::default());
    let f = fixture_with(slow_store_limits(), store.clone(), 0).await;
    let t = f.login(Trust::UntilRevoked).await;
    let family = f.endpoint.families()[0].id.clone();
    store.delay_saves(Duration::from_millis(1500));
    let refresh = f.refresh(&t.client, &t.refresh);
    let revoke = async {
        // The refresh's late save now holds the slot.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = std::time::Instant::now();
        let revoked = f.endpoint.revoke_family(&family).await;
        (revoked, started.elapsed())
    };
    let (r, (revoked, took)) = tokio::join!(refresh, revoke);
    assert_eq!(r.status, 503);
    // Durable through the mark without waiting for the slot, which is still held.
    revoked.unwrap();
    assert!(took < Duration::from_millis(1000), "{took:?}");
    let view = f.endpoint.families()[0].clone();
    assert!(view.disabled && view.removal_pending && !view.restart_restores);
    assert!(store.records().iter().all(|r| r.revoked));
    store.delay_saves(Duration::ZERO);
    until_store(&store, |r| r.is_empty()).await;
    f.until_no_families().await;
}

#[tokio::test]
async fn restart_restores_shows_from_the_decision_until_the_revocation_is_durable() {
    let store = Arc::new(MemoryStore::default());
    store.without_marks(true);
    let f = fixture_with(slow_store_limits(), store.clone(), 0).await;
    let t = f.login(Trust::UntilRevoked).await;
    let family = f.endpoint.families()[0].id.clone();
    store.delay_saves(Duration::from_millis(1500));
    let refresh = f.refresh(&t.client, &t.refresh);
    let revoke = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = std::time::Instant::now();
        let revoked = f.endpoint.revoke_family(&family).await;
        (revoked, started.elapsed())
    };
    let (r, (revoked, took)) = tokio::join!(refresh, revoke);
    assert_eq!(r.status, 503);
    // Waiting for the slot is bounded: the operator learns it is not durable yet.
    assert!(revoked.is_err());
    assert!(took < Duration::from_millis(1000), "{took:?}");
    let view = f.endpoint.families()[0].clone();
    assert!(view.disabled && view.restart_restores);
    assert!(store.records().iter().any(|r| !r.revoked));
    store.delay_saves(Duration::ZERO);
    // The late write ends, the slot writes the revocation, and the warning clears.
    until_store(&store, |r| r.is_empty()).await;
    f.until_no_families().await;
}

#[tokio::test]
async fn a_response_reports_its_delivery_and_an_unsent_one_does_not() {
    let f = fixture().await;
    let t = f.login(Trust::UntilRevoked).await;
    let sid = f.session(&t.access).await;
    let sent = f.call(&t.access, &sid, "echo").await;
    assert!(sent.json()["result"].is_object());
    let big = f.call(&t.access, &sid, "big").await;
    assert_eq!(big.json()["error"]["message"], "response_too_large");
    for _ in 0..100 {
        if f.broker.deliveries.lock().unwrap().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut seen = f.broker.deliveries.lock().unwrap().clone();
    seen.sort();
    assert_eq!(seen, [("big".to_owned(), false), ("echo".to_owned(), true)]);
}
