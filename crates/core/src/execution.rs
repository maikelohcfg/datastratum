use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const WIRE_VERSION: u16 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
pub enum CapabilityStatus {
    Supported,
    Unsupported(String),
    PermissionDenied(String),
    ConfigurationRequired(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct OperationContext {
    pub operation_id: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ObjectSummary {
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MetadataPage {
    pub context: OperationContext,
    pub schema: String,
    pub objects: Vec<ObjectSummary>,
    pub next_after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MetadataColumns {
    pub session_id: String,
    pub connection_revision: u32,
    pub schema: String,
    pub table: String,
    pub columns: Vec<crate::Column>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionDiscoveryPage {
    pub names: Vec<String>,
    pub next: Option<String>,
    pub limited: bool,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchTarget {
    pub connection_id: String,
    pub connection_revision: u32,
    /// An environment launch creates a new connection identity on each launch.
    #[serde(default)]
    pub environment_launched: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub key_username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub mysql_identity: Option<Box<crate::MysqlProfileIdentity>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub mysql_username: Option<String>,
    pub session_id: String,
    pub connection_name: String,
    pub environment: String,
    pub database: String,
    pub schema: String,
    pub host: String,
    pub port: u16,
    pub engine: String,
    pub transaction: String,
}

/// A database target opened from a connected server. Commands for this target
/// use its workspace key even when Explorer has a different selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseWorkspace {
    pub workspace_key: String,
    pub context: WorkbenchContext,
}

/// The open connection workspaces of one window, in the order they were opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceList {
    pub keys: Vec<String>,
    /// Child workspace key to its server workspace, restricted to this window.
    #[serde(default)]
    pub database_parents: std::collections::BTreeMap<String, String>,
    /// How many workspaces may be open at once.
    pub limit: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WorkbenchContext {
    Disconnected,
    ProfileClosed {
        changed: bool,
    },
    Analytics {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
    },
    Duckdb {
        receipt: Box<crate::DuckdbSourceReceipt>,
    },
    DuckdbClosed {
        receipt: Box<crate::DuckdbSourceReceipt>,
        error: crate::DuckdbSourceError,
    },
    Sqlite {
        receipt: Box<crate::SqliteFileReceipt>,
    },
    SqliteClosed {
        receipt: Box<crate::SqliteFileReceipt>,
        error: crate::SqliteFileError,
    },
    Connected {
        target: Box<WorkbenchTarget>,
    },
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum OperationState {
    Queued,
    Running,
    Streaming,
    Cancelling,
    Completed,
    Failed,
    Cancelled,
    OutcomeUnknown,
}

impl OperationState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::OutcomeUnknown
        )
    }

    /// The caller supplies observed outcomes. A cancellation request alone
    /// leaves the operation in Cancelling until the driver reports the result.
    pub fn permits(self, next: Self) -> bool {
        use OperationState::*;
        match self {
            Queued => matches!(next, Running | Cancelled | Failed),
            Running => matches!(
                next,
                Streaming | Cancelling | Completed | Cancelled | Failed | OutcomeUnknown
            ),
            Streaming => matches!(
                next,
                Cancelling | Completed | Cancelled | Failed | OutcomeUnknown
            ),
            Cancelling => matches!(next, Completed | Cancelled | Failed | OutcomeUnknown),
            Completed | Failed | Cancelled | OutcomeUnknown => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OperationState::*;

    #[test]
    fn cancellation_keeps_racing_outcomes_observable() {
        assert!(!Cancelling.is_terminal());
        assert!(Cancelling.permits(Completed));
        assert!(Cancelling.permits(Cancelled));
        assert!(Cancelling.permits(OutcomeUnknown));
        assert!(!OutcomeUnknown.permits(Running));
        assert!(!Completed.permits(Completed));
        assert!(!Queued.permits(Completed));
    }
}
