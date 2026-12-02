use crate::{Delivery, Envelope, ProviderError, Reply};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::header::{AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::json;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use url::Url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const CHAT_TIMEOUT: Duration = Duration::from_secs(120);
const REPLY_LIMIT: usize = 32 * 1024;

#[derive(Clone, Eq, PartialEq)]
pub struct Recipient {
    url: Url,
    host: String,
    port: u16,
    loopback: Option<IpAddr>,
    model: String,
}

fn config_error() -> ProviderError {
    ProviderError::new(
        "invalid_recipient",
        "Choose a valid provider endpoint and model.",
        Delivery::Unsent,
    )
}

impl Recipient {
    pub fn new(base_url: &str, model: &str, local_only: bool) -> Result<Self, ProviderError> {
        if model.is_empty()
            || model.len() > 128
            || base_url.len() > 512
            || !model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".:_/-".contains(&b))
            || base_url
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'\\')
        {
            return Err(config_error());
        }
        let mut url = Url::parse(base_url).map_err(|_| config_error())?;
        let authority = base_url
            .split_once("://")
            .ok_or_else(config_error)?
            .1
            .split('/')
            .next()
            .ok_or_else(config_error)?;
        if authority.contains('@')
            || url.query().is_some()
            || url.fragment().is_some()
            || !matches!(url.path(), "/" | "/api" | "/api/" | "/api/chat")
        {
            return Err(config_error());
        }
        let host = url
            .host_str()
            .ok_or_else(config_error)?
            .trim_matches(['[', ']'])
            .to_owned();
        let loopback = host.parse::<IpAddr>().ok().filter(IpAddr::is_loopback);
        let supplied_host = authority
            .parse::<hyper::http::uri::Authority>()
            .map_err(|_| config_error())?;
        if loopback.is_some()
            && supplied_host
                .host()
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .ok()
                != loopback
        {
            return Err(config_error());
        }
        if local_only && loopback.is_none()
            || !matches!((url.scheme(), loopback), ("http", Some(_)) | ("https", _))
        {
            return Err(config_error());
        }
        let lower = model.to_ascii_lowercase();
        if loopback.is_some() && (lower.ends_with(":cloud") || lower.ends_with("-cloud")) {
            return Err(config_error());
        }
        let port = url
            .port_or_known_default()
            .filter(|p| *p != 0)
            .ok_or_else(config_error)?;
        url.set_path("/api/chat");
        Ok(Self {
            url,
            host,
            port,
            loopback,
            model: model.to_owned(),
        })
    }

    pub(crate) fn is_loopback(&self) -> bool {
        self.loopback.is_some()
    }

    pub fn endpoint(&self) -> &str {
        self.url.as_str()
    }

    pub fn model(&self) -> &str {
        &self.model
    }
}

fn unavailable() -> ProviderError {
    ProviderError::new(
        "unavailable",
        "Could not connect to the selected provider.",
        Delivery::Unsent,
    )
}
fn unconfirmed() -> ProviderError {
    ProviderError::new(
        "delivery_unconfirmed",
        "The provider connection ended after dispatch began.",
        Delivery::Unconfirmed,
    )
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

async fn connect(recipient: &Recipient) -> Result<Box<dyn Stream>, ProviderError> {
    let tcp = if let Some(ip) = recipient.loopback {
        TcpStream::connect(SocketAddr::new(ip, recipient.port)).await
    } else {
        TcpStream::connect((recipient.host.as_str(), recipient.port)).await
    }
    .map_err(|_| unavailable())?;
    if recipient.url.scheme() == "https" {
        let tls = native_tls::TlsConnector::new().map_err(|_| unavailable())?;
        let tls = tokio_native_tls::TlsConnector::from(tls)
            .connect(&recipient.host, tcp)
            .await
            .map_err(|_| unavailable())?;
        Ok(Box::new(tls))
    } else {
        Ok(Box::new(tcp))
    }
}

async fn receive(
    response: Response<hyper::body::Incoming>,
    limit: usize,
) -> Result<Vec<u8>, ProviderError> {
    if response.status() != StatusCode::OK {
        return Err(ProviderError::new(
            "provider_rejected",
            "The selected provider returned an unsuccessful HTTP status.",
            Delivery::Received,
        ));
    }
    let mut body = response.into_body();
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| unconfirmed())?;
        if let Some(data) = frame.data_ref() {
            if data.len() > limit - bytes.len() {
                return Err(ProviderError::new(
                    "response_too_large",
                    "The provider response exceeded its byte budget.",
                    Delivery::Received,
                ));
            }
            bytes.extend_from_slice(data);
        }
    }
    Ok(bytes)
}

