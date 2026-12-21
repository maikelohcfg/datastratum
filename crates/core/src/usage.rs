//! Anonymous usage statistics: every event the desktop can send, and every value a property
//! can take. Properties are enums or bounded integers turned into ranges, so no field can
//! carry free text. The desktop host builds and sends events; the page only reads them.
//! `docs/usage-statistics.md` lists the same catalog, and a test keeps the two equal.

use serde::{Deserialize, Serialize, Serializer};
use ts_rs::TS;

/// The person's decision. Nothing is sent, queued or connected unless it is `On`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageDecision {
    Undecided,
    On,
    Off,
}

/// What the page may know about usage statistics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UsageStatisticsView {
    /// False when this build has no project key, or is a development build: it sends nothing.
    pub available: bool,
    pub decision: UsageDecision,
    /// True for the one window that should show the first-launch question in this launch.
    pub ask: bool,
}

/// What this launch has sent, for the Privacy dialog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UsageSentList {
    /// Events the stand-in or PostHog accepted in this launch, oldest first, at most 200.
    pub sent: Vec<UsageEvent>,
    /// Events queued and not yet sent.
    pub waiting: u16,
}

/// A database engine, as the workbench tells them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageEngine {
    Postgresql,
    Mysql,
    Mariadb,
    Sqlserver,
    Sqlite,
    Mongodb,
    Redis,
    Valkey,
    Duckdb,
}

