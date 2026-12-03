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
    /// Name of the opened table.
    #[serde(default)]
    pub table: String,
}

/// Tables a multi-step turn can approve. Read only when the operator picks that task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiTableList {
    /// At most 256 tables of the opened table's schema that the metadata role can describe.
    pub tables: Vec<String>,
    /// Further such tables that are not named.
    pub more: u32,
    /// States, before the first request, that the provider may ask for this whole list.
    pub notice: String,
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
    /// Token counts the provider reported for this turn's requests.
    #[serde(default)]
    pub usage: Option<AiUsage>,
    /// Rate-limit state the provider reported with its latest reply.
    #[serde(default)]
    pub rate_limit: Option<AiRateLimit>,
    /// Why the provider request failed, reduced to a fixed code and numbers.
    #[serde(default)]
    pub failure: Option<AiFailure>,
    /// Scope, pending tool request and reads of a multi-step turn.
    #[serde(default)]
    pub explore: Option<AiExplore>,
    pub message: String,
    pub events: Vec<String>,
}

/// Token counts summed over the requests of one turn that reported them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiUsage {
    /// Requests of this turn that reported usage.
    pub requests: u32,
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
}

/// Rate-limit state as the provider reported it. Missing fields were not reported.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiRateLimit {
    pub requests_remaining: Option<u32>,
    pub tokens_remaining: Option<u32>,
    /// Provider-formatted reset time, such as `6m0s` or an RFC 3339 timestamp.
    pub reset: Option<String>,
    pub retry_after_seconds: Option<u32>,
    pub used_percent: Option<u8>,
}

/// A failed provider request. Provider error text can hold secrets and is never kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiFailure {
    /// Stable DataStratum error code, such as `rate_limited`.
    pub code: String,
    /// HTTP status of the rejected request, when one was received.
    pub status: Option<u16>,
    pub retry_after_seconds: Option<u32>,
}

/// Reply text for the assistant panel, sent while a reviewed request is in flight. The complete
/// reply has not been validated yet; the settled turn replaces whatever was streamed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiStreamEvent {
    pub turn_id: String,
    /// Which request of the turn this text answers, counted from 1.
    pub request: u32,
    /// UTF-16 code units of this request's reply that came before `text`.
    pub offset: u32,
    pub text: String,
}

/// Name of the native event that carries [`AiStreamEvent`] to the window that sent the request.
pub const AI_STREAM_EVENT: &str = "ai-context-stream";
/// Upper bound of a reply's text. Streaming stops at this bound and a longer reply is refused.
pub const MAX_AI_REPLY_BYTES: usize = 8192;

/// What the operator asked the assistant to do in one turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum AiTask {
    #[default]
    Explain,
    Index,
    Draft,
    /// Several reviewed metadata reads within an approved schema and set of tables.
    Explore,
}

/// A fixed, read-only metadata tool of a multi-step turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum AiTool {
    ListTables,
    DescribeTable,
    ListForeignKeys,
}

/// What the provider asked to read. `target` is the approved schema or one approved table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiToolRequest {
    pub tool: AiTool,
    pub target: String,
    /// What allowing this read would read, including what lies outside the approved tables.
    #[serde(default)]
    pub detail: String,
}

/// One read whose result was placed in a reviewed request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiRead {
    pub tool: AiTool,
    pub target: String,
    /// Bytes of the tool result as it appears in the reviewed request.
    pub bytes: u32,
}

/// State of a multi-step turn. Names are display-quoted and tables are schema-qualified.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiExplore {
    /// The schema whose tables may be listed.
    pub schema: String,
    /// The tables that may be described and whose foreign keys may be listed.
    pub tables: Vec<String>,
    /// The tool request waiting for a decision.
    pub request: Option<AiToolRequest>,
    /// The tool result inside the request under review, as the JSON text the provider will get.
    pub result: Option<String>,
    /// The first answer, once a follow-up question has been prepared.
    pub answer: Option<String>,
    pub reads: Vec<AiRead>,
    /// Provider requests reviewed so far, the one under review included.
    pub requests: u32,
    /// Bytes of tool results in the reviewed requests so far.
    pub disclosed_bytes: u32,
    /// The turn's one follow-up question has been asked.
    pub followed: bool,
    /// States that the provider may ask for the schema's table list and how many of its tables
    /// were not approved when the scope was chosen.
    #[serde(default)]
    pub list_notice: String,
}

/// Provider requests in one multi-step turn, the follow-up question's included.
pub const MAX_AI_EXPLORE_REQUESTS: u32 = 6;
/// Metadata reads in one multi-step turn.
pub const MAX_AI_EXPLORE_READS: u32 = 4;
/// Tables that can be approved for one multi-step turn.
pub const MAX_AI_EXPLORE_TABLES: usize = 8;
/// Bytes of tool results disclosed in one multi-step turn.
pub const MAX_AI_EXPLORE_BYTES: usize = 12 * 1024;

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
    /// A multi-step turn has its answer and can take one follow-up question.
    Answered,
    FollowupReview,
    FollowupSending,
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
