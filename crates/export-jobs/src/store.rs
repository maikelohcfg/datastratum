use super::{Destination, ExportJob, ExportPhase as Phase, Record, active, files, now_ms, space};
use datastratum_core::ExportTransaction;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use uuid::Uuid;

#[cfg(test)]
mod tests;

const STORE: &str = "The local export journal could not be read or saved.";
const MISSING: &str = "The export job could not be found.";
const STOPPED: &str = "The export has already stopped or cancellation was requested.";
const RECOVER: &str = "The app stopped before the export completed. Check the local files.";
const UNCONFIRMED: &str = "Publication is unconfirmed. Check the selected destination.";
const ACKNOWLEDGED: &str = "The database acknowledged the statement.";
const APPLICATION_ID: i32 = 0x44534558;

#[derive(Clone)]
pub struct Store {
    db: Arc<Mutex<Connection>>,
    leases: PathBuf,
    space: space::FreeSpace,
}

struct Lease {
    path: PathBuf,
    file: Option<File>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.path);
    }
}

pub struct Run {
    store: Store,
    id: Uuid,
    written: Mutex<Option<(u64, u64)>>,
    acknowledged: AtomicBool,
    transaction: std::sync::Mutex<Option<ExportTransaction>>,
    /// The destination's folder, once the temporary file exists.
    folder: OnceLock<PathBuf>,
    /// Written bytes at the last free-space check.
    space_checked: AtomicU64,
    _lease: Lease,
}

pub struct Prepared {
    id: Uuid,
    rows: u64,
    bytes: u64,
    proof: files::Proof,
}

pub enum Admission {
    New(Run),
    Existing(Box<ExportJob>),
}

