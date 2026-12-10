//! A separate process owns DuckDB's POSIX lock during every local write.
use super::duckdb_sources::native;
use datastratum_core::{
    DiagramChange, DiagramSchemaOutcome, DiagramSchemaOutcomeKind, DiagramSchemaPlan,
    DiagramSchemaState, DuckdbSourceError, DuckdbSourceErrorKind, DuckdbSourceKind,
    MOVEMENT_BLOB_CHUNK_BYTES, MOVEMENT_BLOB_MAX_BYTES, MOVEMENT_BLOB_ROW_BYTES, MovementRow,
    MovementRowDisposition, MovementSpool, MovementWriteMode, Row,
};
use datastratum_duckdb::{
    self as driver,
    data::write::{Applied, Plan},
    movement::{
        Batch as MovementBatch, BlobBatch, BlobObservation, Outcome as MovementOutcome,
        Relation as MovementRelation,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MODE: &str = "--internal-duckdb-writer";
const BYTES: u64 = 2 * 1024 * 1024;
const MOVEMENT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    path: PathBuf,
    private: PathBuf,
    device: u64,
    inode: u128,
    task: Task,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Task {
    Probe,
    Apply {
        plan: Plan,
    },
    Verify {
        plan: Plan,
    },
    ApplySchema {
        plan: DiagramSchemaPlan,
    },
    ReadSchema {
        change: DiagramChange,
    },
    MovementKeyedWrite {
        batch: MovementBatch,
        mode: MovementWriteMode,
    },
    MovementVerify {
        batch: MovementBatch,
        skipped: Option<MovementWriteMode>,
    },
    MovementBlobWrite {
        batch: BlobBatch,
        mode: MovementWriteMode,
    },
    MovementBlobVerify {
        batch: BlobBatch,
    },
    MovementBlobObserve {
        relation: MovementRelation,
        columns: Vec<String>,
        key: Row,
        positions: Vec<usize>,
    },
    MovementObserve {
        relation: MovementRelation,
        columns: Vec<String>,
        keys: Vec<Row>,
    },
    MovementSchema {
        statements: Vec<String>,
    },
}

impl Task {
    fn frame_limit(&self) -> u64 {
        match self {
            Self::MovementKeyedWrite { .. }
            | Self::MovementVerify { .. }
            | Self::MovementBlobWrite { .. }
            | Self::MovementBlobVerify { .. }
            | Self::MovementBlobObserve { .. }
            | Self::MovementObserve { .. }
            | Self::MovementSchema { .. } => MOVEMENT_BYTES,
            _ => BYTES,
        }
    }

    fn blob_row(&mut self) -> Option<&mut MovementRow> {
        match self {
            Self::MovementBlobWrite { batch, .. } | Self::MovementBlobVerify { batch } => {
                Some(&mut batch.row)
            }
            _ => None,
        }
    }

    fn reply_limit(&self) -> u64 {
        if matches!(
            self,
            Self::MovementObserve { .. } | Self::MovementBlobObserve { .. }
        ) {
            MOVEMENT_BYTES
        } else {
            BYTES
        }
    }
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Ready,
    Applied(Applied),
    Observed(Vec<Option<Row>>),
    SchemaRead(DiagramSchemaState),
    Schema(DiagramSchemaOutcome),
    MovementWrite(MovementOutcome),
    MovementKeyedWrite(MovementOutcome, Vec<MovementRowDisposition>),
    MovementCount(u64),
    MovementBlobObserved(BlobObservation),
    Rejected(DuckdbSourceError),
}

enum DeliveryError {
    BeforeDispatch(DuckdbSourceError),
    WithoutReceipt(DuckdbSourceError),
}
impl DeliveryError {
    fn error(self) -> DuckdbSourceError {
        match self {
            Self::BeforeDispatch(error) | Self::WithoutReceipt(error) => error,
        }
    }
}

#[derive(Clone)]
pub(super) struct Writer {
    pub selection: driver::Selection,
    private: PathBuf,
}

impl Writer {
    pub fn new(selection: driver::Selection, private: PathBuf) -> Self {
        Self { selection, private }
    }

    pub fn probe(&self) -> Result<(), DuckdbSourceError> {
        match self.run(Task::Probe) {
            Ok(Reply::Ready) => Ok(()),
            Ok(Reply::Rejected(e)) => Err(e),
            Err(error) => Err(error.error()),
            _ => Err(worker(
                "The write worker did not confirm the selected file.",
            )),
        }
    }

    pub fn apply(&self, plan: Plan) -> Result<Applied, DuckdbSourceError> {
        match self.run(Task::Apply { plan }) {
            Ok(Reply::Applied(result)) => Ok(result),
            Ok(Reply::Rejected(e)) | Err(DeliveryError::BeforeDispatch(e)) => Err(e),
            _ => Ok(Applied::Unknown {
                native_type: None,
                message: "The isolated write worker did not confirm the transaction.".into(),
            }),
        }
    }

    pub fn verify(&self, plan: Plan) -> Result<Vec<Option<Row>>, DuckdbSourceError> {
        match self.run(Task::Verify { plan }) {
            Ok(Reply::Observed(rows)) => Ok(rows),
            Ok(Reply::Rejected(error)) => Err(error),
            Err(error) => Err(error.error()),
            _ => Err(worker("The fresh read did not return the requested rows.")),
        }
    }

    pub fn read_schema(
        &self,
        change: DiagramChange,
    ) -> Result<DiagramSchemaState, DuckdbSourceError> {
        match self.run(Task::ReadSchema { change }) {
            Ok(Reply::SchemaRead(state)) => Ok(state),
            Ok(Reply::Rejected(error)) => Err(error),
            Err(error) => Err(error.error()),
            _ => Err(worker(
                "The fresh read did not return the requested schema.",
            )),
        }
    }

    pub fn apply_schema(&self, plan: DiagramSchemaPlan) -> DiagramSchemaOutcome {
        match self.run(Task::ApplySchema { plan }) {
            Ok(Reply::Schema(outcome)) => outcome,
            Ok(Reply::Rejected(error)) | Err(DeliveryError::BeforeDispatch(error)) => {
                DiagramSchemaOutcome {
                    state: DiagramSchemaOutcomeKind::Failed,
                    message: error.message,
                }
            }
            _ => DiagramSchemaOutcome {
                state: DiagramSchemaOutcomeKind::OutcomeUnknown,
                message: "The isolated worker did not confirm the schema transaction.".into(),
            },
        }
    }

    pub fn append_movement(
        &self,
        batch: MovementBatch,
    ) -> Result<MovementOutcome, DuckdbSourceError> {
        self.write_movement(batch, MovementWriteMode::Append)
            .map(|(outcome, _)| outcome)
    }

    pub fn write_movement(
        &self,
        batch: MovementBatch,
        mode: MovementWriteMode,
    ) -> Result<(MovementOutcome, Vec<MovementRowDisposition>), DuckdbSourceError> {
        match self.run(Task::MovementKeyedWrite { batch, mode }) {
            Ok(Reply::MovementKeyedWrite(outcome, dispositions)) => Ok((outcome, dispositions)),
            Ok(Reply::Rejected(error)) | Err(DeliveryError::BeforeDispatch(error)) => Err(error),
            _ => Ok((MovementOutcome::Unknown, Vec::new())),
        }
    }

    pub fn apply_movement_schema(
        &self,
        statements: Vec<String>,
    ) -> Result<MovementOutcome, DuckdbSourceError> {
        self.movement_write(Task::MovementSchema { statements })
    }

    fn movement_write(&self, task: Task) -> Result<MovementOutcome, DuckdbSourceError> {
        match self.run(task) {
            Ok(Reply::MovementWrite(outcome)) => Ok(outcome),
            Ok(Reply::Rejected(error)) | Err(DeliveryError::BeforeDispatch(error)) => Err(error),
            _ => Ok(MovementOutcome::Unknown),
        }
    }

    pub fn verify_movement(&self, batch: MovementBatch) -> Result<u64, DuckdbSourceError> {
        self.read_movement(batch, None)
    }

    pub fn write_movement_blob(
        &self,
        batch: BlobBatch,
        mode: MovementWriteMode,
        spool: &MovementSpool,
    ) -> Result<(MovementOutcome, Vec<MovementRowDisposition>), DuckdbSourceError> {
        match self.run_with_spool(Task::MovementBlobWrite { batch, mode }, Some(spool)) {
            Ok(Reply::MovementKeyedWrite(outcome, dispositions)) => Ok((outcome, dispositions)),
            Ok(Reply::Rejected(error)) | Err(DeliveryError::BeforeDispatch(error)) => Err(error),
            _ => Ok((MovementOutcome::Unknown, Vec::new())),
        }
    }

    pub fn verify_movement_blob(
        &self,
        batch: BlobBatch,
        spool: &MovementSpool,
    ) -> Result<u64, DuckdbSourceError> {
        match self.run_with_spool(Task::MovementBlobVerify { batch }, Some(spool)) {
            Ok(Reply::MovementCount(count)) => Ok(count),
            Ok(Reply::Rejected(error)) => Err(error),
            Err(error) => Err(error.error()),
            _ => Err(worker(
                "The isolated DuckDB verifier did not return the requested row count.",
            )),
        }
    }

    pub fn read_movement(
        &self,
        batch: MovementBatch,
        skipped: Option<MovementWriteMode>,
    ) -> Result<u64, DuckdbSourceError> {
        match self.run(Task::MovementVerify { batch, skipped }) {
            Ok(Reply::MovementCount(count)) => Ok(count),
            Ok(Reply::Rejected(error)) => Err(error),
            Err(error) => Err(error.error()),
            _ => Err(worker(
                "The isolated DuckDB verifier did not return the requested row count.",
            )),
        }
    }

    pub fn observe_movement(
        &self,
        relation: MovementRelation,
        columns: Vec<String>,
        keys: Vec<Row>,
    ) -> Result<Vec<Option<Row>>, DuckdbSourceError> {
        match self.run(Task::MovementObserve {
            relation,
            columns,
            keys,
        }) {
            Ok(Reply::Observed(rows)) => Ok(rows),
            Ok(Reply::Rejected(error)) => Err(error),
            Err(error) => Err(error.error()),
            _ => Err(worker(
                "The fresh DuckDB read did not return the requested rows.",
            )),
        }
    }

    pub fn observe_movement_blob(
        &self,
        relation: MovementRelation,
        columns: Vec<String>,
        key: Row,
        positions: Vec<usize>,
    ) -> Result<BlobObservation, DuckdbSourceError> {
        match self.run(Task::MovementBlobObserve {
            relation,
            columns,
            key,
            positions,
        }) {
            Ok(Reply::MovementBlobObserved(row)) => Ok(row),
            Ok(Reply::Rejected(error)) => Err(error),
            Err(error) => Err(error.error()),
            _ => Err(worker(
                "The isolated DuckDB verifier did not return the requested row evidence.",
            )),
        }
    }

    fn run(&self, task: Task) -> Result<Reply, DeliveryError> {
        self.run_with_spool(task, None)
    }

    fn run_with_spool(
        &self,
        task: Task,
        spool: Option<&MovementSpool>,
    ) -> Result<Reply, DeliveryError> {
        let before = |message| DeliveryError::BeforeDispatch(worker(message));
        let _admission = if matches!(
            &task,
            Task::Probe
                | Task::Apply { .. }
                | Task::ApplySchema { .. }
                | Task::MovementKeyedWrite { .. }
                | Task::MovementBlobWrite { .. }
                | Task::MovementSchema { .. }
        ) {
            Some(
                self.selection
                    .reserve_worker_write()
                    .map_err(|error| DeliveryError::BeforeDispatch(native(error)))?,
            )
        } else {
            None
        };
        let (device, inode) = self.selection.identity();
        let frame_limit = task.frame_limit();
        let reply_limit = task.reply_limit();
        let mut request = Request {
            path: self.selection.path().to_owned(),
            private: self.private.clone(),
            device,
            inode,
            task,
        };
        let frame =
            serde_json::to_vec(&request).map_err(|_| before("Could not encode the review."))?;
        let row = request.task.blob_row().map(|row| &*row);
        if frame.len() as u64 >= frame_limit {
            return Err(before(
                "The reviewed batch exceeded the write worker limit.",
            ));
        }
        let executable = std::env::current_exe()
            .map_err(|_| before("Could not locate the local write worker."))?;
        let mut command = Command::new(executable);
        #[cfg(not(test))]
        command.arg(MODE);
        #[cfg(test)]
        command
            .args([
                "--exact",
                "workbench::duckdb_writer::isolated_native_writer",
                "--ignored",
                "--nocapture",
            ])
            .env("DATASTRATUM_TEST_DUCKDB_WRITER", "1");
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| before("Could not launch the local write worker."))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(before("The local write worker could not set up its pipes."));
        };
        let response = std::thread::scope(|scope| -> io::Result<Reply> {
            let reader = scope.spawn(move || -> io::Result<Reply> {
                let mut input = stdin;
                input.write_all(&(frame.len() as u64).to_le_bytes())?;
                input.write_all(&frame)?;
                if let Some(row) = row {
                    let spool = spool.ok_or(io::ErrorKind::InvalidData)?;
                    let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
                    for blob in row.blobs.values() {
                        let mut offset = 0;
                        while offset < blob.length {
                            let count = spool.read(blob, offset, &mut buffer)?;
                            if count == 0 {
                                return Err(io::ErrorKind::UnexpectedEof.into());
                            }
                            input.write_all(&buffer[..count])?;
                            offset += count as u64;
                        }
                    }
                }
                drop(input);
                let mut reply = Vec::new();
                #[cfg(test)]
                let stdout = {
                    use std::io::{BufRead, BufReader};
                    let mut reader = BufReader::new(stdout);
                    let mut header = Vec::new();
                    reader.by_ref().take(512).read_until(0, &mut header)?;
                    if !header.ends_with(TEST_WORKER_MARKER) {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    reader
                };
                stdout.take(reply_limit).read_to_end(&mut reply)?;
                if reply.len() as u64 >= reply_limit {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                serde_json::from_slice(&reply).map_err(io::Error::other)
            });
            let deadline =
                Instant::now() + Duration::from_secs(if row.is_some() { 30 } else { 12 });
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    result => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(result
                            .err()
                            .unwrap_or_else(|| io::ErrorKind::TimedOut.into()));
                    }
                }
            };
            let reply = reader
                .join()
                .map_err(|_| io::Error::other("DuckDB worker pipe failed"))??;
            if status?.success() {
                Ok(reply)
            } else {
                Err(io::ErrorKind::InvalidData.into())
            }
        });
        if response.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        response.map_err(|_| {
            DeliveryError::WithoutReceipt(worker(
                "The isolated DuckDB write worker ended without a receipt.",
            ))
        })
    }
}

