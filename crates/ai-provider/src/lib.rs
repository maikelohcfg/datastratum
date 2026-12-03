//! Provider-neutral, bounded AI requests. Only the caller can authorize and dispatch a reviewed
//! request. Adapters: Ollama native chat, OpenAI-compatible Chat Completions, Anthropic Messages
//! and the experimental Codex app server.
mod codex;
mod envelope;
pub mod explore;
mod http;
mod models;
mod provider;
mod sse;
mod transport;
mod wire;

pub use codex::{CODEX_TESTED_VERSION, terminate_codex_processes};
pub use envelope::{Column, Envelope, MAX_ANSWER, Outcome, Reply, Scope, ToolCall};
pub use provider::{
    AiProvider, Capabilities, Completion, Conversation, Message, ModelDescriptor, Prepared,
    ProviderDescriptor, ProviderKind, RateLimit, Session, StopReason, StreamEvent, ToolSpec,
    ToolUse, Usage, generate,
};
pub use transport::{Recipient, Target, dispatch, dispatch_checked};

/// Status of the reviewed content. Local model capability checks contain no database context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivery {
    Unsent,
    Unconfirmed,
    Received,
}

/// Stable redacted error. Native network diagnostics and provider error bodies may contain
/// secrets, so only a fixed code, a fixed message and numeric metadata are kept.
#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("{message}")]
pub struct ProviderError {
    code: &'static str,
    message: &'static str,
    delivery: Delivery,
    status: Option<u16>,
    retry_after: Option<u32>,
}

impl ProviderError {
    pub(crate) fn new(code: &'static str, message: &'static str, delivery: Delivery) -> Self {
        Self {
            code,
            message,
            delivery,
            status: None,
            retry_after: None,
        }
    }

    pub(crate) fn with_delivery(self, delivery: Delivery) -> Self {
        Self { delivery, ..self }
    }

    pub fn delivery(&self) -> Delivery {
        self.delivery
    }

    pub fn code(&self) -> &'static str {
        self.code
    }

    /// HTTP status of a rejected request, when one was received.
    pub fn status(&self) -> Option<u16> {
        self.status
    }

    /// Seconds the provider asked the caller to wait. DataStratum never retries automatically.
    pub fn retry_after(&self) -> Option<u32> {
        self.retry_after
    }
}