impl Store {
    /// Read the destination volume's free space with `probe` instead of the
    /// file system. Tests use it to stand in for a full volume.
    pub fn with_free_space(mut self, probe: space::FreeSpace) -> Self {
        self.space = probe;
        self
    }
    pub fn open(directory: &Path) -> Result<Self, String> {
        fs::create_dir_all(directory).map_err(|_| STORE)?;
        let root = directory.canonicalize().map_err(|_| STORE)?;
        let path = root.join("exports.sqlite");
        if let Err(e) = files::private_file(&path)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(STORE.into());
        }
        let metadata = fs::symlink_metadata(&path).map_err(|_| STORE)?;
        if !metadata.is_file() {
            return Err(STORE.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err("The local export journal must be private to this account.".into());
            }
        }
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|_| STORE)?;
        db.busy_timeout(Duration::from_secs(3)).map_err(|_| STORE)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORE)?;
        let app: i32 = tx
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(|_| STORE)?;
        let version: i32 = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|_| STORE)?;
        if app == 0 && version == 0 {
            let existing: bool = tx
                .query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                    r.get(0)
                })
                .map_err(|_| STORE)?;
            if existing {
                return Err(STORE.into());
            }
            tx.execute_batch("CREATE TABLE job(id TEXT PRIMARY KEY, signature BLOB NOT NULL, destination TEXT NOT NULL,
              started INTEGER NOT NULL, active INTEGER NOT NULL, record TEXT NOT NULL) STRICT;
              CREATE UNIQUE INDEX active_destination ON job(destination) WHERE active = 1;
              CREATE INDEX recent ON job(active DESC,started DESC);").map_err(|_| STORE)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)
                .map_err(|_| STORE)?;
            tx.pragma_update(None, "user_version", 1)
                .map_err(|_| STORE)?;
        } else if app != APPLICATION_ID || version != 1 {
            return Err("This version of the local export journal is unsupported.".into());
        }
        tx.commit().map_err(|_| STORE)?;
        let leases = root.join("export-workers");
        #[cfg(unix)]
        let created = {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&leases)
        };
        #[cfg(windows)]
        let created = fs::create_dir(&leases);
        if let Err(e) = created
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(STORE.into());
        }
        if !fs::symlink_metadata(&leases).map_err(|_| STORE)?.is_dir() {
            return Err(STORE.into());
        }
        let store = Self {
            db: Arc::new(Mutex::new(db)),
            leases,
            space: Arc::new(space::free_space),
        };
        store.transact(|tx| store.recover(tx))?;
        Ok(store)
    }

    fn transact<T>(
        &self,
        action: impl FnOnce(&Transaction<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut db = self.db.lock().map_err(|_| STORE)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORE)?;
        let result = action(&tx)?;
        tx.commit().map_err(|_| STORE)?;
        Ok(result)
    }

    fn record(db: &Connection, id: Uuid) -> Result<Option<Record>, String> {
        let data: Option<String> = db
            .query_row(
                "SELECT record FROM job WHERE id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| STORE)?;
        data.map(|s| serde_json::from_str(&s).map_err(|_| STORE.to_owned()))
            .transpose()
    }

    fn save(tx: &Transaction<'_>, r: &Record) -> Result<(), String> {
        tx.execute(
            "UPDATE job SET record=?1, active=?2 WHERE id=?3",
            params![
                serde_json::to_string(r).map_err(|_| STORE)?,
                active(r.job.phase),
                r.job.id
            ],
        )
        .map_err(|_| STORE)?;
        Ok(())
    }

    fn edit<T>(
        &self,
        id: Uuid,
        f: impl FnOnce(&mut Record) -> Result<T, String>,
    ) -> Result<T, String> {
        self.transact(|tx| {
            let mut record = Self::record(tx, id)?.ok_or(MISSING)?;
            let result = f(&mut record)?;
            Self::save(tx, &record)?;
            Ok(result)
        })
    }

    fn recover(&self, tx: &Transaction<'_>) -> Result<(), String> {
        let mut query = tx
            .prepare("SELECT id FROM job WHERE active=1")
            .map_err(|_| STORE)?;
        let ids = query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|_| STORE)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| STORE)?;
        for entry in ids {
            let id = Uuid::parse_str(&entry).map_err(|_| STORE)?;
            let path = self.leases.join(id.to_string());
            match File::options().read(true).write(true).open(&path) {
                Ok(f) => match f.try_lock() {
                    Err(TryLockError::WouldBlock) => continue,
                    Err(_) => return Err(STORE.into()),
                    Ok(()) => {}
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Err(STORE.into()),
            }
            let mut r = Self::record(tx, id)?.ok_or(MISSING)?;
            // A stopped process cannot report elapsed time after its last checkpoint.
            let (phase, message) = if r.job.phase == Phase::Publishing {
                (Phase::PublicationUnconfirmed, UNCONFIRMED)
            } else {
                (Phase::Interrupted, RECOVER)
            };
            // An interrupted job's reading may be the one taken before its statement,
            // which a procedure could have changed: idle is then no longer known.
            // A publication's reading was taken after its statement, and stays.
            if phase == Phase::Interrupted && r.job.transaction == Some(ExportTransaction::Idle) {
                r.job.transaction = Some(ExportTransaction::Unknown);
            }
            r.job.phase = phase;
            r.job.message = Some(message.into());
            Self::save(tx, &r)?;
            let _ = fs::remove_file(path);
        }
        Ok(())
    }

    fn prior(tx: &Connection, id: Uuid, signature: &[u8; 32]) -> Result<Option<ExportJob>, String> {
        let stored: Option<Vec<u8>> = tx
            .query_row(
                "SELECT signature FROM job WHERE id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| STORE)?;
        match stored {
            None => Ok(None),
            Some(s) if s == signature => Ok(Self::record(tx, id)?.map(|r| r.job)),
            Some(_) => Err("This job ID belongs to a different export request.".into()),
        }
    }

    pub fn replay(&self, id: Uuid, signature: &[u8; 32]) -> Result<Option<ExportJob>, String> {
        self.transact(|tx| {
            self.recover(tx)?;
            Self::prior(tx, id, signature)
        })
    }

    pub fn admit(
        &self,
        id: Uuid,
        signature: &[u8; 32],
        job: ExportJob,
        destination: Destination,
    ) -> Result<Admission, String> {
        self.transact(|tx| {
            self.recover(tx)?;
            if let Some(prior) = Self::prior(tx, id, signature)? {
                return Ok(Admission::Existing(Box::new(prior)));
            }
            let mut active_jobs = tx
                .prepare("SELECT record FROM job WHERE active=1")
                .map_err(|_| STORE)?;
            for (index, entry) in active_jobs
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|_| STORE)?
                .enumerate()
            {
                let other: Record =
                    serde_json::from_str(&entry.map_err(|_| STORE)?).map_err(|_| STORE)?;
                if destination.overlaps(&other.destination) {
                    return Err("An active export is already writing to this destination.".into());
                }
                if index >= 2 {
                    return Err(
                        "Three exports are already running. Start this export after one finishes."
                            .into(),
                    );
                }
            }
            if job.id != id.to_string()
                || job.phase != Phase::Queued
                || job.destination != destination.path().to_str().ok_or(STORE)?
            {
                return Err("The export request is inconsistent.".into());
            }
            destination.check()?;
            let path = self.leases.join(id.to_string());
            // A process can stop after creating a lease but before committing
            // the SQLite admission. Reclaim that unlocked, unregistered lease.
            let file = match files::private_file(&path) {
                Ok(file) => file,
                Err(e)
                    if e.kind() == io::ErrorKind::AlreadyExists
                        && fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) =>
                {
                    File::options()
                        .read(true)
                        .write(true)
                        .open(&path)
                        .map_err(|_| STORE)?
                }
                Err(_) => return Err(STORE.into()),
            };
            file.try_lock().map_err(|_| STORE)?;
            let lease = Lease {
                file: Some(file),
                path,
            };
            let r = Record {
                unconfirmed_read: None,
                job,
                destination,
                partial: None,
                proof: None,
            };
            tx.execute(
                "INSERT INTO job VALUES (?1,?2,?3,?4,1,?5)",
                params![
                    r.job.id,
                    signature.as_slice(),
                    r.job.destination,
                    i64::try_from(r.job.started_at_ms).map_err(|_| STORE)?,
                    serde_json::to_string(&r).map_err(|_| STORE)?
                ],
            )
            .map_err(|_| STORE)?;
            Ok(Admission::New(Run {
                store: self.clone(),
                id,
                written: Mutex::new(None),
                acknowledged: AtomicBool::new(false),
                transaction: Default::default(),
                folder: OnceLock::new(),
                space_checked: AtomicU64::new(0),
                _lease: lease,
            }))
        })
    }

    pub fn get(&self, id: Uuid) -> Result<Option<ExportJob>, String> {
        self.transact(|tx| {
            self.recover(tx)?;
            Ok(Self::record(tx, id)?.map(|r| r.job))
        })
    }

    pub fn list(&self) -> Result<Vec<ExportJob>, String> {
        self.transact(|tx| {
            self.recover(tx)?;
            let mut q = tx
                .prepare("SELECT record FROM job ORDER BY active DESC,started DESC,id LIMIT 200")
                .map_err(|_| STORE)?;
            let mut jobs = Vec::new();
            for row in q
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|_| STORE)?
            {
                let r: Record =
                    serde_json::from_str(&row.map_err(|_| STORE)?).map_err(|_| STORE)?;
                jobs.push(r.job);
            }
            Ok(jobs)
        })
    }

    pub fn cancel(&self, id: Uuid) -> Result<ExportJob, String> {
        self.get(id)?.ok_or(MISSING)?;
        self.edit(id, |r| {
            if matches!(r.job.phase, Phase::Queued | Phase::Streaming) {
                r.phase(
                    Phase::Cancelling,
                    Some("Cancellation requested. Waiting for the writer to stop.".into()),
                );
            }
            Ok(r.job.clone())
        })
    }

    pub fn check(&self, id: Uuid) -> Result<ExportJob, String> {
        self.get(id)?.ok_or(MISSING)?;
        let r = {
            let db = self.db.lock().map_err(|_| STORE)?;
            Self::record(&db, id)?.ok_or(MISSING)?
        };
        let (phase, message) = match r.job.phase {
            Phase::PublicationUnconfirmed => {
                let proof = r.proof.as_ref().ok_or(STORE)?;
                match r.destination.confirm(id, proof) {
                    Ok(true) => (
                        Phase::Published,
                        "Verified the published file’s identity and contents.".into(),
                    ),
                    Ok(false)
                        if r.destination.check().is_ok()
                            && r.destination.identify(id, r.partial.as_ref()) == Ok(true) =>
                    {
                        (
                            Phase::PartialIdentified,
                            format!(
                                "The destination is unchanged. The temporary file at {} matches this job.",
                                r.destination.partial_path(id).display()
                            ),
                        )
                    }
                    Ok(false) => (
                        Phase::PublicationUnconfirmed,
                        "The destination could not be matched to the completed export.".into(),
                    ),
                    Err(reason) => (Phase::PublicationUnconfirmed, reason),
                }
            }
            Phase::Interrupted | Phase::PartialIdentified => {
                match r.destination.identify(id, r.partial.as_ref()) {
                    Ok(true) => (
                        Phase::PartialIdentified,
                        format!(
                            "The private temporary file at {} matches this job.",
                            r.destination.partial_path(id).display()
                        ),
                    ),
                    Ok(false) => (
                        Phase::Cleaned,
                        "No temporary file remains. The export was not published.".into(),
                    ),
                    Err(reason) => (Phase::Interrupted, reason),
                }
            }
            _ => return Ok(r.job),
        };
        self.edit(id, |current| {
            if current.job.phase == r.job.phase {
                current.file_outcome(phase, message);
            }
            Ok(current.job.clone())
        })
    }

    pub fn cleanup(&self, id: Uuid) -> Result<ExportJob, String> {
        self.edit(id, |r| {
            if r.job.phase == Phase::Cleaned {
                return Ok(r.job.clone());
            }
            if r.job.phase != Phase::PartialIdentified {
                return Err("Check the local files before removing a temporary file.".into());
            }
            match r.destination.remove(id, r.partial.as_ref()) {
                Ok(()) => r.file_outcome(
                    Phase::Cleaned,
                    "The private temporary file was removed.".into(),
                ),
                Err(e) => r.file_outcome(Phase::Interrupted, e),
            }
            Ok(r.job.clone())
        })
    }
}

