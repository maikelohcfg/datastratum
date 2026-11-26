use crate::{Document, OperationContext};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const MONGO_MAX_PAGE_ROWS: u16 = 100;
/// Compact JSON size of the documents array including its delimiters.
pub const MONGO_MAX_PAGE_BYTES: usize = 1_048_576;
pub const MONGO_MAX_DOCUMENT_BYTES: usize = 262_144;
pub const MONGO_MAX_FILTER_BYTES: usize = 8_192;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MongoAggregateSpec {
    pub filter: Option<MongoEqualityFilter>,
    pub group_field: Option<String>,
    pub descending: bool,
    pub limit: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoAggregateRow {
    pub key: String,
    pub key_type: String,
    pub count: String,
    pub canonical_extended_json: String,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MongoAggregateEnd {
    Complete,
    ByteLimit,
    DocumentTooLarge,
    Unrepresentable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoAggregateResult {
    pub rows: Vec<MongoAggregateRow>,
    pub end: MongoAggregateEnd,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MongoAggregateStatus {
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoAggregateRun {
    pub run_id: String,
    pub session_id: String,
    pub pipeline: String,
    pub status: MongoAggregateStatus,
    pub result: Option<MongoAggregateResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MongoEqualityFilter {
    pub field: String,
    /// Canonical Extended JSON text keeps numeric and binary types intact.
    pub value_ejson: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoCollectionPage {
    pub collections: Vec<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MongoPageEnd {
    More,
    Exhausted,
    DocumentTooLarge,
    Unrepresentable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoDocumentPage {
    pub documents: Vec<Document>,
    /// A stopped page retains every complete document preceding the boundary.
    pub end: MongoPageEnd,
}

#[derive(Debug, Serialize, TS)]
#[serde(untagged)]
pub enum MongoReadPage {
    Collections(MongoCollectionPage),
    Documents(MongoDocumentPage),
}

#[derive(Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoBrowseResponse {
    pub context: OperationContext,
    pub page: MongoReadPage,
}

/// Native desktop cursors retain one catalog page and one collection page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MongoSlot {
    Catalog,
    Collection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoDocumentSummary {
    pub id: String,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MongoDesktopData {
    Catalog {
        collections: Vec<String>,
        #[serde(rename = "hasMore")]
        has_more: bool,
    },
    Documents {
        documents: Vec<MongoDocumentSummary>,
        end: MongoPageEnd,
    },
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoDesktopPage {
    pub session_id: String,
    pub generation: u32,
    pub page_id: String,
    pub data: MongoDesktopData,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoField {
    pub name: String,
    pub native_type: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoInspection {
    pub page_id: String,
    pub index: u16,
    pub canonical_extended_json: String,
    pub fields: Vec<MongoField>,
    pub field_count: u32,
    pub field_offset: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MongoErrorKind {
    InvalidFilter,
    NotDispatched,
    PermissionDenied,
    Unavailable,
    Stale,
    Timeout,
    Read,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoDesktopError {
    pub kind: MongoErrorKind,
    pub code: Option<i32>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoEditField {
    pub capture_id: Option<String>,
    pub collection_session_id: String,
    pub document_id: String,
    pub field: String,
    pub original: Option<String>,
    pub database_user: String,
    pub read_only: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoEditReview {
    pub review_id: String,
    pub target: crate::WorkbenchTarget,
    pub collection_session_id: String,
    pub collection: String,
    pub document_id: String,
    pub field: String,
    pub original: String,
    pub proposed: String,
    pub database_user: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MongoObservedKind {
    Value,
    MissingDocument,
    MissingField,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoEditObservation {
    pub session_id: String,
    pub kind: MongoObservedKind,
    pub native_type: Option<String>,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MongoEditStatus {
    Applied,
    Conflict,
    Denied,
    Rejected,
    Unknown,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoEditReceipt {
    pub review_id: String,
    pub status: MongoEditStatus,
    pub code: Option<i32>,
    pub observation: Option<MongoEditObservation>,
}
