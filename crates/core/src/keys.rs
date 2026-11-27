use serde::Serialize;
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum KeyScanEnd {
    More,
    Complete,
    EntryLimit,
    KeyLimit,
    ByteLimit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyScanPage {
    pub session_id: String,
    pub generation: u32,
    pub page_id: String,
    pub batch: u32,
    pub keys: Vec<Vec<u8>>,
    pub end: KeyScanEnd,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeyObservation {
    Value { value: String },
    Error { code: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeyStringPreview {
    Bytes { bytes: Vec<u8>, more: bool },
    Error { code: String },
    Skipped,
}

#[derive(Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyInspection {
    pub session_id: String,
    pub generation: u32,
    pub page_id: String,
    pub index: u16,
    #[ts(optional = nullable)]
    pub capture_id: Option<String>,
    #[ts(optional = nullable)]
    pub hash_capture_id: Option<String>,
    pub edit_denied: bool,
    #[ts(optional = nullable)]
    pub edit_capture_error: Option<String>,
    pub key_type: KeyObservation,
    pub ttl: KeyObservation,
    pub value: KeyStringPreview,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum KeyErrorKind {
    Stale,
    SessionEnded,
    Denied,
    Read,
}

#[derive(Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyBrowserError {
    pub kind: KeyErrorKind,
    pub code: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyEditReview {
    pub review_id: String,
    pub capture_id: String,
    pub session_id: String,
    pub key: Vec<u8>,
    pub original: Vec<u8>,
    pub proposed: Vec<u8>,
    pub target: crate::WorkbenchTarget,
    pub verified_tls: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum KeyEditStatus {
    Applied,
    Conflict,
    Missing,
    TypeChanged,
    Watched,
    Denied,
    Rejected,
    SessionLost,
    Unknown,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyEditReceipt {
    pub review_id: String,
    pub session_id: String,
    pub status: KeyEditStatus,
    pub command: Option<String>,
    pub code: Option<String>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum KeyEditIdentity {
    Matched,
    ConfiguredOnly,
}

#[derive(Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyEditObservation {
    pub review_id: String,
    pub session_id: String,
    pub key: Vec<u8>,
    pub identity: KeyEditIdentity,
    pub key_type: KeyObservation,
    pub ttl: KeyObservation,
    pub value: KeyStringPreview,
    pub capture_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyHashSource {
    pub hash_id: String,
    pub target: crate::WorkbenchTarget,
    pub key: Vec<u8>,
    pub verified_tls: bool,
    pub dedicated_reads: bool,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyHashPage {
    pub session_id: String,
    pub hash_id: String,
    pub generation: u32,
    pub page_id: String,
    pub batch: u32,
    pub fields: Vec<Vec<u8>>,
    pub end: KeyScanEnd,
    pub session_ended: bool,
}

#[derive(Debug, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeyHashValue {
    Bytes {
        bytes: Vec<u8>,
    },
    Nil,
    /// Decimal RESP bulk length, including lengths outside JavaScript's safe integer range.
    Oversize {
        length: String,
    },
}

#[derive(Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct KeyHashRead {
    pub session_id: String,
    pub hash_id: String,
    pub page_id: String,
    pub index: u16,
    pub value: KeyHashValue,
    pub session_ended: bool,
}
