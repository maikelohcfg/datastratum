//! Streamable HTTP for MCP: authenticated sessions routed to separate broker sessions.
//!
//! Every response travels in the body of the POST that carried its request. The endpoint
//! opens no server-to-client stream, so a result can only reach the connection that
//! presented the session ID together with a live token of the session's family.
use crate::{
    Answer, Ended, Event, SessionInfo, Trust,
    http::{Body, empty, error, json, respond},
    state::{After, Session, Shared},
    text,
};
use hyper::{
    HeaderMap, Response, StatusCode,
    body::Bytes,
    header::{self, HeaderValue},
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::watch;

const SESSION: &str = "mcp-session-id";
const VERSION: &str = "mcp-protocol-version";
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

fn challenge(shared: &Shared, invalid: bool) -> Response<Body> {
    let meta = format!("{}/.well-known/oauth-protected-resource/mcp", shared.origin);
    let value = if invalid {
        format!("Bearer error=\"invalid_token\", resource_metadata=\"{meta}\", scope=\"mcp\"")
    } else {
        format!("Bearer resource_metadata=\"{meta}\", scope=\"mcp\"")
    };
    let mut r = error(
        StatusCode::UNAUTHORIZED,
        if invalid {
            "invalid_token"
        } else {
            "unauthorized"
        },
    );
    r.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_str(&value).expect("ascii"),
    );
    r
}

/// The family of a live access token presented in the Authorization header.
/// `used` marks an MCP request, which keeps session-only trust from ending as idle.
fn authenticate(
    shared: &Shared,
    headers: &HeaderMap,
    used: bool,
) -> Result<String, Response<Body>> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return Err(challenge(shared, false));
    };
    let Some(token) = value
        .to_str()
        .ok()
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|t| (1..=256).contains(&t.len()))
    else {
        return Err(challenge(shared, false));
    };
    let digest = text::digest(token);
    let wall = shared.clock.wall();
    let now = shared.clock.elapsed();
    let mut s = shared.lock();
    let id = s.access.get(&digest).cloned();
    let family = id.and_then(|id| s.families.get_mut(&id));
    match family {
        Some(f)
            if f.live(wall, now)
                && f.record.resource == shared.resource
                && f.record
                    .access
                    .iter()
                    .any(|a| a.digest == digest && wall < a.expires) =>
        {
            if used {
                f.last_used = now;
            }
            Ok(f.record.id.clone())
        }
        _ => Err(challenge(shared, true)),
    }
}

fn rpc_error(status: StatusCode, id: &Value, code: i64, message: &str) -> Response<Body> {
    json(
        status,
        &json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    )
}

fn session_header(headers: &HeaderMap) -> Option<Result<String, ()>> {
    let mut values = headers.get_all(SESSION).iter();
    match (values.next(), values.next()) {
        (None, _) => None,
        (Some(v), None) => Some(
            v.to_str()
                .ok()
                .filter(|s| (1..=128).contains(&s.len()))
                .map(str::to_owned)
                .ok_or(()),
        ),
        _ => Some(Err(())),
    }
}

async fn ended(mut rx: watch::Receiver<Option<Ended>>) -> Ended {
    loop {
        if let Some(e) = *rx.borrow_and_update() {
            return e;
        }
        if rx.changed().await.is_err() {
            return rx.borrow().unwrap_or(Ended::Shutdown);
        }
    }
}