/// A workbench feature, counted the first time it opens in a launch for each engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageFeature {
    TableData,
    SqlEditor,
    QueryBuilder,
    Import,
    Export,
    Backup,
    Restore,
    Transfer,
    SchemaComparison,
    Migration,
    Diagram,
    Schedules,
    AiContext,
    AssistantAccess,
    Analytics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageOperationKind {
    Import,
    Export,
    Backup,
    Restore,
    Transfer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageOutcome {
    Completed,
    Cancelled,
    Failed,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageRowRange {
    None,
    #[serde(rename = "1_to_10k")]
    UpTo10k,
    #[serde(rename = "10k_to_1m")]
    UpTo1m,
    #[serde(rename = "1m_to_100m")]
    UpTo100m,
    #[serde(rename = "over_100m")]
    Over100m,
    Unknown,
}

impl UsageRowRange {
    pub fn of(rows: Option<u64>) -> Self {
        match rows {
            None => Self::Unknown,
            Some(0) => Self::None,
            Some(1..=10_000) => Self::UpTo10k,
            Some(10_001..=1_000_000) => Self::UpTo1m,
            Some(1_000_001..=100_000_000) => Self::UpTo100m,
            Some(_) => Self::Over100m,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageDurationRange {
    #[serde(rename = "under_1s")]
    Under1s,
    #[serde(rename = "1s_to_10s")]
    Under10s,
    #[serde(rename = "10s_to_1m")]
    Under1m,
    #[serde(rename = "1m_to_10m")]
    Under10m,
    #[serde(rename = "10m_to_1h")]
    Under1h,
    #[serde(rename = "over_1h")]
    Over1h,
}

impl UsageDurationRange {
    pub fn of(elapsed: std::time::Duration) -> Self {
        match elapsed.as_secs() {
            0 => Self::Under1s,
            1..=9 => Self::Under10s,
            10..=59 => Self::Under1m,
            60..=599 => Self::Under10m,
            600..=3_599 => Self::Under1h,
            _ => Self::Over1h,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageOs {
    Macos,
    Windows,
    Linux,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageArch {
    #[serde(rename = "x86_64")]
    X86_64,
    Aarch64,
    Other,
}

/// The family of an assistant that completed pairing. Never the client's own name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageAssistant {
    ClaudeDesktop,
    ClaudeCode,
    Codex,
    Cursor,
    VsCode,
    Windsurf,
    Other,
}

/// How long ago this computer first ran a DataStratum build with usage statistics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageInstallAge {
    FirstWeek,
    #[serde(rename = "1_to_4_weeks")]
    UpTo4Weeks,
    #[serde(rename = "1_to_3_months")]
    UpTo3Months,
    #[serde(rename = "over_3_months")]
    Over3Months,
}

impl UsageInstallAge {
    pub fn of_days(days: i64) -> Self {
        match days {
            ..=6 => Self::FirstWeek,
            7..=27 => Self::UpTo4Weeks,
            28..=90 => Self::UpTo3Months,
            _ => Self::Over3Months,
        }
    }
}

/// On how many of the last 30 days DataStratum was started with usage statistics on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UsageActiveDays {
    #[serde(rename = "1")]
    One,
    #[serde(rename = "2_to_4")]
    UpTo4,
    #[serde(rename = "5_to_9")]
    UpTo9,
    #[serde(rename = "10_to_19")]
    UpTo19,
    #[serde(rename = "20_to_30")]
    UpTo30,
}

impl UsageActiveDays {
    pub fn of(days: usize) -> Self {
        match days {
            ..=1 => Self::One,
            2..=4 => Self::UpTo4,
            5..=9 => Self::UpTo9,
            10..=19 => Self::UpTo19,
            _ => Self::UpTo30,
        }
    }
}

/// A PostgreSQL SQLSTATE class: the first two characters of the code, never the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
pub enum UsageSqlstateClass {
    #[serde(rename = "01")]
    Warning,
    #[serde(rename = "08")]
    ConnectionException,
    #[serde(rename = "0A")]
    FeatureNotSupported,
    #[serde(rename = "22")]
    DataException,
    #[serde(rename = "23")]
    IntegrityConstraintViolation,
    #[serde(rename = "25")]
    InvalidTransactionState,
    #[serde(rename = "28")]
    InvalidAuthorization,
    #[serde(rename = "3D")]
    InvalidCatalogName,
    #[serde(rename = "3F")]
    InvalidSchemaName,
    #[serde(rename = "40")]
    TransactionRollback,
    #[serde(rename = "42")]
    SyntaxErrorOrAccessRule,
    #[serde(rename = "53")]
    InsufficientResources,
    #[serde(rename = "54")]
    ProgramLimitExceeded,
    #[serde(rename = "55")]
    ObjectNotInPrerequisiteState,
    #[serde(rename = "57")]
    OperatorIntervention,
    #[serde(rename = "58")]
    SystemError,
    #[serde(rename = "P0")]
    PlpgsqlError,
    #[serde(rename = "XX")]
    InternalError,
    #[serde(rename = "other")]
    Other,
}

impl UsageSqlstateClass {
    /// The class of a five-character SQLSTATE. Anything else, including a class this list
    /// does not name, is `Other`.
    pub fn of(sqlstate: &str) -> Self {
        let bytes = sqlstate.as_bytes();
        if bytes.len() != 5
            || !bytes
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return Self::Other;
        }
        <Self as UsageValues>::ALL
            .iter()
            .copied()
            .find(|class| class.code().as_bytes() == &bytes[..2])
            .unwrap_or(Self::Other)
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Warning => "01",
            Self::ConnectionException => "08",
            Self::FeatureNotSupported => "0A",
            Self::DataException => "22",
            Self::IntegrityConstraintViolation => "23",
            Self::InvalidTransactionState => "25",
            Self::InvalidAuthorization => "28",
            Self::InvalidCatalogName => "3D",
            Self::InvalidSchemaName => "3F",
            Self::TransactionRollback => "40",
            Self::SyntaxErrorOrAccessRule => "42",
            Self::InsufficientResources => "53",
            Self::ProgramLimitExceeded => "54",
            Self::ObjectNotInPrerequisiteState => "55",
            Self::OperatorIntervention => "57",
            Self::SystemError => "58",
            Self::PlpgsqlError => "P0",
            Self::InternalError => "XX",
            Self::Other => "other",
        }
    }
}

/// A version of DataStratum as three bounded numbers, sent as `major.minor.patch`.
/// A pre-release or build suffix is never sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, TS)]
#[ts(type = "string")]
pub struct UsageAppVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl UsageAppVersion {
    /// Parses `major.minor.patch` with an optional `-suffix` or `+suffix`, which is dropped.
    pub fn parse(version: &str) -> Option<Self> {
        let core = version.split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|part| part.parse::<u16>().ok());
        let version = Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next()??,
        };
        parts.next().is_none().then_some(version)
    }
}

impl Serialize for UsageAppVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!(
            "{}.{}.{}",
            self.major, self.minor, self.patch
        ))
    }
}

/// Largest major version sent for an operating system or a database server; anything
/// larger is sent as null.
pub const USAGE_MAX_MAJOR_VERSION: u16 = 999;

/// A major version, or `None` when it is unknown or out of range.
pub fn usage_major_version(value: u64) -> Option<u16> {
    u16::try_from(value)
        .ok()
        .filter(|major| *major <= USAGE_MAX_MAJOR_VERSION)
}

