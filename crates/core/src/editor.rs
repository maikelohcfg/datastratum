use crate::{Column, ResultPage};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const MAX_EDITOR_BINDINGS: usize = 128;
pub const MAX_EDITOR_BINDING_BYTES: usize = 64 * 1024;
/// Sum of UTF-8 bytes across unique keys and their values in one execution scope.
pub const MAX_EDITOR_BINDINGS_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EditorScope {
    Statement,
    Selection,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorRange {
    /// End-exclusive offsets in the UTF-16 source snapshot held by the editor.
    pub from: u32,
    pub to: u32,
    pub start_line: u32,
    pub end_line: u32,
}

/// A local description of one original statement, in execution order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorParameterStatement {
    pub range: EditorRange,
    /// Distinct original keys in the order in which this statement binds them.
    pub keys: Vec<String>,
    pub occurrences: Vec<EditorParameterOccurrence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorParameterOccurrence {
    /// Zero-based index in this statement's keys.
    pub key_index: u32,
    /// Half-open absolute UTF-16 offsets of the placeholder in the original editor.
    pub from: u32,
    pub to: u32,
    /// Type spelling from an explicit, recognized PostgreSQL cast in the draft.
    pub cast: Option<String>,
}

/// An explicit value supplied for a key in a particular editor run.
#[derive(Clone, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
pub struct EditorBinding {
    pub key: String,
    // A missing field is a malformed request. Only an explicit null binds SQL NULL.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub value: Option<String>,
}

impl std::fmt::Debug for EditorBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EditorBinding([redacted])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EditorTransaction {
    Idle,
    Active,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EditorState {
    Queued,
    Running,
    Streaming,
    Cancelling,
    Completed,
    Failed,
    Cancelled,
    OutcomeUnknown,
    NotRun,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorStatement {
    pub range: EditorRange,
    pub state: EditorState,
    pub pages: u32,
    pub rows: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub retained_rows: Option<String>,
    pub affected_rows: Option<String>,
    pub command_tag: Option<String>,
    pub sqlstate: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorBatch {
    pub id: String,
    pub scope: EditorScope,
    pub active: bool,
    pub cancel_requested: bool,
    /// Optional recording failure, independent of SQL admission and its outcome.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub history_warning: Option<String>,
    pub statements: Vec<EditorStatement>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorSnapshot {
    pub editor_id: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub transaction: EditorTransaction,
    pub batch: Option<EditorBatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EditorPlanState {
    Planning,
    Cancelling,
    Completed,
    Failed,
    Cancelled,
    Unavailable,
}

/// Structural fields from a PostgreSQL estimate. Expressions and bound literals stay native.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorPlanNode {
    pub node_type: String,
    pub operation: Option<String>,
    pub relation: Option<String>,
    pub index: Option<String>,
    /// Planner cost units, in PostgreSQL's numeric spelling.
    pub startup_cost: String,
    pub total_cost: String,
    pub rows: String,
    /// Estimated average row width in bytes.
    pub width: String,
    pub children: Vec<EditorPlanNode>,
}

/// The latest estimate for this editor. Query results have a separate lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorPlanSnapshot {
    pub id: String,
    pub editor_id: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub scope: EditorScope,
    pub range: EditorRange,
    pub transaction: EditorTransaction,
    pub state: EditorPlanState,
    pub root: Option<EditorPlanNode>,
    pub sqlstate: Option<String>,
    pub message: Option<String>,
}

/// A transport failure can lose the start acknowledgement after native acceptance.
#[derive(Debug, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EditorStartError {
    Rejected { message: String },
    Unconfirmed { message: String },
}

#[derive(Debug, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EditorCloseError {
    Released { message: String },
    Unconfirmed { message: String },
}

#[derive(Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditorPage {
    pub columns: Vec<Column>,
    pub page: ResultPage,
    /// One-based row number at the beginning of this byte-bounded page.
    pub first_row: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub page_count: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::EditorBinding;
    use serde_json::{from_value, json};

    #[test]
    fn binding_values_are_required_nullable_strings_and_redacted_in_diagnostics() {
        for input in [
            json!({"key":":k"}),
            json!({"key":":k","value":18}),
            json!({"key":":k","values":[]}),
        ] {
            assert!(from_value::<EditorBinding>(input).is_err());
        }
        for value in [
            None,
            Some(""),
            Some(" 9007199254740993 "),
            Some("confidential"),
        ] {
            let binding: EditorBinding =
                from_value(json!({"key":":private","value":value})).unwrap();
            assert_eq!(binding.value.as_deref(), value);
            assert_eq!(format!("{binding:?}"), "EditorBinding([redacted])");
        }
    }
}
