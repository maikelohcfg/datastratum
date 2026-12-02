use crate::Column;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub extension: String,
    pub fingerprint: String,
    pub signer: Option<String>,
    pub protocol: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PluginReview {
    pub review_id: String,
    pub plugin: PluginInfo,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPlugin {
    pub plugin: PluginInfo,
    pub enabled: bool,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PluginExportReview {
    pub review_id: String,
    pub plugin: PluginInfo,
    pub destination: String,
    pub connection_id: String,
    pub connection_revision: u32,
    pub session_id: String,
    pub editor_id: String,
    pub run_id: String,
    pub statement: u32,
    pub index: u32,
    pub first_row: String,
    pub rows: u32,
    pub input_bytes: u32,
    pub columns: Vec<Column>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PluginRun {
    pub id: String,
    pub plugin_id: String,
    pub phase: String,
    pub rows: u32,
    pub bytes: u32,
    pub message: Option<String>,
}
