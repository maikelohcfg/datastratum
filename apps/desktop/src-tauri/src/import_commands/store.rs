//! SQLite persists job identity, review bindings and outcomes. The native owner keeps an OS lease
//! until its transaction or verification ends. Source rows and comparison keys never enter the journal.
use super::{ImportPhase as Phase, Job, Problem, Result, problem};
use datastratum_postgres::table::import::Original;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, TryLockError},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

pub(super) const STORAGE: &str = "The local import journal could not be read or saved.";
const SCOPE: &str = "This import job belongs to a different target or review.";
const HELD: &str = "An import on this target is active or needs fresh verification.";
const APP: u32 = 0x4453494d;
pub(super) fn unresolved(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::CommitUnknown | Phase::VerificationPending | Phase::VerifiedMixed
    )
}
fn running(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::Queued | Phase::Inserting | Phase::Cancelling | Phase::Committing
    )
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Record {
    pub job: Job,
    pub review: String,
    pub scope: String,
    pub file: String,
    pub target: String,
    pub mapping: Vec<Option<i16>>,
    pub original: Option<Original>,
}
#[derive(Clone)]
pub(super) struct Ledger {
    db: Arc<Mutex<Connection>>,
    locks: PathBuf,
}
pub(super) struct Lease {
    _file: File,
}
pub(super) enum Admission {
    Existing(Job),
    New(Lease, Job),
}

