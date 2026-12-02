//! Local desktop inspection of versioned workspace files and their device-local mapping.
use crate::McpQueryOpen;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PortableFile {
    pub path: String,
    pub kind: String,
    pub contents: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PortableProfile {
    pub id: String,
    pub name: String,
    pub revision: u32,
    pub database: String,
    pub environment: String,
    pub driver: String,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PortableProfilePage {
    pub profiles: Vec<PortableProfile>,
    pub after: Option<String>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PortableReference {
    pub id: String,
    pub path: String,
    pub driver: String,
    pub environment: String,
    pub mapping: Option<PortableProfile>,
    pub stale: bool,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PortableQuery {
    pub path: String,
    pub reference: String,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PortableWorkspaceView {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub version: u32,
    pub fingerprint: String,
    pub trusted: bool,
    pub changed: bool,
    pub files: Vec<PortableFile>,
    pub references: Vec<PortableReference>,
    pub queries: Vec<PortableQuery>,
    pub jobs: Vec<PortableJob>,
    pub profiles: Vec<PortableProfile>,
    pub profiles_after: Option<String>,
    pub profile_problem: Option<String>,
    pub trust_problem: Option<String>,
    pub problem: Option<String>,
}

#[derive(Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PortableDraft {
    pub request_id: String,
    pub open: McpQueryOpen,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PortableJob {
    pub id: String,
    pub name: String,
    pub path: String,
    pub reference: String,
}
