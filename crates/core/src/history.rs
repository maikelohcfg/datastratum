use crate::{EditorScope, EditorState};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const MAX_HISTORY_TEMPLATE_BYTES: usize = 16 * 1024;

/// Recording is opt-in for each connection revision. Retention is measured in days.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryPolicy {
    pub enabled: bool,
    pub retention_days: u16,
}

impl Default for HistoryPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            retention_days: 7,
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HistoryStatementKind {
    Select,
    Values,
    Insert,
    Update,
    Delete,
    Merge,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    pub session_id: String,
    pub scope: EditorScope,
    /// One-based position in the run that admitted this statement.
    pub ordinal: u16,
    pub statement_count: u16,
    pub kind: HistoryStatementKind,
    pub state: EditorState,
    #[ts(type = "number")]
    pub started_at_ms: i64,
    #[ts(type = "number")]
    pub updated_at_ms: i64,
    pub affected_rows: Option<String>,
    pub has_template: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    pub entries: Vec<HistoryEntry>,
    pub next: Option<String>,
}

/// The template is fetched only when the user opens one history entry.
#[derive(Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct HistoryDetail {
    pub entry: HistoryEntry,
    pub template: Option<String>,
}

impl std::fmt::Debug for HistoryDetail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistoryDetail")
            .field("entry", &self.entry)
            .finish_non_exhaustive()
    }
}
