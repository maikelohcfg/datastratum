//! One direct HTTP/1.1 exchange per call: no pool, proxy, retry or redirect. The caller owns the
//! connection and request futures, so dropping them closes the socket.
use crate::provider::RateLimit;
use crate::transport::Http;
use crate::{Delivery, ProviderError, ProviderKind};
use http_body_util::{BodyExt, Empty, Full, combinators::BoxBody};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::header::{
    ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST, HeaderMap, HeaderValue,
};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const ERROR_LIMIT: usize = 16 * 1024;

pub(crate) enum Auth<'a> {
    None,
    /// `Authorization: Bearer` (OpenAI-compatible servers and Ollama team endpoints).
    Bearer(&'a str),
    /// `x-api-key` (Anthropic).
    ApiKey(&'a str),
}

pub(crate) struct Call<'a> {
    pub method: Method,
    /// Absolute path and optional query.
    pub path: String,
    pub body: Option<&'a str>,
    pub auth: Auth<'a>,
    pub headers: &'a [(&'static str, &'static str)],
    pub event_stream: bool,
}

pub(crate) fn config_error() -> ProviderError {
    ProviderError::new(
        "invalid_recipient",
        "Choose a valid provider endpoint and model.",
        Delivery::Unsent,
    )
}
pub(crate) fn unavailable() -> ProviderError {
    ProviderError::new(
        "unavailable",
        "Could not connect to the selected provider.",
        Delivery::Unsent,
    )
}
pub(crate) fn unconfirmed() -> ProviderError {
    ProviderError::new(
        "delivery_unconfirmed",
        "The provider connection ended after dispatch began.",
        Delivery::Unconfirmed,
    )
}
pub(crate) fn too_large() -> ProviderError {
    ProviderError::new(
        "response_too_large",
        "The provider response exceeded its byte budget.",
        Delivery::Received,
    )
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

async fn connect(target: &Http) -> Result<Box<dyn Stream>, ProviderError> {
    let tcp = if let Some(ip) = target.loopback {
        TcpStream::connect(SocketAddr::new(ip, target.port)).await
    } else {
        TcpStream::connect((target.host.as_str(), target.port)).await
    }
    .map_err(|_| unavailable())?;
    if target.url.scheme() == "https" {
        let tls = native_tls::TlsConnector::new().map_err(|_| unavailable())?;
        let tls = tokio_native_tls::TlsConnector::from(tls)
            .connect(&target.host, tcp)
            .await
            .map_err(|_| unavailable())?;
        Ok(Box::new(tls))
    } else {
        Ok(Box::new(tcp))
    }
}

fn secret_header(value: String) -> Result<HeaderValue, ProviderError> {
    let mut value = HeaderValue::from_str(&value).map_err(|_| config_error())?;
    value.set_sensitive(true);
    Ok(value)
}

fn valid_secret(target: &Http, secret: &str) -> bool {
    // A key may cross plaintext HTTP only to a literal loopback address on this device.
    (target.url.scheme() == "https" || target.loopback.is_some())
        && !secret.is_empty()
        && secret.len() <= 8192
        && secret.bytes().all(|b| b.is_ascii_graphic())
}

/// Send one request and stream the successful body into `sink`. `admit` runs after the
/// connection is ready and immediately before the request is written.
pub(crate) async fn send(
    target: &Http,
    call: Call<'_>,
    limit: usize,
    wait: Duration,
    admit: impl AsyncFnOnce() -> bool,
    sink: &mut (dyn FnMut(&[u8]) -> Result<(), ProviderError> + Send),
) -> Result<RateLimit, ProviderError> {
    let authority = &target.url[url::Position::BeforeHost..url::Position::AfterPort];
    let mut builder = Request::builder()
        .method(call.method)
        .uri(&call.path)
        .header(HOST, authority)
        .header(CONNECTION, "close");
    if call.body.is_some() {
        builder = builder.header(CONTENT_TYPE, "application/json");
    }
    builder = builder.header(
        ACCEPT,
        if call.event_stream {
            "text/event-stream"
        } else {
            "application/json"
        },
    );
    for (name, value) in call.headers {
        builder = builder.header(*name, *value);
    }
    match call.auth {
        Auth::None => {}
        Auth::Bearer(token) if valid_secret(target, token) => {
            builder = builder.header(AUTHORIZATION, secret_header(format!("Bearer {token}"))?);
        }
        Auth::ApiKey(key) if valid_secret(target, key) => {
            builder = builder.header("x-api-key", secret_header(key.to_owned())?);
        }
        _ => return Err(config_error()),
    }
    let body: BoxBody<Bytes, std::convert::Infallible> = match call.body {
        Some(body) => Full::new(Bytes::copy_from_slice(body.as_bytes())).boxed(),
        None => Empty::new().boxed(),
    };
    let request = builder.body(body).map_err(|_| config_error())?;
    let (mut sender, connection) = timeout(CONNECT_TIMEOUT, async {
        let stream = connect(target).await?;
        http1::Builder::new()
            .max_headers(96)
            .max_buf_size(64 * 1024)
            .handshake(TokioIo::new(stream))
            .await
            .map_err(|_| unavailable())
    })
    .await
    .map_err(|_| unavailable())??;

    if !admit().await {
        return Err(ProviderError::new(
            "context_changed",
            "The source or approval changed before dispatch.",
            Delivery::Unsent,
        ));
    }

    let exchange = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| unconfirmed())?;
        let status = response.status();
        let headers = response.headers().clone();
        let rate = rate_limit(&headers);
        let mut body = response.into_body();
        let mut received = 0usize;
        let mut error_body = Vec::new();
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|_| unconfirmed())?;
            if let Some(data) = frame.data_ref() {
                if status != StatusCode::OK {
                    // Keep a bounded prefix only to classify the error. It is never surfaced.
                    let room = ERROR_LIMIT.saturating_sub(error_body.len());
                    error_body.extend_from_slice(&data[..data.len().min(room)]);
                    continue;
                }
                received += data.len();
                if received > limit {
                    return Err(too_large());
                }
                sink(data)?;
            }
        }
        if status != StatusCode::OK {
            return Err(rejected(target.kind, status, &rate, &error_body));
        }
        Ok(rate)
    };
    tokio::pin!(exchange);
    timeout(wait, async {
        tokio::select! {
            biased;
            result = &mut exchange => result,
            _ = connection => exchange.await,
        }
    })
    .await
    .map_err(|_| unconfirmed())?
}

