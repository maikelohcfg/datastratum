//! Read-only projections of declared relationships in one saved PostgreSQL capture.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ErTable {
    pub name: String,
    pub primary_key: Vec<String>,
    pub column_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ErKeyState {
    Captured,
    External,
    Hidden,
    DefinitionOnly,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ErKey {
    pub source: String,
    pub name: String,
    pub state: ErKeyState,
    pub target_schema: Option<String>,
    pub target: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ErPair {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ErPage {
    pub snapshot_id: String,
    pub fingerprint: String,
    pub focus: Option<String>,
    pub tables: Vec<String>,
    pub nodes: Vec<ErTable>,
    pub graph: Vec<ErKey>,
    pub items: Vec<ErKey>,
    pub total: u32,
    pub mapped: u32,
    pub filtered: u32,
    pub offset: u32,
    pub next_offset: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ErDetail {
    pub snapshot_id: String,
    pub fingerprint: String,
    pub key: ErKey,
    pub pairs: Vec<ErPair>,
    pub definition: Option<String>,
}
