//! Native endpoints supply typed rows and independently observable write evidence.
use datastratum_core::{
    DiagramObjectRef, DiagramReferentialAction, MovementColumnInfo, MovementEndpoint,
    MovementEngine, MovementObjects, MovementRow, MovementSpool, MovementStep, MovementWriteMode,
    Row, Value,
};
use tokio::sync::mpsc;

pub(crate) use datastratum_core::MovementRowDisposition as RowDisposition;

pub(crate) const PAGE_ROWS: usize = 256;
pub(crate) const PAGE_BYTES: usize = 1024 * 1024;

/// The fewest snapshot bytes that `rows` rows of `columns` values take: every
/// row is at least `{"values":[` and `]}` and every value at least
/// `{"kind":"null"}` and a separator.
pub(crate) fn minimum_snapshot_bytes(rows: u64, columns: usize) -> u64 {
    rows.saturating_mul(12 + 16 * columns as u64)
}
/// A larger BSON document or key image occupies its own bounded write page.
pub(crate) const NATIVE_RECORD_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const DUPLICATE_MATCH_KEY: &str =
    "Two source rows have the same mapped match key under destination equality.";

#[derive(Debug)]
pub(crate) enum ReadError {
    Other(String),
    Limit(ReadLimit),
}

impl From<String> for ReadError {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

#[derive(Debug)]
pub(crate) enum ReadLimit {
    Cell { column: String, bytes: usize },
    KeylessCell { column: String },
    RowBytes(usize),
    FrameBytes(usize),
    Batch,
    Snapshot,
}

pub(super) struct SourceLimit {
    pub table: DiagramObjectRef,
    pub database: String,
    pub limit: ReadLimit,
}

impl SourceLimit {
    pub fn message(&self) -> String {
        let label = if self.table.schema.is_empty() {
            display_identifier(&self.table.name)
        } else {
            format!(
                "{}.{}",
                display_identifier(&self.table.schema),
                display_identifier(&self.table.name)
            )
        };
        let table = if self.database.is_empty() || self.database == self.table.schema {
            label
        } else {
            format!("{label} in database {}", display_identifier(&self.database))
        };
        match &self.limit {
            ReadLimit::Cell { column, bytes } => format!(
                "A source value in column {} of {table} exceeds the {} per-value transfer limit. Prepare a source table with smaller values in this column before reviewing a new transfer.",
                display_identifier(column),
                limit_size(*bytes),
            ),
            ReadLimit::KeylessCell { column } => format!(
                "Reading large values from column {} of {table} requires a stable key. Choose a source table with a primary key or a non-null unique key.",
                display_identifier(column),
            ),
            ReadLimit::RowBytes(bytes) => format!(
                "A source row from {table} exceeds the {} transfer row limit. Prepare a narrower source table or use smaller values before reviewing a new transfer.",
                limit_size(*bytes),
            ),
            ReadLimit::FrameBytes(bytes) => format!(
                "A database response while reading {table} reached the {} native response limit. Prepare a narrower source table or use smaller values before reviewing a new transfer.",
                limit_size(*bytes),
            ),
            ReadLimit::Batch => format!(
                "A row batch from {table} exceeds the transfer batch budget of {} or {PAGE_ROWS} rows. Prepare a narrower source table or use smaller values before reviewing a new transfer.",
                limit_size(PAGE_BYTES),
            ),
            ReadLimit::Snapshot => format!(
                "The transfer reached the 2 GiB private snapshot limit while staging {table}. Review fewer tables per transfer. If the table exceeds the limit on its own, prepare smaller source tables and review them separately."
            ),
        }
    }
}

fn display_identifier(name: &str) -> String {
    let mut bounded = name.chars().take(96).collect::<String>();
    if bounded.len() < name.len() {
        bounded.push('…');
    }
    format!("{bounded:?}")
}

fn limit_size(bytes: usize) -> String {
    if bytes.is_multiple_of(1024 * 1024) {
        format!("{} MiB", bytes / (1024 * 1024))
    } else if bytes.is_multiple_of(1024) {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{bytes} byte")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DataType {
    Boolean,
    Integer {
        bits: u8,
        signed: bool,
    },
    Decimal {
        precision: Option<u16>,
        scale: Option<i16>,
    },
    Float {
        bits: u8,
    },
    Text {
        limit: Option<u32>,
    },
    Utf16Text {
        limit: u32,
    },
    Bytes {
        limit: Option<u32>,
    },
    Date,
    Time {
        fraction: u8,
        zoned: bool,
    },
    Timestamp {
        fraction: u8,
        zoned: bool,
    },
    TimestampOffset {
        fraction: u8,
    },
    Uuid,
    Json,
    /// A native value without a common lossless representation.
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Column {
    pub name: String,
    pub native_type: String,
    pub data_type: DataType,
    pub nullable: bool,
    pub writable: bool,
    pub updatable: bool,
    pub defaulted: bool,
    /// The database sets the value itself when other columns change: a
    /// generated or computed column, a SQL Server period column, or a MySQL
    /// ON UPDATE CURRENT_TIMESTAMP column. Such a column can still be writable.
    pub changes_itself: bool,
}

impl Column {
    pub(crate) fn info(&self) -> MovementColumnInfo {
        MovementColumnInfo {
            name: self.name.clone(),
            native_type: self.native_type.clone(),
            nullable: self.nullable,
            writable: self.writable,
            updatable: Some(self.updatable),
            required: self.writable && !self.nullable && !self.defaulted,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Table {
    pub object: DiagramObjectRef,
    /// Stable identity across open aliases, including native server/database scope.
    pub physical_identity: String,
    /// Native definition and access revision, opaque to the coordinator.
    pub revision: String,
    /// Table-local identity without transient server epochs or database-wide DDL generations.
    pub setup_revision: Option<String>,
    pub columns: Vec<Column>,
    /// Metadata-ordered, non-null primary-key columns.
    pub primary_key: Vec<String>,
    /// Additional ordered unique keys whose columns are all non-null.
    pub unique_keys: Vec<Vec<String>>,
    pub write_blocker: Option<String>,
    /// Foreign keys whose ON UPDATE action changes rows in other tables when
    /// these columns change. Engines include this evidence in `revision`.
    pub update_references: Vec<UpdateReference>,
    /// What a review should state about reading this table as a source when
    /// the engine cannot prove that the read returns every row.
    pub source_notice: Option<String>,
}

/// An inbound foreign key, or keys the account cannot list, that can rewrite
/// other tables when an Upsert or Update-only transfer assigns `columns`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpdateReference {
    pub columns: Vec<String>,
    /// Plain description, e.g. `foreign key "a_fk" on public.child (ON UPDATE CASCADE)`.
    pub through: String,
}

impl Table {
    pub fn same_physical_object(&self, other: &Self) -> bool {
        same_physical_identity(&self.physical_identity, &other.physical_identity)
    }

    /// Upsert and Update-only assign every mapped column outside the match key.
    /// Block an assignment that an inbound foreign key would carry into other tables.
    pub fn update_reference_issues(
        &self,
        mode: MovementWriteMode,
        match_columns: &[String],
        mapped: &[String],
    ) -> Vec<String> {
        if !matches!(
            mode,
            MovementWriteMode::Upsert | MovementWriteMode::UpdateOnly
        ) {
            return Vec::new();
        }
        // A referenced column that the server computes, or that this table
        // does not list, can change when any assigned column changes.
        let derived = |name: &String| {
            self.columns
                .iter()
                .find(|column| &column.name == name)
                .is_none_or(|column| column.changes_itself)
        };
        let mut issues = Vec::new();
        for column in mapped.iter().filter(|name| !match_columns.contains(name)) {
            for reference in &self.update_references {
                if reference.columns.contains(column) {
                    issues.push(format!(
                        "Updating {} could change rows in other tables through {}. To update existing rows, leave {} out of the mapping and choose Update only. To add new rows, choose Insert missing or Append.",
                        display_identifier(column),
                        reference.through,
                        display_identifier(column),
                    ));
                } else if let Some(changing) = reference.columns.iter().find(|name| derived(name)) {
                    issues.push(format!(
                        "Updating {} could change {}, a column the database updates itself, and so rows in other tables through {}. To add new rows, choose Insert missing or Append.",
                        display_identifier(column),
                        display_identifier(changing),
                        reference.through,
                    ));
                }
            }
        }
        issues
    }

    pub fn has_text_key(&self, match_columns: &[String]) -> bool {
        self.columns.iter().any(|column| {
            match_columns.contains(&column.name)
                && matches!(
                    column.data_type,
                    DataType::Text { .. } | DataType::Utf16Text { .. }
                )
        })
    }
}

/// PostgreSQL identities saved before they used the system identifier name
/// the server start time without a marker, so they never match after the upgrade.
pub(crate) fn legacy_postgres_identity(engine: MovementEngine, saved: &str, current: &str) -> bool {
    use datastratum_postgres::table::{START_IDENTITY, SYSTEM_IDENTITY};
    let marked = |identity: &str| {
        identity.starts_with(SYSTEM_IDENTITY) || identity.starts_with(START_IDENTITY)
    };
    engine == MovementEngine::Postgres && !saved.is_empty() && !marked(saved) && marked(current)
}

/// One PostgreSQL role can read the server's system identifier and the other
/// cannot, so their identities cannot show whether the tables differ.
pub(crate) fn unknown_postgres_identity(left: &str, right: &str) -> bool {
    use datastratum_postgres::table::{START_IDENTITY, SYSTEM_IDENTITY};
    (left.starts_with(SYSTEM_IDENTITY) && right.starts_with(START_IDENTITY))
        || (left.starts_with(START_IDENTITY) && right.starts_with(SYSTEM_IDENTITY))
}

/// Identities that cannot rule out the same object count as the same object.
pub(crate) fn same_physical_identity(left: &str, right: &str) -> bool {
    !left.is_empty() && (left == right || unknown_postgres_identity(left, right))
}

/// The review message for a source and destination that may be one object.
pub(crate) fn same_object_issue(left: &str, right: &str, same: &str) -> String {
    if unknown_postgres_identity(left, right) {
        "DataStratum cannot tell whether the source and destination are the same PostgreSQL table, because one of the two roles may not run pg_control_system(). Connect both sides with roles that may run it.".into()
    } else {
        same.into()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Index {
    pub name: String,
    pub columns: Vec<(String, bool)>,
    pub unique: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub target: DiagramObjectRef,
    pub target_columns: Vec<String>,
    pub on_update: DiagramReferentialAction,
    pub on_delete: DiagramReferentialAction,
    pub deferrable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Schema {
    pub table: Table,
    /// Losslessly decoded constant defaults by column. Report all others as issues.
    pub defaults: Vec<(String, Value)>,
    pub indexes: Vec<Index>,
    pub foreign_keys: Vec<ForeignKey>,
    /// Definitions with no exact portable representation are blockers, never omissions.
    pub issues: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Commit {
    Committed,
    Rejected,
    Unknown,
}

pub(crate) struct BatchWrite {
    pub outcome: Commit,
    pub proof: Option<serde_json::Value>,
    pub message: String,
}

pub(crate) struct KeyedWrite {
    pub write: BatchWrite,
    pub dispositions: Vec<RowDisposition>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeObject {
    pub object: DiagramObjectRef,
    pub physical_identity: String,
    pub revision: String,
}

/// Canonical BSON or a native key image. These bytes stay in the host.
#[derive(Clone)]
pub(crate) struct NativeRecord {
    pub key: Vec<u8>,
    pub body: Vec<u8>,
    /// Key expiration in Unix milliseconds, kept absolute across the transfer.
    pub expires_at: Option<u64>,
}

pub(crate) struct NativeSchema {
    pub object: NativeObject,
    pub definition: serde_json::Value,
    pub issues: Vec<String>,
}

#[async_trait::async_trait]
pub(crate) trait NativeObjects: Send + Sync {
    fn endpoint(&self) -> &MovementEndpoint;
    async fn check_current(&self) -> Result<(), String>;
    async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String>;
    async fn inspect(&self, object: &DiagramObjectRef) -> Result<Option<NativeObject>, String>;
    async fn stream(
        &self,
        object: &NativeObject,
        output: mpsc::Sender<Vec<NativeRecord>>,
    ) -> Result<(), String>;
    async fn append(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
    ) -> Result<BatchWrite, String>;

    fn keyed_write_blocker(
        &self,
        _object: &NativeObject,
        _mode: MovementWriteMode,
    ) -> Option<String> {
        Some("This destination cannot apply the selected write mode to native objects.".into())
    }

    async fn write_keyed(
        &self,
        _object: &NativeObject,
        _rows: &[NativeRecord],
        _mode: MovementWriteMode,
    ) -> Result<KeyedWrite, String> {
        Err("This destination cannot apply the selected write mode to native objects.".into())
    }
    async fn verify(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
        proof: &serde_json::Value,
    ) -> Result<u64, String>;

    async fn verify_keyed(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
        proof: &serde_json::Value,
    ) -> Result<u64, String> {
        self.verify(object, rows, proof).await
    }

    async fn schema(&self, _object: &NativeObject) -> Result<NativeSchema, String> {
        Err("This engine has no portable schema to migrate for the selected object.".into())
    }

    async fn check_schema_destination(
        &self,
        _destination: &DiagramObjectRef,
    ) -> Result<(), String> {
        Ok(())
    }

    fn plan_schema(
        &self,
        _source: &NativeSchema,
        _destination: &DiagramObjectRef,
    ) -> Result<Vec<MovementStep>, String> {
        Err("This engine cannot apply the captured native schema.".into())
    }

    async fn apply_schema(
        &self,
        _source: &NativeSchema,
        _destination: &DiagramObjectRef,
    ) -> Result<BatchWrite, String> {
        Err("This engine cannot apply a reviewed native schema migration.".into())
    }
}

#[async_trait::async_trait]
pub(crate) trait Relational: Send + Sync {
    fn endpoint(&self) -> &MovementEndpoint;

    /// Native device and inode or volume and file ID. Local paths and table names
    /// can alias this same physical storage.
    fn local_file_identity(&self) -> Option<[u8; 24]> {
        None
    }

    /// Revalidate original workspace/session/revision/file ownership immediately before dispatch.
    async fn check_current(&self) -> Result<(), String>;

    /// Whether the engine keeps row statistics that `estimated_rows` reads. Only
    /// then does a review say that a table had no estimate.
    fn keeps_row_estimates(&self) -> bool {
        false
    }

    /// The row count the source's own statistics hold for a table, read without
    /// reading the table. `None` when the engine keeps no such estimate.
    async fn estimated_rows(&self, _table: &Table) -> Result<Option<u64>, String> {
        Ok(None)
    }

    async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String>;

    async fn inspect(&self, table: &DiagramObjectRef) -> Result<Option<Table>, String>;

    /// Send every row in descriptor column order from one stable, bounded read snapshot.
    /// Routers enforce PAGE_ROWS and PAGE_BYTES through backpressure, with only one queued page.
    async fn stream(&self, table: &Table, output: mpsc::Sender<Vec<Row>>) -> Result<(), ReadError>;

    /// Keep chunk payloads in an execution-owned private spool. Inline adapters
    /// can use the same coordinator without manufacturing blob descriptors.
    async fn stream_rows(
        &self,
        table: &Table,
        _spool: &MovementSpool,
        output: mpsc::Sender<Vec<MovementRow>>,
    ) -> Result<(), ReadError> {
        let (sender, mut receiver) = mpsc::channel::<Vec<Row>>(1);
        let forward = async {
            while let Some(page) = receiver.recv().await {
                if output
                    .send(page.into_iter().map(MovementRow::from).collect())
                    .await
                    .is_err()
                {
                    return Err(ReadError::Other(
                        "The transfer stopped receiving rows.".into(),
                    ));
                }
            }
            Ok(())
        };
        let (forwarded, streamed) = tokio::join!(forward, self.stream(table, sender));
        forwarded.and(streamed)
    }

    /// Append a batch under one native transaction, checking the live destination definition
    /// after acquiring its write lock. An Err is a pre-dispatch rejection or confirmed rollback.
    /// Carry evidence even for an uncertain outcome when it is safe to check on a fresh session.
    async fn append(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[Row],
    ) -> Result<BatchWrite, String>;

    async fn append_rows(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[MovementRow],
        _spool: &MovementSpool,
    ) -> Result<BatchWrite, String> {
        self.append(table, columns, &inline_rows(rows)?).await
    }

    fn keyed_write_blocker(
        &self,
        _table: &Table,
        _match_columns: &[String],
        _mode: MovementWriteMode,
    ) -> Option<String> {
        Some("This destination cannot apply the selected keyed write mode.".into())
    }

    fn text_key_check_description(&self) -> Option<&'static str> {
        None
    }

    /// Check a complete stream of mapped keys in the reviewed key order using
    /// the destination's collation and comparison rules, before any copy writes.
    async fn check_text_keys(
        &self,
        _table: &Table,
        _match_columns: &[String],
        _keys: mpsc::Receiver<Vec<Row>>,
    ) -> Result<(), String> {
        Err("This destination cannot check text keys using native equality.".into())
    }

    async fn write_keyed(
        &self,
        _table: &Table,
        _match_columns: &[String],
        _columns: &[String],
        _rows: &[Row],
        _mode: MovementWriteMode,
    ) -> Result<KeyedWrite, String> {
        Err("This destination cannot apply the selected keyed write mode.".into())
    }

    async fn write_keyed_rows(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[MovementRow],
        mode: MovementWriteMode,
        _spool: &MovementSpool,
    ) -> Result<KeyedWrite, String> {
        self.write_keyed(table, match_columns, columns, &inline_rows(rows)?, mode)
            .await
    }

    /// Independently read committed rows by the approved key and compare every mapped value.
    async fn verify(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[Row],
        proof: &serde_json::Value,
    ) -> Result<u64, String>;

    fn can_observe_destination(&self) -> bool {
        false
    }

    fn verification_authority(&self) -> Option<String> {
        None
    }

    /// Observe each retained key through a new native session without writing.
    async fn observe_destination(
        &self,
        _table: &Table,
        _evidence: &super::recovery::Evidence,
    ) -> Result<super::recovery::Counts, String> {
        Err(super::recovery::UNAVAILABLE.into())
    }

    async fn verify_keyed(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        proof: &serde_json::Value,
    ) -> Result<u64, String> {
        if table.primary_key.as_slice() != match_columns {
            return Err(
                "This destination cannot independently verify the selected alternate key.".into(),
            );
        }
        self.verify(table, columns, rows, proof).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn verify_rows(
        &self,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[MovementRow],
        proof: &serde_json::Value,
        equivalent_keys: bool,
        _spool: &MovementSpool,
    ) -> Result<u64, String> {
        let rows = inline_rows(rows)?;
        if equivalent_keys {
            self.verify_keyed(table, match_columns, columns, &rows, proof)
                .await
        } else {
            self.verify(table, columns, &rows, proof).await
        }
    }

    /// Confirm that previously skipped keys are still present or absent as
    /// required by the reviewed mode before a resumed batch can dispatch.
    async fn verify_skipped(
        &self,
        _table: &Table,
        _match_columns: &[String],
        _columns: &[String],
        _rows: &[Row],
        _mode: MovementWriteMode,
    ) -> Result<u64, String> {
        Err("This destination cannot recheck previously skipped rows for resume.".into())
    }

    async fn schema(&self, _table: &Table) -> Result<Schema, String> {
        Err("This engine cannot capture the complete schema for migration.".into())
    }

    /// Execute only native SQL copied from the one-time, host-owned schema review.
    async fn apply_schema(&self, _steps: &[MovementStep]) -> Result<BatchWrite, String> {
        Err("This engine cannot apply a reviewed schema migration.".into())
    }

    fn can_apply_schema(&self) -> bool {
        false
    }
}

pub(crate) fn inline_rows(rows: &[MovementRow]) -> Result<Vec<Row>, String> {
    rows.iter()
        .map(|row| {
            if row.blobs.is_empty() {
                Ok(row.values.clone())
            } else {
                Err("This destination cannot write or verify a chunked transfer value.".into())
            }
        })
        .collect()
}
