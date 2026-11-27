//! Pair-scoped comparison of two immutable PostgreSQL schema observations.
use crate::{SnapshotColumn, SnapshotIndex, SnapshotKey, SnapshotTableSummary};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonKind {
    Table,
    Column,
    Key,
    Index,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonClass {
    Changed,
    ReferenceOnly,
    TargetOnly,
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonObject {
    pub table: String,
    pub kind: ComparisonKind,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonObservation {
    pub object: ComparisonObject,
    pub classification: ComparisonClass,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonCounts {
    pub changed: u32,
    pub reference_only: u32,
    pub target_only: u32,
    pub uncertain: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonPage {
    pub reference_id: String,
    pub target_id: String,
    pub filter: Option<ComparisonClass>,
    pub offset: u32,
    pub counts: ComparisonCounts,
    pub items: Vec<ComparisonObservation>,
    pub next_offset: Option<u32>,
}

/// A one-sided table exposes counts here and its saved definitions through snapshot pages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComparisonEvidence {
    Table {
        table: SnapshotTableSummary,
    },
    Column {
        column: SnapshotColumn,
        position: u32,
    },
    Key {
        key: SnapshotKey,
    },
    Index {
        index: SnapshotIndex,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonDetail {
    pub reference_id: String,
    pub target_id: String,
    pub observation: ComparisonObservation,
    pub reference: Option<ComparisonEvidence>,
    pub target: Option<ComparisonEvidence>,
}
