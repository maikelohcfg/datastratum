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
    transaction: Arc<Transaction>,
}

/// The transaction state an engine reports as it sends each statement, held until
/// the first result set's columns are sent: that result set is the one exported.
#[derive(Default)]
struct Transaction {
    state: std::sync::Mutex<Option<crate::ExportTransaction>>,
    columns_sent: std::sync::atomic::AtomicBool,
    report: std::sync::OnceLock<TransactionReport>,
}

type TransactionReport = Arc<dyn Fn(crate::ExportTransaction) + Send + Sync>;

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
            transaction: Arc::default(),
        }
    }

    /// Receive each transaction state the engine reports; see [`Self::dispatching`].
    pub fn on_transaction(
        self,
        report: impl Fn(crate::ExportTransaction) + Send + Sync + 'static,
    ) -> Self {
        let _ = self.transaction.report.set(Arc::new(report));
        self
    }

    /// The editor session's transaction state as the engine sends a statement of
    /// the run, read from the session itself just before the statement is sent.
    /// The last report before the first result set's columns stands; later ones
    /// are ignored, since that result set is the one exported.
    pub fn dispatching(&self, state: crate::ExportTransaction) {
        if self.transaction.columns_sent.load(Ordering::Acquire) {
            return;
        }
        self.set_transaction(state);
    }

    /// The session's state once the exported statement or batch has ended, for a
    /// statement that can open a transaction and leave it open (a MySQL `CALL`, a SQL
    /// Server batch). `open` after it overrides the state read before (`idle`,
    /// `unknown` or none). `unknown` after it (no reading) turns `idle`, or no state
    /// read before, into `unknown`. `idle` after it replaces only `unknown` or no
    /// state read before. `open` is never replaced, and an `unknown` before stays
    /// `unknown` when nothing more is known after.
    pub fn after_statement(&self, after: crate::ExportTransaction) {
        use crate::ExportTransaction::{Idle, Open, Unknown};
        let next = {
            let mut state = self
                .transaction
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let next = match (*state, after) {
                (Some(Open), _) => None,
                (_, Open) => Some(Open),
                (Some(Idle), Unknown) | (None, Unknown) => Some(Unknown),
                (None | Some(Unknown), Idle) => Some(Idle),
                _ => None,
            };
            if next.is_some() {
                *state = next;
            }
            next
        };
        if let (Some(state), Some(report)) = (next, self.transaction.report.get()) {
            report(state);
        }
    }

    fn set_transaction(&self, state: crate::ExportTransaction) {
        *self
            .transaction
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(state);
        if let Some(report) = self.transaction.report.get() {
            report(state);
        }
    }

    fn columns(&self, chunk: &QueryExportChunk) {
        if matches!(chunk, QueryExportChunk::Columns(_)) {
            self.transaction.columns_sent.store(true, Ordering::Release);
        }
    }

    pub async fn send(&self, chunk: QueryExportChunk) -> Result<(), String> {
        self.columns(&chunk);
        let rows = chunk.row_count();
        (self.send)(chunk).await?;
        self.rows_sent.fetch_add(rows, Ordering::Relaxed);
        Ok(())
    }

    pub fn blocking_send(&self, chunk: QueryExportChunk) -> Result<(), String> {
        self.columns(&chunk);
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

#[cfg(test)]
mod transaction_tests {
    use super::*;
    use crate::ExportTransaction;
    use std::sync::Mutex;

    /// The state that stands is the last one reported before the first result
    /// set's columns: a BEGIN earlier in the same run counts, a later statement
    /// does not.
    #[test]
    fn the_state_before_the_first_result_set_stands() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let sink = QueryExportSink::new(
            "run".into(),
            |_| Box::pin(async { Ok(()) }),
            |_| Ok(()),
            || false,
            || false,
            || Box::pin(std::future::pending()),
        )
        .on_transaction(move |state| recorded.lock().unwrap().push(state));
        // BEGIN; INSERT … RETURNING; COMMIT
        sink.dispatching(ExportTransaction::Idle);
        sink.dispatching(ExportTransaction::Open);
        sink.blocking_send(QueryExportChunk::Columns(Vec::new()))
            .unwrap();
        sink.dispatching(ExportTransaction::Open);
        sink.after_statement(ExportTransaction::Idle);
        assert_eq!(
            *seen.lock().unwrap(),
            [ExportTransaction::Idle, ExportTransaction::Open]
        );
    }

    /// The state read after the statement, from each state read before it.
    #[test]
    fn the_state_after_the_statement_only_moves_towards_open() {
        use ExportTransaction::{Idle, Open, Unknown};
        let recorded = |before: Option<ExportTransaction>, after| {
            let seen = Arc::new(Mutex::new(None));
            let last = Arc::clone(&seen);
            let sink = QueryExportSink::new(
                "run".into(),
                |_| Box::pin(async { Ok(()) }),
                |_| Ok(()),
                || false,
                || false,
                || Box::pin(std::future::pending()),
            )
            .on_transaction(move |state| *last.lock().unwrap() = Some(state));
            if let Some(before) = before {
                sink.dispatching(before);
            }
            sink.blocking_send(QueryExportChunk::Columns(Vec::new()))
                .unwrap();
            sink.after_statement(after);
            *seen.lock().unwrap()
        };
        // Idle before, then a transaction the statement left open (a MySQL CALL).
        assert_eq!(recorded(Some(Idle), Open), Some(Open));
        // Idle before, then no reading after it.
        assert_eq!(recorded(Some(Idle), Unknown), Some(Unknown));
        assert_eq!(recorded(Some(Idle), Idle), Some(Idle));
        assert_eq!(recorded(Some(Unknown), Idle), Some(Idle));
        assert_eq!(recorded(Some(Unknown), Unknown), Some(Unknown));
        assert_eq!(recorded(Some(Unknown), Open), Some(Open));
        for after in [Idle, Unknown, Open] {
            assert_eq!(recorded(Some(Open), after), Some(Open));
        }
        assert_eq!(recorded(None, Idle), Some(Idle));
    }
}
