use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Csv,
    SpreadsheetCsv,
    Json,
    Parquet,
}

impl ExportFormat {
    pub const ALL: [Self; 4] = [Self::Csv, Self::SpreadsheetCsv, Self::Json, Self::Parquet];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Csv | Self::SpreadsheetCsv => "csv",
            Self::Json => "json",
            Self::Parquet => "parquet",
        }
    }
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExportCapability {
    pub format: ExportFormat,
    pub reason: Option<String>,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExportDestination {
    pub token: String,
    pub display_path: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ExportPhase {
    Queued,
    Streaming,
    Cancelling,
    Publishing,
    Published,
    Cancelled,
    Failed,
    Interrupted,
    PartialIdentified,
    Cleaned,
    PublicationUnconfirmed,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExportJob {
    pub id: String,
    pub format: ExportFormat,
    pub phase: ExportPhase,
    pub connection_id: String,
    pub connection_revision: u32,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub role: String,
    pub source_tab_id: String,
    pub session_id: Option<String>,
    pub scope: String,
    pub destination: String,
    pub rows: String,
    pub bytes: Option<String>,
    #[ts(type = "number")]
    pub started_at_ms: u64,
    #[ts(type = "number")]
    pub elapsed_ms: u64,
    pub message: Option<String>,
    /// A Run and export statement completed in the database before the job stopped.
    #[serde(default)]
    pub statement_completed: bool,
}
