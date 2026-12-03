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
    DropDefault,
    DropColumn,
    /// Builds the reference definition under a temporary name before the old index is dropped.
    BuildReplacementIndex,
    DropIndex,
    /// Gives the replacement index the reviewed name.
    RenameIndex,
    /// Adds a CHECK constraint as NOT VALID. Existing rows are not read.
    AddCheck,
    /// Validates existing rows in a separate transaction after the first commit.
    ValidateCheck,
    DropCheck,
}

/// The strongest table access blocked while the step's transaction holds its lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MigrationBlocking {
    /// SHARE UPDATE EXCLUSIVE: reads and writes continue; other DDL and VACUUM wait.
    SchemaChanges,
    /// SHARE: reads continue; writes wait.
    Writes,
    /// ACCESS EXCLUSIVE: reads and writes wait.
    ReadsAndWrites,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MigrationDataAccess {
    /// Catalog-only. PostgreSQL neither rewrites nor reads existing rows.
    None,
    /// Reads every existing row, for example to build an index.
    Scans,
    /// Reads every existing row and fails if one violates the constraint.
    Validates,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MigrationRisk {
    pub blocking: MigrationBlocking,
    pub data: MigrationDataAccess,
    /// Removes a column, index or constraint from the target.
    pub destructive: bool,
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
    // Plans recorded before risk labels decode with the conservative risk of
    // the only steps they could hold: additions and default changes.
    #[serde(default = "recorded_without_risk")]
    pub risk: MigrationRisk,
    /// 1 for the main transaction. 2 for validation that runs after its commit.
    // Plans recorded before validation transactions ran every step in the first.
    #[serde(default = "recorded_without_transaction")]
    pub transaction: u32,
    /// For `ValidateCheck`: the reviewed constraint as PostgreSQL reports it
    /// once validated. A validation transaction refuses a constraint whose live
    /// expression differs. Other steps leave it unset.
    // Plans recorded before this binding decode without it.
    #[serde(default)]
    pub definition: Option<String>,
}

// Used only to decode stored plans. New plans always set both fields. These
// are plain comments so the generated contract keeps both fields required.
fn recorded_without_risk() -> MigrationRisk {
    MigrationRisk {
        blocking: MigrationBlocking::ReadsAndWrites,
        data: MigrationDataAccess::None,
        destructive: false,
    }
}
fn recorded_without_transaction() -> u32 {
    1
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
    /// Every destructive step in the complete plan. The desktop requires an
    /// explicit confirmation of exactly these numbers before it applies the plan.
    pub destructive_steps: Vec<u32>,
    /// 0 without steps, 1 for one transaction, 2 when CHECK validation runs
    /// in a second transaction after the first commits.
    pub transaction_count: u32,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_recorded_before_risk_labels_decode_conservatively() {
        // The exact shape earlier builds stored: no `risk` and no `transaction`.
        let recorded = r#"{"number":2,"kind":"create_index","object":{"table":"orders","kind":"index","name":"orders_lookup"},"dependsOn":[1],"sql":"CREATE INDEX \"orders_lookup\"\n  ON \"public\".\"orders\" USING btree (\"customer_id\");","effect":"Adds the index.","lock":"SHARE on \"orders\" blocks writes.","preconditions":["The index name is unused."]}"#;
        let step: MigrationStep = serde_json::from_str(recorded).unwrap();
        assert_eq!(step.kind, MigrationStepKind::CreateIndex);
        assert_eq!(step.depends_on, [1]);
        assert_eq!(step.transaction, 1);
        assert_eq!(step.definition, None);
        assert_eq!(
            step.risk,
            MigrationRisk {
                blocking: MigrationBlocking::ReadsAndWrites,
                data: MigrationDataAccess::None,
                destructive: false,
            }
        );
        // New plans always write both fields, and stored values are kept.
        let mut current = serde_json::to_value(&step).unwrap();
        assert_eq!(current["transaction"], 1);
        assert_eq!(current["risk"]["blocking"], "reads_and_writes");
        current["transaction"] = 2.into();
        current["risk"]["data"] = "validates".into();
        let step: MigrationStep = serde_json::from_value(current).unwrap();
        assert_eq!(
            (step.transaction, step.risk.data),
            (2, MigrationDataAccess::Validates)
        );
    }
}