/// Connect directly for each exchange. The connection and request futures are both owned by the
/// caller so cancellation drops the underlying socket. There is no pool, proxy, retry or redirect.
async fn post(
    recipient: &Recipient,
    path: &'static str,
    body: &str,
    bearer: Option<&str>,
    limit: usize,
    wait: Duration,
    admit: impl AsyncFnOnce() -> bool,
) -> Result<Vec<u8>, ProviderError> {
    let authority = &recipient.url[url::Position::BeforeHost..url::Position::AfterPort];
    let mut builder = Request::post(path)
        .header(HOST, authority)
        .header(CONTENT_TYPE, "application/json")
        .header(CONNECTION, "close");
    if let Some(token) = bearer {
        if recipient.url.scheme() != "https"
            || token.is_empty()
            || token.len() > 8192
            || !token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(config_error());
        }
        let mut value =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| config_error())?;
        value.set_sensitive(true);
        builder = builder.header(AUTHORIZATION, value);
    }
    let request = builder
        .body(Full::new(Bytes::copy_from_slice(body.as_bytes())))
        .map_err(|_| config_error())?;
    let (mut sender, connection) = timeout(CONNECT_TIMEOUT, async {
        let stream = connect(recipient).await?;
        http1::Builder::new()
            .max_headers(48)
            .max_buf_size(32 * 1024)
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
        receive(response, limit).await
    };
    tokio::pin!(exchange);
    timeout(wait, async {
        tokio::select! {
            biased;
            result=&mut exchange=>result,
            _=connection=>exchange.await,
        }
    })
    .await
    .map_err(|_| unconfirmed())?
}

#[derive(Deserialize)]
struct ModelDetails {
    format: String,
}
#[derive(Deserialize)]
struct LocalModel {
    #[serde(default)]
    remote_model: String,
    #[serde(default)]
    remote_host: String,
    details: ModelDetails,
    capabilities: Vec<String>,
    model_info: serde_json::Value,
}

async fn check_local_model(
    recipient: &Recipient,
    bearer: Option<&str>,
) -> Result<(), ProviderError> {
    let model = json!({"model":recipient.model}).to_string();
    let bytes = post(
        recipient,
        "/api/show",
        &model,
        bearer,
        512 * 1024,
        CONNECT_TIMEOUT,
        async || true,
    )
    .await
    .map_err(|e| ProviderError {
        delivery: Delivery::Unsent,
        ..e
    })?;
    let refused = || {
        ProviderError::new(
            "local_model_unavailable",
            "The endpoint must report a locally installed tool-capable model.",
            Delivery::Unsent,
        )
    };
    let model: LocalModel = serde_json::from_slice(&bytes).map_err(|_| refused())?;
    if !model.remote_model.is_empty()
        || !model.remote_host.is_empty()
        || model.details.format.is_empty()
        || model
            .model_info
            .get("general.architecture")
            .and_then(|v| v.as_str())
            .is_none_or(str::is_empty)
        || !model.capabilities.iter().any(|c| c == "tools")
    {
        return Err(refused());
    }
    Ok(())
}

/// Send precisely the reviewed body once. For a literal loopback recipient, verify the named
/// model's local capabilities before releasing any prompt, identifier or tool result.
pub async fn dispatch(envelope: &Envelope, bearer: Option<&str>) -> Result<Reply, ProviderError> {
    dispatch_checked(envelope, bearer, || std::future::ready(true)).await
}

/// Recheck the current native authority after the transport is ready and immediately before queuing any chat bytes.
pub async fn dispatch_checked<F, Fut>(
    envelope: &Envelope,
    bearer: Option<&str>,
    admit: F,
) -> Result<Reply, ProviderError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = bool>,
{
    if envelope.recipient.loopback.is_some() {
        check_local_model(&envelope.recipient, bearer).await?;
    }
    let bytes = post(
        &envelope.recipient,
        "/api/chat",
        envelope.json(),
        bearer,
        REPLY_LIMIT,
        CHAT_TIMEOUT,
        async || admit().await,
    )
    .await?;
    envelope.reply(&bytes)
}
