//! OAuth 2.1 authorization server for loopback native clients (ADR-027).
use crate::{
    Event, Trust,
    http::{Body, content_type_is, error, json, respond},
    state::{
        AccessRecord, After, AuthCode, Client, Family, FamilyRecord, Login, LoginStatus, Shared,
        State,
    },
    text,
    writes::{Op, WriteError},
};
use hyper::{
    HeaderMap, Response, StatusCode,
    header::{self, HeaderValue},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

const SCOPE: &str = "mcp";
/// Superseded refresh tokens remembered per family for replay and reuse detection.
const SUPERSEDED: usize = 8;

pub(crate) fn resource_metadata(shared: &Shared) -> Response<Body> {
    json(
        StatusCode::OK,
        &json!({
            "resource": shared.resource,
            "authorization_servers": [shared.origin],
            "scopes_supported": [SCOPE],
            "bearer_methods_supported": ["header"],
            "resource_name": "DataStratum",
        }),
    )
}

/// RFC 8414 metadata. Client ID Metadata Documents are deliberately not advertised.
pub(crate) fn server_metadata(shared: &Shared) -> Response<Body> {
    let o = &shared.origin;
    json(
        StatusCode::OK,
        &json!({
            "issuer": o,
            "authorization_endpoint": format!("{o}/authorize"),
            "token_endpoint": format!("{o}/token"),
            "registration_endpoint": format!("{o}/register"),
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "scopes_supported": [SCOPE],
            "authorization_response_iss_parameter_supported": true,
        }),
    )
}

fn metadata_error() -> Response<Body> {
    error(StatusCode::BAD_REQUEST, "invalid_client_metadata")
}

/// Dynamic Client Registration for public native clients with loopback redirects.
pub(crate) fn register(shared: &Shared, headers: &HeaderMap, body: &[u8]) -> Response<Body> {
    if !content_type_is(headers, "application/json") {
        return metadata_error();
    }
    let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(body) else {
        return metadata_error();
    };
    let Some(Value::Array(uris)) = m.get("redirect_uris") else {
        return error(StatusCode::BAD_REQUEST, "invalid_redirect_uri");
    };
    let uris: Option<Vec<String>> = uris
        .iter()
        .map(|u| {
            u.as_str()
                .filter(|u| text::loopback_redirect(u).is_some())
                .map(str::to_owned)
        })
        .collect();
    let Some(uris) = uris.filter(|u| (1..=4).contains(&u.len())) else {
        return error(StatusCode::BAD_REQUEST, "invalid_redirect_uri");
    };
    let strings = |key: &str, allowed: &[&str]| match m.get(key) {
        None => true,
        Some(Value::Array(a)) => a
            .iter()
            .all(|v| v.as_str().is_some_and(|s| allowed.contains(&s))),
        _ => false,
    };
    let auth_none = match m.get("token_endpoint_auth_method") {
        None => true,
        Some(v) => v.as_str() == Some("none"),
    };
    if !auth_none
        || !strings("grant_types", &["authorization_code", "refresh_token"])
        || !strings("response_types", &["code"])
    {
        return metadata_error();
    }
    let name = match m.get("client_name") {
        None => "Unnamed assistant".to_owned(),
        Some(v) => match v.as_str().and_then(text::label) {
            Some(n) => n,
            None => return metadata_error(),
        },
    };
    let now = shared.clock.elapsed();
    let id = format!("dsc-{}", text::id());
    {
        let mut s = shared.lock();
        let unused = s
            .clients
            .keys()
            .filter(|c| {
                !s.families.values().any(|f| &f.record.client_id == *c)
                    && !s.logins.values().any(|l| &l.client_id == *c)
            })
            .count();
        if unused >= shared.limits.registrations {
            return error(StatusCode::TOO_MANY_REQUESTS, "temporarily_unavailable");
        }
        s.clients.insert(
            id.clone(),
            Client {
                name: name.clone(),
                redirect_uris: uris.clone(),
                last_used: now,
            },
        );
    }
    json(
        StatusCode::CREATED,
        &json!({
            "client_id": id,
            "client_id_issued_at": shared.clock.wall(),
            "client_name": name,
            "redirect_uris": uris,
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        }),
    )
}

/// A static page. No script, no framing, no referrer.
fn page(status: StatusCode, title: &str, body: &str, refresh: Option<&str>) -> Response<Body> {
    let meta = refresh
        .map(|url| {
            format!(
                "<meta http-equiv=\"refresh\" content=\"2;url={}\">",
                text::html(url)
            )
        })
        .unwrap_or_default();
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">{meta}<title>{}</title></head>\
         <body style=\"font-family:system-ui,sans-serif;max-width:32rem;margin:4rem auto;line-height:1.5\">{body}</body></html>",
        text::html(title)
    );
    let mut r = respond(status, "text/html; charset=utf-8", html.into_bytes());
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    r
}

