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

type Fixture = (
    Store,
    Uuid,
    Arc<datastratum_export_jobs::Run>,
    std::path::PathBuf,
    QueryOrigin,
);

fn fixture(directory: &std::path::Path, format: ExportFormat) -> Fixture {
    fixture_in(Store::open(directory).unwrap(), directory, format)
}

fn fixture_in(store: Store, directory: &std::path::Path, format: ExportFormat) -> Fixture {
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
                transaction: None,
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
fn the_idle_notice_starts_at_its_threshold_and_names_the_time() {
    use super::{IDLE_NOTICE, idle_notice, span};
    assert_eq!(IDLE_NOTICE, Duration::from_secs(30));
    assert_eq!(idle_notice(Duration::from_secs(29), IDLE_NOTICE), None);
    let notice = idle_notice(Duration::from_secs(30), IDLE_NOTICE).unwrap();
    assert!(notice.starts_with("No rows written for 30 s."), "{notice}");
    assert!(notice.contains("may still be working"), "{notice}");
    assert_eq!(span(Duration::from_secs(65)), "1 min 05 s");
    assert_eq!(span(Duration::from_secs(3_720)), "1 h 02 min");
}

/// Rows far apart, or none for a long time, never stop an export: its progress
/// says how long none were written and the operator decides.
#[tokio::test]
async fn a_long_silence_is_reported_and_does_not_stop_the_export() {
    let directory = tempfile::tempdir().unwrap();
    let (store, id, run, _path, _origin) = fixture(directory.path(), ExportFormat::Csv);
    let _file = run.start_file(Uuid::new_v4()).unwrap();
    run.record_written(1, 10);
    let (signal, mut cancelled) = tokio::sync::watch::channel(false);
    let after = Duration::from_millis(300);
    let (finish, finished) = tokio::sync::oneshot::channel();
    // The monitor times the silence from its first check, which follows this.
    let silent_since = std::time::Instant::now();
    let monitor = tokio::spawn(super::monitor_within(
        Arc::clone(&run),
        signal,
        after,
        finished,
    ));
    let message = || store.get(id).unwrap().unwrap().message;
    let mut first = None;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Some(notice) = message() {
            first = Some(notice);
            break;
        }
    }
    let first = first.expect("an idle notice");
    assert!(first.starts_with("No rows written for "), "{first}");
    assert!(first.contains("may still be working"), "{first}");
    // The silence goes on well past the notice: nothing stops the export, and the
    // notice's figure grows with the silence. The figure is checked against bounds,
    // not an exact second: a loaded machine runs the checks late. It must reach 2 s,
    // grow past the first notice's, and never exceed the time this test measured
    // since before the monitor started.
    let silence = tokio::time::timeout(Duration::from_millis(2_500), cancelled.changed()).await;
    assert!(silence.is_err(), "the export was stopped: {silence:?}");
    let seconds = |notice: &str| -> u64 {
        notice
            .strip_prefix("No rows written for ")
            .and_then(|rest| rest.split(" s.").next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("a notice in seconds: {notice}"))
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let later = loop {
        let notice = message().expect("the notice stays while nothing is written");
        if seconds(&notice) >= 2 {
            break notice;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the notice stayed at {notice}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(
        seconds(&later) <= silent_since.elapsed().as_secs(),
        "{later} after {:?}",
        silent_since.elapsed()
    );
    assert!(seconds(&later) > seconds(&first), "{first} then {later}");
    assert!(!*cancelled.borrow(), "the export was stopped");
    assert!(!monitor.is_finished());
    let job = store.get(id).unwrap().unwrap();
    assert_eq!(job.phase, ExportPhase::Streaming);
    assert_eq!(job.rows, "1");
    // The next written row clears the notice.
    run.record_written(2, 20);
    let mut cleared = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let job = store.get(id).unwrap().unwrap();
        if job.rows == "2" && job.message.is_none() {
            cleared = true;
            break;
        }
    }
    assert!(cleared, "{:?}", store.get(id).unwrap().unwrap().message);
    // Silent again, then the writer finishes: the monitor ends and clears its
    // notice while the job still streams, before the file is sealed.
    let mut again = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if message().is_some() {
            again = true;
            break;
        }
    }
    assert!(again, "a second idle notice");
    finish.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), monitor)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        None
    );
    let job = store.get(id).unwrap().unwrap();
    assert_eq!(job.phase, ExportPhase::Streaming);
    assert_eq!(job.message, None);
    assert!(!*cancelled.borrow());
}

