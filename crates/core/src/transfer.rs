//! Native customer transfer records and bounded desktop receipts.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const TRANSFER_MAX_CHUNK_ROWS: usize = 1_000;
pub const TRANSFER_MAX_CHUNK_BYTES: usize = 1024 * 1024;

/// The native adapters map each value before it enters a manifest or an INSERT.
/// The eight decimal places and six UTC fractional digits are significant.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferCustomer {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub credit_limit: String,
    pub joined_at: String,
    pub notes: Option<String>,
    pub phone: Option<String>,
}

impl TransferCustomer {
    /// Fixed field order, signed big-endian key and length-prefixed UTF-8.
    /// A null has its own tag, so that an empty string has a different digest.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = self.id.to_be_bytes().to_vec();
        for value in [
            Some(self.name.as_str()),
            Some(self.email.as_str()),
            Some(self.credit_limit.as_str()),
            Some(self.joined_at.as_str()),
            self.notes.as_deref(),
            self.phone.as_deref(),
        ] {
            match value {
                Some(text) => {
                    out.push(1);
                    out.extend_from_slice(&(text.len() as u64).to_be_bytes());
                    out.extend_from_slice(text.as_bytes());
                }
                None => out.push(0),
            }
        }
        out
    }

    pub fn first_difference(&self, other: &Self) -> Option<&'static str> {
        [
            ("id", self.id == other.id),
            ("name", self.name == other.name),
            ("email", self.email == other.email),
            ("credit_limit", self.credit_limit == other.credit_limit),
            ("joined_at", self.joined_at == other.joined_at),
            ("notes", self.notes == other.notes),
            ("phone", self.phone == other.phone),
        ]
        .into_iter()
        .find_map(|(column, equal)| (!equal).then_some(column))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TransferPhase {
    Mapping,
    Ready,
    Running,
    Stopping,
    Paused,
    Conflict,
    Unknown,
    WriterActive,
    Resumable,
    Retryable,
    Transferred,
    Verified,
    Different,
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TransferEndpoint {
    pub profile_id: String,
    pub revision: u32,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub role: String,
    pub version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TransferReceiptSummary {
    pub id: String,
    pub phase: TransferPhase,
    pub destination: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TransferEntry {
    pub source: TransferEndpoint,
    pub destinations: Vec<TransferEndpoint>,
    pub receipts: Vec<TransferReceiptSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TransferTables {
    pub tables: Vec<String>,
    pub next_after: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TransferMapping {
    pub column: String,
    pub source_type: String,
    pub destination_type: String,
    pub rule: String,
    pub problem: Option<String>,
    pub sample: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TransferDifference {
    pub key: String,
    pub column: String,
    pub expected: String,
    pub observed: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TransferProof {
    pub matched: u32,
    pub missing: u32,
    pub different: u32,
    pub destination_only: u32,
    pub destination_only_unchanged: bool,
    pub source_null_notes: u32,
    pub source_empty_notes: u32,
    pub source_null_phones: u32,
    pub target_null_notes: u32,
    pub target_empty_notes: u32,
    pub target_null_phones: u32,
    pub key_hash: Option<String>,
    pub value_hash: Option<String>,
    pub differences: Vec<TransferDifference>,
}

/// Readback of the exact key set from one uncertain transaction.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TransferRangeProof {
    pub chunk: u32,
    pub first_key: String,
    pub last_key: String,
    pub matched: u32,
    pub missing: u32,
    pub different: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TransferStatus {
    pub id: String,
    pub source: TransferEndpoint,
    pub destination: TransferEndpoint,
    pub phase: TransferPhase,
    pub approval_id: Option<String>,
    pub manifest: Option<String>,
    pub key_hash: Option<String>,
    pub rows: u32,
    pub chunks: u32,
    pub acknowledged_rows: u32,
    pub observed_rows: u32,
    pub completed_chunks: u32,
    pub existing_rows: u32,
    pub chunk_rows: u32,
    pub chunk_bytes: u32,
    pub first_key: Option<String>,
    pub last_key: Option<String>,
    pub message: String,
    pub native_code: Option<u16>,
    pub sqlstate: Option<String>,
    pub proof: Option<TransferProof>,
    #[serde(default)]
    pub recovery: Option<TransferRangeProof>,
    #[serde(default)]
    pub unknown_attempts: u32,
    pub conflict: Option<TransferDifference>,
    pub store_utc: bool,
    pub mappings: Vec<TransferMapping>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_distinguish_null_empty_and_field_boundaries() {
        let row = TransferCustomer {
            id: i64::MIN,
            name: "a".into(),
            email: "bc".into(),
            credit_limit: "-0.00000001".into(),
            joined_at: "2024-11-03 05:30:00.000001".into(),
            notes: None,
            phone: Some("".into()),
        };
        let mut other = row.clone();
        other.notes = Some(String::new());
        assert_ne!(row.canonical_bytes(), other.canonical_bytes());
        assert_eq!(row.first_difference(&other), Some("notes"));

        let mut other = row.clone();
        other.name = "ab".into();
        other.email = "c".into();
        assert_ne!(row.canonical_bytes(), other.canonical_bytes());
        assert_eq!(&row.canonical_bytes()[..8], &i64::MIN.to_be_bytes());
        assert_eq!(row.first_difference(&row), None);
    }
}
