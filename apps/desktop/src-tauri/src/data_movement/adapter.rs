//! Native endpoints supply typed rows and independently observable write evidence.
use datastratum_core::{
    DiagramObjectRef, DiagramReferentialAction, MovementColumnInfo, MovementEndpoint,
    MovementObjects, MovementStep, Row, Value,
};
use tokio::sync::mpsc;

pub(crate) const PAGE_ROWS: usize = 256;
pub(crate) const PAGE_BYTES: usize = 1024 * 1024;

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
    pub defaulted: bool,
}

impl Column {
    pub(crate) fn info(&self) -> MovementColumnInfo {
        MovementColumnInfo {
            name: self.name.clone(),
            native_type: self.native_type.clone(),
            nullable: self.nullable,
            writable: self.writable,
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
    pub columns: Vec<Column>,
    /// Metadata-ordered, non-null primary-key columns.
    pub primary_key: Vec<String>,
    pub write_blocker: Option<String>,
}

impl Table {
    pub fn same_physical_object(&self, other: &Self) -> bool {
        same_physical_identity(&self.physical_identity, &other.physical_identity)
    }
}

pub(crate) fn same_physical_identity(left: &str, right: &str) -> bool {
    !left.is_empty() && left == right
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeObject {
    pub object: DiagramObjectRef,
    pub physical_identity: String,
    pub revision: String,
}

/// Canonical BSON or a native key image. These bytes stay in the host.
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
    async fn verify(
        &self,
        object: &NativeObject,
        rows: &[NativeRecord],
        proof: &serde_json::Value,
    ) -> Result<u64, String>;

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

    async fn list(&self, after: Option<DiagramObjectRef>) -> Result<MovementObjects, String>;

    async fn inspect(&self, table: &DiagramObjectRef) -> Result<Option<Table>, String>;

    /// Send every row in descriptor column order from one stable, bounded read snapshot.
    /// Routers enforce PAGE_ROWS and PAGE_BYTES through backpressure, with only one queued page.
    async fn stream(&self, table: &Table, output: mpsc::Sender<Vec<Row>>) -> Result<(), String>;

    /// Append a batch under one native transaction, checking the live destination definition
    /// after acquiring its write lock. An Err is a pre-dispatch rejection or confirmed rollback.
    /// Carry evidence even for an uncertain outcome when it is safe to check on a fresh session.
    async fn append(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[Row],
    ) -> Result<BatchWrite, String>;

    /// Independently read committed rows by the approved key and compare every mapped value.
    async fn verify(
        &self,
        table: &Table,
        columns: &[String],
        rows: &[Row],
        proof: &serde_json::Value,
    ) -> Result<u64, String>;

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
