//! Offline review of proposed PostgreSQL DDL for two immutable saved captures.
use crate::{ComparisonObject, ComparisonObservation, SnapshotKeyKind, SnapshotReceipt};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MigrationPlanState {
    Ready,
    Limited,
    Matching,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MigrationSection {
    Steps,
    Omissions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MigrationStepKind {
    AddColumn,
    CreateIndex,
    SetDefault,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MigrationStep {
    pub number: u32,
    pub kind: MigrationStepKind,
    pub object: ComparisonObject,
    pub depends_on: Vec<u32>,
    pub sql: String,
    pub effect: String,
    pub lock: String,
    pub preconditions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MigrationOmission {
    pub observation: ComparisonObservation,
    pub key_kind: Option<SnapshotKeyKind>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MigrationPlanPage {
    pub reference_id: String,
    pub target_id: String,
    pub reference_fingerprint: String,
    pub target_fingerprint: String,
    pub plan_fingerprint: Option<String>,
    pub state: MigrationPlanState,
    pub newer_target: Option<SnapshotReceipt>,
    pub step_count: u32,
    pub omission_count: u32,
    pub uncertain_count: u32,
    pub section: MigrationSection,
    pub offset: u32,
    pub steps: Vec<MigrationStep>,
    pub omissions: Vec<MigrationOmission>,
    pub next_offset: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MigrationSqlPage {
    pub reference_id: String,
    pub target_id: String,
    pub plan_fingerprint: String,
    /// Byte offset at a UTF-8 boundary in the complete generated transaction.
    pub offset: u32,
    pub text: String,
    pub next_offset: Option<u32>,
}