fn refused(message: &str) -> Response<Body> {
    page(
        StatusCode::BAD_REQUEST,
        "Sign-in refused",
        &format!("<h1>Sign-in refused</h1><p>{}</p>", text::html(message)),
        None,
    )
}

fn waiting(id: &str, code: &str, name: &str) -> Response<Body> {
    let spaced = format!("{} {}", &code[..3], &code[3..]);
    page(
        StatusCode::OK,
        "Approve in DataStratum",
        &format!(
            "<h1>Approve in DataStratum</h1><p>An assistant that calls itself <b>{}</b> asks to sign in.</p>\
             <p>To approve it, open DataStratum and type this code:</p>\
             <p style=\"font-size:2.5rem;letter-spacing:.2em;font-weight:600\">{spaced}</p>\
             <p>Keep this page open. It continues when DataStratum decides. If you did not start this sign-in, deny it in DataStratum.</p>",
            text::html(name)
        ),
        Some(&format!("/authorize/status?login={id}")),
    )
}

/// Validate an authorization request and create one pending sign-in.
pub(crate) fn authorize(shared: &Shared, query: &str) -> Response<Body> {
    let Some(q) = text::form(query) else {
        return refused("The sign-in request is malformed.");
    };
    let get = |k| text::get(&q, k);
    let (Some(client_id), Some(redirect)) = (get("client_id"), get("redirect_uri")) else {
        return refused("The sign-in request is incomplete.");
    };
    let challenge = get("code_challenge").unwrap_or("");
    if get("response_type") != Some("code")
        || get("code_challenge_method") != Some("S256")
        || !text::unreserved(challenge, 43, 43)
        || get("resource") != Some(shared.resource.as_str())
        || get("scope").is_some_and(|s| s != SCOPE)
        || get("state").is_some_and(|s| s.len() > 512)
    {
        return refused("The sign-in request is not supported.");
    }
    let now = shared.clock.elapsed();
    let id = text::id();
    let code = text::six_digits();
    let name;
    {
        let mut s = shared.lock();
        let Some(client) = s.clients.get_mut(client_id) else {
            return refused("This assistant is not registered.");
        };
        if !client.redirect_uris.iter().any(|u| u == redirect) {
            return refused("The return address does not match the registration.");
        }
        client.last_used = now;
        name = client.name.clone();
        let pending = s
            .logins
            .values()
            .filter(|l| {
                l.status == LoginStatus::Pending && now < l.created + shared.limits.login_ttl
            })
            .count();
        if pending >= shared.limits.pending_logins {
            return refused(
                "Too many sign-in requests are waiting. Answer or deny them in DataStratum first.",
            );
        }
        s.logins.insert(
            id.clone(),
            Login {
                client_id: client_id.into(),
                redirect_uri: redirect.into(),
                state: get("state").map(str::to_owned),
                challenge: challenge.into(),
                code: code.clone(),
                attempts_left: shared.limits.code_attempts,
                created: now,
                status: LoginStatus::Pending,
            },
        );
    }
    shared
        .broker
        .notify(Event::LoginRequested { login: id.clone() });
    waiting(&id, &code, &name)
}

fn redirect_to(uri: &str, params: &[(&str, &str)]) -> Response<Body> {
    let mut target = uri.to_owned();
    for (i, (k, v)) in params.iter().enumerate() {
        target.push(if i == 0 && !uri.contains('?') {
            '?'
        } else {
            '&'
        });
        target.push_str(k);
        target.push('=');
        target.push_str(&text::encode(v));
    }
    let mut r = crate::http::empty(StatusCode::FOUND);
    if let Ok(v) = HeaderValue::from_str(&target) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    r.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    r
}

