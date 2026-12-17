//! Provider configuration contracts. Keys stay in the native vault; the WebView sees only status.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The wire protocol an embedded AI provider speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum AiProviderKind {
    /// Ollama's native `/api/chat` endpoint.
    Ollama,
    /// OpenAI Chat Completions or a compatible server (OpenRouter, LM Studio, Ollama `/v1`).
    OpenAiCompatible,
    /// Anthropic Messages API.
    Anthropic,
    /// The user's installed Codex CLI through its experimental app server.
    Codex,
}

/// Whether the provider has a usable key. The key itself never leaves native code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum AiKeyStatus {
    /// The provider authenticates without a DataStratum-held key.
    NotRequired,
    /// A key is optional for this endpoint and none is stored.
    Optional,
    /// The provider needs a key before it can receive requests.
    Missing,
    /// A key is stored in the operating-system vault.
    Stored,
    /// A key is held in memory until DataStratum exits.
    Session,
}

/// A user-configured provider as shown to the WebView.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderEntry {
    pub id: String,
    pub kind: AiProviderKind,
    pub label: String,
    /// Base URL for HTTP providers or the absolute Codex executable path.
    pub endpoint: String,
    /// The selected model. Empty until the user picks one.
    pub model: String,
    /// True only when requests are known to stay on this device: a literal loopback Ollama
    /// address, whose model is checked to be local before each request. A loopback
    /// OpenAI-compatible endpoint is not, because it can forward requests.
    pub local: bool,
    pub experimental: bool,
    pub key: AiKeyStatus,
    /// True when the provider can receive requests now: a model is selected, any required key is
    /// present, and the local-only setting does not hide it.
    pub available: bool,
    /// A short native explanation when `available` is false.
    pub status: String,
}

/// Non-secret provider fields submitted by the WebView. Keys are entered natively.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderDraft {
    /// Omit to add a provider.
    pub id: Option<String>,
    pub kind: AiProviderKind,
    pub label: String,
    pub endpoint: String,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderSettings {
    /// When set, providers that send data off this device are hidden everywhere a request is reviewed.
    pub local_only: bool,
    pub providers: Vec<AiProviderEntry>,
    /// The Codex executable DataStratum will start: one the operator chose in the native file
    /// dialog, or one found in a standard location or on the PATH. Offered as the default path.
    pub codex_path: Option<String>,
    /// Why a Codex executable that was found or chosen is not used, such as a folder that other
    /// accounts can change.
    pub codex_refusal: Option<String>,
}

/// A model reported by the provider's own listing endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiModelEntry {
    pub id: String,
    pub display_name: Option<String>,
    pub default: bool,
}