fn after_end(shared: &Shared, reason: Ended) -> Response<Body> {
    match reason {
        Ended::TrustEnded => challenge(shared, true),
        Ended::Shutdown => error(StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
        Ended::Client | Ended::Revoked | Ended::Idle | Ended::Disconnected => {
            error(StatusCode::NOT_FOUND, "session_not_found")
        }
    }
}

/// Hand a broker response to the client only if the session and its trust are still live.
fn deliver(
    shared: &Shared,
    key: &str,
    info: &SessionInfo,
    id: &Value,
    response: Answer,
    extra: Option<&str>,
) -> Response<Body> {
    // A response that is not sent reports itself undelivered when dropped.
    if response.body.len() > shared.limits.response_bytes {
        return rpc_error(StatusCode::OK, id, -32603, "response_too_large");
    }
    let wall = shared.clock.wall();
    let now = shared.clock.elapsed();
    let s = shared.lock();
    let live = s.sessions.get(key).is_some_and(|x| x.info.id == info.id)
        && s.families
            .get(&info.family)
            .is_some_and(|f| f.live(wall, now));
    if !live {
        return challenge(shared, true);
    }
    let mut r = respond(StatusCode::OK, "application/json", Vec::new());
    *r.body_mut() = Body::reporting(response.body.into_bytes().into(), response.delivered);
    if let Some(sid) = extra {
        r.headers_mut()
            .insert(SESSION, HeaderValue::from_str(sid).expect("ascii token"));
    }
    r
}

pub(crate) async fn post(shared: &Arc<Shared>, headers: &HeaderMap, body: Bytes) -> Response<Body> {
    let family = match authenticate(shared, headers, true) {
        Ok(f) => f,
        Err(r) => return r,
    };
    if let Some(v) = headers.get(VERSION)
        && !v.to_str().is_ok_and(|v| VERSIONS.contains(&v))
    {
        return error(StatusCode::BAD_REQUEST, "unsupported_protocol_version");
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return error(StatusCode::BAD_REQUEST, "parse_error");
    };
    let Ok(Value::Object(message)) = serde_json::from_str::<Value>(text) else {
        // Batches were removed from the protocol; only one object per POST.
        return error(StatusCode::BAD_REQUEST, "parse_error");
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return error(StatusCode::BAD_REQUEST, "invalid_request");
    }
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let request = !id.is_null() && message.get("method").is_some();
    if message.get("method").and_then(Value::as_str) == Some("initialize") {
        if !request || session_header(headers).is_some() {
            return error(StatusCode::BAD_REQUEST, "invalid_request");
        }
        return initialize(shared, &family, &id, text).await;
    }
    let key = match session_header(headers) {
        Some(Ok(k)) => k,
        _ => return error(StatusCode::BAD_REQUEST, "missing_session"),
    };
    let (info, rx) = {
        let now = shared.clock.elapsed();
        let mut s = shared.lock();
        match s.sessions.get_mut(&key) {
            Some(x) if x.info.family == family => {
                x.in_flight += 1;
                x.last_used = now;
                (x.info.clone(), x.ended.subscribe())
            }
            _ => return error(StatusCode::NOT_FOUND, "session_not_found"),
        }
    };
    let _running = Running {
        shared: shared.clone(),
        key: key.clone(),
        session: info.id.clone(),
    };
    let work = shared.broker.handle(&info, text);
    let result = tokio::select! {
        biased;
        reason = ended(rx) => return after_end(shared, reason),
        r = work => r,
    };
    if !request {
        return empty(StatusCode::ACCEPTED);
    }
    match result {
        Some(response) => {
            let last = response.last;
            let r = deliver(shared, &key, &info, &id, response, None);
            if last {
                let mut after = After::default();
                {
                    let mut s = shared.lock();
                    shared.end_session(&mut s, &key, Ended::Disconnected, &mut after);
                }
                after.run(shared);
            }
            r
        }
        None => rpc_error(StatusCode::OK, &id, -32603, "no_response"),
    }
}

/// Marks a request of a session as finished, however it ends (answered, cancelled or
/// dropped with its connection). Idleness is measured from the end of the last request.
struct Running {
    shared: Arc<Shared>,
    key: String,
    session: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        let now = self.shared.clock.elapsed();
        let mut s = self.shared.lock();
        let Some(x) = s.sessions.get_mut(&self.key) else {
            return;
        };
        if x.info.id != self.session {
            return;
        }
        x.in_flight = x.in_flight.saturating_sub(1);
        x.last_used = now;
        let family = x.info.family.clone();
        if let Some(f) = s.families.get_mut(&family) {
            f.last_used = now;
        }
    }
}

/// Ends a session whose `initialize` did not produce a response carrying its session ID:
/// the client never learned the key, so nobody could use or end the session. This covers
/// a connection dropped while the broker opens it (hyper drops the future) and every
/// response other than success.
struct Unanswered {
    shared: Arc<Shared>,
    key: String,
    session: String,
    armed: bool,
}