/// The browser polls here. After approval it receives the one-use code.
pub(crate) fn status(shared: &Shared, query: &str) -> Response<Body> {
    let id = text::form(query)
        .and_then(|q| text::get(&q, "login").map(str::to_owned))
        .unwrap_or_default();
    let now = shared.clock.elapsed();
    let mut s = shared.lock();
    let Some(login) = s.logins.get(&id) else {
        return refused(
            "This sign-in request has ended. Start the sign-in again from your assistant.",
        );
    };
    let expired = now >= login.created + shared.limits.login_ttl;
    let status = if expired && login.status == LoginStatus::Pending {
        LoginStatus::Ended("expired")
    } else {
        login.status
    };
    match status {
        LoginStatus::Pending => {
            let name = s
                .clients
                .get(&login.client_id)
                .map_or_else(String::new, |c| c.name.clone());
            waiting(&id, &login.code.clone(), &name)
        }
        LoginStatus::Approved(trust) => {
            let login = s.logins.remove(&id).expect("present");
            let code = text::token();
            s.codes.insert(
                text::digest(&code),
                AuthCode {
                    client_id: login.client_id,
                    redirect_uri: login.redirect_uri.clone(),
                    challenge: login.challenge,
                    trust,
                    expires: now + shared.limits.code_ttl,
                },
            );
            let mut params = vec![("code", code.as_str())];
            if let Some(st) = &login.state {
                params.push(("state", st));
            }
            params.push(("iss", &shared.origin));
            redirect_to(&login.redirect_uri, &params)
        }
        LoginStatus::Ended(_) => {
            let login = s.logins.remove(&id).expect("present");
            let mut params = vec![("error", "access_denied")];
            if let Some(st) = &login.state {
                params.push(("state", st));
            }
            params.push(("iss", &shared.origin));
            redirect_to(&login.redirect_uri, &params)
        }
    }
}

fn grant_error(code: &str) -> Response<Body> {
    error(StatusCode::BAD_REQUEST, code)
}

fn token_response(shared: &Shared, record: &FamilyRecord, access: &str, refresh: &str) -> String {
    let wall = shared.clock.wall();
    let mut expires_in = shared.limits.access_ttl.as_secs();
    if let Some(e) = record.expires {
        expires_in = expires_in.min(e.saturating_sub(wall));
    }
    json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": expires_in,
        "refresh_token": refresh,
        "scope": SCOPE,
    })
    .to_string()
}

fn ok(body: String) -> Response<Body> {
    let mut r = respond(StatusCode::OK, "application/json", body.into_bytes());
    r.headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    r
}

