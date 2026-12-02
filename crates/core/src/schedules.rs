use crate::PortableProfile;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleReview {
    pub workspace_id: String,
    pub folder_identity: String,
    pub job_id: String,
    pub name: String,
    pub path: String,
    pub definition: String,
    pub workspace_fingerprint: String,
    pub job_fingerprint: String,
    pub reference: String,
    pub schema: String,
    pub cron: String,
    pub timezone: String,
    pub profile: Option<PortableProfile>,
    pub trusted: bool,
    pub authority_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleStep {
    pub id: String,
    pub phase: String,
    pub detail: Option<String>,
    pub sqlstate: Option<String>,
    pub exit_code: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRun {
    pub id: String,
    pub occurrence: String,
    pub phase: String,
    pub reason: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub archive: Option<String>,
    pub steps: Vec<ScheduleStep>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleView {
    pub review: ScheduleReview,
    pub phase: String,
    pub reason: Option<String>,
    pub next_at: Option<String>,
    pub output_folder: Option<String>,
    pub activation_id: Option<String>,
    pub review_id: Option<String>,
    pub runs: Vec<ScheduleRun>,
}
