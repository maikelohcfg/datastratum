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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MongoGridSort {
    pub field: String,
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MongoGridComparison {
    Contains,
    Between {
        #[serde(rename = "upperEjson")]
        upper_ejson: String,
    },
    Identity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MongoGridQuery {
    pub sort: Option<MongoGridSort>,
    pub comparison: Option<MongoGridComparison>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoGridCell {
    pub field: String,
    pub native_type: String,
    pub display: String,
    pub editable_ejson: Option<String>,
}

#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MongoGridValue {
    pub field: String,
    pub value_ejson: String,
}

#[derive(Debug, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MongoGridChange {
    Update {
        index: u16,
        fields: Vec<MongoGridValue>,
    },
    Insert {
        fields: Vec<MongoGridValue>,
    },
    Delete {
        indices: Vec<u16>,
    },
}

#[derive(Debug, Copy, Clone, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MongoGridChangeKind {
    Update,
    Insert,
    Delete,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoGridDifference {
    pub field: String,
    pub original: Option<String>,
    pub proposed: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoGridItem {
    pub identity: String,
    pub kind: MongoGridChangeKind,
    pub differences: Vec<MongoGridDifference>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoGridReview {
    pub review_id: String,
    pub target: crate::WorkbenchTarget,
    pub collection: String,
    pub items: Vec<MongoGridItem>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoGridResult {
    pub identity: String,
    pub status: Option<MongoEditStatus>,
    pub code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoGridReceipt {
    pub review_id: String,
    pub results: Vec<MongoGridResult>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoValidatorCapture {
    pub capture_id: String,
    pub collection: String,
    pub validator: String,
    pub validation_level: String,
    pub validation_action: String,
    pub editable: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoValidatorReview {
    pub review_id: String,
    pub target: crate::WorkbenchTarget,
    pub original: MongoValidatorCapture,
    pub proposed: String,
    pub existing_invalid_document: Option<bool>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MongoValidatorReceipt {
    pub review_id: String,
    pub status: MongoEditStatus,
    pub code: Option<i32>,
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
    pub identity: Option<String>,
    pub cells: Vec<MongoGridCell>,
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
        /// Documents exist before this page in the current order.
        #[serde(rename = "hasPrevious")]
        has_previous: bool,
        /// The page was read backwards from the end and its position is unknown.
        #[serde(rename = "fromEnd")]
        from_end: bool,
        /// Zero-based position of the first document, when known.
        #[serde(rename = "rowStart", skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        row_start: Option<u32>,
        /// Exact matching documents, after a count.
        #[serde(rename = "rowCount", skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        row_count: Option<String>,
        /// The collection's document count from its metadata, shown as "about".
        /// Absent while a filter applies.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        estimate: Option<String>,
        /// Why the automatic count of a small collection failed.
        #[serde(rename = "countProblem", skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        count_problem: Option<String>,
    },
}

/// One navigation step in a collection's documents.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MongoTurn {
    First,
    Next,
    Previous,
    /// The final documents, read backwards from the end without a count.
    Last,
    Refresh,
    /// Goes to the document with this `_id`, typed as Extended JSON, a 24-digit
    /// hexadecimal ObjectId, an integer or text.
    Key(String),
    /// Counts the matching documents exactly.
    Count,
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
