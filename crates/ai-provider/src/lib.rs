//! A bounded Ollama exchange. Only the caller can authorize and dispatch a reviewed envelope.
mod envelope;
mod transport;

pub use envelope::{Column, Envelope, Reply, Scope, ToolCall};
pub use transport::{Recipient, dispatch, dispatch_checked};

/// Status of the reviewed content. Local model capability checks contain no database context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivery {
    Unsent,
    Unconfirmed,
    Received,
}

/// Stable redacted error. Native network diagnostics and provider error bodies may contain secrets.
#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("{message}")]
pub struct ProviderError {
    code: &'static str,
    message: &'static str,
    delivery: Delivery,
}

impl ProviderError {
    fn new(code: &'static str, message: &'static str, delivery: Delivery) -> Self {
        Self {
            code,
            message,
            delivery,
        }
    }

    pub fn delivery(&self) -> Delivery {
        self.delivery
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}