fn header<T: std::str::FromStr>(headers: &HeaderMap, name: &str) -> Option<T> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

fn reset(headers: &HeaderMap, name: &str) -> Option<String> {
    let value = headers.get(name)?.to_str().ok()?.trim();
    (!value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".:+-".contains(&b)))
    .then(|| value.to_owned())
}

/// Documented rate-limit headers: OpenAI `x-ratelimit-*`, Anthropic `anthropic-ratelimit-*`,
/// and `retry-after` in whole seconds.
pub(crate) fn rate_limit(headers: &HeaderMap) -> RateLimit {
    RateLimit {
        requests_remaining: header(headers, "x-ratelimit-remaining-requests")
            .or_else(|| header(headers, "anthropic-ratelimit-requests-remaining")),
        tokens_remaining: header(headers, "x-ratelimit-remaining-tokens")
            .or_else(|| header(headers, "anthropic-ratelimit-tokens-remaining")),
        reset: reset(headers, "x-ratelimit-reset-requests")
            .or_else(|| reset(headers, "anthropic-ratelimit-requests-reset")),
        retry_after_seconds: header(headers, "retry-after"),
        used_percent: None,
    }
}

#[derive(Deserialize)]
struct OpenAiError {
    error: OpenAiErrorBody,
}
#[derive(Deserialize)]
struct OpenAiErrorBody {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    code: Option<serde_json::Value>,
}
#[derive(Deserialize)]
struct AnthropicError {
    error: AnthropicErrorBody,
}
#[derive(Deserialize)]
struct AnthropicErrorBody {
    #[serde(rename = "type")]
    kind: String,
}

