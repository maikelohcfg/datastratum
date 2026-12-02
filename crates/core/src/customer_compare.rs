//! Transient results from two independently pinned customer table reads.
use crate::TransferEndpoint;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CustomerCompareEntry {
    pub source: TransferEndpoint,
    pub targets: Vec<TransferEndpoint>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CustomerCompareEngine {
    Postgresql,
    Mysql,
    Desktop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CustomerCompareError {
    pub engine: CustomerCompareEngine,
    pub message: String,
    pub native_code: Option<i32>,
    pub sqlstate: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CustomerComparePhase {
    Running,
    Completed,
    Cancelled,
    Incomplete,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CustomerCompareKind {
    Changed,
    SourceOnly,
    TargetOnly,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CustomerCompareValues {
    pub name: String,
    pub email: String,
    pub credit_limit: String,
    pub joined_at: String,
    pub notes: Option<String>,
    pub phone: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CustomerCompareExample {
    pub key: String,
    pub kind: CustomerCompareKind,
    pub source: Option<CustomerCompareValues>,
    pub target: Option<CustomerCompareValues>,
}

// The wire representation of counters and BIGINT keys is exact in JavaScript.
#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CustomerCompareResult {
    pub equal: String,
    pub changed: String,
    pub source_only: String,
    pub target_only: String,
    pub examples_limited: bool,
    pub example_limit: u32,
    pub example_byte_limit: u32,
    pub examples: Vec<CustomerCompareExample>,
}
#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CustomerCompareStatus {
    pub run_id: String,
    pub session_id: String,
    pub tab_id: String,
    pub source: TransferEndpoint,
    pub target: TransferEndpoint,
    pub phase: CustomerComparePhase,
    pub source_rows: String,
    pub target_rows: String,
    pub source_at: Option<String>,
    pub target_at: Option<String>,
    pub row_security_active: Option<bool>,
    pub error: Option<CustomerCompareError>,
    pub result: Option<CustomerCompareResult>,
}
