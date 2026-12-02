//! Transformed development fixtures. Original database keys and vault secrets stay native.
use crate::WorkbenchTarget;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FixtureCustomer {
    pub reference: String,
    pub display_name: String,
    pub email: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FixtureOrder {
    pub reference: String,
    pub customer_reference: String,
    pub order_date: String,
    pub total_cents: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FixtureRows {
    pub customers: Vec<FixtureCustomer>,
    pub orders: Vec<FixtureOrder>,
    pub more_customers: bool,
    pub more_orders: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FixtureKey {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FixtureDestination {
    pub id: String,
    pub name: String,
    pub folder: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FixturePreset {
    Small,
    Standard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FixturePhase {
    Writing,
    Published,
    Unverified,
    Verified,
    Cancelled,
    Occupied,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FixturePreview {
    pub id: String,
    pub key: FixtureKey,
    pub destination: FixtureDestination,
    pub preset: FixturePreset,
    pub rows: FixtureRows,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FixtureReceipt {
    pub id: String,
    pub phase: FixturePhase,
    pub key_label: String,
    pub destination_name: String,
    pub destination_folder: String,
    pub customers: u32,
    pub orders: u32,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FixtureEntry {
    pub source: WorkbenchTarget,
    pub source_role: String,
    pub device_keys_available: bool,
    pub keys: Vec<FixtureKey>,
    pub recovery: Option<FixtureReceipt>,
    pub previous: Vec<FixtureReceipt>,
    pub history_next: Option<String>,
    pub keys_next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FixtureHistoryPage {
    pub receipts: Vec<FixtureReceipt>,
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FixtureKeyPage {
    pub keys: Vec<FixtureKey>,
    pub next: Option<String>,
}
