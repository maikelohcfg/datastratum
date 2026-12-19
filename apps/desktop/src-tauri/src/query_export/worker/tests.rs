use super::{Capture, OUTPUT_CLOSED, write};
use crate::query_export::{QueryOrigin, RunCapture, UNCONFIRMED_OUTCOME, record_failure};
use datastratum_core::{Column, ExportFormat, ExportJob, ExportPhase, QueryExportChunk, Value};
use datastratum_export_jobs::{Admission, Destination, Store, now_ms};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;

fn fixture(
    directory: &std::path::Path,
    format: ExportFormat,
) -> (
    Store,
    Uuid,
    Arc<datastratum_export_jobs::Run>,
    std::path::PathBuf,
    QueryOrigin,
) {
    let store = Store::open(directory).unwrap();
    let id = Uuid::new_v4();
    let origin = QueryOrigin {
        connection_id: Uuid::new_v4().to_string(),
        connection_revision: 1,
        database: "fixture".into(),
        role: "reader".into(),
        editor_id: Uuid::new_v4().to_string(),
    };
    let path = directory.join(match format {
        ExportFormat::Json => "result.json",
        _ => "result.csv",
    });
    let destination = Destination::capture(&path, format).unwrap();
    let path = destination.path().to_path_buf();
    let Admission::New(run) = store
        .admit(
            id,
            &[0; 32],
            ExportJob {
                id: id.to_string(),
                format,
                phase: ExportPhase::Queued,
                connection_id: origin.connection_id.clone(),
                connection_revision: 1,
                database: origin.database.clone(),
                schema: String::new(),
                table: "Query result".into(),
                role: origin.role.clone(),
                source_tab_id: origin.editor_id.clone(),
                session_id: None,
                scope: "Run and export".into(),
                destination: path.display().to_string(),
                rows: "0".into(),
                bytes: None,
                started_at_ms: now_ms(),
                elapsed_ms: 0,
                message: None,
                statement_completed: false,
            },
            destination,
        )
        .unwrap()
    else {
        panic!("new fixture job")
    };
    (store, id, Arc::new(run), path, origin)
}