/// Every event DataStratum can send. The JSON form of each variant's `properties` is
/// exactly what PostHog receives, plus `$process_person_profile` and `$geoip_disable`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "event", content = "properties", rename_all = "snake_case")]
pub enum UsageEvent {
    AppStarted(UsageAppStarted),
    ConnectionOpened(UsageConnectionOpened),
    FeatureOpened(UsageFeatureOpened),
    OperationFinished(UsageOperationFinished),
    ErrorShown(UsageErrorShown),
    AssistantPaired(UsageAssistantPaired),
    ActiveWeek(UsageActivity),
    ActiveMonth(UsageActivity),
}

impl UsageEvent {
    pub fn name(&self) -> &'static str {
        match self {
            Self::AppStarted(_) => "app_started",
            Self::ConnectionOpened(_) => "connection_opened",
            Self::FeatureOpened(_) => "feature_opened",
            Self::OperationFinished(_) => "operation_finished",
            Self::ErrorShown(_) => "error_shown",
            Self::AssistantPaired(_) => "assistant_paired",
            Self::ActiveWeek(_) => "active_week",
            Self::ActiveMonth(_) => "active_month",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
pub struct UsageAppStarted {
    pub app_version: UsageAppVersion,
    pub os: UsageOs,
    pub os_major_version: Option<u16>,
    pub arch: UsageArch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
pub struct UsageConnectionOpened {
    pub engine: UsageEngine,
    pub server_major_version: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
pub struct UsageFeatureOpened {
    pub feature: UsageFeature,
    pub engine: UsageEngine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
pub struct UsageOperationFinished {
    pub kind: UsageOperationKind,
    pub engine: UsageEngine,
    pub outcome: UsageOutcome,
    pub rows: UsageRowRange,
    pub duration: UsageDurationRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
pub struct UsageErrorShown {
    pub engine: UsageEngine,
    pub sqlstate_class: UsageSqlstateClass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
pub struct UsageAssistantPaired {
    pub assistant: UsageAssistant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
pub struct UsageActivity {
    pub install_age: UsageInstallAge,
    pub days_active_last_30: UsageActiveDays,
}

/// Every value of each property enum, in the order the documentation lists them.
pub trait UsageValues: Sized + Copy + Serialize + 'static {
    const ALL: &'static [Self];
}

macro_rules! usage_values {
    ($($kind:ident: $($variant:ident),+;)+) => {$(
        impl UsageValues for $kind {
            const ALL: &'static [Self] = &[$(Self::$variant),+];
        }
        const _: fn($kind) = |value| match value { $($kind::$variant)|+ => {} };
    )+};
}

usage_values! {
    UsageEngine: Postgresql, Mysql, Mariadb, Sqlserver, Sqlite, Mongodb, Redis, Valkey, Duckdb;
    UsageFeature: TableData, SqlEditor, QueryBuilder, Import, Export, Backup, Restore, Transfer,
        SchemaComparison, Migration, Diagram, Schedules, AiContext, AssistantAccess, Analytics;
    UsageOperationKind: Import, Export, Backup, Restore, Transfer;
    UsageOutcome: Completed, Cancelled, Failed, Unknown;
    UsageRowRange: None, UpTo10k, UpTo1m, UpTo100m, Over100m, Unknown;
    UsageDurationRange: Under1s, Under10s, Under1m, Under10m, Under1h, Over1h;
    UsageOs: Macos, Windows, Linux, Other;
    UsageArch: X86_64, Aarch64, Other;
    UsageAssistant: ClaudeDesktop, ClaudeCode, Codex, Cursor, VsCode, Windsurf, Other;
    UsageInstallAge: FirstWeek, UpTo4Weeks, UpTo3Months, Over3Months;
    UsageActiveDays: One, UpTo4, UpTo9, UpTo19, UpTo30;
    UsageSqlstateClass: Warning, ConnectionException, FeatureNotSupported, DataException,
        IntegrityConstraintViolation, InvalidTransactionState, InvalidAuthorization,
        InvalidCatalogName, InvalidSchemaName, TransactionRollback, SyntaxErrorOrAccessRule,
        InsufficientResources, ProgramLimitExceeded, ObjectNotInPrerequisiteState,
        OperatorIntervention, SystemError, PlpgsqlError, InternalError, Other;
}

/// One property of one event, with every value it can take.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UsageCatalogRow {
    pub event: &'static str,
    pub property: &'static str,
    /// The exact values sent, when the property is one of a fixed list.
    pub values: Vec<String>,
    /// What a number or version property holds, when it is not a fixed list.
    pub description: Option<&'static str>,
}

/// Every event, property and allowed value, read by the Privacy dialog and written as the
/// table in `docs/usage-statistics.md`, which a test keeps equal to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UsageCatalog {
    pub rows: Vec<UsageCatalogRow>,
    /// Where the documentation page is published, shown as text and never opened.
    pub address: &'static str,
}

/// The documentation page's address in the DataStratum repository.
pub const USAGE_DOCS_ADDRESS: &str = concat!(
    env!("CARGO_PKG_REPOSITORY"),
    "/blob/main/docs/usage-statistics.md"
);

const USAGE_APP_VERSION_TEXT: &str =
    "major.minor.patch of this build, without any pre-release suffix";
const USAGE_OS_VERSION_TEXT: &str = "the macOS major version, a whole number from 0 to 999; null on Windows, Linux and other systems";
const USAGE_SERVER_VERSION_TEXT: &str =
    "the server's major version, a whole number from 0 to 999, or null when it is not known";

/// The catalog of every event, property and allowed value.
pub fn usage_catalog() -> UsageCatalog {
    fn row<T: UsageValues>(event: &'static str, property: &'static str) -> UsageCatalogRow {
        let values = T::ALL
            .iter()
            .map(|value| match serde_json::to_value(value) {
                Ok(serde_json::Value::String(text)) => text,
                _ => unreachable!("usage values are strings"),
            })
            .collect();
        UsageCatalogRow {
            event,
            property,
            values,
            description: None,
        }
    }
    fn text(
        event: &'static str,
        property: &'static str,
        description: &'static str,
    ) -> UsageCatalogRow {
        UsageCatalogRow {
            event,
            property,
            values: Vec::new(),
            description: Some(description),
        }
    }
    const _: () = assert!(USAGE_MAX_MAJOR_VERSION == 999);
    UsageCatalog {
        rows: vec![
            text("app_started", "app_version", USAGE_APP_VERSION_TEXT),
            row::<UsageOs>("app_started", "os"),
            text("app_started", "os_major_version", USAGE_OS_VERSION_TEXT),
            row::<UsageArch>("app_started", "arch"),
            row::<UsageEngine>("connection_opened", "engine"),
            text(
                "connection_opened",
                "server_major_version",
                USAGE_SERVER_VERSION_TEXT,
            ),
            row::<UsageFeature>("feature_opened", "feature"),
            row::<UsageEngine>("feature_opened", "engine"),
            row::<UsageOperationKind>("operation_finished", "kind"),
            row::<UsageEngine>("operation_finished", "engine"),
            row::<UsageOutcome>("operation_finished", "outcome"),
            row::<UsageRowRange>("operation_finished", "rows"),
            row::<UsageDurationRange>("operation_finished", "duration"),
            row::<UsageEngine>("error_shown", "engine"),
            row::<UsageSqlstateClass>("error_shown", "sqlstate_class"),
            row::<UsageAssistant>("assistant_paired", "assistant"),
            row::<UsageInstallAge>("active_week", "install_age"),
            row::<UsageActiveDays>("active_week", "days_active_last_30"),
            row::<UsageInstallAge>("active_month", "install_age"),
            row::<UsageActiveDays>("active_month", "days_active_last_30"),
        ],
        address: USAGE_DOCS_ADDRESS,
    }
}

/// The catalog as the Markdown table in `docs/usage-statistics.md`.
pub fn usage_catalog_markdown() -> String {
    let mut table = String::from("| Event | Property | Allowed values |\n| --- | --- | --- |\n");
    for row in usage_catalog().rows {
        let allowed = match row.description {
            Some(description) => description.to_owned(),
            None => row
                .values
                .iter()
                .map(|value| format!("`{value}`"))
                .collect::<Vec<_>>()
                .join(", "),
        };
        table.push_str(&format!(
            "| `{}` | `{}` | {allowed} |\n",
            row.event, row.property
        ));
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page lists exactly what the types allow. Regenerate the table between the markers
    /// from `usage_catalog_markdown` when a type changes.
    #[test]
    fn the_documentation_lists_every_event_property_and_value() {
        let page = include_str!("../../../docs/usage-statistics.md").replace("\r\n", "\n");
        let start = "<!-- usage-catalog:start -->\n";
        let end = "<!-- usage-catalog:end -->";
        let from = page.find(start).expect("catalog start marker") + start.len();
        let to = page.find(end).expect("catalog end marker");
        let expected = usage_catalog_markdown();
        assert_eq!(
            &page[from..to],
            expected,
            "docs/usage-statistics.md is stale; replace its catalog with:\n{expected}"
        );
    }

    /// Each event in the catalog is a variant, and each variant's properties are listed.
    #[test]
    fn the_catalog_names_every_property_of_every_event() {
        let catalog = usage_catalog_markdown();
        let activity = UsageActivity {
            install_age: UsageInstallAge::FirstWeek,
            days_active_last_30: UsageActiveDays::One,
        };
        let events = [
            UsageEvent::AppStarted(UsageAppStarted {
                app_version: UsageAppVersion {
                    major: 0,
                    minor: 1,
                    patch: 0,
                },
                os: UsageOs::Linux,
                os_major_version: None,
                arch: UsageArch::Other,
            }),
            UsageEvent::ConnectionOpened(UsageConnectionOpened {
                engine: UsageEngine::Redis,
                server_major_version: None,
            }),
            UsageEvent::FeatureOpened(UsageFeatureOpened {
                feature: UsageFeature::Analytics,
                engine: UsageEngine::Duckdb,
            }),
            UsageEvent::OperationFinished(UsageOperationFinished {
                kind: UsageOperationKind::Backup,
                engine: UsageEngine::Postgresql,
                outcome: UsageOutcome::Unknown,
                rows: UsageRowRange::Unknown,
                duration: UsageDurationRange::Over1h,
            }),
            UsageEvent::ErrorShown(UsageErrorShown {
                engine: UsageEngine::Postgresql,
                sqlstate_class: UsageSqlstateClass::Other,
            }),
            UsageEvent::AssistantPaired(UsageAssistantPaired {
                assistant: UsageAssistant::Other,
            }),
            UsageEvent::ActiveWeek(activity),
            UsageEvent::ActiveMonth(activity),
        ];
        let mut listed = 0;
        for event in events {
            let value = serde_json::to_value(&event).unwrap();
            assert_eq!(value["event"], event.name());
            for (property, _) in value["properties"].as_object().unwrap() {
                let row = format!("| `{}` | `{property}` |", event.name());
                assert!(catalog.contains(&row), "{row} is missing");
                listed += 1;
            }
        }
        assert_eq!(listed, catalog.lines().count() - 2);
    }

    #[test]
    fn ranges_and_versions_are_bounded() {
        assert_eq!(UsageRowRange::of(None), UsageRowRange::Unknown);
        assert_eq!(UsageRowRange::of(Some(0)), UsageRowRange::None);
        assert_eq!(UsageRowRange::of(Some(1)), UsageRowRange::UpTo10k);
        assert_eq!(UsageRowRange::of(Some(10_000)), UsageRowRange::UpTo10k);
        assert_eq!(UsageRowRange::of(Some(10_001)), UsageRowRange::UpTo1m);
        assert_eq!(UsageRowRange::of(Some(1_000_001)), UsageRowRange::UpTo100m);
        assert_eq!(
            UsageRowRange::of(Some(100_000_000)),
            UsageRowRange::UpTo100m
        );
        assert_eq!(
            UsageRowRange::of(Some(100_000_001)),
            UsageRowRange::Over100m
        );
        assert_eq!(
            UsageDurationRange::of(std::time::Duration::from_millis(999)),
            UsageDurationRange::Under1s
        );
        assert_eq!(
            UsageDurationRange::of(std::time::Duration::from_secs(3_600)),
            UsageDurationRange::Over1h
        );
        assert_eq!(UsageInstallAge::of_days(6), UsageInstallAge::FirstWeek);
        assert_eq!(UsageInstallAge::of_days(7), UsageInstallAge::UpTo4Weeks);
        assert_eq!(UsageInstallAge::of_days(91), UsageInstallAge::Over3Months);
        assert_eq!(UsageActiveDays::of(30), UsageActiveDays::UpTo30);
        assert_eq!(
            UsageSqlstateClass::of("42P01"),
            UsageSqlstateClass::SyntaxErrorOrAccessRule
        );
        assert_eq!(
            UsageSqlstateClass::of("0A000"),
            UsageSqlstateClass::FeatureNotSupported
        );
        assert_eq!(UsageSqlstateClass::of("HV000"), UsageSqlstateClass::Other);
        assert_eq!(UsageSqlstateClass::of("42p01"), UsageSqlstateClass::Other);
        assert_eq!(
            UsageSqlstateClass::of("syntax error"),
            UsageSqlstateClass::Other
        );
        assert_eq!(
            UsageAppVersion::parse("0.1.0-preview.1+abc"),
            Some(UsageAppVersion {
                major: 0,
                minor: 1,
                patch: 0
            })
        );
        assert_eq!(UsageAppVersion::parse("0.1"), None);
        assert_eq!(UsageAppVersion::parse("0.1.0.4"), None);
        assert_eq!(usage_major_version(16), Some(16));
        assert_eq!(usage_major_version(1_000), None);
    }
}