fn worker(message: &str) -> DuckdbSourceError {
    DuckdbSourceError {
        kind: DuckdbSourceErrorKind::Unavailable,
        message: message.into(),
        native_type: None,
    }
}

fn execute(request: Request, spool: Option<MovementSpool>) -> Result<Reply, DuckdbSourceError> {
    let selection =
        driver::Selection::capture(&request.path, &request.private, DuckdbSourceKind::Database)
            .map_err(native)?;
    if selection.identity() != (request.device, request.inode) {
        return Err(DuckdbSourceError {
            kind: DuckdbSourceErrorKind::Replaced,
            message: "The file changed before the isolated writer could open it.".into(),
            native_type: None,
        });
    }
    let read_only = matches!(
        &request.task,
        Task::Verify { .. }
            | Task::ReadSchema { .. }
            | Task::MovementVerify { .. }
            | Task::MovementBlobVerify { .. }
            | Task::MovementBlobObserve { .. }
            | Task::MovementObserve { .. }
    );
    let opened = if read_only {
        selection.open_verifier()
    } else {
        selection.open_writer()
    };
    let session = opened.map_err(|e| {
        let mut error = native(e);
        if error.kind == DuckdbSourceErrorKind::Permission {
            error.message =
                "The database and its log require a private directory and file access.".into();
        }
        error
    })?;
    let reply = match request.task {
        Task::Probe => Reply::Ready,
        Task::Apply { plan } => Reply::Applied(session.apply_grid(&plan).map_err(native)?),
        Task::Verify { plan } => Reply::Observed(session.verify_grid(&plan).map_err(native)?),
        Task::ApplySchema { plan } => Reply::Schema(session.apply_diagram_schema(&plan)),
        Task::ReadSchema { change } => {
            Reply::SchemaRead(session.read_diagram_schema(&change).map_err(native)?)
        }
        Task::MovementKeyedWrite { batch, mode } => {
            let (outcome, dispositions) =
                session.movement_write_keyed(&batch, mode).map_err(native)?;
            Reply::MovementKeyedWrite(outcome, dispositions)
        }
        Task::MovementVerify { batch, skipped } => {
            let count = match skipped {
                Some(mode) => session.movement_verify_skipped(&batch, mode),
                None => session.movement_verify(&batch),
            }
            .map_err(native)?;
            Reply::MovementCount(count)
        }
        Task::MovementBlobWrite { batch, mode } => {
            let spool = spool
                .as_ref()
                .ok_or_else(|| worker("The transfer payload was missing."))?;
            let (outcome, disposition) = session
                .movement_write_blob(&batch, mode, spool)
                .map_err(native)?;
            Reply::MovementKeyedWrite(outcome, vec![disposition])
        }
        Task::MovementBlobVerify { batch } => {
            let spool = spool
                .as_ref()
                .ok_or_else(|| worker("The transfer payload was missing."))?;
            Reply::MovementCount(u64::from(
                session
                    .movement_verify_blob(&batch, spool)
                    .map_err(native)?,
            ))
        }
        Task::MovementBlobObserve {
            relation,
            columns,
            key,
            positions,
        } => Reply::MovementBlobObserved(
            session
                .movement_observe_blob(&relation, &columns, &key, &positions)
                .map_err(native)?,
        ),
        Task::MovementObserve {
            relation,
            columns,
            keys,
        } => Reply::Observed(
            session
                .movement_observe(&relation, &columns, &keys)
                .map_err(native)?,
        ),
        Task::MovementSchema { statements } => {
            Reply::MovementWrite(session.movement_apply_schema(&statements).map_err(native)?)
        }
    };
    // Release the native file lock before sending the reply.
    session.close();
    Ok(reply)
}