/// An export keeps the destination volume's reserve free: it does not start on
/// a volume below it, and one that falls below it while rows are written stops
/// as Cancel stops it, with a message naming both figures and no file left.
#[tokio::test]
async fn an_export_stops_before_the_destination_volume_is_full() {
    use datastratum_export_jobs::{RESERVE, SPACE_CHECK};
    use std::sync::atomic::AtomicU64;
    const MIB: u64 = 1024 * 1024;
    let free = Arc::new(AtomicU64::new(100 * MIB));
    let probe = {
        let free = Arc::clone(&free);
        Arc::new(move |_: &std::path::Path| Some(free.load(Ordering::Acquire)))
    };
    let directory = tempfile::tempdir().unwrap();
    let open = || {
        Store::open(directory.path())
            .unwrap()
            .with_free_space(probe.clone())
    };

    // Below the reserve at the start: no temporary file is created.
    let (store, id, run, path, _) = fixture_in(open(), directory.path(), ExportFormat::Csv);
    let refused = run.start_file(Uuid::new_v4()).unwrap_err();
    assert!(refused.contains("has 100 MiB free"), "{refused}");
    assert!(refused.contains("keeps 1024 MiB free"), "{refused}");
    record_failure(&run, refused).unwrap();
    assert_eq!(store.get(id).unwrap().unwrap().phase, ExportPhase::Failed);
    assert!(!path.exists());
    assert_eq!(
        std::fs::read_dir(directory.path())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".partial")
            })
            .count(),
        0
    );

    // Enough at the start; the volume fills while the rows are written.
    free.store(RESERVE + 10 * 1024 * MIB, Ordering::Release);
    let (store, id, run, path, origin) = fixture_in(open(), directory.path(), ExportFormat::Csv);
    let sent = Arc::new(AtomicU64::new(0));
    let filling = Arc::clone(&free);
    let counted = Arc::clone(&sent);
    let capture = Capture::Run(RunCapture {
        origin,
        review_sql: "fixture large result".into(),
        guard: Arc::new(|| Box::pin(async { Ok(()) })),
        execute: Box::new(move |sink| {
            Box::pin(async move {
                let column = Column {
                    name: "value".into(),
                    native_type: "text".into(),
                };
                sink.send(QueryExportChunk::Columns(vec![column])).await?;
                let row = vec![Value::Text("x".repeat(MIB as usize))];
                while !sink.is_cancelled() {
                    let bytes = counted.fetch_add(MIB, Ordering::AcqRel) + MIB;
                    if bytes == SPACE_CHECK / 2 {
                        filling.store(RESERVE - 300 * MIB, Ordering::Release);
                    }
                    assert!(bytes < 8 * SPACE_CHECK, "the export was not stopped");
                    sink.send(QueryExportChunk::Rows(vec![row.clone()])).await?;
                }
                // The engine ends a cancelled statement with its own error.
                Err("Cancellation requested.".into())
            })
        }),
    });
    let failure = tokio::time::timeout(
        Duration::from_secs(30),
        write(&run, capture, None, ExportFormat::Csv, id),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(failure.contains("has 724 MiB free"), "{failure}");
    assert!(failure.contains("keeps 1024 MiB free"), "{failure}");
    // The check runs once SPACE_CHECK bytes are written, at the monitor's
    // next 125 ms tick.
    let sent = sent.load(Ordering::Acquire);
    assert!((SPACE_CHECK..4 * SPACE_CHECK).contains(&sent), "{sent}");
    record_failure(&run, failure).unwrap();
    let job = store.get(id).unwrap().unwrap();
    assert_eq!(job.phase, ExportPhase::Failed);
    assert!(job.message.unwrap().contains("No file was published"));
    assert!(!path.exists());
    assert_eq!(
        std::fs::read_dir(directory.path())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".partial")
            })
            .count(),
        0
    );
}

/// The statement completes in the same moment the volume falls below the
/// reserve: the job fails for lack of space and still says the database
/// acknowledged the statement, so it is not run again by mistake.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_volume_after_the_statement_completed_records_that_it_completed() {
    use datastratum_export_jobs::{RESERVE, SPACE_CHECK};
    use std::sync::atomic::AtomicU64;
    const MIB: u64 = 1024 * 1024;
    let free = Arc::new(AtomicU64::new(RESERVE + 10 * 1024 * MIB));
    let probe = {
        let free = Arc::clone(&free);
        Arc::new(move |_: &std::path::Path| Some(free.load(Ordering::Acquire)))
    };
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path())
        .unwrap()
        .with_free_space(probe);
    let (store, id, run, path, origin) = fixture_in(store, directory.path(), ExportFormat::Csv);
    let filling = Arc::clone(&free);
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
                let row = vec![Value::Text("x".repeat(MIB as usize))];
                for _ in 0..(SPACE_CHECK / MIB + 1) {
                    sink.send(QueryExportChunk::Rows(vec![row.clone()])).await?;
                }
                filling.store(RESERVE - 300 * MIB, Ordering::Release);
                // The monitor finds the volume full; the database had already
                // committed and answers as finished.
                sink.cancelled().await;
                Ok(())
            })
        }),
    });
    let failure = tokio::time::timeout(
        Duration::from_secs(30),
        write(&run, capture, None, ExportFormat::Csv, id),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(failure.contains("keeps 1024 MiB free"), "{failure}");
    record_failure(&run, failure).unwrap();
    let job = store.get(id).unwrap().unwrap();
    assert_eq!(job.phase, ExportPhase::Failed);
    assert!(job.statement_completed);
    let message = job.message.unwrap();
    assert!(
        message.contains("database acknowledged the statement"),
        "{message}"
    );
    assert!(!path.exists());
}
