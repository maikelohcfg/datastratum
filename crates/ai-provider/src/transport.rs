use crate::http::{self, Auth, Call, config_error};
use crate::provider::StreamEvent;
use crate::{Delivery, Envelope, ProviderError, ProviderKind, Reply};
use hyper::Method;
use serde::Deserialize;
use serde_json::json;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use url::Url;

/// An HTTP provider endpoint. The connection always goes directly to `host:port`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Http {
    pub kind: ProviderKind,
    pub url: Url,
    pub host: String,
    pub port: u16,
    pub loopback: Option<IpAddr>,
    /// Base path without a trailing slash, such as `/v1`.
    pub base: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Location {
    Http(Http),
    /// The user's own Codex executable, started as a child process.
    Process(PathBuf),
}

/// A provider endpoint without a model, used to list models before one is chosen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    pub(crate) kind: ProviderKind,
    pub(crate) location: Location,
}

/// A provider endpoint and the selected model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recipient {
    target: Target,
    model: String,
    endpoint: String,
}

fn parse_http(
    kind: ProviderKind,
    base_url: &str,
    local_only: bool,
    allowed_path: impl Fn(&str) -> bool,
) -> Result<Http, ProviderError> {
    if base_url.len() > 512
        || base_url
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'\\')
    {
        return Err(config_error());
    }
    let url = Url::parse(base_url).map_err(|_| config_error())?;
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
        || !allowed_path(url.path())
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
    // A loopback address must be written literally, so an alias cannot be resolved elsewhere.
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
    let port = url
        .port_or_known_default()
        .filter(|p| *p != 0)
        .ok_or_else(config_error)?;
    let base = url.path().trim_end_matches('/').to_owned();
    Ok(Http {
        kind,
        url,
        host,
        port,
        loopback,
        base,
    })
}

impl Target {
    /// Parse a configured endpoint. HTTP is accepted only for a literal loopback address.
    pub fn new(
        kind: ProviderKind,
        endpoint: &str,
        local_only: bool,
    ) -> Result<Self, ProviderError> {
        let location = match kind {
            ProviderKind::Ollama => Location::Http(parse_http(kind, endpoint, local_only, |p| {
                matches!(p, "/" | "/api" | "/api/" | "/api/chat")
            })?),
            ProviderKind::OpenAiCompatible => {
                Location::Http(parse_http(kind, endpoint, local_only, |p| {
                    p.len() <= 128
                        && !p.contains("//")
                        && !p.split('/').any(|s| s == "." || s == "..")
                        && p.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b))
                })?)
            }
            ProviderKind::Anthropic => {
                Location::Http(parse_http(kind, endpoint, local_only, |p| p == "/")?)
            }
            ProviderKind::Codex => {
                let path = Path::new(endpoint);
                if local_only
                    || endpoint.len() > 1024
                    || !path.is_absolute()
                    || endpoint.chars().any(char::is_control)
                    || !path.is_file()
                {
                    return Err(config_error());
                }
                Location::Process(path.to_owned())
            }
        };
        Ok(Self { kind, location })
    }

    pub fn kind(&self) -> ProviderKind {
        self.kind
    }

    /// True for a literal loopback HTTP endpoint. Such an endpoint can still forward requests.
    pub fn loopback(&self) -> bool {
        matches!(&self.location, Location::Http(h) if h.loopback.is_some())
    }

    /// True when requests are known to stay on this device: a literal loopback Ollama endpoint,
    /// whose model is checked to be installed locally before every request. A loopback
    /// OpenAI-compatible endpoint can be a gateway or a tunnel that forwards requests, and its API
    /// cannot answer that check, so it does not count.
    pub fn on_device(&self) -> bool {
        self.kind == ProviderKind::Ollama && self.loopback()
    }

    pub(crate) fn http(&self) -> Option<&Http> {
        match &self.location {
            Location::Http(h) => Some(h),
            Location::Process(_) => None,
        }
    }

    pub(crate) fn binary(&self) -> Option<&Path> {
        match &self.location {
            Location::Process(p) => Some(p),
            Location::Http(_) => None,
        }
    }

    /// Path appended to the base URL for generation.
    pub(crate) fn chat_path(&self) -> String {
        match &self.location {
            Location::Http(h) => match self.kind {
                ProviderKind::Ollama => "/api/chat".into(),
                ProviderKind::OpenAiCompatible => format!("{}/chat/completions", h.base),
                _ => "/v1/messages".into(),
            },
            Location::Process(_) => String::new(),
        }
    }

    /// Displayed endpoint: the full generation URL, or the Codex executable path.
    /// The host and any explicit port, in the ASCII (punycode) form the connection uses.
    pub fn host(&self) -> Option<String> {
        match &self.location {
            Location::Http(h) => {
                let host = h.url.host_str()?;
                Some(match h.url.port() {
                    Some(port) => format!("{host}:{port}"),
                    None => host.to_owned(),
                })
            }
            Location::Process(_) => None,
        }
    }

    pub fn endpoint(&self) -> String {
        match &self.location {
            Location::Http(h) => {
                let mut url = h.url.clone();
                url.set_path(&self.chat_path());
                url.into()
            }
            Location::Process(p) => p.display().to_string(),
        }
    }
}

fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 128
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".:_/-@+".contains(&b))
}

impl Recipient {
    /// The native Ollama chat endpoint. Kept for existing callers.
    pub fn new(base_url: &str, model: &str, local_only: bool) -> Result<Self, ProviderError> {
        Self::with_model(
            Target::new(ProviderKind::Ollama, base_url, local_only)?,
            model,
        )
    }

    pub fn with_model(target: Target, model: &str) -> Result<Self, ProviderError> {
        if !valid_model(model) {
            return Err(config_error());
        }
        let lower = model.to_ascii_lowercase();
        // A loopback Ollama-family endpoint can forward ":cloud" models upstream.
        if target.loopback()
            && matches!(
                target.kind,
                ProviderKind::Ollama | ProviderKind::OpenAiCompatible
            )
            && (lower.ends_with(":cloud") || lower.ends_with("-cloud"))
        {
            return Err(config_error());
        }
        Ok(Self {
            endpoint: target.endpoint(),
            target,
            model: model.to_owned(),
        })
    }

    pub(crate) fn is_loopback(&self) -> bool {
        self.target.loopback()
    }

    pub fn on_device(&self) -> bool {
        self.target.on_device()
    }

    pub fn kind(&self) -> ProviderKind {
        self.target.kind
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn model(&self) -> &str {
        &self.model
    }
}

pub(crate) fn auth(kind: ProviderKind, secret: Option<&str>) -> Auth<'_> {
    match (kind, secret) {
        (_, None) => Auth::None,
        (ProviderKind::Anthropic, Some(key)) => Auth::ApiKey(key),
        (_, Some(token)) => Auth::Bearer(token),
    }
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

/// For a literal loopback Ollama recipient, verify the named model's local capabilities before
/// releasing any prompt, identifier or tool result. Only the model name is sent.
pub(crate) async fn check_local_model(
    recipient: &Recipient,
    bearer: Option<&str>,
) -> Result<(), ProviderError> {
    let Some(target) = recipient.target.http() else {
        return Err(config_error());
    };
    if bearer.is_some() && target.url.scheme() != "https" {
        return Err(config_error());
    }
    let model = json!({"model":recipient.model}).to_string();
    let mut bytes = Vec::new();
    http::send(
        target,
        Call {
            method: Method::POST,
            path: "/api/show".into(),
            body: Some(&model),
            auth: auth(ProviderKind::Ollama, bearer),
            headers: &[],
            event_stream: false,
        },
        512 * 1024,
        http::CONNECT_TIMEOUT,
        async || true,
        &mut |chunk| {
            bytes.extend_from_slice(chunk);
            Ok(())
        },
    )
    .await
    .map_err(|e| e.with_delivery(Delivery::Unsent))?;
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

/// Send precisely the reviewed body once.
pub async fn dispatch(envelope: &Envelope, secret: Option<&str>) -> Result<Reply, ProviderError> {
    dispatch_checked(envelope, secret, || std::future::ready(true)).await
}

/// Recheck the current native authority after the transport is ready and immediately before
/// writing any reviewed bytes. The selected provider's adapter is used.
pub async fn dispatch_checked<F, Fut>(
    envelope: &Envelope,
    secret: Option<&str>,
    admit: F,
) -> Result<Reply, ProviderError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = bool>,
{
    let completion =
        crate::wire::generate(envelope.prepared(), secret, admit, &mut |_: StreamEvent| {}).await?;
    envelope.accept(completion)
}