pub(crate) fn mode() -> bool {
    let mut args = std::env::args_os().skip(1);
    args.next().is_some_and(|arg| arg == MODE) && args.next().is_none()
}

pub(crate) fn main() -> io::Result<()> {
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut length = [0; 8];
    input.read_exact(&mut length)?;
    let length = u64::from_le_bytes(length);
    if !(1..MOVEMENT_BYTES).contains(&length) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut frame = vec![0; length as usize];
    input.read_exact(&mut frame)?;
    let mut request: Request = serde_json::from_slice(&frame).map_err(io::Error::other)?;
    if frame.len() as u64 >= request.task.frame_limit() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let spool = if let Some(row) = request.task.blob_row() {
        let size = row.blobs.values().try_fold(0u64, |size, blob| {
            if !(1..=MOVEMENT_BLOB_MAX_BYTES as u64).contains(&blob.length) {
                return Err(io::ErrorKind::InvalidData);
            }
            size.checked_add(blob.length)
                .ok_or(io::ErrorKind::InvalidData)
        })?;
        if size > MOVEMENT_BLOB_ROW_BYTES as u64 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let spool = MovementSpool::new(tempfile::tempfile_in(&request.private)?, size);
        let mut buffer = vec![0; MOVEMENT_BLOB_CHUNK_BYTES];
        for blob in row.blobs.values_mut() {
            let mut writer = spool.start(blob.kind, blob.length)?;
            let mut remaining = blob.length;
            while remaining > 0 {
                let count = remaining.min(buffer.len() as u64) as usize;
                input.read_exact(&mut buffer[..count])?;
                writer.push(&buffer[..count])?;
                remaining -= count as u64;
            }
            let received = writer.finish()?;
            if received.fingerprint() != blob.fingerprint()
                || received.chars != blob.chars
                || received.utf16_units != blob.utf16_units
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            *blob = received;
        }
        Some(spool)
    } else {
        None
    };
    // No database operation is admitted until its complete payload has arrived.
    if input.read(&mut [0])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let reply_limit = request.task.reply_limit();
    let reply = execute(request, spool).unwrap_or_else(Reply::Rejected);
    let mut frame = serde_json::to_vec(&reply).map_err(io::Error::other)?;
    if frame.len() as u64 >= reply_limit {
        frame = serde_json::to_vec(&Reply::Rejected(worker(
            "The isolated worker response exceeded its limit.",
        )))
        .map_err(io::Error::other)?;
    }
    io::stdout().lock().write_all(&frame)
}

#[cfg(test)]
const TEST_WORKER_MARKER: &[u8] = b"DataStratum DuckDB test worker\0";

#[test]
#[ignore = "worker entry point, launched by the desktop fixture"]
fn isolated_native_writer() {
    if std::env::var_os("DATASTRATUM_TEST_DUCKDB_WRITER").is_none() {
        return;
    }
    let entry = (|| {
        let mut output = io::stdout().lock();
        output.write_all(TEST_WORKER_MARKER)?;
        output.flush()?;
        drop(output);
        main()?;
        io::stdout().lock().flush()
    })();
    std::process::exit(i32::from(entry.is_err()));
}
