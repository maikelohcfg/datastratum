use crate::workbench::TableExportSource;
use datastratum_core::{ExportFormat, Row, TableQuery};
use datastratum_export::{ExportColumn, ExportProgress, ExportWriter};
use datastratum_export_jobs::Run;
use std::{
    fs::File,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use uuid::Uuid;

enum Input {
    Page(Vec<Row>),
    Complete,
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
) -> Result<(), String> {
    let interrupted = stopped(run, &source);
    tokio::pin!(interrupted);
    let mut database = tokio::select! {
        biased;
        error=&mut interrupted=>return Err(error),
        live=source.connect()=>live?,
    };
    let file = run.start_file(Uuid::new_v4())?;
    let (send, receive) = mpsc::channel(1);
    let owner = Arc::clone(run);
    let writer = tokio::task::spawn_blocking(move || encode(owner, file, format, columns, receive));
    let streamed = tokio::select! {
        biased;
        error=&mut interrupted=>Err(error),
        result=source.table.stream_export(&mut database.session,&query,|rows|{
            let send=&send;
            async move {send.send(Input::Page(rows)).await.map_err(|_|())}
        })=>result.map_err(|e|e.to_string()),
    };
    // An aborted read retires its dedicated native connection. Release it and
    // its SSH tunnel before waiting on disk or journal I/O.
    drop(database);
    if streamed.is_ok() {
        let _ = send.send(Input::Complete).await;
    }
    drop(send);
    let written = writer
        .await
        .map_err(|_| "The export writer stopped unexpectedly.")??;
    let rows = streamed?;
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
}
