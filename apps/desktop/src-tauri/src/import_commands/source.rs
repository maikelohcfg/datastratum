//! Read a selected source row by row: a scan for its fields and row count, a
//! review of every row, and the rows of an append or a verification. Only a
//! Parquet source is held in memory, within its own size limit.
use super::*;
use datastratum_import::{Cell, Result as Decoded, SourceField, read_rows};
use datastratum_postgres::table::import::{Plan, Review, SourceRow};
use std::cell::RefCell;
use tokio::sync::{mpsc, oneshot};

/// Rows a reader may hold ahead of PostgreSQL.
const AHEAD: usize = 256;
/// Bytes of row text, in KiB, a reader may hold ahead of PostgreSQL. A single
/// row larger than this still passes, alone.
const AHEAD_KIB: u32 = 16 * 1024;
/// Rows the forwarder hands to PostgreSQL's side at a time, outside the budget.
const HANDED: usize = 8;

/// The budget a row takes, in KiB: its text plus a little per field.
fn row_kib(row: &[Option<String>]) -> u32 {
    let bytes = row
        .iter()
        .map(|v| v.as_ref().map_or(0, String::len) + 16)
        .sum::<usize>();
    u32::try_from(bytes.div_ceil(1024))
        .unwrap_or(u32::MAX)
        .clamp(1, AHEAD_KIB)
}

pub(super) struct Scan {
    pub fields: Vec<SourceField>,
    pub rows: u32,
}

fn counted(rows: usize) -> Decoded<u32> {
    u32::try_from(rows)
        .map_err(|_| DecodeProblem::new("The source has more than 4,294,967,295 rows."))
}

/// Read every row of the file once. The result stands only when the whole
/// file was read and it still has the reviewed bytes.
fn each(
    file: &FileGrant,
    format: ExportFormat,
    directory: &Path,
    stopped: &dyn Fn() -> bool,
    mut header: impl FnMut(&[SourceField]) -> Decoded<()>,
    mut row: impl FnMut(usize, Vec<Cell>) -> Decoded<()>,
) -> Decoded<usize> {
    let mut row = |index, cells| {
        if stopped() {
            return Err(DecodeProblem::new(crate::import_file::STOPPED));
        }
        row(index, cells)
    };
    if format == ExportFormat::Parquet {
        let bytes = file.read().map_err(|e| DecodeProblem::new(&e))?;
        let input = datastratum_import::decode_parquet(file.path(), directory, &bytes);
        file.read().map_err(|e| DecodeProblem::new(&e))?;
        let input = input?;
        header(&input.fields)?;
        for (i, cells) in input.rows().enumerate() {
            row(i + 1, cells.to_vec())?;
        }
        return Ok(input.row_count());
    }
    let (rows, whole) = file
        .stream(|r| read_rows(format, r, header, row))
        .map_err(|e| DecodeProblem::new(&e))?;
    let rows = rows?;
    if !whole {
        return Err(DecodeProblem::new(
            "The selected import file could not be read to its end.",
        ));
    }
    Ok(rows)
}

/// The fields and row count of a newly selected file, unless `stopped` turns
/// true first.
pub(super) fn scan(
    file: &FileGrant,
    format: ExportFormat,
    directory: &Path,
    stopped: &dyn Fn() -> bool,
) -> Decoded<Scan> {
    let mut fields = Vec::new();
    let rows = each(
        file,
        format,
        directory,
        stopped,
        |f| {
            fields = f.to_vec();
            Ok(())
        },
        |_, _| Ok(()),
    )?;
    Ok(Scan {
        fields,
        rows: counted(rows)?,
    })
}

/// Check every row of the file against the target through `mapping`, unless
/// `stopped` turns true first.
pub(super) fn review(
    file: &FileGrant,
    format: ExportFormat,
    directory: &Path,
    target: &Target,
    mapping: &[Option<i16>],
    stopped: &dyn Fn() -> bool,
) -> Decoded<Review> {
    let reviewer = RefCell::new(None);
    let rows = each(
        file,
        format,
        directory,
        stopped,
        |fields| {
            *reviewer.borrow_mut() = Some(target.plan(fields, format, mapping)?.review());
            Ok(())
        },
        |index, cells| {
            reviewer
                .borrow_mut()
                .as_mut()
                .expect("the header precedes rows")
                .push(index, &cells)
        },
    )?;
    let review = reviewer
        .into_inner()
        .ok_or_else(|| DecodeProblem::new("The source has no header."))?
        .finish();
    if rows == 0 {
        return Err(DecodeProblem::new(
            "The selected file contains no rows to append.",
        ));
    }
    counted(rows)?;
    Ok(review)
}

