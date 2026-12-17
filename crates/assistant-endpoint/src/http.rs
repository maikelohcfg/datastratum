//! Listener, connection checks, request guards and routing.
use crate::{
    Broker, Endpoint, Options, PeerCheck, StartError, Store, mcp, oauth,
    state::{Shared, State},
};
use http_body_util::{BodyExt, Limited};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::Semaphore, task::JoinSet};

pub(crate) use crate::body::Body;

pub(crate) async fn start(
    options: Options,
    broker: Arc<dyn Broker>,
    store: Arc<dyn Store>,
    peers: Arc<dyn PeerCheck>,
) -> Result<Endpoint, StartError> {
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, options.port)).await {
        Ok(l) => l,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(StartError::PortInUse),
        Err(e) => return Err(StartError::Io(e)),
    };
    let address = listener.local_addr().map_err(StartError::Io)?;
    let host = format!("127.0.0.1:{}", address.port());
    let origin = format!("http://{host}");
    let shared = Arc::new(Shared {
        state: Mutex::new(State::default()),
        limits: options.limits,
        clock: options.clock,
        broker,
        store,
        resource: format!("{origin}/mcp"),
        host,
        origin,
        slots: Default::default(),
        me: Default::default(),
    });
    let _ = shared.me.set(Arc::downgrade(&shared));
    // The store may block; keep it off the caller's async thread.
    let restoring = shared.clone();
    tokio::task::spawn_blocking(move || restoring.restore())
        .await
        .map_err(|_| StartError::Io(std::io::Error::other("restore_failed")))?
        .map_err(StartError::Io)?;
    let task = tokio::spawn(serve(listener, shared.clone(), peers));
    Ok(Endpoint {
        shared,
        task: Some(task),
        address,
    })
}

async fn serve(listener: TcpListener, shared: Arc<Shared>, peers: Arc<dyn PeerCheck>) {
    let slots = Arc::new(Semaphore::new(shared.limits.connections));
    // Aborting this task drops the set, which aborts every connection.
    let mut connections = JoinSet::new();
    let mut sweep = tokio::time::interval(Duration::from_secs(1));
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            Some(_) = connections.join_next() => {}
            _ = sweep.tick() => shared.sweep(),
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else {
                    // Out of file descriptors, for example: do not spin.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                // Over the limit: close at once without reading.
                let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
                let shared = shared.clone();
                let peers = peers.clone();
                connections.spawn(async move {
                    let _slot = slot;
                    let Ok(local) = stream.local_addr() else { return };
                    if !owned(peers, peer, local).await {
                        return;
                    }
                    let timeout = shared.limits.header_timeout;
                    let head = shared.limits.header_bytes.max(8192);
                    let service = service_fn(move |req| {
                        let shared = shared.clone();
                        async move { Ok::<_, std::convert::Infallible>(route(&shared, req).await) }
                    });
                    let _ = http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(timeout)
                        .max_buf_size(head)
                        .keep_alive(true)
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        }
    }
}

/// The owner lookup can scan processes, so it runs off the async workers.
async fn owned(peers: Arc<dyn PeerCheck>, peer: SocketAddr, local: SocketAddr) -> bool {
    tokio::task::spawn_blocking(move || peers.owned_by_current_user(peer, local))
        .await
        .is_ok_and(|r| r.unwrap_or(false))
}

pub(crate) fn respond(status: StatusCode, content_type: &str, body: Vec<u8>) -> Response<Body> {
    let mut r = Response::new(Body::new(Bytes::from(body)));
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(content_type).unwrap(),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    r
}
pub(crate) fn json(status: StatusCode, value: &serde_json::Value) -> Response<Body> {
    respond(status, "application/json", value.to_string().into_bytes())
}
pub(crate) fn empty(status: StatusCode) -> Response<Body> {
    let mut r = Response::new(Body::new(Bytes::new()));
    *r.status_mut() = status;
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}
pub(crate) fn error(status: StatusCode, code: &str) -> Response<Body> {
    json(status, &serde_json::json!({ "error": code }))
}
fn not_allowed(allow: &'static str) -> Response<Body> {
    let mut r = error(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed");
    r.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    r
}

pub(crate) fn content_type_is(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case(expected))
}

/// Reject DNS rebinding, browsers and absolute-form targets before any work.
fn guard(shared: &Shared, req: &Request<Incoming>) -> Option<Response<Body>> {
    if req.uri().authority().is_some() || req.uri().scheme().is_some() {
        return Some(error(StatusCode::BAD_REQUEST, "invalid_request"));
    }
    let hosts = req.headers().get_all(header::HOST);
    let mut hosts = hosts.iter();
    let host_ok = matches!((hosts.next(), hosts.next()), (Some(h), None) if h.as_bytes() == shared.host.as_bytes());
    if !host_ok {
        return Some(error(StatusCode::MISDIRECTED_REQUEST, "invalid_host"));
    }
    if req.headers().contains_key(header::ORIGIN) {
        return Some(error(StatusCode::FORBIDDEN, "origin_not_allowed"));
    }
    if req.method() == Method::OPTIONS {
        return Some(not_allowed("GET, POST, DELETE"));
    }
    None
}

async fn body(
    shared: &Shared,
    req: Request<Incoming>,
) -> Result<(HeaderMap, Bytes), Response<Body>> {
    let limit = shared.limits.body_bytes;
    let declared = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > limit as u64) {
        return Err(error(StatusCode::PAYLOAD_TOO_LARGE, "too_large"));
    }
    let (parts, incoming) = req.into_parts();
    match Limited::new(incoming, limit).collect().await {
        Ok(collected) => Ok((parts.headers, collected.to_bytes())),
        Err(_) => Err(error(StatusCode::PAYLOAD_TOO_LARGE, "too_large")),
    }
}

async fn route(shared: &Arc<Shared>, req: Request<Incoming>) -> Response<Body> {
    if let Some(rejected) = guard(shared, &req) {
        return rejected;
    }
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or("").to_owned();
    let method = req.method().clone();
    match (path.as_str(), method) {
        (
            "/.well-known/oauth-protected-resource" | "/.well-known/oauth-protected-resource/mcp",
            Method::GET,
        ) => oauth::resource_metadata(shared),
        ("/.well-known/oauth-authorization-server", Method::GET) => oauth::server_metadata(shared),
        ("/authorize", Method::GET) => oauth::authorize(shared, &query),
        ("/authorize/status", Method::GET) => oauth::status(shared, &query),
        ("/register", Method::POST) => match body(shared, req).await {
            Ok((h, b)) => oauth::register(shared, &h, &b),
            Err(r) => r,
        },
        ("/token", Method::POST) => match body(shared, req).await {
            Ok((h, b)) => oauth::token(shared, &h, &b).await,
            Err(r) => r,
        },
        ("/mcp", Method::POST) => match body(shared, req).await {
            Ok((h, b)) => mcp::post(shared, &h, b).await,
            Err(r) => r,
        },
        ("/mcp", Method::GET) => mcp::get(shared, req.headers()),
        ("/mcp", Method::DELETE) => mcp::delete(shared, req.headers()),
        (
            "/.well-known/oauth-protected-resource"
            | "/.well-known/oauth-protected-resource/mcp"
            | "/.well-known/oauth-authorization-server"
            | "/authorize"
            | "/authorize/status",
            _,
        ) => not_allowed("GET"),
        ("/register" | "/token", _) => not_allowed("POST"),
        ("/mcp", _) => not_allowed("GET, POST, DELETE"),
        _ => error(StatusCode::NOT_FOUND, "not_found"),
    }
}
