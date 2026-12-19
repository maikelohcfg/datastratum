use super::{Capture, OUTPUT_CLOSED, ResultCapture};
use datastratum_core::{
    EditorPage, ExportFormat, QueryExportChunk, QueryExportSink, QueryResultPage,
};
use datastratum_export::{ExportProgress, ExportWriter};
use datastratum_export_jobs::Run;
use std::{fs::File, sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

#[cfg(test)]
mod tests;

fn encode(
    run: &Run,
    file: File,
    format: ExportFormat,
    mut chunks: mpsc::Receiver<QueryExportChunk>,
) -> Result<ExportProgress, String> {
    let Some(QueryExportChunk::Columns(columns)) = chunks.blocking_recv() else {
        return Err("The statement returned no tabular result set.".into());
    };
    let mut writer =
        ExportWriter::from_query(file, format, &columns).map_err(|error| error.to_string())?;
    let initial = writer.progress();
    run.record_written(initial.rows, initial.bytes);
    while let Some(chunk) = chunks.blocking_recv() {
        let QueryExportChunk::Rows(rows) = chunk else {
            return Err("The export received more than one result schema.".into());
        };
        let written = writer
            .write_page(&rows)
            .map_err(|error| error.to_string())?;
        run.record_written(written.rows, written.bytes);
    }
    let written = writer.finish().map_err(|error| error.to_string())?;
    run.record_written(written.rows, written.bytes);
    Ok(written)
}

fn sink(
    id: Uuid,
    sender: mpsc::Sender<QueryExportChunk>,
    cancelled: watch::Receiver<bool>,
) -> QueryExportSink {
    let asynchronous = sender.clone();
    let synchronous = sender.clone();
    let waiting = cancelled.clone();
    QueryExportSink::new(
        id.to_string(),
        move |chunk| {
            let sender = asynchronous.clone();
            Box::pin(async move { sender.send(chunk).await.map_err(|_| OUTPUT_CLOSED.into()) })
        },
        move |chunk| {
            synchronous
                .blocking_send(chunk)
                .map_err(|_| OUTPUT_CLOSED.into())
        },
        move || sender.is_closed(),
        move || *cancelled.borrow(),
        move || {
            let mut waiting = waiting.clone();
            Box::pin(async move {
                if waiting.wait_for(|cancelled| *cancelled).await.is_err() {
                    std::future::pending::<()>().await;
                }
            })
        },
    )
}

/// An export has no total deadline. Once rows have started to arrive, it stops
/// when none arrive for this long: the statement is cancelled and the job
/// fails with a message that says so. Before the first row the server may
/// still be computing the result, so only the operator's Cancel applies
/// (except on SQL Server, whose driver closes a connection that sends nothing
/// for 5 minutes).
pub(crate) const STALL_AFTER: Duration = Duration::from_secs(300);

/// Whether rows that started to arrive have stopped for longer than `limit`.
/// Every engine sends a partly filled page once its first row has waited
/// [`datastratum_core::EXPORT_PAGE_WAIT`], at the next row, so a row can reach
/// the written count up to that long after the previous count changed. The
/// extra wait keeps "no rows arrived for `limit`" true when it is reported.
fn stalled(current: Option<(u64, u64)>, unchanged_for: Duration, limit: Duration) -> bool {
    current.is_some_and(|(rows, _)| rows > 0)
        && unchanged_for >= limit + datastratum_core::EXPORT_PAGE_WAIT
}

async fn monitor(run: Arc<Run>, cancelled: watch::Sender<bool>) -> Result<(), String> {
    monitor_within(run, cancelled, STALL_AFTER).await
}

async fn monitor_within(
    run: Arc<Run>,
    cancelled: watch::Sender<bool>,
    stall_after: Duration,
) -> Result<(), String> {
    let mut previous = None;
    let mut changed = std::time::Instant::now();
    loop {
        let owner = Arc::clone(&run);
        let outcome = tokio::task::spawn_blocking(move || {
            if owner.stop_requested()? {
                return Ok::<_, String>(None);
            }
            let current = owner.last_written();
            if current != previous
                && let Some((rows, bytes)) = current
                && let Err(error) = owner.progress(rows, bytes)
            {
                if owner.stop_requested()? {
                    return Ok(None);
                }
                return Err(error);
            }
            Ok(Some(current))
        })
        .await
        .map_err(|_| "The export progress check stopped.")??;
        match outcome {
            Some(current) => {
                if current != previous {
                    changed = std::time::Instant::now();
                } else if stalled(current, changed.elapsed(), stall_after) {
                    cancelled.send_replace(true);
                    return Err(format!(
                        "No rows reached DataStratum for {} minutes, so the export stopped and asked the database to cancel the statement. A database can hold back a few kilobytes of rows before it sends them.",
                        stall_after.as_secs() / 60
                    ));
                }
                previous = current;
            }
            None => {
                cancelled.send_replace(true);
                return Ok(());
            }
        }
        tokio::time::sleep(Duration::from_millis(125)).await;
    }
}

async fn retained(
    set: ResultCapture,
    page: Option<EditorPage>,
    sink: QueryExportSink,
) -> Result<u64, String> {
    sink.send(QueryExportChunk::Columns(set.columns.clone()))
        .await?;
    if let Some(page) = page {
        if page.columns != set.columns {
            return Err("The stored result columns changed.".into());
        }
        let rows = page.page.rows.len() as u64;
        sink.send(QueryExportChunk::Rows(page.page.rows)).await?;
        return Ok(rows);
    }
    let mut rows = 0u64;
    let mut index = 0;
    while rows < set.rows {
        if sink.is_cancelled() {
            return Err("Cancellation requested.".into());
        }
        let page = (set.read)(QueryResultPage {
            index,
            size: Some(1000),
        })
        .await?;
        if page.columns != set.columns
            || page.first_row.parse::<u64>().ok() != Some(rows + 1)
            || page.page.rows.is_empty()
        {
            return Err("The stored result pages changed during export.".into());
        }
        rows += page.page.rows.len() as u64;
        index += 1;
        if rows > set.rows
            || page
                .page_count
                .is_some_and(|count| (index == count) != (rows == set.rows))
        {
            return Err("The stored pages did not contain the whole result.".into());
        }
        sink.send(QueryExportChunk::Rows(page.page.rows)).await?;
    }
    Ok(rows)
}

pub(super) async fn write(
    run: &Arc<Run>,
    capture: Capture,
    page: Option<EditorPage>,
    format: ExportFormat,
    id: Uuid,
) -> Result<(), String> {
    let guard = Arc::clone(capture.guard());
    guard().await?;
    let editor = Uuid::parse_str(&capture.origin().editor_id)
        .map_err(|_| "The owning editor reference is unavailable.")?;
    let owner = Arc::clone(run);
    let file = tokio::task::spawn_blocking(move || {
        if owner.stop_requested()? {
            return Err("Cancellation requested.".into());
        }
        owner.start_file(editor)
    })
    .await
    .map_err(|_| "The private export file could not be opened.")??;
    let (send, chunks) = mpsc::channel(1);
    let owner = Arc::clone(run);
    let encoder = tokio::task::spawn_blocking(move || encode(&owner, file, format, chunks));
    let (signal, cancelled) = watch::channel(false);
    let check = tokio::spawn(monitor(Arc::clone(run), signal));
    let sink = sink(id, send, cancelled);
    let dispatch = matches!(&capture, Capture::Run(_));
    // Wait for the original database command even if the file writer fails or
    // cancellation is requested. Only the owning engine settles its receipt.
    let outcome = match capture {
        Capture::Result(set) => retained(set, page, sink).await.map(Some),
        Capture::Run(command) => (command.execute)(sink).await.map(|()| None),
    };
    let written = encoder
        .await
        .map_err(|_| "The file writer stopped unexpectedly.".to_owned())
        .and_then(|written| written);
    check.abort();
    let monitor_error = check.await.ok().and_then(Result::err);
    let expected = match outcome {
        // Engine adapters report this sentinel only after the database has settled.
        Err(error) if error == OUTPUT_CLOSED && written.is_err() => None,
        outcome => outcome?,
    };
    if dispatch {
        // Every later failure, including cancellation, is recorded with this.
        run.statement_acknowledged();
    }
    let written = written?;
    if let Some(error) = monitor_error {
        return Err(error);
    }
    if expected.is_some_and(|rows| rows != written.rows) {
        return Err("The stored result and the file writer reported different row counts.".into());
    }
    let owner = Arc::clone(run);
    let prepared = tokio::task::spawn_blocking(move || owner.prepare(written.rows, written.bytes))
        .await
        .map_err(|_| "File verification stopped unexpectedly.")??;
    guard().await?;
    let owner = Arc::clone(run);
    tokio::task::spawn_blocking(move || owner.publish(prepared))
        .await
        .map_err(|_| "File publication stopped unexpectedly.")?
}
