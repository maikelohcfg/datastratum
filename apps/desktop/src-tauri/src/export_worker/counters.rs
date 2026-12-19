use super::*;
use datastratum_core::{ExportJob, ExportPhase, Value};
use datastratum_export_jobs::{Admission, Destination, Store};
use std::{fs, path::PathBuf};
use tempfile::{TempDir, tempdir};

struct Fixture {
    directory: TempDir,
    id: Uuid,
    store: Store,
    run: Arc<Run>,
    destination: PathBuf,
}

impl Fixture {
    fn new(format: ExportFormat) -> Self {
        Self::with_free_space(format, None)
    }

    fn with_free_space(
        format: ExportFormat,
        probe: Option<datastratum_export_jobs::FreeSpace>,
    ) -> Self {
        let directory = tempdir().unwrap();
        let mut store = Store::open(&directory.path().join("journal")).unwrap();
        if let Some(probe) = probe {
            store = store.with_free_space(probe);
        }
        let id = Uuid::new_v4();
        let destination = directory
            .path()
            .join(format!("orders.{}", format.extension()));
        fs::write(&destination, b"previous export").unwrap();
        let grant = Destination::capture(&destination, format).unwrap();
        let job = ExportJob {
            id: id.to_string(),
            format,
            phase: ExportPhase::Queued,
            connection_id: Uuid::new_v4().to_string(),
            connection_revision: 1,
            database: "fixture".into(),
            schema: "public".into(),
            table: "orders".into(),
            role: "reader".into(),
            source_tab_id: Uuid::new_v4().to_string(),
            session_id: None,
            scope: "All rows".into(),
            destination: grant.path().to_str().unwrap().into(),
            rows: "0".into(),
            bytes: None,
            started_at_ms: datastratum_export_jobs::now_ms(),
            elapsed_ms: 0,
            message: None,
            statement_completed: false,
            transaction: None,
        };
        let Admission::New(run) = store.admit(id, &[1; 32], job, grant).unwrap() else {
            panic!("new writer")
        };
        Self {
            directory,
            id,
            store,
            run: Arc::new(run),
            destination,
        }
    }

    fn partial(&self) -> PathBuf {
        self.directory
            .path()
            .join(format!(".datastratum-{}.partial", self.id))
    }

    fn assert_receipt(&self, phase: ExportPhase, rows: u64, bytes: usize) {
        let receipt = Store::open(&self.directory.path().join("journal"))
            .unwrap()
            .get(self.id)
            .unwrap()
            .unwrap();
        assert_eq!(receipt.phase, phase);
        assert_eq!(receipt.rows, rows.to_string());
        assert_eq!(receipt.bytes, Some(bytes.to_string()));
        assert_eq!(fs::read(&self.destination).unwrap(), b"previous export");
        assert!(!self.partial().exists());
    }
}

fn column() -> Vec<ExportColumn> {
    vec![ExportColumn {
        name: "id".into(),
        type_oid: 20,
        type_modifier: -1,
        nullable: false,
    }]
}

fn page(ids: &[i64]) -> Input {
    Input::Page(
        ids.iter()
            .map(|id| vec![Value::Int64(id.to_string())])
            .collect(),
    )
}

#[test]
fn cancellation_before_the_first_checkpoint_keeps_only_flushed_rows_and_bytes() {
    for (format, expected_rows) in [
        (ExportFormat::Csv, 2),
        (ExportFormat::Json, 2),
        (ExportFormat::Parquet, 0),
    ] {
        let fixture = Fixture::new(format);
        let file = fixture.run.start_file(Uuid::new_v4()).unwrap();
        let (send, receive) = mpsc::channel(1);
        assert!(send.try_send(page(&[10, 20])).is_ok());
        drop(send);
        fixture.store.cancel(fixture.id).unwrap();
        assert!(
            encode(fixture.run.clone(), file, format, column(), receive)
                .unwrap()
                .is_none()
        );
        let partial = fs::read(fixture.partial()).unwrap();
        if format == ExportFormat::Csv {
            assert_eq!(partial, b"id\r\n10\r\n20\r\n");
        }
        assert!(!partial.is_empty());
        assert_eq!(fixture.store.get(fixture.id).unwrap().unwrap().bytes, None);
        // A checkpoint which loses to the stop request cannot advance the job.
        assert!(
            fixture
                .run
                .progress(expected_rows, partial.len() as u64)
                .is_err()
        );
        Failure::Stopped("Cancellation requested.".into())
            .record(&fixture.run)
            .unwrap();
        fixture.assert_receipt(ExportPhase::Cancelled, expected_rows, partial.len());
    }
}

