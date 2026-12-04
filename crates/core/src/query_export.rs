use crate::{Column, EditorBinding, ExportCapability, Row};
use serde::{Deserialize, Serialize};
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum QueryExportEngine {
    Postgres,
    Mysql,
    Sqlite,
    Duckdb,
    Sqlserver,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct QueryResultPage {
    pub index: u32,
    pub size: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct QueryResultSource {
    pub engine: QueryExportEngine,
    pub session_id: String,
    pub editor_id: String,
    pub run_id: String,
    pub statement: u32,
    pub result: u32,
    pub page: QueryResultPage,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct QueryRunSource {
    pub engine: QueryExportEngine,
    pub session_id: String,
    pub editor_id: String,
    pub previous_run_id: Option<String>,
    pub sql: String,
    pub start: u32,
    pub end: u32,
    pub bindings: Vec<EditorBinding>,
    pub sequence: Option<u32>,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueryExportRequest {
    Retained { source: QueryResultSource },
    Run { source: QueryRunSource },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum QueryExportScope {
    Entire,
    Page,
}

#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct QueryExportOptions {
    pub formats: Vec<ExportCapability>,
    pub entire_unavailable: Option<String>,
    pub page_unavailable: Option<String>,
    pub rows: Option<String>,
    pub page_rows: Option<String>,
    pub database: String,
    pub role: String,
    pub review_sql: Option<String>,
}

pub type QueryExportFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// A separate native output channel for an explicitly approved statement.
/// Exhausting a display budget does not truncate this channel. Writing a file
/// and stopping the database are independent operations.
pub enum QueryExportChunk {
    Columns(Vec<Column>),
    Rows(Vec<Row>),
}

impl QueryExportChunk {
    fn row_count(&self) -> u64 {
        match self {
            Self::Columns(_) => 0,
            Self::Rows(rows) => rows.len() as u64,
        }
    }
}

type AsyncSender =
    Arc<dyn Fn(QueryExportChunk) -> QueryExportFuture<Result<(), String>> + Send + Sync>;
type BlockingSender = Arc<dyn Fn(QueryExportChunk) -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
pub struct QueryExportSink {
    run_id: String,
    send: AsyncSender,
    blocking_send: BlockingSender,
    closed: Arc<dyn Fn() -> bool + Send + Sync>,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    wait_cancel: Arc<dyn Fn() -> QueryExportFuture<()> + Send + Sync>,
    rows_sent: Arc<AtomicU64>,
}

impl QueryExportSink {
    pub fn new(
        run_id: String,
        send: impl Fn(QueryExportChunk) -> QueryExportFuture<Result<(), String>> + Send + Sync + 'static,
        blocking_send: impl Fn(QueryExportChunk) -> Result<(), String> + Send + Sync + 'static,
        closed: impl Fn() -> bool + Send + Sync + 'static,
        cancelled: impl Fn() -> bool + Send + Sync + 'static,
        wait_cancel: impl Fn() -> QueryExportFuture<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            run_id,
            send: Arc::new(send),
            blocking_send: Arc::new(blocking_send),
            closed: Arc::new(closed),
            cancelled: Arc::new(cancelled),
            wait_cancel: Arc::new(wait_cancel),
            rows_sent: Arc::new(AtomicU64::new(0)),
        }
    }

    pub async fn send(&self, chunk: QueryExportChunk) -> Result<(), String> {
        let rows = chunk.row_count();
        (self.send)(chunk).await?;
        self.rows_sent.fetch_add(rows, Ordering::Relaxed);
        Ok(())
    }

    pub fn blocking_send(&self, chunk: QueryExportChunk) -> Result<(), String> {
        let rows = chunk.row_count();
        (self.blocking_send)(chunk)?;
        self.rows_sent.fetch_add(rows, Ordering::Relaxed);
        Ok(())
    }

    pub fn rows_sent(&self) -> u64 {
        self.rows_sent.load(Ordering::Relaxed)
    }

    pub fn is_closed(&self) -> bool {
        (self.closed)()
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn is_cancelled(&self) -> bool {
        (self.cancelled)()
    }

    pub async fn cancelled(&self) {
        (self.wait_cancel)().await;
    }
}