#[tokio::test]
async fn native_file_failure_waits_for_acknowledgement_and_keeps_its_diagnostic() {
    let directory = tempfile::tempdir().unwrap();
    let (store, id, run, path, origin) = fixture(directory.path(), ExportFormat::Json);
    let acknowledged = Arc::new(AtomicBool::new(false));
    let settled = acknowledged.clone();
    let capture = Capture::Run(RunCapture {
        origin,
        review_sql: "fixture DML RETURNING".into(),
        guard: Arc::new(|| Box::pin(async { Ok(()) })),
        execute: Box::new(move |sink| {
            Box::pin(async move {
                let column = Column {
                    name: "duplicate".into(),
                    native_type: "text".into(),
                };
                sink.send(QueryExportChunk::Columns(vec![column.clone(), column]))
                    .await?;
                while !sink.is_closed() {
                    tokio::task::yield_now().await;
                }
                assert!(!sink.is_cancelled());
                settled.store(true, Ordering::Release);
                assert_eq!(
                    sink.send(QueryExportChunk::Rows(vec![vec![Value::Null, Value::Null]]))
                        .await
                        .unwrap_err(),
                    OUTPUT_CLOSED
                );
                Err(OUTPUT_CLOSED.into())
            })
        }),
    });
    let failure = tokio::time::timeout(
        Duration::from_secs(5),
        write(&run, capture, None, ExportFormat::Json, id),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(acknowledged.load(Ordering::Acquire));
    assert!(failure.contains("unique column headings"));
    record_failure(&run, failure).unwrap();
    let job = store.get(id).unwrap().unwrap();
    assert_eq!(job.phase, ExportPhase::Failed);
    let message = job.message.unwrap();
    assert!(
        message.contains("database acknowledged the statement"),
        "{message}"
    );
    assert!(message.contains("unique column headings"), "{message}");
    assert!(!path.exists());
}

#[tokio::test]
async fn cancellation_after_the_statement_completed_records_that_it_completed() {
    let directory = tempfile::tempdir().unwrap();
    let (store, id, run, path, origin) = fixture(directory.path(), ExportFormat::Csv);
    let jobs = store.clone();
    let capture = Capture::Run(RunCapture {
        origin,
        review_sql: "fixture DML RETURNING".into(),
        guard: Arc::new(|| Box::pin(async { Ok(()) })),
        execute: Box::new(move |sink| {
            Box::pin(async move {
                let column = Column {
                    name: "value".into(),
                    native_type: "text".into(),
                };
                sink.send(QueryExportChunk::Columns(vec![column])).await?;
                sink.send(QueryExportChunk::Rows(vec![vec![Value::Text("a".into())]]))
                    .await?;
                // The database commits; the operator cancels before the file is published.
                jobs.cancel(id)?;
                sink.cancelled().await;
                Ok(())
            })
        }),
    });
    let failure = tokio::time::timeout(
        Duration::from_secs(5),
        write(&run, capture, None, ExportFormat::Csv, id),
    )
    .await
    .unwrap()
    .unwrap_err();
    record_failure(&run, failure).unwrap();
    let job = store.get(id).unwrap().unwrap();
    assert_eq!(job.phase, ExportPhase::Cancelled);
    assert!(job.statement_completed);
    let message = job.message.unwrap();
    assert!(
        message.contains("database acknowledged the statement"),
        "{message}"
    );
    assert!(message.contains("not undone"), "{message}");
    assert!(message.contains("No output was published"), "{message}");
    assert!(!path.exists());
}

#[tokio::test]
async fn file_cleanup_does_not_claim_database_cancellation_was_confirmed() {
    let directory = tempfile::tempdir().unwrap();
    let (store, id, run, path, origin) = fixture(directory.path(), ExportFormat::Csv);
    let jobs = store.clone();
    let capture = Capture::Run(RunCapture {
        origin,
        review_sql: "fixture running statement".into(),
        guard: Arc::new(|| Box::pin(async { Ok(()) })),
        execute: Box::new(move |sink| {
            Box::pin(async move {
                let column = Column {
                    name: "value".into(),
                    native_type: "text".into(),
                };
                sink.send(QueryExportChunk::Columns(vec![column])).await?;
                jobs.cancel(id)?;
                sink.cancelled().await;
                Err(format!(
                    "{UNCONFIRMED_OUTCOME}The server acknowledgement was lost."
                ))
            })
        }),
    });
    let failure = tokio::time::timeout(
        Duration::from_secs(5),
        write(&run, capture, None, ExportFormat::Csv, id),
    )
    .await
    .unwrap()
    .unwrap_err();
    record_failure(&run, failure).unwrap();
    let job = store.get(id).unwrap().unwrap();
    assert_eq!(job.phase, ExportPhase::Interrupted);
    assert!(
        job.message
            .unwrap()
            .contains("server acknowledgement was lost")
    );
    assert!(!path.exists());
}

#[test]
fn only_rows_that_stopped_arriving_count_as_stalled() {
    use super::stalled;
    use std::time::Duration;
    let limit = Duration::from_secs(300);
    // Before the first row the server may still be computing: never stalled.
    assert!(!stalled(None, Duration::from_secs(3600), limit));
    assert!(!stalled(Some((0, 512)), Duration::from_secs(3600), limit));
    assert!(!stalled(Some((10, 512)), Duration::from_secs(299), limit));
    // A row can be counted up to the page wait after it arrived.
    assert!(!stalled(Some((10, 512)), limit, limit));
    assert!(stalled(
        Some((10, 512)),
        limit + datastratum_core::EXPORT_PAGE_WAIT,
        limit
    ));
}