#[tokio::test]
async fn stalled_encoder_reports_once_and_interruption_retains_the_later_page() {
    let fixture = Fixture::new(ExportFormat::Csv);
    let file = fixture.run.start_file(Uuid::new_v4()).unwrap();
    let (send, receive) = mpsc::channel(1);
    let owner = Arc::clone(&fixture.run);
    let encoder = tokio::task::spawn_blocking(move || {
        encode(owner, file, ExportFormat::Csv, column(), receive)
    });
    let owner = Arc::clone(&fixture.run);
    let reporter =
        tokio::spawn(async move { report_progress(&owner, Duration::from_millis(5)).await });
    assert!(send.send(page(&[10, 20])).await.is_ok());
    let live = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = fixture.store.get(fixture.id).unwrap().unwrap();
            if snapshot.rows == "2" {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(live.bytes, Some(b"id\r\n10\r\n20\r\n".len().to_string()));
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        live.elapsed_ms,
        fixture.store.get(fixture.id).unwrap().unwrap().elapsed_ms
    );

    fixture.store.cancel(fixture.id).unwrap();
    assert!(send.send(page(&[30])).await.is_ok());
    drop(send);
    assert!(encoder.await.unwrap().unwrap().is_none());
    tokio::time::timeout(Duration::from_secs(5), reporter)
        .await
        .unwrap()
        .unwrap();
    let partial = fs::read(fixture.partial()).unwrap();
    assert_eq!(partial, b"id\r\n10\r\n20\r\n30\r\n");
    Failure::ReadUnconfirmed(
        "PostgreSQL did not confirm that the dedicated export read stopped.".into(),
    )
    .record(&fixture.run)
    .unwrap();
    fixture.assert_receipt(ExportPhase::Interrupted, 3, partial.len());
}

/// A table export keeps the destination volume's reserve free: once enough
/// bytes are written and the volume is below it, the progress reporter ends
/// the export with that reason, the way Cancel ends it, and no file is left.
#[tokio::test]
async fn a_full_destination_volume_stops_the_table_export() {
    use datastratum_export_jobs::{RESERVE, SPACE_CHECK};
    use std::sync::atomic::{AtomicU64, Ordering};
    let free = Arc::new(AtomicU64::new(RESERVE * 4));
    let probe = Arc::clone(&free);
    let fixture = Fixture::with_free_space(
        ExportFormat::Csv,
        Some(Arc::new(move |_: &std::path::Path| {
            Some(probe.load(Ordering::Acquire))
        })),
    );
    let _file = fixture.run.start_file(Uuid::new_v4()).unwrap();
    let owner = Arc::clone(&fixture.run);
    let reporter =
        tokio::spawn(async move { report_progress(&owner, Duration::from_millis(5)).await });
    // Written bytes below one check interval are not checked.
    free.store(RESERVE - 1, Ordering::Release);
    fixture.run.record_written(1, SPACE_CHECK - 1);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!reporter.is_finished());
    fixture.run.record_written(2, SPACE_CHECK);
    let reason = tokio::time::timeout(Duration::from_secs(5), reporter)
        .await
        .unwrap()
        .unwrap();
    assert!(reason.contains("has 1023 MiB free"), "{reason}");
    assert!(reason.contains("keeps 1024 MiB free"), "{reason}");
    Failure::Stopped(reason).record(&fixture.run).unwrap();
    let receipt = fixture.store.get(fixture.id).unwrap().unwrap();
    assert_eq!(receipt.phase, ExportPhase::Failed);
    assert_eq!(fs::read(&fixture.destination).unwrap(), b"previous export");
    assert!(!fixture.partial().exists());
}