pub(crate) async fn token(
    shared: &Arc<Shared>,
    headers: &HeaderMap,
    body: &[u8],
) -> Response<Body> {
    if !content_type_is(headers, "application/x-www-form-urlencoded") {
        return grant_error("invalid_request");
    }
    let Some(f) = std::str::from_utf8(body).ok().and_then(text::form) else {
        return grant_error("invalid_request");
    };
    if headers.contains_key(header::AUTHORIZATION) {
        return error(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    match text::get(&f, "grant_type") {
        Some("authorization_code") => exchange(shared, &f).await,
        Some("refresh_token") => refresh(shared, &f).await,
        _ => grant_error("unsupported_grant_type"),
    }
}

fn unavailable() -> Response<Body> {
    error(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable")
}

async fn exchange(shared: &Arc<Shared>, f: &[(String, String)]) -> Response<Body> {
    let get = |k| text::get(f, k);
    let (Some(code), Some(verifier), Some(client_id), Some(redirect)) = (
        get("code"),
        get("code_verifier"),
        get("client_id"),
        get("redirect_uri"),
    ) else {
        return grant_error("invalid_request");
    };
    if get("resource") != Some(shared.resource.as_str()) {
        return grant_error("invalid_target");
    }
    let now = shared.clock.elapsed();
    let wall = shared.clock.wall();
    let (record, access, refresh) = {
        let mut s = shared.lock();
        // One use, whether or not the rest of the request is valid.
        let Some(c) = s.codes.remove(&text::digest(code)) else {
            return grant_error("invalid_grant");
        };
        if now >= c.expires
            || c.client_id != client_id
            || c.redirect_uri != redirect
            || !text::unreserved(verifier, 43, 128)
            || !text::pkce_matches(verifier, &c.challenge)
        {
            return grant_error("invalid_grant");
        }
        let name = s
            .clients
            .get(client_id)
            .map_or_else(|| "Unnamed assistant".to_owned(), |c| c.name.clone());
        let (access, refresh) = (text::token(), text::token());
        let record = FamilyRecord {
            id: text::id(),
            client_id: client_id.into(),
            client_name: name,
            trust: c.trust,
            resource: shared.resource.clone(),
            created: wall,
            expires: (c.trust == Trust::Day).then(|| wall + shared.limits.day.as_secs()),
            refresh: text::digest(&refresh),
            superseded: Vec::new(),
            rotated: None,
            access: vec![AccessRecord {
                digest: text::digest(&access),
                expires: wall + shared.limits.access_ttl.as_secs(),
            }],
            revoked: false,
        };
        (record, access, refresh)
    };
    // Nothing is issued before the family is stored. A late write is undone by the slot,
    // because the family never reaches memory.
    let persisted = record.trust != Trust::SessionOnly;
    if persisted
        && shared
            .write(&record.id, Op::Save(record.clone()))
            .await
            .is_err()
    {
        shared.broker.notify(Event::StoreFailed {
            family: record.id.clone(),
        });
        return unavailable();
    }
    let mut after = After::default();
    let response = {
        let mut s = shared.lock();
        if s.stopped {
            None
        } else {
            Some(insert(
                shared,
                &mut s,
                record.clone(),
                &access,
                &refresh,
                now,
                persisted,
                &mut after,
            ))
        }
    };
    let Some(response) = response else {
        if persisted {
            let _ = shared
                .write(
                    &record.id,
                    Op::Revoke {
                        family: record.id.clone(),
                        marker: None,
                    },
                )
                .await;
        }
        return unavailable();
    };
    after.run(shared);
    ok(response)
}

#[allow(clippy::too_many_arguments)]
fn insert(
    shared: &Shared,
    s: &mut State,
    record: FamilyRecord,
    access: &str,
    refresh: &str,
    now: Duration,
    persisted: bool,
    after: &mut After,
) -> String {
    {
        index(s, &record);
        after.events.push(Event::FamilyCreated {
            family: record.id.clone(),
            trust: record.trust,
        });
        let body = token_response(shared, &record, access, refresh);
        s.families.insert(
            record.id.clone(),
            Family {
                deadline: (record.trust == Trust::Day).then_some(now + shared.limits.day),
                record,
                consumed: false,
                successor: None,
                replaced: Vec::new(),
                last_used: now,
                persisted,
            },
        );
        body
    }
}

fn index(s: &mut State, r: &FamilyRecord) {
    for a in &r.access {
        s.access.insert(a.digest.clone(), r.id.clone());
    }
    s.refresh.insert(r.refresh.clone(), r.id.clone());
}

/// What the refresh decided under the lock.
enum Decision {
    Answer(Response<Body>),
    Rotate(Rotation),
}

async fn refresh(shared: &Arc<Shared>, f: &[(String, String)]) -> Response<Body> {
    let get = |k| text::get(f, k);
    let (Some(presented), Some(client_id)) = (get("refresh_token"), get("client_id")) else {
        return grant_error("invalid_request");
    };
    if get("resource").is_some_and(|r| r != shared.resource)
        || get("scope").is_some_and(|s| s != SCOPE)
    {
        return grant_error("invalid_scope");
    }
    let digest = text::digest(presented);
    let Some(id) = shared.lock().refresh.get(&digest).cloned() else {
        shared.broker.notify(Event::TokenRefresh {
            family: None,
            outcome: "unknown",
        });
        return grant_error("invalid_grant");
    };
    // Refreshes of one family run one at a time. A concurrent refresh from another
    // process waits here and then finds its token superseded within the window.
    let held = shared.hold(&id).await;
    let now = shared.clock.elapsed();
    let wall = shared.clock.wall();
    let mut after = After::default();
    let decision = {
        let mut s = shared.lock();
        decide(
            shared, &mut s, &digest, &id, client_id, wall, now, &mut after,
        )
    };
    after.run(shared);
    let rotation = match decision {
        Decision::Answer(r) => return r,
        Decision::Rotate(r) => r,
    };
    // The slot stays held until the commit below, so the next refresh of this family
    // decides against the committed record, never against one only the store holds.
    let held = if rotation.persisted {
        match shared
            .write_keep(held, &id, Op::Save(rotation.next.clone()))
            .await
        {
            Ok(held) => held,
            Err(e) => {
                if e != WriteError::TimedOut {
                    shared.broker.notify(Event::StoreFailed { family: id });
                }
                return unavailable();
            }
        }
    } else {
        held
    };
    // Commit only if the family is still live and unchanged. A revocation meanwhile has
    // already ended it in memory; its durable write follows ours through the slot.
    let mut after = After::default();
    let response = {
        let mut s = shared.lock();
        let unchanged = s
            .families
            .get(&id)
            .is_some_and(|f| f.live(wall, now) && f.record.refresh == rotation.before_refresh);
        if unchanged {
            after.events.push(Event::TokenRefresh {
                family: Some(id.clone()),
                outcome: "rotated",
            });
            Some(commit(shared, &mut s, &id, rotation, now))
        } else {
            None
        }
    };
    drop(held);
    after.run(shared);
    match response {
        Some(body) => ok(body),
        None => grant_error("invalid_grant"),
    }
}

#[allow(clippy::too_many_arguments)]
fn decide(
    shared: &Shared,
    s: &mut State,
    digest: &str,
    id: &str,
    client_id: &str,
    wall: u64,
    now: Duration,
    after: &mut After,
) -> Decision {
    let Some(f) = s
        .families
        .get(id)
        .filter(|_| s.refresh.get(digest).is_some_and(|x| x == id))
    else {
        return Decision::Answer(grant_error("invalid_grant"));
    };
    if f.record.client_id != client_id || f.record.resource != shared.resource {
        return Decision::Answer(grant_error("invalid_grant"));
    }
    if !f.live(wall, now) {
        shared.end_family(s, id, "expired", after);
        return Decision::Answer(grant_error("invalid_grant"));
    }
    if f.record.refresh == digest {
        return Decision::Rotate(prepare(shared, f, wall));
    }
    // A superseded token. A client refreshes once per conversation, so several
    // conversations and processes can rotate in a burst and present a token a few
    // rotations old. A token replaced less than the window ago receives the latest
    // successor unchanged; the window runs from that token's own replacement, never from
    // a later rotation.
    let recent = f
        .replaced
        .iter()
        .any(|(d, at)| d == digest && now < *at + shared.limits.refresh_grace);
    match &f.successor {
        Some((body, _)) if recent => {
            after.events.push(Event::TokenRefresh {
                family: Some(id.into()),
                outcome: "replayed",
            });
            Decision::Answer(ok(body.clone()))
        }
        _ => {
            after.events.push(Event::TokenRefresh {
                family: Some(id.into()),
                outcome: "reuse",
            });
            shared.end_family(s, id, "refresh_reuse", after);
            Decision::Answer(grant_error("invalid_grant"))
        }
    }
}

struct Rotation {
    before_refresh: String,
    next: FamilyRecord,
    access: String,
    refresh: String,
    persisted: bool,
}

fn prepare(shared: &Shared, f: &Family, wall: u64) -> Rotation {
    let (access, refresh) = (text::token(), text::token());
    let before = &f.record;
    let mut next = before.clone();
    next.superseded.push(before.refresh.clone());
    if next.superseded.len() > SUPERSEDED {
        next.superseded.drain(..next.superseded.len() - SUPERSEDED);
    }
    next.refresh = text::digest(&refresh);
    next.rotated = Some(wall);
    // Keep the newest unexpired previous access token so a second process holding it
    // continues until its own expiry.
    next.access.retain(|a| a.expires > wall);
    next.access.sort_by_key(|a| a.expires);
    if next.access.len() > 1 {
        next.access.drain(..next.access.len() - 1);
    }
    next.access.push(AccessRecord {
        digest: text::digest(&access),
        expires: wall + shared.limits.access_ttl.as_secs(),
    });
    Rotation {
        before_refresh: before.refresh.clone(),
        next,
        access,
        refresh,
        persisted: f.persisted,
    }
}

fn commit(shared: &Shared, s: &mut State, id: &str, r: Rotation, now: Duration) -> String {
    let body = token_response(shared, &r.next, &r.access, &r.refresh);
    let f = s.families.get_mut(id).expect("checked family");
    f.record = r.next.clone();
    f.successor = Some((body.clone(), now));
    f.replaced.push((r.before_refresh, now));
    if f.replaced.len() > SUPERSEDED {
        f.replaced.drain(..f.replaced.len() - SUPERSEDED);
    }
    s.access.retain(|_, v| v != id);
    s.refresh.retain(|_, v| v != id);
    index(s, &r.next);
    for p in &r.next.superseded {
        s.refresh.insert(p.clone(), id.into());
    }
    body
}