impl Drop for Unanswered {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut after = After::default();
        {
            let mut s = self.shared.lock();
            if s.sessions
                .get(&self.key)
                .is_some_and(|x| x.info.id == self.session)
            {
                self.shared
                    .end_session(&mut s, &self.key, Ended::Client, &mut after);
            }
        }
        after.run(&self.shared);
    }
}

fn successful(response: &str) -> bool {
    serde_json::from_str::<Value>(response).is_ok_and(|v| v.get("result").is_some())
}

/// Only an authenticated `initialize` request opens a session, and so consumes a
/// session-only family.
async fn initialize(shared: &Arc<Shared>, family: &str, id: &Value, text: &str) -> Response<Body> {
    let key = text::token();
    let (info, rx) = {
        let wall = shared.clock.wall();
        let now = shared.clock.elapsed();
        let mut s = shared.lock();
        if s.stopped {
            return error(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
        }
        let open = s
            .sessions
            .values()
            .filter(|x| x.info.family == family)
            .count();
        let Some(f) = s.families.get_mut(family).filter(|f| f.live(wall, now)) else {
            return challenge(shared, true);
        };
        if f.record.trust == Trust::SessionOnly && f.consumed {
            return rpc_error(StatusCode::FORBIDDEN, id, -32001, "trust_session_in_use");
        }
        if open >= shared.limits.sessions_per_family {
            return rpc_error(StatusCode::FORBIDDEN, id, -32001, "too_many_sessions");
        }
        f.consumed = true;
        let info = Arc::new(SessionInfo {
            id: text::id(),
            family: family.into(),
            client_name: f.record.client_name.clone(),
            trust: f.record.trust,
        });
        let (tx, rx) = watch::channel(None);
        s.sessions.insert(
            key.clone(),
            Session {
                info: info.clone(),
                ended: tx,
                last_used: now,
                in_flight: 1,
                opened: wall,
            },
        );
        (info, rx)
    };
    let _running = Running {
        shared: shared.clone(),
        key: key.clone(),
        session: info.id.clone(),
    };
    let mut guard = Unanswered {
        shared: shared.clone(),
        key: key.clone(),
        session: info.id.clone(),
        armed: true,
    };
    shared.broker.notify(Event::SessionOpened {
        session: info.id.clone(),
        family: family.into(),
    });
    let work = shared.broker.open(&info, text);
    let result = tokio::select! {
        biased;
        reason = ended(rx) => return after_end(shared, reason),
        r = work => r,
    };
    match result {
        // Only a successful answer gives the client a session. The guard ends any other.
        Ok(response) if !successful(&response) => {
            deliver(shared, &key, &info, id, response.into(), None)
        }
        Ok(response) => {
            let r = deliver(shared, &key, &info, id, response.into(), Some(&key));
            guard.armed = !r.headers().contains_key(SESSION);
            r
        }
        Err(refusal) => {
            let mut after = After::default();
            {
                let mut s = shared.lock();
                shared.end_session(&mut s, &key, Ended::Revoked, &mut after);
            }
            after.run(shared);
            rpc_error(StatusCode::FORBIDDEN, id, -32001, refusal.code())
        }
    }
}

pub(crate) fn get(shared: &Shared, headers: &HeaderMap) -> Response<Body> {
    if let Err(r) = authenticate(shared, headers, false) {
        return r;
    }
    let mut r = error(StatusCode::METHOD_NOT_ALLOWED, "no_stream");
    r.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST, DELETE"));
    r
}

pub(crate) fn delete(shared: &Shared, headers: &HeaderMap) -> Response<Body> {
    let family = match authenticate(shared, headers, false) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let Some(Ok(key)) = session_header(headers) else {
        return error(StatusCode::BAD_REQUEST, "missing_session");
    };
    let mut after = After::default();
    let found = {
        let mut s = shared.lock();
        if s.sessions
            .get(&key)
            .is_some_and(|x| x.info.family == family)
        {
            shared.end_session(&mut s, &key, Ended::Client, &mut after);
            true
        } else {
            false
        }
    };
    after.run(shared);
    if found {
        empty(StatusCode::NO_CONTENT)
    } else {
        error(StatusCode::NOT_FOUND, "session_not_found")
    }
}
