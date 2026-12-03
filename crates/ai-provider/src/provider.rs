//! Provider-neutral generation contracts (foundation 14.3).
//!
//! Authentication is separate from generation: callers resolve a credential natively and pass a
//! borrowed secret to each call. A [`Prepared`] request carries the exact bytes the operator
//! reviewed. [`generate`] sends them once, streams [`StreamEvent`]s and returns a [`Completion`].
//! Dropping the future cancels the request and closes its socket or child process.
use crate::codex::Session as CodexSession;
use crate::{Delivery, ProviderError, Recipient};
pub use datastratum_core::AiProviderKind as ProviderKind;
use serde_json::value::RawValue;
use std::sync::Arc;

/// What a provider integration can do. Callers negotiate behaviour from these flags.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities {
    pub streaming: bool,
    pub tool_calling: bool,
    /// Dropping an in-flight generation stops it.
    pub cancellation: bool,
    pub model_listing: bool,
    pub usage: bool,
    pub rate_limits: bool,
    /// The integration is experimental upstream and must be labelled as such.
    pub experimental: bool,
}

impl Capabilities {
    pub fn of(kind: ProviderKind) -> Self {
        let http = Self {
            streaming: true,
            tool_calling: true,
            cancellation: true,
            model_listing: true,
            usage: true,
            rate_limits: true,
            experimental: false,
        };
        match kind {
            // The native Ollama adapter keeps the reviewed non-streaming body of earlier releases.
            ProviderKind::Ollama => Self {
                streaming: false,
                rate_limits: false,
                ..http
            },
            ProviderKind::OpenAiCompatible | ProviderKind::Anthropic => http,
            ProviderKind::Codex => Self {
                experimental: true,
                ..http
            },
        }
    }
}

/// Stable description of a configured provider and model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderDescriptor {
    pub kind: ProviderKind,
    /// Generation endpoint URL, or the Codex executable for the app-server adapter.
    pub endpoint: String,
    pub model: String,
    /// True only when requests stay on this device.
    pub on_device: bool,
    pub capabilities: Capabilities,
}

/// A model reported by the provider. DataStratum never hardcodes model names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelDescriptor {
    pub id: String,
    pub display_name: Option<String>,
    pub default: bool,
}

/// One message of a provider-neutral conversation. The system prompt is held separately.
#[derive(Clone, Debug)]
pub enum Message {
    User(String),
    Assistant { text: String, calls: Vec<ToolUse> },
    ToolResult { call: ToolUse, content: String },
}

/// A tool DataStratum offers. Providers can call only these; there is no shell, file or network tool.
#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments object.
    pub parameters: serde_json::Value,
}

/// A structured tool call returned by the provider.
#[derive(Clone, Debug)]
pub struct ToolUse {
    /// Provider call ID. Ollama may omit it; OpenAI, Anthropic and Codex always supply one.
    pub id: Option<String>,
    pub name: String,
    /// The raw JSON arguments object. Validate before acting on it.
    pub arguments: Box<RawValue>,
    /// Ollama's optional function index, echoed unchanged in history.
    pub index: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Conversation {
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    /// Upper bound on generated tokens where the provider supports one.
    pub max_output_tokens: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// Rate-limit state reported by the provider. Missing fields were not reported.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RateLimit {
    pub requests_remaining: Option<u64>,
    pub tokens_remaining: Option<u64>,
    /// Provider-formatted reset time, such as `6m0s` or an RFC 3339 timestamp.
    pub reset: Option<String>,
    pub retry_after_seconds: Option<u32>,
    /// Codex reports a percentage of its plan window instead of counts.
    pub used_percent: Option<u8>,
}

impl RateLimit {
    pub(crate) fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    Refusal,
    Other,
}

/// Incremental generation output.
#[derive(Clone, Debug)]
pub enum StreamEvent {
    Text(String),
    ToolCall(ToolUse),
    Usage(Usage),
    RateLimit(RateLimit),
    /// The provider asked to use an ability DataStratum does not grant, and was refused.
    Refused(&'static str),
}

#[derive(Clone, Debug)]
pub struct Completion {
    pub text: String,
    pub calls: Vec<ToolUse>,
    pub stop: StopReason,
    pub usage: Usage,
    pub rate_limit: Option<RateLimit>,
    /// Abilities that were requested and refused during this generation.
    pub refused: Vec<&'static str>,
}

impl Completion {
    pub(crate) fn new() -> Self {
        Self {
            text: String::new(),
            calls: vec![],
            stop: StopReason::Other,
            usage: Usage::default(),
            rate_limit: None,
            refused: vec![],
        }
    }
}

/// State carried between requests of one exchange. HTTP providers are stateless; the Codex
/// adapter keeps its app-server process, thread and pending tool call here. Dropping the last
/// handle stops the child process.
#[derive(Clone, Default)]
pub struct Session {
    pub(crate) codex: Arc<CodexSession>,
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.codex, &other.codex)
    }
}

/// A rendered request. `body` is exactly what DataStratum writes for this conversation.
#[derive(Clone)]
pub struct Prepared {
    pub(crate) recipient: Recipient,
    pub(crate) conversation: Conversation,
    pub(crate) body: String,
    pub(crate) session: Session,
}

impl Prepared {
    pub fn body(&self) -> &str {
        &self.body
    }
    pub fn recipient(&self) -> &Recipient {
        &self.recipient
    }
    pub fn conversation(&self) -> &Conversation {
        &self.conversation
    }
}

/// The provider interface of foundation 14.3. [`Recipient`] implements it for every adapter.
pub trait AiProvider: Send + Sync {
    fn descriptor(&self) -> ProviderDescriptor;

    /// List models from the provider. This sends only authentication, never database context.
    fn list_models(
        &self,
        credential: Option<&str>,
    ) -> impl Future<Output = Result<Vec<ModelDescriptor>, ProviderError>> + Send;

    /// Render the exact request for review. Nothing is sent.
    fn prepare(
        &self,
        conversation: Conversation,
        session: &Session,
    ) -> Result<Prepared, ProviderError>;
}

impl AiProvider for Recipient {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            kind: self.kind(),
            endpoint: self.endpoint().to_owned(),
            model: self.model().to_owned(),
            on_device: self.on_device(),
            capabilities: Capabilities::of(self.kind()),
        }
    }

    fn list_models(
        &self,
        credential: Option<&str>,
    ) -> impl Future<Output = Result<Vec<ModelDescriptor>, ProviderError>> + Send {
        crate::models::list(self.target(), credential)
    }

    fn prepare(
        &self,
        conversation: Conversation,
        session: &Session,
    ) -> Result<Prepared, ProviderError> {
        crate::wire::prepare(self, conversation, session)
    }
}

/// Send a reviewed request once. `admit` runs after the transport is ready and immediately
/// before any reviewed bytes are written; returning false withholds them.
pub async fn generate<F, Fut>(
    prepared: &Prepared,
    credential: Option<&str>,
    admit: F,
    events: &mut (dyn FnMut(StreamEvent) + Send),
) -> Result<Completion, ProviderError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = bool>,
{
    crate::wire::generate(prepared, credential, admit, events).await
}

pub(crate) fn protocol() -> ProviderError {
    ProviderError::new(
        "provider_protocol",
        "The provider returned an invalid response.",
        Delivery::Received,
    )
}
