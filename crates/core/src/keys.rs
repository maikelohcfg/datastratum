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
