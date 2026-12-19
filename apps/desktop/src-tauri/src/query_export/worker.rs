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

/// An export never stops on its own for lack of rows: a statement can work for
/// a long time between rows, and only the operator's Cancel ends it (except on
/// SQL Server, whose driver closes a connection that sends nothing for 5
/// minutes). Once no rows have been written for this long, the export's
/// progress says so, next to Cancel.
pub(crate) const IDLE_NOTICE: Duration = Duration::from_secs(30);

/// What the export's progress says after `idle` without a written row, or
/// `None` before `after`. Rows can be held back in two places, and the notice
/// names both: PostgreSQL keeps narrow rows in its send buffer until a few
/// kilobytes are ready, and SQLite and DuckDB write a lone row with the next
/// row or at the end of the result. PostgreSQL, MySQL and MariaDB send a
/// partly filled page within [`datastratum_core::EXPORT_PAGE_WAIT`].
fn idle_notice(idle: Duration, after: Duration) -> Option<String> {
    (idle >= after).then(|| {
        format!(
            "No rows written for {}. The statement may still be working: rows can wait in the database, or in a partly filled page, before they are written. Cancel stops it.",
            span(idle)
        )
    })
}

fn span(time: Duration) -> String {
    let s = time.as_secs();
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {:02} s", s / 60, s % 60),
        _ => format!("{} h {:02} min", s / 3600, s % 3600 / 60),
    }
}

/// What one check of a running export found.
enum Check {
    /// Cancellation was requested.
    Stopped,
    /// The destination volume is below its reserve.
    LowSpace(String),
    Going(Option<(u64, u64)>, Option<String>),
}

async fn monitor(
    run: Arc<Run>,
    cancelled: watch::Sender<bool>,
    finished: tokio::sync::oneshot::Receiver<()>,
) -> Result<Option<String>, String> {
    monitor_within(run, cancelled, IDLE_NOTICE, finished).await
}

/// Report progress until `finished` fires or a stop is requested. Once the
/// writer has finished, the monitor clears its idle notice before it returns,
/// so a stale "No rows written" does not show while the file is sealed. It
/// stops between checks, never during one, so no write of its own follows.
///
/// Once the destination volume falls below its free-space reserve, the monitor
/// stops the export as Cancel does and returns the reason.
async fn monitor_within(
    run: Arc<Run>,
    cancelled: watch::Sender<bool>,
    notice_after: Duration,
    mut finished: tokio::sync::oneshot::Receiver<()>,
) -> Result<Option<String>, String> {
    let mut previous = None;
    let mut changed = std::time::Instant::now();
    let mut shown: Option<String> = None;
    loop {
        let owner = Arc::clone(&run);
        let since = changed;
        let before = shown.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            if owner.stop_requested()? {
                return Ok::<_, String>(Check::Stopped);
            }
            let current = owner.last_written();
            if let Some((_, bytes)) = current
                && let Err(low) = owner.check_space(bytes)
            {
                return Ok(Check::LowSpace(low));
            }
            let notice = if current == previous {
                idle_notice(since.elapsed(), notice_after)
            } else {
                None
            };
            let mut stored = before.clone();
            let step = (|| {
                if current != previous
                    && let Some((rows, bytes)) = current
                {
                    owner.progress(rows, bytes)?;
                }
                if notice != before && owner.idle(notice.clone())? {
                    stored = notice;
                }
                Ok::<_, String>(())
            })();
            if let Err(error) = step {
                if owner.stop_requested()? {
                    return Ok(Check::Stopped);
                }
                return Err(error);
            }
            Ok(Check::Going(current, stored))
        })
        .await
        .map_err(|_| "The export progress check stopped.")??;
        match outcome {
            Check::Going(current, stored) => {
                if current != previous {
                    changed = std::time::Instant::now();
                }
                previous = current;
                shown = stored;
            }
            Check::Stopped => {
                cancelled.send_replace(true);
                return Ok(None);
            }
            Check::LowSpace(reason) => {
                cancelled.send_replace(true);
                return Ok(Some(reason));
            }
        }
        tokio::select! {
            biased;
            _ = &mut finished => {
                if shown.is_some() {
                    let owner = Arc::clone(&run);
                    tokio::task::spawn_blocking(move || owner.idle(None))
                        .await
                        .map_err(|_| "The export progress check stopped.")??;
                }
                return Ok(None);
            }
            () = tokio::time::sleep(Duration::from_millis(125)) => {}
        }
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
    let (finish, finished) = tokio::sync::oneshot::channel();
    let check = tokio::spawn(monitor(Arc::clone(run), signal, finished));
    let reporting = Arc::clone(run);
    let sink =
        sink(id, send, cancelled).on_transaction(move |state| reporting.record_transaction(state));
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
    // The rows are written. Let the monitor end between checks and clear its
    // idle notice; aborting it could leave a write of its own still running.
    let _ = finish.send(());
    let (low_space, monitor_error) = match check
        .await
        .map_err(|_| "The export progress check stopped.".to_owned())
        .and_then(|checked| checked)
    {
        Ok(low_space) => (low_space, None),
        Err(error) => (None, Some(error)),
    };
    // Engine adapters report this sentinel only after the database has settled.
    let settled = match &outcome {
        Ok(_) => true,
        Err(error) => error == OUTPUT_CLOSED && written.is_err(),
    };
    if dispatch && settled {
        // Every later failure, including cancellation and a full volume, is
        // recorded with this, so nobody runs a completed write again.
        run.statement_acknowledged();
    }
    // The monitor stopped the statement for lack of space: say so, rather than
    // the cancellation the engine reports.
    if let Some(reason) = low_space {
        return Err(reason);
    }
    let expected = match outcome {
        Err(error) if error == OUTPUT_CLOSED && written.is_err() => None,
        outcome => outcome?,
    };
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
