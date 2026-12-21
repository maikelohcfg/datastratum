//! One bounded HTTPS POST of a batch to PostHog's capture API: no SDK, no pool, no proxy,
//! no redirect. A failure is never shown to anyone; the caller retries a few times and
//! then drops the batch.

use datastratum_core::UsageEvent;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::header::{CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HOST};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use uuid::Uuid;

/// PostHog's United States ingestion host and its batch capture path.
pub(super) const POSTHOG_HOST: &str = "us.i.posthog.com";
pub(super) const POSTHOG_BATCH_PATH: &str = "/batch/";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// The most of a response body read before the connection is dropped.
const RESPONSE_LIMIT: usize = 4 * 1024;

/// Where a batch goes. Outside tests it is always PostHog over HTTPS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Endpoint {
    PostHog,
    /// A stand-in on this computer's loopback interface, for tests only.
    #[cfg(test)]
    Loopback(std::net::SocketAddr),
}

/// How one attempt ended.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Delivery {
    Accepted,
    /// The request was refused for good (400, 401, 413 and other client errors).
    Refused,
    /// Worth another try: no connection, a timeout, 408, 429 or a server error.
    Retry,
}

/// `$process_person_profile`: PostHog makes no person profile for the installation ID.
pub(super) const PROCESS_PERSON_PROFILE: bool = false;
/// `$geoip_disable`: `Some(true)` would ask PostHog to skip its location lookup. The owner
/// chose to keep country, which PostHog works out from the request's address, so it is not
/// sent; the project drops every finer location property before events are stored.
pub(super) const GEOIP_DISABLE: Option<bool> = None;

/// The exact JSON of one batch. Each event carries the installation ID at the top level as
/// `distinct_id`, and only its own properties plus the PostHog flags above; no `$set`, no
/// timestamp.
pub(super) fn body(key: &str, distinct_id: Uuid, events: &[UsageEvent]) -> Value {
    let batch: Vec<Value> = events
        .iter()
        .map(|event| {
            let mut properties = match serde_json::to_value(event) {
                Ok(Value::Object(mut tagged)) => match tagged.remove("properties") {
                    Some(Value::Object(properties)) => properties,
                    _ => Map::new(),
                },
                _ => Map::new(),
            };
            properties.insert(
                "$process_person_profile".into(),
                Value::Bool(PROCESS_PERSON_PROFILE),
            );
            if let Some(disable) = GEOIP_DISABLE {
                properties.insert("$geoip_disable".into(), Value::Bool(disable));
            }
            json!({
                "event": event.name(),
                "distinct_id": distinct_id.hyphenated().to_string(),
                "properties": properties,
            })
        })
        .collect();
    json!({ "api_key": key, "batch": batch })
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

async fn connect(endpoint: &Endpoint) -> Option<(Box<dyn Stream>, &'static str)> {
    match endpoint {
        Endpoint::PostHog => {
            let tcp = TcpStream::connect((POSTHOG_HOST, 443)).await.ok()?;
            let tls = native_tls::TlsConnector::new().ok()?;
            let tls = tokio_native_tls::TlsConnector::from(tls)
                .connect(POSTHOG_HOST, tcp)
                .await
                .ok()?;
            Some((Box::new(tls), POSTHOG_HOST))
        }
        #[cfg(test)]
        Endpoint::Loopback(address) => {
            assert!(address.ip().is_loopback(), "tests send only to loopback");
            let tcp = TcpStream::connect(address).await.ok()?;
            Some((Box::new(tcp), "127.0.0.1"))
        }
    }
}

/// Posts one batch and reads the status, within `wait` in all.
pub(super) async fn post(endpoint: &Endpoint, body: &Value, wait: Duration) -> Delivery {
    let Ok(bytes) = serde_json::to_vec(body) else {
        return Delivery::Refused;
    };
    let attempt = async {
        let (stream, host) = timeout(CONNECT_TIMEOUT, connect(endpoint))
            .await
            .ok()
            .flatten()?;
        let (mut sender, connection) = http1::Builder::new()
            .max_buf_size(64 * 1024)
            .handshake::<_, Full<Bytes>>(TokioIo::new(stream))
            .await
            .ok()?;
        let request = Request::builder()
            .method(Method::POST)
            .uri(POSTHOG_BATCH_PATH)
            .header(HOST, host)
            .header(CONNECTION, "close")
            .header(CONTENT_TYPE, "application/json")
            .header(CONTENT_LENGTH, bytes.len())
            .body(Full::new(Bytes::from(bytes)))
            .ok()?;
        let exchange = async {
            let response = sender.send_request(request).await.ok()?;
            let status = response.status();
            // Read a bounded part of the body so the server sees the exchange finish.
            let mut body = response.into_body();
            let mut read = 0usize;
            while read < RESPONSE_LIMIT {
                match body.frame().await {
                    Some(Ok(frame)) => read += frame.data_ref().map_or(0, |data| data.len()),
                    _ => break,
                }
            }
            Some(status)
        };
        tokio::pin!(exchange);
        tokio::select! {
            biased;
            status = &mut exchange => status,
            _ = connection => exchange.await,
        }
    };
    match timeout(wait, attempt).await {
        Ok(Some(status)) if status.is_success() => Delivery::Accepted,
        Ok(Some(StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS)) => Delivery::Retry,
        Ok(Some(status)) if status.is_server_error() => Delivery::Retry,
        Ok(Some(_)) => Delivery::Refused,
        Ok(None) | Err(_) => Delivery::Retry,
    }
}
