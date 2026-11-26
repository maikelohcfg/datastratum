use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const MAX_PRIVATE_DRAFT_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DraftTicketKind {
    Builder,
    History,
    Private,
}

/// The library lists metadata only. The editor requests the source of one draft.
#[derive(Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PrivateDraftSummary {
    pub id: String,
    pub connection_revision: u32,
    pub title: String,
    pub version: u32,
    #[ts(type = "number")]
    pub updated_at_ms: i64,
}

impl std::fmt::Debug for PrivateDraftSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateDraftSummary")
            .field("id", &self.id)
            .field("connection_revision", &self.connection_revision)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PrivateDraftDocument {
    pub summary: PrivateDraftSummary,
    pub source: String,
}

impl std::fmt::Debug for PrivateDraftDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateDraftDocument")
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PrivateDraftErrorKind {
    Missing,
    Conflict,
    Limit,
    Invalid,
    Unavailable,
    Closed,
}

#[derive(Debug, thiserror::Error, Serialize, TS)]
#[error("{message}")]
pub struct PrivateDraftError {
    pub kind: PrivateDraftErrorKind,
    pub message: String,
}

impl PrivateDraftError {
    pub fn new(kind: PrivateDraftErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}