impl Run {
    /// The encoder reports only flushed rows and bytes. Keep the latest pair in
    /// memory even if another process requests cancellation before a checkpoint.
    pub fn record_written(&self, rows: u64, bytes: u64) {
        *self.written.lock().expect("export encoder progress") = Some((rows, bytes));
    }

    pub fn last_written(&self) -> Option<(u64, u64)> {
        *self.written.lock().expect("export encoder progress")
    }

    /// Each time another [`space::SPACE_CHECK`] bytes are written, confirm the
    /// destination volume still has [`space::RESERVE`] free. The error names
    /// both figures; the caller stops the export as Cancel does.
    pub fn check_space(&self, written: u64) -> Result<(), String> {
        let Some(folder) = self.folder.get() else {
            return Ok(());
        };
        let checked = self.space_checked.load(Ordering::Acquire);
        if written.saturating_sub(checked) < space::SPACE_CHECK {
            return Ok(());
        }
        self.space_checked.store(written, Ordering::Release);
        space::ensure(&self.store.space, folder)
    }

    /// The database completed the statement this job runs. Cancellation or a
    /// file failure after this point cannot undo it, so every later outcome
    /// says so.
    pub fn statement_acknowledged(&self) {
        self.acknowledged.store(true, Ordering::Release);
    }