fn private_dir(path: &Path) -> Result<()> {
    let mut options = fs::DirBuilder::new();
    options.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        options.mode(0o700);
    }
    options.create(path).map_err(|_| STORAGE)?;
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(STORAGE.into());
    }
    Ok(())
}
fn private_file(path: &Path) -> Result<()> {
    let mut options = File::options();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if let Err(e) = options.open(path)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(STORAGE.into());
    }
    let metadata = fs::symlink_metadata(path).map_err(|_| STORAGE)?;
    if !metadata.is_file() {
        return Err(STORAGE.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(STORAGE.into());
        }
    }
    Ok(())
}
impl Ledger {
    pub(super) fn open(directory: &Path) -> Result<Self> {
        private_dir(directory)?;
        let root = directory.canonicalize().map_err(|_| STORAGE)?;
        let locks = root.join("import-leases");
        private_dir(&locks)?;
        let file = root.join("imports.sqlite");
        private_file(&file)?;
        let mut db = Connection::open_with_flags(
            file,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|_| STORAGE)?;
        db.busy_timeout(Duration::from_secs(3))
            .map_err(|_| STORAGE)?;
        db.pragma_update(None, "trusted_schema", false)
            .map_err(|_| STORAGE)?;
        db.pragma_update(None, "synchronous", "FULL")
            .map_err(|_| STORAGE)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORAGE)?;
        let app: u32 = tx
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(|_| STORAGE)?;
        let version: u32 = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|_| STORAGE)?;
        if app == 0 && version == 0 {
            let count: i64 = tx
                .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
                .map_err(|_| STORAGE)?;
            if count != 0 {
                return Err(STORAGE.into());
            }
            tx.execute_batch("CREATE TABLE job (
                seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, review TEXT NOT NULL UNIQUE,
                scope TEXT NOT NULL, held INTEGER NOT NULL, active INTEGER NOT NULL, body TEXT NOT NULL
            ) STRICT;
            CREATE UNIQUE INDEX held_target ON job(scope) WHERE held = 1;
            CREATE INDEX scope_sequence ON job(scope,seq DESC);
            CREATE INDEX active_jobs ON job(active) WHERE active=1;").map_err(|_|STORAGE)?;
            tx.pragma_update(None, "application_id", APP)
                .map_err(|_| STORAGE)?;
            tx.pragma_update(None, "user_version", 1)
                .map_err(|_| STORAGE)?;
        } else if app != APP || version != 1 {
            return Err(STORAGE.into());
        }
        tx.commit().map_err(|_| STORAGE)?;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
            locks,
        })
    }
    pub(super) async fn call<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || operation(&store))
            .await
            .map_err(|_| STORAGE.to_string())?
    }
    fn transact<T>(&self, op: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut db = self.db.lock().map_err(|_| STORAGE)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| STORAGE)?;
        let result = op(&tx)?;
        tx.commit().map_err(|_| STORAGE)?;
        Ok(result)
    }
    fn lease(&self, id: Uuid) -> Result<Option<Lease>> {
        let path = self.locks.join(id.to_string());
        private_file(&path)?;
        let file = File::options()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|_| STORAGE)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Lease { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(_)) => Err(STORAGE.into()),
        }
    }
    fn get(tx: &Connection, id: Uuid) -> Result<Option<Record>> {
        let body: Option<String> = tx
            .query_row("SELECT body FROM job WHERE id=?1", [id.to_string()], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|_| STORAGE)?;
        body.map(|s| serde_json::from_str(&s).map_err(|_| STORAGE.into()))
            .transpose()
    }
    fn update(tx: &Connection, record: &Record) -> Result<()> {
        let phase = record.job.phase;
        let body = serde_json::to_string(record).map_err(|_| STORAGE)?;
        tx.execute(
            "UPDATE job SET held=?1,active=?2,body=?3 WHERE id=?4",
            params![
                running(phase) || unresolved(phase),
                running(phase),
                body,
                record.job.id
            ],
        )
        .map_err(|_| STORAGE)?;
        Ok(())
    }
    fn recover(&self, tx: &Transaction<'_>) -> Result<()> {
        let mut query = tx
            .prepare("SELECT id FROM job WHERE active=1")
            .map_err(|_| STORAGE)?;
        let active = query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|_| STORAGE)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| STORAGE)?;
        drop(query);
        for text in active {
            let id = Uuid::parse_str(&text).map_err(|_| STORAGE)?;
            let Some(_lease) = self.lease(id)? else {
                continue;
            };
            let mut r = Self::get(tx, id)?.ok_or(STORAGE)?;
            let (phase, message) = if r.job.phase == Phase::Committing {
                (
                    Phase::CommitUnknown,
                    "The desktop stopped after commit was authorized. Verify the reviewed rows in a fresh session.",
                )
            } else {
                (
                    Phase::Rejected,
                    "The worker stopped before commit was authorized. No COMMIT was sent.",
                )
            };
            r.job.phase = phase;
            r.job.problem = Some(problem(message));
            Self::update(tx, &r)?;
        }
        Ok(())
    }
    fn scoped(tx: &Connection, scope: &str, id: Uuid) -> Result<Record> {
        Self::get(tx, id)?
            .filter(|r| r.scope == scope)
            .ok_or_else(|| SCOPE.to_owned())
    }
    pub(super) fn record(&self, scope: &str, id: Uuid) -> Result<Record> {
        self.transact(|tx| {
            self.recover(tx)?;
            Self::scoped(tx, scope, id)
        })
    }
    pub(super) fn replay(&self, scope: &str, job: Uuid, review: Uuid) -> Result<Option<Job>> {
        self.transact(|tx| {
            self.recover(tx)?;
            Self::get(tx, job)?
                .map(|r| {
                    if r.scope == scope && r.review == review.to_string() {
                        Ok(r.job)
                    } else {
                        Err(SCOPE.into())
                    }
                })
                .transpose()
        })
    }
    fn generation(tx: &Connection, scope: &str) -> Result<i64> {
        tx.query_row(
            "SELECT coalesce(max(seq),0) FROM job WHERE scope=?1",
            [scope],
            |r| r.get(0),
        )
        .map_err(|_| STORAGE.into())
    }
    fn available(tx: &Connection, scope: &str) -> Result<()> {
        let held: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM job WHERE scope=?1 AND held=1)",
                [scope],
                |r| r.get(0),
            )
            .map_err(|_| STORAGE)?;
        if held { Err(HELD.into()) } else { Ok(()) }
    }
    pub(super) fn before_review(&self, scope: &str) -> Result<i64> {
        self.transact(|tx| {
            self.recover(tx)?;
            Self::available(tx, scope)?;
            Self::generation(tx, scope)
        })
    }
    pub(super) fn admit(&self, record: Record, generation: i64) -> Result<Admission> {
        let id = Uuid::parse_str(&record.job.id).map_err(|_| SCOPE)?;
        self.transact(|tx| {
            self.recover(tx)?;
            if let Some(r) = Self::get(tx, id)? {
                return if r.review == record.review && r.scope == record.scope {
                    Ok(Admission::Existing(r.job))
                } else {
                    Err(SCOPE.into())
                };
            }
            let used: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM job WHERE review=?1)",
                    [&record.review],
                    |r| r.get(0),
                )
                .map_err(|_| STORAGE)?;
            if used {
                return Err("This review was already submitted. Inspect its original job.".into());
            }
            Self::available(tx, &record.scope)?;
            if Self::generation(tx, &record.scope)? != generation {
                return Err(
                    "The target has another import receipt. Review this file again.".into(),
                );
            }
            let active: i64 = tx
                .query_row("SELECT count(*) FROM job WHERE active=1", [], |r| r.get(0))
                .map_err(|_| STORAGE)?;
            if active >= 3 {
                return Err("Three imports are running. Wait for a terminal receipt.".into());
            }
            let lease = self.lease(id)?.ok_or(SCOPE)?;
            let body = serde_json::to_string(&record).map_err(|_| STORAGE)?;
            tx.execute(
                "INSERT INTO job(id,review,scope,held,active,body) VALUES(?1,?2,?3,1,1,?4)",
                params![record.job.id, record.review, record.scope, body],
            )
            .map_err(|_| STORAGE)?;
            Ok(Admission::New(lease, record.job))
        })
    }
    pub(super) fn list(&self, scope: &str) -> Result<Vec<Job>> {
        self.transact(|tx| {
            self.recover(tx)?;
            let mut query = tx
                .prepare(
                    "SELECT body FROM job WHERE scope=?1 ORDER BY held DESC, seq DESC LIMIT 100",
                )
                .map_err(|_| STORAGE)?;
            let mut rows = query.query([scope]).map_err(|_| STORAGE)?;
            let mut jobs = Vec::new();
            while let Some(row) = rows.next().map_err(|_| STORAGE)? {
                let body: String = row.get(0).map_err(|_| STORAGE)?;
                jobs.push(
                    serde_json::from_str::<Record>(&body)
                        .map_err(|_| STORAGE)?
                        .job,
                );
            }
            Ok(jobs)
        })
    }
    pub(super) fn cancel(&self, scope: &str, id: Uuid) -> Result<Job> {
        self.transact(|tx| {
            self.recover(tx)?;
            let mut r = Self::scoped(tx, scope, id)?;
            if matches!(r.job.phase, Phase::Queued | Phase::Inserting) {
                r.job.phase = Phase::Cancelling;
                Self::update(tx, &r)?;
            }
            Ok(r.job)
        })
    }
    pub(super) fn preparing(&self, id: Uuid, original: Original) -> Result<bool> {
        self.transact(|tx| {
            let mut r = Self::get(tx, id)?.ok_or(STORAGE)?;
            if r.job.phase != Phase::Queued {
                return Ok(false);
            }
            r.original = Some(original);
            r.job.phase = Phase::Inserting;
            Self::update(tx, &r)?;
            Ok(true)
        })
    }
    pub(super) fn checkpoint(&self, id: Uuid, sent: u32, commit: bool) -> Result<bool> {
        self.transact(|tx| {
            let mut r = Self::get(tx, id)?.ok_or(STORAGE)?;
            if r.job.phase != Phase::Inserting || r.original.is_none() {
                return Ok(false);
            }
            if commit {
                r.job.phase = Phase::Committing;
            }
            r.job.sent = sent;
            Self::update(tx, &r)?;
            Ok(true)
        })
    }
    pub(super) fn finish(&self, id: Uuid, phase: Phase, issue: Option<Problem>) -> Result<Job> {
        self.transact(|tx| {
            let mut r = Self::get(tx, id)?.ok_or(STORAGE)?;
            if !running(r.job.phase)
                || matches!(phase, Phase::Committed | Phase::CommitUnknown)
                    && r.job.phase != Phase::Committing
            {
                return Err(STORAGE.into());
            }
            r.job.phase = phase;
            if phase == Phase::Committed {
                r.job.sent = r.job.rows;
            }
            r.job.problem = issue;
            Self::update(tx, &r)?;
            Ok(r.job)
        })
    }
    pub(super) fn verify_lease(&self, scope: &str, id: Uuid) -> Result<(Record, Lease)> {
        self.transact(|tx| {
            self.recover(tx)?;
            let r = Self::scoped(tx, scope, id)?;
            if !unresolved(r.job.phase) {
                return Err("Only an import with an unresolved commit can be verified.".into());
            }
            Ok((
                r,
                self.lease(id)?
                    .ok_or("Verification of this import is already in progress.")?,
            ))
        })
    }
    pub(super) fn verified(
        &self,
        id: Uuid,
        phase: Phase,
        issue: Option<Problem>,
        counts: (u32, u32, u32),
    ) -> Result<Job> {
        self.transact(|tx| {
            let mut r = Self::get(tx, id)?.ok_or(STORAGE)?;
            if !unresolved(r.job.phase) {
                return Err(SCOPE.into());
            }
            r.job.phase = phase;
            r.job.problem = issue;
            (r.job.matched, r.job.absent, r.job.different) = counts;
            Self::update(tx, &r)?;
            Ok(r.job)
        })
    }
}
