//! Exact physical relationship disclosures approved for one paired client.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpCatalogObject {
    pub schema: String,
    pub table: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpCatalogPair {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpCatalogEdge {
    pub constraint: String,
    pub from: McpCatalogObject,
    pub to: McpCatalogObject,
    pub pairs: Vec<McpCatalogPair>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpCatalogScope {
    pub id: String,
    pub connection_name: String,
    pub connection_revision: u32,
    pub database: String,
    pub role: String,
    pub from: McpCatalogObject,
    pub to: McpCatalogObject,
    pub edges: Vec<McpCatalogEdge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpCatalogReview {
    pub id: String,
    pub scope: McpCatalogScope,
    pub edge: McpCatalogEdge,
    pub disclosure_json: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct McpCatalogGrant {
    pub id: String,
    pub status: String,
    pub expires_utc: String,
}