    /// The transaction state the engine reported as it sent the job's statement.
    /// It is written into the record with the next progress and with the job's
    /// outcome, so a published, failed or cancelled job keeps it.
    pub fn record_transaction(&self, state: ExportTransaction) {
        *self.transaction.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
    }

    fn keep_transaction(&self, job: &mut ExportJob) {
        if let Some(state) = *self.transaction.lock().unwrap_or_else(|e| e.into_inner()) {
            job.transaction = Some(state);
        }
    }

    fn record(&self) -> Result<Record, String> {
        let db = self.store.db.lock().map_err(|_| STORE)?;
        Store::record(&db, self.id)?.ok_or_else(|| MISSING.into())
    }

    pub fn stop_requested(&self) -> Result<bool, String> {
        Ok(!matches!(
            self.record()?.job.phase,
            Phase::Queued | Phase::Streaming
        ))
    }

    /// Create the temporary file, once the destination volume has
    /// [`space::RESERVE`] free.
    pub fn start_file(&self, session: Uuid) -> Result<File, String> {
        self.store.edit(self.id, |r| {
            if r.job.phase != Phase::Queued {
                return Err(STOPPED.into());
            }
            let folder = r.destination.path().parent().ok_or(MISSING)?.to_owned();
            space::ensure(&self.store.space, &folder)?;
            let (file, partial) = r.destination.create(self.id)?;
            let _ = self.folder.set(folder);
            r.partial = Some(partial);
            r.job.session_id = Some(session.to_string());
            r.phase(Phase::Streaming, None);
            Ok(file)
        })
    }

    pub fn progress(&self, rows: u64, bytes: u64) -> Result<(), String> {
        self.store.edit(self.id, |r| {
            if r.job.phase != Phase::Streaming {
                return Err(STOPPED.into());
            }
            r.job.rows = rows.to_string();
            r.job.bytes = Some(bytes.to_string());
            r.job.elapsed_ms = now_ms().saturating_sub(r.job.started_at_ms);
            self.keep_transaction(&mut r.job);
            Ok(())
        })
    }

