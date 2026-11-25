use crate::{Column, EditorSnapshot, FilterOperator, Value};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum BuilderSide {
    Source,
    Target,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuilderField {
    pub side: BuilderSide,
    pub column: i16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum BuilderJoinKind {
    Inner,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuilderJoin {
    pub foreign_key: u32,
    pub kind: BuilderJoinKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum BuilderAggregate {
    Field,
    CountRows,
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuilderProjection {
    pub aggregate: BuilderAggregate,
    pub field: Option<BuilderField>,
    pub alias: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuilderFilter {
    pub field: BuilderField,
    pub operator: FilterOperator,
    pub value: Option<Value>,
}

impl std::fmt::Debug for BuilderFilter {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("BuilderFilter")
            .field("field", &self.field)
            .field("operator", &self.operator)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuilderSort {
    /// One-based output ordinal in the projection list.
    pub projection: u16,
    pub descending: bool,
    pub nulls_first: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuilderQuery {
    pub join: Option<BuilderJoin>,
    pub projections: Vec<BuilderProjection>,
    pub filters: Vec<BuilderFilter>,
    pub order: Vec<BuilderSort>,
    pub grouped: bool,
    pub limit: u16,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BuilderColumnInfo {
    pub number: i16,
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub comparable: bool,
    pub aggregates: Vec<BuilderAggregate>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BuilderRelationInfo {
    pub schema: String,
    pub name: String,
    pub columns: Vec<BuilderColumnInfo>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BuilderJoinPair {
    pub source: i16,
    pub target: i16,
    pub source_name: String,
    pub target_name: String,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BuilderRelationship {
    pub id: u32,
    pub name: String,
    pub target_schema: String,
    pub target_table: String,
    pub columns: Vec<BuilderJoinPair>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BuilderMetadata {
    pub catalog_id: String,
    pub source_tab_id: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub database: String,
    pub role: String,
    pub source: BuilderRelationInfo,
    pub target: Option<BuilderRelationInfo>,
    pub relationships: Vec<BuilderRelationship>,
    pub foreign_key: Option<u32>,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BuilderEditor {
    pub editor: EditorSnapshot,
    pub sql: String,
}

#[derive(PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BuilderPreview {
    pub sql: String,
    pub columns: Vec<Column>,
}

impl std::fmt::Debug for BuilderPreview {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("BuilderPreview")
            .field("columns", &self.columns)
            .finish_non_exhaustive()
    }
}