/// Start reading the reviewed file for an append or a verification. The
/// receiver gets each mapped row, then `End` only if the file still had the
/// reviewed bytes and row count. Dropping it stops the reader.
///
/// Waiting for the header ends with `Ok(None)` once `stopped` completes, so a
/// read that stalls, for example on a network share, can still be cancelled.
/// A reader blocked in the file system then ends only when its read returns.
pub(super) async fn rows(
    file: Arc<FileGrant>,
    format: ExportFormat,
    directory: PathBuf,
    target: Target,
    mapping: Vec<Option<i16>>,
    expected: u32,
    stopped: impl std::future::Future<Output = ()>,
) -> std::result::Result<Option<(Plan, mpsc::Receiver<SourceRow>)>, Problem> {
    let (planned, plan) = oneshot::channel();
    // Rows in flight are bounded by count and by bytes: the reader takes budget
    // for a row before it queues it, and the forwarder returns that budget once
    // the row was handed on. At most AHEAD_KIB of queued rows plus HANDED rows
    // wait for PostgreSQL.
    let budget = Arc::new(tokio::sync::Semaphore::new(AHEAD_KIB as usize));
    let (send, mut queued) =
        mpsc::channel::<(SourceRow, Option<tokio::sync::OwnedSemaphorePermit>)>(AHEAD);
    let (handed, receive) = mpsc::channel(HANDED);
    let held = budget.clone();
    tokio::spawn(async move {
        while let Some((row, permit)) = queued.recv().await {
            if handed.send(row).await.is_err() {
                break;
            }
            drop(permit);
        }
        // Wake a reader waiting for budget once nobody takes its rows.
        held.close();
    });
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let mut planned = Some(planned);
        let current = RefCell::new(None::<Plan>);
        // Dropping the receiver stops this reader.
        let result = each(
            &file,
            format,
            &directory,
            &|| false,
            |fields| {
                let plan = target.plan(fields, format, &mapping)?;
                *current.borrow_mut() = Some(plan.clone());
                if let Some(planned) = planned.take() {
                    let _ = planned.send(Ok(plan));
                }
                Ok(())
            },
            |index, cells| {
                let (canonical, _) = current
                    .borrow()
                    .as_ref()
                    .expect("the header precedes rows")
                    .map(index, &cells)?;
                let stopped = || DecodeProblem::new("The import stopped reading the source.");
                // Take the budget without entering the runtime while it lasts,
                // which is almost always; wait for it only when it is used up.
                let kib = row_kib(&canonical);
                let permit = match budget.clone().try_acquire_many_owned(kib) {
                    Ok(permit) => permit,
                    Err(tokio::sync::TryAcquireError::Closed) => return Err(stopped()),
                    Err(tokio::sync::TryAcquireError::NoPermits) => runtime
                        .block_on(budget.clone().acquire_many_owned(kib))
                        .map_err(|_| stopped())?,
                };
                send.blocking_send((SourceRow::Row(canonical), Some(permit)))
                    .map_err(|_| stopped())
            },
        );
        let last = match result {
            Ok(n) if n == expected as usize => SourceRow::End,
            Ok(_) => SourceRow::Failed(DecodeProblem::new(
                "The source row count changed after review.",
            )),
            Err(p) => SourceRow::Failed(p),
        };
        if let Some(planned) = planned.take() {
            let _ = planned.send(Err(match last {
                SourceRow::Failed(ref p) => p.clone(),
                _ => DecodeProblem::new("The source has no header."),
            }));
        }
        let _ = send.blocking_send((last, None));
    });
    let plan = tokio::select! {
        biased;
        plan = plan => plan
            .map_err(|_| problem("The import source reader stopped."))?
            .map_err(decode_problem)?,
        () = stopped => return Ok(None),
    };
    Ok(Some((plan, receive)))
}
