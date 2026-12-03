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
    pub kind: crate::AiProviderKind,
    /// The provider's integration is experimental and labelled as such wherever it is reviewed.
    pub experimental: bool,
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
    #[serde(default)]
    pub index_query: Option<AiIndexQuery>,
    #[serde(default)]
    pub plan: Vec<IndexPlanNode>,
    #[serde(default)]
    pub proposal_id: Option<String>,
    #[serde(default)]
    pub task: AiTask,
    /// One SELECT statement taken from a completed draft turn's reply. It is text for an SQL
    /// editor. DataStratum has neither run nor verified it.
    #[serde(default)]
    pub sql_draft: Option<String>,
    pub message: String,
    pub events: Vec<String>,
}

/// What the operator asked the assistant to do in one turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum AiTask {
    #[default]
    Explain,
    Index,
    Draft,
}

/// Upper bound of a statement offered to an SQL editor from an assistant reply.
pub const MAX_AI_SQL_DRAFT_BYTES: usize = 4096;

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiIndexQuery {
    pub projection: String,
    pub equality: String,
    pub ordering: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct IndexPlanNode {
    pub depth: u32,
    pub node: String,
    pub rows: String,
    pub cost: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum IndexPhase {
    Review,
    Declined,
    Expired,
    Production,
    Changed,
    Running,
    Stale,
    Ack,
    Unknown,
    Verified,
    Observed,
    Absent,
    Conflict,
    Busy,
    Unavailable,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct IndexProposal {
    pub id: String,
    pub turn_id: String,
    pub digest: String,
    pub connection_name: String,
    pub connection_revision: String,
    pub environment: String,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub writer: String,
    pub planner: String,
    pub index_name: String,
    pub sql: String,
    pub query: String,
    pub parameter_type: String,
    pub parameter_value: String,
    pub message: String,
    pub phase: IndexPhase,
    pub remaining_seconds: u32,
    pub plan: Vec<IndexPlanNode>,
    pub events: Vec<String>,
}