/// Map a provider's documented error type to a stable code. The body text is discarded.
pub(crate) fn classify(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "authentication_error" | "invalid_api_key" => (
            "authentication_failed",
            "The provider rejected the API key.",
        ),
        "permission_error" | "permission_denied" => (
            "permission_denied",
            "The API key is not permitted to use this model or endpoint.",
        ),
        "rate_limit_error" | "rate_limit_exceeded" | "slow_down" => (
            "rate_limited",
            "The provider rate limit was reached. Wait before sending another request.",
        ),
        "insufficient_quota" | "billing_error" => (
            "quota_exceeded",
            "The provider account has no remaining quota or billing is unavailable.",
        ),
        "overloaded_error" | "server_is_overloaded" | "service_unavailable_error" => {
            ("overloaded", "The provider is temporarily overloaded.")
        }
        "not_found_error" | "model_not_found" => (
            "not_found",
            "The provider does not offer the selected model or endpoint.",
        ),
        "request_too_large" | "context_length_exceeded" => (
            "provider_request_too_large",
            "The provider rejected the request size.",
        ),
        "invalid_request_error" => (
            "invalid_request",
            "The provider rejected the request as invalid.",
        ),
        "api_error" | "server_error" | "timeout_error" => {
            ("provider_error", "The provider reported an internal error.")
        }
        _ => return None,
    })
}

fn rejected(
    kind: ProviderKind,
    status: StatusCode,
    rate: &RateLimit,
    body: &[u8],
) -> ProviderError {
    let documented = match kind {
        ProviderKind::OpenAiCompatible => serde_json::from_slice::<OpenAiError>(body)
            .ok()
            .and_then(|e| {
                let code = e
                    .error
                    .code
                    .as_ref()
                    .and_then(|c| c.as_str())
                    .and_then(classify);
                code.or_else(|| e.error.kind.as_deref().and_then(classify))
            }),
        ProviderKind::Anthropic => serde_json::from_slice::<AnthropicError>(body)
            .ok()
            .and_then(|e| classify(&e.error.kind)),
        _ => None,
    };
    let (code, message) = documented.unwrap_or(match status.as_u16() {
        401 => (
            "authentication_failed",
            "The provider rejected the API key.",
        ),
        403 => (
            "permission_denied",
            "The API key is not permitted to use this model or endpoint.",
        ),
        404 => (
            "not_found",
            "The provider does not offer the selected model or endpoint.",
        ),
        429 => (
            "rate_limited",
            "The provider rate limit was reached. Wait before sending another request.",
        ),
        529 | 503 => ("overloaded", "The provider is temporarily overloaded."),
        _ => (
            "provider_rejected",
            "The selected provider returned an unsuccessful HTTP status.",
        ),
    });
    ProviderError {
        status: Some(status.as_u16()),
        retry_after: rate.retry_after_seconds,
        ..ProviderError::new(code, message, Delivery::Received)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_error_types_map_to_stable_codes_without_provider_text() {
        let body = br#"{"error":{"message":"Incorrect API key provided: sk-abc***xyz","type":"invalid_request_error","param":null,"code":"invalid_api_key"}}"#;
        let e = rejected(
            ProviderKind::OpenAiCompatible,
            StatusCode::UNAUTHORIZED,
            &RateLimit::default(),
            body,
        );
        assert_eq!(e.code(), "authentication_failed");
        assert!(!e.to_string().contains("sk-"));
        let body = br#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"},"request_id":"req_1"}"#;
        let rate = RateLimit {
            retry_after_seconds: Some(7),
            ..RateLimit::default()
        };
        let e = rejected(
            ProviderKind::Anthropic,
            StatusCode::from_u16(529).unwrap(),
            &rate,
            body,
        );
        assert_eq!(
            (e.code(), e.status(), e.retry_after()),
            ("overloaded", Some(529), Some(7))
        );
        let e = rejected(
            ProviderKind::Ollama,
            StatusCode::TOO_MANY_REQUESTS,
            &rate,
            b"{}",
        );
        assert_eq!(e.code(), "rate_limited");
    }
}