    /// While the job streams, say how long no rows have been written, or clear
    /// that notice with `None`. Returns whether the job was still streaming;
    /// once it has left that phase its own message stands.
    pub fn idle(&self, notice: Option<String>) -> Result<bool, String> {
        self.store.edit(self.id, |r| {
            if r.job.phase != Phase::Streaming {
                return Ok(false);
            }
            r.job.message = notice;
            r.job.elapsed_ms = now_ms().saturating_sub(r.job.started_at_ms);
            Ok(true)
        })
    }

    /// Finish a failed job after its database read stopped or before it began.
    pub fn abort(&self, error: String) -> Result<(), String> {
        self.record_abort(error, true)
    }

    /// File cleanup does not establish that the PostgreSQL backend stopped.
    pub fn interrupt_unconfirmed_read(&self, error: String) -> Result<(), String> {
        self.record_abort(error, false)
    }

    fn record_abort(&self, error: String, read_stopped: bool) -> Result<(), String> {
        let acknowledged = self.acknowledged.load(Ordering::Acquire);
        let error = if acknowledged {
            format!("{ACKNOWLEDGED} {error}")
        } else {
            error
        };
        self.store.edit(self.id, |r| {
            r.job.statement_completed |= acknowledged;
            self.keep_transaction(&mut r.job);
            if r.job.phase == Phase::Publishing {
                r.phase(
                    Phase::PublicationUnconfirmed,
                    Some(format!("{UNCONFIRMED} {error}")),
                );
            } else if active(r.job.phase) {
                let cancelled = r.job.phase == Phase::Cancelling;
                // The worker joins the encoder before recording a terminal phase.
                if let Some((rows, bytes)) = self.last_written() {
                    r.job.rows = rows.to_string();
                    r.job.bytes = Some(bytes.to_string());
                }
                if !read_stopped {
                    r.unconfirmed_read = Some(error.clone());
                }
                match r.destination.remove(self.id, r.partial.as_ref()) {
                    Ok(()) if !read_stopped => r.phase(Phase::Interrupted, Some(error)),
                    Ok(()) if cancelled && acknowledged => r.phase(
                        Phase::Cancelled,
                        Some(format!(
                            "{ACKNOWLEDGED} Cancellation arrived after it completed, so its changes were not undone. No output was published."
                        )),
                    ),
                    Ok(()) if cancelled => r.phase(
                        Phase::Cancelled,
                        Some("Cancellation confirmed. No output was published.".into()),
                    ),
                    Ok(()) => r.phase(Phase::Failed, Some(error)),
                    Err(e) => r.phase(Phase::Interrupted, Some(format!("{error} {e}"))),
                }
            }
            Ok(())
        })
    }

    /// The writer has synced and closed the temporary file. Seal outside the
    /// SQLite transaction so other jobs and cancellation remain responsive.
    pub fn prepare(&self, rows: u64, bytes: u64) -> Result<Prepared, String> {
        let r = self.record()?;
        if r.job.phase != Phase::Streaming {
            return Err(STOPPED.into());
        }
        let proof = r
            .destination
            .seal(self.id, r.partial.as_ref().ok_or(STORE)?, bytes, || {
                if self.stop_requested()? {
                    Err(STOPPED.into())
                } else {
                    Ok(())
                }
            })?;
        Ok(Prepared {
            id: self.id,
            rows,
            bytes,
            proof,
        })
    }

    pub fn publish(&self, prepared: Prepared) -> Result<(), String> {
        let Prepared {
            id,
            rows,
            bytes,
            proof,
        } = prepared;
        if id != self.id {
            return Err("The prepared file belongs to a different job.".into());
        }
        let destination = self.store.edit(self.id, |r| {
            if r.job.phase != Phase::Streaming {
                return Err(STOPPED.into());
            }
            r.destination.check()?;
            r.job.rows = rows.to_string();
            r.job.bytes = Some(bytes.to_string());
            self.keep_transaction(&mut r.job);
            r.proof = Some(proof.clone());
            r.phase(Phase::Publishing, None);
            Ok(r.destination.clone())
        })?;
        destination.install(self.id, &proof)?;
        if !destination.confirm(self.id, &proof)? {
            return Err(UNCONFIRMED.into());
        }
        self.store.edit(self.id, |r| {
            r.phase(Phase::Published, None);
            Ok(())
        })
    }
}
