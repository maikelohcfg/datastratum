//! Native-owned, single-turn PostgreSQL disclosure contracts.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiColumn {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiRecipient {
    pub id: String,
    pub label: String,
    pub endpoint: String,
    pub model: String,
    pub local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiContextEntry {
    pub id: String,
    pub role: String,
    pub columns: Vec<AiColumn>,
    pub recipients: Vec<AiRecipient>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiDisclosure {
    pub id: String,
    pub body: String,
    pub bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiTurn {
    pub id: String,
    pub context_id: String,
    pub phase: AiPhase,
    pub recipient: AiRecipient,
    pub columns: Vec<String>,
    pub disclosure: Option<AiDisclosure>,
    pub metadata: Vec<AiColumn>,
    pub message: String,
    pub events: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum AiPhase {
    FirstReview,
    FirstSending,
    ToolRequested,
    MetadataReview,
    MetadataSending,
    Completed,
    Declined,
    Kept,
    Denied,
    Stale,
    Unavailable,
    Uncertain,
    Withheld,
    Stopped,
}
