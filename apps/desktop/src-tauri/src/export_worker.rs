use crate::workbench::TableExportSource;
use datastratum_core::{ExportFormat, Row, TableQuery};
use datastratum_export::{ExportColumn, ExportProgress, ExportWriter};
use datastratum_export_jobs::Run;
use datastratum_postgres::{TransactionStatus, table::TableError};
use std::{
    fs::File,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

enum Input {
    Page(Vec<Row>),
    Complete,
}

pub(crate) enum Failure {
    Stopped(String),
    ReadUnconfirmed(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Stopped(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::Stopped(message.into())
    }
}

impl Failure {
    pub(crate) fn record(self, run: &Run) -> Result<(), String> {
        match self {
            Self::Stopped(reason) => run.abort(reason),
            Self::ReadUnconfirmed(reason) => run.interrupt_unconfirmed_read(reason),
        }
    }

    fn unconfirmed(cause: Option<String>, context: Option<String>) -> Self {
        let mut reasons = vec![TableError::ExportStopUnconfirmed(None).to_string()];
        reasons.extend(cause);
        reasons.extend(context);
        Self::ReadUnconfirmed(reasons.join(". "))
    }
}

fn encode(
    run: Arc<Run>,
    file: File,
    format: ExportFormat,
    columns: Vec<ExportColumn>,
    mut input: mpsc::Receiver<Input>,
) -> Result<Option<ExportProgress>, String> {
    let mut writer = ExportWriter::new(file, format, columns).map_err(|e| e.to_string())?;
    let mut checkpoint = Instant::now();
    while let Some(input) = input.blocking_recv() {
        match input {
            Input::Page(rows) => {
                let progress = writer.write_page(&rows).map_err(|e| e.to_string())?;
                if checkpoint.elapsed() >= Duration::from_millis(250) {
                    run.progress(progress.rows, progress.bytes)?;
                    checkpoint = Instant::now();
                }
            }
            Input::Complete => return writer.finish().map(Some).map_err(|e| e.to_string()),
        }
    }
    Ok(None)
}

/// The watchdog also observes cancellation requested by another desktop process.
async fn stopped(run: &Run, source: &TableExportSource) -> String {
    let mut revision = Instant::now();
    loop {
        match run.stop_requested() {
            Ok(false) => {}
            Ok(true) => return "Cancellation requested.".into(),
            Err(e) => return e,
        }
        if revision.elapsed() >= Duration::from_secs(2) {
            if let Err(e) = source.check_revision().await {
                return e;
            }
            revision = Instant::now();
        }
        tokio::time::sleep(Duration::from_millis(125)).await;
    }
}

pub async fn write(
    run: &Arc<Run>,
    source: TableExportSource,
    format: ExportFormat,
    columns: Vec<ExportColumn>,
    query: TableQuery,
) -> Result<(), Failure> {
    let interrupted = stopped(run, &source);
    tokio::pin!(interrupted);
    let mut database = tokio::select! {
        biased;
        error=&mut interrupted=>return Err(error.into()),
        live=source.connect()=>live?,
    };
    let file = run.start_file(Uuid::new_v4())?;
    let (send, receive) = mpsc::channel(1);
    let owner = Arc::clone(run);
    let writer = tokio::task::spawn_blocking(move || encode(owner, file, format, columns, receive));
    let (discard, discard_pages) = watch::channel(false);
    let mut stop_reason = None;
    let stop = async {
        tokio::select! {
            biased;
            error = &mut interrupted => stop_reason = Some(error),
            () = send.closed() => (),
        }
        discard.send_replace(true);
    };
    let streamed = source
        .table
        .stream_export_until(
            &mut database.session,
            &query,
            |rows| {
                let send = &send;
                let mut discard_pages = discard_pages.clone();
                async move {
                    // A closed or blocked encoder must leave the database consumer
                    // free to drain through cancellation and acknowledge ROLLBACK.
                    tokio::select! {
                        biased;
                        _ = discard_pages.wait_for(|discard| *discard) => (),
                        _ = send.send(Input::Page(rows)) => (),
                    }
                    Ok(())
                }
            },
            stop,
        )
        .await;
    let idle = database.session.transaction_status() == TransactionStatus::Idle;
    drop(database);
    if streamed.is_ok() {
        let _ = send.send(Input::Complete).await;
    }
    drop(send);
    let written = writer
        .await
        .map_err(|_| "The export writer stopped unexpectedly.".to_owned())
        .and_then(|result| result);
    let rows = match streamed {
        Ok(rows) => rows,
        Err(TableError::ExportStopped) => {
            return Err(stop_reason
                .or_else(|| written.err())
                .unwrap_or_else(|| "The export writer stopped before completion.".into())
                .into());
        }
        Err(TableError::ExportStopUnconfirmed(cause)) => {
            return Err(Failure::unconfirmed(
                cause.map(|error| error.to_string()),
                stop_reason.or_else(|| written.err()),
            ));
        }
        Err(error) if !idle => {
            return Err(Failure::unconfirmed(Some(error.to_string()), written.err()));
        }
        Err(error) => return Err(error.to_string().into()),
    };
    let written = written?;
    let progress = written.ok_or("The file writer stopped before completion.")?;
    if rows != progress.rows {
        return Err("PostgreSQL and the export writer reported different row counts.".into());
    }
    let owner = Arc::clone(run);
    let prepared =
        tokio::task::spawn_blocking(move || owner.prepare(progress.rows, progress.bytes))
            .await
            .map_err(|_| "File verification stopped unexpectedly.")??;
    source.check_revision().await?;
    let owner = Arc::clone(run);
    tokio::task::spawn_blocking(move || owner.publish(prepared))
        .await
        .map_err(|_| "File publication stopped unexpectedly.")?
        .map_err(Failure::from)
}
