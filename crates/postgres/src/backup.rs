//! A custom PostgreSQL archive and its independently observed, bounded baseline.
//! The external dumper imports the same exported snapshot as the baseline. The
//! decoder never receives a writable database connection. The authenticated native
//! backend checks the target and applies its decoded SQL in one transaction, one
//! admitted statement or COPY block at a time (ADR-016 revision 2).
mod catalog;
mod stream;
mod utility;

use crate::{Session, TransactionStatus};
use catalog::{capture, client, empty, identify, scale};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio_postgres::Client;
pub use utility::{Access, Utilities, discover, verify_archive_toc};

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    pub message: String,
    pub sqlstate: Option<String>,
    pub exit_code: Option<i32>,
    /// Set only when PostgreSQL may have received COMMIT without a conclusive reply.
    pub dispatched: bool,
}
impl Error {
    fn new(s: &str) -> Self {
        Self {
            message: s.to_owned(),
            sqlstate: None,
            exit_code: None,
            dispatched: false,
        }
    }
}
impl From<tokio_postgres::Error> for Error {
    fn from(e: tokio_postgres::Error) -> Self {
        let mut error = Self::new("PostgreSQL could not complete the backup or restore check.");
        error.sqlstate = e.code().map(|v| v.code().to_owned());
        error
    }
}
pub type Result<T> = std::result::Result<T, Error>;

/// Which part of a backup or restore is running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    /// pg_dump is writing the archive.
    #[default]
    Dumping,
    /// The archive is copied to a private file and its fingerprint checked.
    Copying,
    /// pg_restore decodes the archive and every statement is checked.
    Checking,
    /// The checked statements are applied in the restore transaction.
    Applying,
}
/// What a running backup or restore has done so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub step: Step,
    /// Bytes written by pg_dump, copied from the archive, or decoded by pg_restore.
    pub bytes: u64,
    /// Statements checked or applied.
    pub statements: u64,
    /// Set when the utility has sent nothing for two minutes or more.
    pub idle: Option<Duration>,
    /// How long PostgreSQL has been running the current statement, once it passes
    /// a few seconds.
    pub server: Option<Duration>,
}
fn span(d: Duration) -> String {
    match d.as_secs() {
        s if s < 60 => format!("{s} s"),
        s => format!("{} min", s / 60),
    }
}
impl Progress {
    /// A short description for the operator.
    pub fn describe(&self) -> String {
        let size = mebibytes(self.bytes);
        let done = match self.step {
            Step::Dumping => format!("pg_dump has written {size}."),
            Step::Copying => format!("Copied and fingerprinted {size} of the archive."),
            Step::Checking => format!(
                "Checked {} statements in {size} of decoded SQL. Nothing has been applied yet.",
                grouped(self.statements)
            ),
            Step::Applying => format!(
                "Applied {} statements from {size} of decoded SQL in the restore transaction.",
                grouped(self.statements)
            ),
        };
        if let Some(server) = self.server {
            return format!(
                "{done} Waiting for PostgreSQL on statement {} for {}.",
                grouped(self.statements),
                span(server)
            );
        }
        match self.idle {
            Some(idle) => format!(
                "{done} The utility has sent no data for {} min. Keep waiting, or stop.",
                idle.as_secs() / 60
            ),
            None => done,
        }
    }
}
fn no_progress(_: &Progress) {}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Database {
    pub cluster: String,
    pub oid: u32,
    pub name: String,
    pub role: String,
    pub major: u32,
    pub tables: u32,
    pub estimated_bytes: u64,
    /// Read when the source is checked for a backup; empty for a restore target.
    #[serde(default)]
    pub scale: Scale,
}
/// What a backup of the database would verify, from the catalog and the planner's
/// statistics. The archive itself has no size limit (ADR-016 revision 2).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Scale {
    pub schemas: u64,
    pub tables: u64,
    pub views: u64,
    pub sequences: u64,
    /// Columns of the widest table.
    pub widest: u64,
    /// Manifest entries for schemas, tables, columns, constraints, indexes, views,
    /// sequences and sampled row counts.
    pub definitions: u64,
    /// Manifest entries for sampled values, estimated from the statistics.
    pub sampled_values: u64,
    /// Rows in all tables, from the statistics.
    pub rows: u64,
    /// False when a table has never been analyzed, so its rows are not counted.
    pub analyzed: bool,
}
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
fn mebibytes(n: u64) -> String {
    format!("{} MiB", grouped(n.div_ceil(1024 * 1024)))
}
impl Scale {
    /// Explains why a backup of this database cannot complete in the current design,
    /// before pg_dump runs. Only exact catalog counts refuse here: `None` means none of
    /// them exceeds a limit. A backup can still stop on a limit that depends on the data
    /// itself, such as the sampled values that `may_exceed` estimates from statistics.
    pub fn beyond_design(&self) -> Option<String> {
        let limit = catalog::MAX_TABLES as u64;
        let mut reasons = Vec::new();
        for (count, what) in [
            (self.schemas, "schemas"),
            (self.tables, "tables"),
            (self.views, "views"),
            (self.sequences, "sequences"),
        ] {
            if count > limit {
                reasons.push(format!("{} {what} (at most {limit})", grouped(count)));
            }
        }
        if self.widest > limit {
            reasons.push(format!(
                "a table with {} columns (at most {limit})",
                grouped(self.widest)
            ));
        }
        let entries = catalog::MAX_DEFS as u64;
        if self.definitions > entries {
            reasons.push(format!(
                "{} definitions to verify (at most {})",
                grouped(self.definitions),
                grouped(entries)
            ));
        }
        (!reasons.is_empty()).then(|| {
            format!(
                "This database is larger than this version can back up and verify: {}. The figures are exact counts from the PostgreSQL catalog. Nothing was dumped.",
                reasons.join("; ")
            )
        })
    }
    /// A warning when the planner's statistics suggest that the sampled values would
    /// exceed the manifest. Statistics can be stale, so this never refuses: the exact
    /// manifest is read before pg_dump starts, and a backup that exceeds it stops then.
    pub fn may_exceed(&self) -> Option<String> {
        let entries = catalog::MAX_DEFS as u64;
        (self.definitions <= entries && self.definitions + self.sampled_values > entries).then(|| {
            format!(
                "PostgreSQL's statistics suggest about {} sampled values, which with {} definitions would exceed the {} entries this version can verify. The exact check runs before pg_dump starts; if it fails, nothing is dumped.",
                grouped(self.sampled_values),
                grouped(self.definitions),
                grouped(entries)
            )
        })
    }
}
impl Database {
    fn same(&self, other: &Self) -> bool {
        self.cluster == other.cluster
            && self.oid == other.oid
            && self.name == other.name
            && self.role == other.role
            && self.major == other.major
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TableSample {
    pub relation: String,
    pub key_columns: Vec<String>,
    pub keys: Vec<String>,
    pub total: u64,
    pub sampled: u64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub digest: String,
    pub tables: u32,
    pub columns: u32,
    pub constraints: u32,
    pub indexes: u32,
    pub rows: u64,
    pub sampled: u64,
    pub unsupported: Vec<String>,
    #[serde(default)]
    pub samples: Vec<TableSample>,
    #[serde(default)]
    public_objects: bool,
    contained_objects: bool,
    entries: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Archive {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub origin: Database,
    pub baseline: Manifest,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Difference {
    pub object: String,
    pub expected: String,
    pub observed: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Observation {
    pub kind: String,
    pub actual: Manifest,
    pub differences: Vec<Difference>,
}

const SETTINGS: &str = "SET LOCAL search_path=pg_catalog,pg_temp; SET LOCAL statement_timeout='60s'; SET LOCAL lock_timeout='4s'; SET LOCAL TimeZone='UTC'; SET LOCAL DateStyle='ISO,YMD'; SET LOCAL IntervalStyle=postgres; SET LOCAL bytea_output=hex; SET LOCAL extra_float_digits=3; SET LOCAL quote_all_identifiers=on; SET LOCAL row_security=off; SET LOCAL standard_conforming_strings=on";
async fn readonly(s: &mut Session) -> Result<&Client> {
    if s.transaction_status() != TransactionStatus::Idle {
        return Err(Error::new(
            "A dedicated idle database connection is required.",
        ));
    }
    let c = client(s)?;
    c.batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    c.batch_execute(SETTINGS).await?;
    Ok(c)
}
fn check_stop(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        Err(Error::new("The operation stopped before commit."))
    } else {
        Ok(())
    }
}
async fn stopped(stop: &AtomicBool) {
    while !stop.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
}
pub async fn probe(s: &mut Session) -> Result<Database> {
    if s.transaction_status() != TransactionStatus::Idle {
        return Err(Error::new(
            "Checking the database requires an idle connection.",
        ));
    }
    // Size estimation can wait for table DDL. Keep limits local to this read and
    // roll it back before returning the shared Explorer connection to its owner.
    let read = async {
        let tx = s
            .client
            .as_mut()
            .ok_or_else(|| Error::new("The database session is closed."))?
            .build_transaction()
            .read_only(true)
            .start()
            .await?;
        let result = async {
            tx.batch_execute("SET LOCAL lock_timeout='2s'; SET LOCAL statement_timeout='6s'")
                .await?;
            let mut db = identify(tx.client()).await?;
            tx.batch_execute("SET LOCAL search_path=pg_catalog,pg_temp")
                .await?;
            db.scale = scale(tx.client()).await?;
            Ok::<_, Error>(db)
        }
        .await;
        tx.rollback().await?;
        result
    };
    match tokio::time::timeout(Duration::from_secs(8), read).await {
        Ok(Err(mut e)) if matches!(e.sqlstate.as_deref(), Some("55P03" | "57014")) => {
            e.message =
                "The database inspection timed out. Check again when the database is available."
                    .into();
            Err(e)
        }
        Ok(result) => result,
        Err(_) => {
            s.retire();
            Err(Error::new(
                "The database did not respond to the inspection. Reopen the connection to try again.",
            ))
        }
    }
}
pub async fn dump(
    s: &mut Session,
    origin: &Database,
    access: &Access<'_>,
    tools: &Utilities,
    path: &Path,
    stop: &AtomicBool,
) -> Result<Archive> {
    // Scheduled backups and the CLI: nobody watches progress or chooses Stop, so a
    // pg_dump that sends nothing for `UNATTENDED_STALL` fails the run.
    dump_inner(
        s,
        origin,
        access,
        tools,
        path,
        stop,
        &no_progress,
        Some(stream::UNATTENDED_STALL),
    )
    .await
}
/// A backup that reports its progress. It has no time limit: it runs until it
/// completes, fails or `stop` is set.
pub async fn dump_with(
    s: &mut Session,
    origin: &Database,
    access: &Access<'_>,
    tools: &Utilities,
    path: &Path,
    stop: &AtomicBool,
    report: &(dyn Fn(&Progress) + Send + Sync),
) -> Result<Archive> {
    dump_inner(s, origin, access, tools, path, stop, report, None).await
}
#[allow(clippy::too_many_arguments)]
async fn dump_inner(
    s: &mut Session,
    origin: &Database,
    access: &Access<'_>,
    tools: &Utilities,
    path: &Path,
    stop: &AtomicBool,
    report: &(dyn Fn(&Progress) + Send + Sync),
    stall: Option<Duration>,
) -> Result<Archive> {
    let transport = s.transport.clone();
    let c = readonly(s).await?;
    // pg_dump reports this name; Stop finds its server session by it.
    let tag = format!("ds_backup_{}", uuid::Uuid::new_v4().simple());
    let utility = AtomicBool::new(false);
    let res = async {
        check_stop(stop)?;
        let mut actual = identify(c).await?;
        actual.scale = scale(c).await?;
        if let Some(reason) = actual.scale.beyond_design() {
            return Err(Error::new(&reason));
        }
        if !origin.same(&actual)
            || access.database != actual.name
            || access.user != actual.role
            || tools.major != actual.major
        {
            return Err(Error::new(
                "The backup source or installed utility changed. Review this database again.",
            ));
        }
        let snap: String = c
            .query_one("SELECT pg_export_snapshot()", &[])
            .await?
            .get(0);
        // The manifest's counts and samples read whole tables. Stop ends them, not a
        // time limit (ADR-016 revision 2).
        c.batch_execute("SET LOCAL statement_timeout = 0").await?;
        let baseline = capture(c).await?;
        utility.store(true, Ordering::Release);
        let (bytes, sha256) = utility::create(
            c, path, &snap, tools, access, &tag, stop, report, stall, transport,
        )
        .await?;
        Ok(Archive {
            path: path.to_owned(),
            bytes,
            sha256,
            origin: actual,
            baseline,
        })
    };
    let result = tokio::select! {
        biased;
        // A read-only transaction: cancel what runs on the server, then close. Dropping
        // the work ends the process.
        _=stopped(stop)=>{
            if utility.load(Ordering::Acquire) {
                cancel_utility(c, &tag).await;
            }
            s.settle(true);
            return Err(Error::new("The backup was stopped."))
        },
        r=res=>r
    };
    // The utility also ends itself when it sees the stop, or fails: its session may
    // still wait on the server.
    if result.is_err() && utility.load(Ordering::Acquire) {
        cancel_utility(c, &tag).await;
    }
    // A completed backup whose final ROLLBACK goes unanswered is still complete: its
    // transaction was read-only and its archive is already written and checked. The
    // session is retired.
    end(s, DUMP_END_WAIT).await?;
    result
}
/// How long ending a backup's read-only transaction waits for `ROLLBACK` to be answered
/// before the session is retired instead.
const DUMP_END_WAIT: Duration = crate::ROLLBACK_WAIT;
/// How long ending a restore's transaction before COMMIT waits for `ROLLBACK`. Rolling
/// back a restore removes the files of every relation it created and drops their pages
/// from shared buffers, so it takes longer the more the restore wrote, and archives have
/// no size limit. At the 256-table limit, PostgreSQL 16.16 on one Mac's SSD answered in
/// 0.035 to 0.05 seconds for 247 MB and 0.2 seconds for 2.2 GB, with 128 MB or 1 GB of
/// shared buffers: about 0.09 seconds per GB. Extrapolated linearly from those
/// measurements, 10 seconds would cover about 100 GB on that machine; the cost follows the
/// number of relation files and the storage more than the bytes, so other machines differ.
/// A larger or slower rollback is reported as not confirmed. A new restore of that
/// database is refused while the old transaction still holds its restore lock.
const RESTORE_END_WAIT: Duration = Duration::from_secs(10);
/// End the transaction of a backup, or of a restore before its commit step, whether it
/// completed, failed or was stopped. `ROLLBACK` is sent and its error returned as before,
/// so a session that answers is still idle and usable afterwards and a restore's rollback
/// is confirmed before this returns. Its answer is awaited for `wait` only. A session
/// whose `ROLLBACK` went unanswered cannot run another statement: its transaction state
/// is unknown, and the answer may still arrive and would be read as the answer to the
/// next one. It is retired, so the worker always ends. Returns whether PostgreSQL
/// confirmed the rollback.
async fn end(s: &mut Session, wait: Duration) -> Result<bool> {
    let c = client(s)?;
    match tokio::time::timeout(wait, c.batch_execute("ROLLBACK")).await {
        Ok(answer) => answer.map(|()| true).map_err(Error::from),
        Err(_) => {
            s.retire();
            Ok(false)
        }
    }
}
/// Ends a restore that sent no COMMIT, and makes its error say what is known: a rollback
/// it states as done is stated only once PostgreSQL confirmed it. Otherwise the
/// transaction may still be open on the server, holding its locks, until the server
/// notices that the connection is gone.
async fn end_restore(s: &mut Session, mut error: Error) -> Error {
    let note = match end(s, RESTORE_END_WAIT).await {
        Ok(true) => return error,
        Ok(false) => "The connection did not answer, so the rollback was not confirmed.",
        Err(_) => "PostgreSQL did not confirm the rollback.",
    };
    let known = error
        .message
        .strip_suffix(ROLLED_BACK)
        .unwrap_or(&error.message);
    error.message = format!("{known} No COMMIT was sent. {note}");
    error
}
/// How a restore error states a rollback as done.
const ROLLED_BACK: &str = " The transaction was rolled back.";
/// pg_dump has its own server session. Waiting for a lock, it reads nothing from its
/// connection, so it does not notice that its process ended until its lock wait times
/// out. Cancel its statement by the application name it reports.
async fn cancel_utility(c: &Client, tag: &str) {
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        c.execute(
            "SELECT pg_catalog.pg_cancel_backend(pid) FROM pg_catalog.pg_stat_activity \
             WHERE application_name OPERATOR(pg_catalog.=) $1 \
             AND usename OPERATOR(pg_catalog.=) current_user",
            &[&tag],
        ),
    )
    .await;
}
async fn admit(c: &Client, archive: &Archive, major: u32) -> Result<Database> {
    let db = identify(c).await?;
    if db.oid == archive.origin.oid && db.cluster == archive.origin.cluster {
        return Err(Error::new(
            "Select a restore database separate from the archive source.",
        ));
    }
    if major != db.major || db.major != archive.origin.major {
        return Err(Error::new(
            "The archive, target and utilities require compatible PostgreSQL majors.",
        ));
    }
    if !empty(c).await? {
        return Err(Error::new(
            "The selected target contains user objects. Choose an empty database.",
        ));
    }
    if archive.baseline.public_objects
        && !c
            .query_one("SELECT has_schema_privilege('public','CREATE')", &[])
            .await?
            .get::<_, bool>(0)
    {
        return Err(Error::new(
            "The archive contains public-schema objects. The selected role needs CREATE on public.",
        ));
    }
    let ok:bool=c.query_one("SELECT has_database_privilege(current_database(),'CREATE') AND NOT pg_is_in_recovery() AND current_setting('default_transaction_read_only')='off'", &[]).await?.get(0);
    if !ok {
        return Err(Error::new(
            "The restore role needs an available writable target with CREATE privilege in this database.",
        ));
    }
    Ok(db)
}
/// Check an archive and its restore target in a read-only transaction. The server limits
/// each statement to 60 seconds and each lock wait to 4, but nothing here bounds a
/// connection that stops answering: the caller must, and must drop the session then. The
/// desktop's restore admission does, within its inspection deadline.
pub async fn prepare(s: &mut Session, archive: &Archive, tools: &Utilities) -> Result<Database> {
    utility::check_bytes(archive).await?;
    let c = readonly(s).await?;
    let r = admit(c, archive, tools.major).await;
    c.batch_execute("ROLLBACK").await?;
    r
}
fn check_writer(tag: &str) -> Result<()> {
    if tag.is_empty()
        || tag.len() > 63
        || !tag
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        Err(Error::new("The restore writer identifier is invalid."))
    } else {
        Ok(())
    }
}
/// A physical standby shares its primary's system identifier, database oid, name
/// and roles, but its pg_stat_activity lists only its own backends and its data can
/// lag. Writer and verification reads therefore refuse a server in recovery, in the
/// same statement or transaction as the read they protect. Not covered: a promoted
/// copy (no longer in recovery) while the old primary still runs with the writer.
pub const STANDBY: &str =
    "This connection reaches a standby server. Verify through the primary server.";
fn primary_only(in_recovery: bool) -> Result<()> {
    if in_recovery {
        Err(Error::new(STANDBY))
    } else {
        Ok(())
    }
}
pub async fn writer_active(s: &mut Session, db: &Database, tag: &str) -> Result<bool> {
    check_writer(tag)?;
    if !db.same(&probe(s).await?) {
        return Err(Error::new(
            "The verification connection no longer identifies the restore target and role.",
        ));
    }
    let r = client(s)?.query_one("SELECT pg_catalog.pg_is_in_recovery(), EXISTS(SELECT FROM pg_catalog.pg_stat_activity WHERE datid=$1 AND usename=current_user AND application_name=$2 AND pid<>pg_catalog.pg_backend_pid())", &[&db.oid,&tag]).await?;
    primary_only(r.get(0))?;
    Ok(r.get(1))
}
pub async fn restore(
    s: &mut Session,
    target: &Database,
    tools: &Utilities,
    archive: &Archive,
    writer: &str,
    stop: &AtomicBool,
    on_commit: &(dyn Fn() -> bool + Send + Sync),
) -> Result<()> {
    restore_with(
        s,
        target,
        tools,
        archive,
        writer,
        stop,
        on_commit,
        &no_progress,
    )
    .await
}
/// A restore that reports its progress. The archive is checked completely before
/// anything is applied, then decoded again and applied statement by statement in
/// one transaction. It has no time limit: it runs until it completes, fails or
/// `stop` is set, and a stop before COMMIT rolls back: its error says when the rollback
/// was not confirmed.
#[allow(clippy::too_many_arguments)]
pub async fn restore_with(
    s: &mut Session,
    target: &Database,
    tools: &Utilities,
    archive: &Archive,
    writer: &str,
    stop: &AtomicBool,
    on_commit: &(dyn Fn() -> bool + Send + Sync),
    report: &(dyn Fn(&Progress) + Send + Sync),
) -> Result<()> {
    check_writer(writer)?;
    check_stop(stop)?;
    // Decode only bytes verified against the original app receipt. No network or
    // credentials are given to pg_restore. Nothing is applied before every
    // statement of the archive has passed the check.
    let scratch = utility::checked_scratch(archive, stop, report).await?;
    utility::check_decoded(&scratch, tools, stop, report).await?;
    if tools.major != target.major {
        return Err(Error::new(
            "The PostgreSQL utility major changed after target review.",
        ));
    }
    let apply = apply(
        s, target, archive, writer, stop, &scratch, tools, report, on_commit,
    )
    .await;
    apply.map_err(|mut e| {
        e.exit_code.get_or_insert(0);
        e
    })
}
#[allow(clippy::too_many_arguments)]
async fn apply(
    s: &mut Session,
    target: &Database,
    archive: &Archive,
    writer: &str,
    stop: &AtomicBool,
    scratch: &std::fs::File,
    tools: &Utilities,
    report: &(dyn Fn(&Progress) + Send + Sync),
    on_commit: &(dyn Fn() -> bool + Send + Sync),
) -> Result<()> {
    if s.transaction_status() != TransactionStatus::Idle {
        return Err(Error::new("Restore requires a dedicated idle writer."));
    }
    let c = client(s)?;
    c.query_one(
        "SELECT pg_catalog.set_config('application_name',$1,false)",
        &[&writer],
    )
    .await?;
    c.batch_execute("BEGIN").await?;
    let work = async {
        c.batch_execute(SETTINGS).await?;
        // Serialize DataStratum restores to this database across different app installations.
        if !c
            .query_one("SELECT pg_try_advisory_xact_lock(1146311250, 1)", &[])
            .await?
            .get::<_, bool>(0)
        {
            return Err(Error::new(
                "Another restore is using the selected database.",
            ));
        }
        if !target.same(&admit(c, archive, target.major).await?) {
            return Err(Error::new("The restore target changed after approval."));
        }
        utility::apply_decoded(c, scratch, tools, stop, report).await?;
        c.batch_execute(SETTINGS).await?;
        // Comparing reads whole tables; after hours of applying, a time limit here
        // would roll everything back. Stop ends it instead.
        c.batch_execute("SET LOCAL statement_timeout = 0").await?;
        if capture(c).await?.digest != archive.baseline.digest {
            return Err(Error::new(&format!(
                "The staged definitions or sampled rows differ from the archive.{ROLLED_BACK}"
            )));
        }
        check_stop(stop)
    };
    // COMMIT has not been sent: cancel the running statement, such as an index
    // build, so it does not keep its locks and the restore lock, then close.
    let result = tokio::select! { biased; _=stopped(stop)=>{ s.settle(true); return Err(Error::new("The native writer was closed before COMMIT.")); }, r=work=>r };
    if let Err(e) = result {
        return Err(end_restore(s, e).await);
    }
    if s.transaction_status() != TransactionStatus::Active || !on_commit() {
        // The commit step refuses a restore that was stopped, for example at exit.
        let refused = Error::new(if stop.load(Ordering::Acquire) {
            "The restore was stopped before COMMIT."
        } else {
            "The durable restore decision or target authority changed before COMMIT."
        });
        return Err(end_restore(s, refused).await);
    }
    s.wire.command.lock().expect("command tag").take();
    let commit = tokio::select! {
        r=c.batch_execute("COMMIT")=>Some(r),
        _=stopped(stop)=>None,
        _=tokio::time::sleep(Duration::from_secs(45))=>None,
    };
    let Some(commit) = commit else {
        s.retire();
        let mut e = Error::new(
            "The writer closed while COMMIT was pending. Verify the outcome from a fresh session.",
        );
        e.dispatched = true;
        return Err(e);
    };
    match commit {
        Ok(()) => {
            let tag = s.wire.command.lock().expect("command tag").take();
            match tag.as_deref() {
                Some("COMMIT") if s.transaction_status() == TransactionStatus::Idle => Ok(()),
                Some("ROLLBACK") => Err(Error::new(
                    "PostgreSQL rolled back the restore transaction.",
                )),
                _ => {
                    let mut e = Error::new(
                        "The writer did not acknowledge the restore commit. Verify the target.",
                    );
                    e.dispatched = true;
                    Err(e)
                }
            }
        }
        Err(native) => {
            // Connection exceptions and server shutdown can be reported with a SQLSTATE
            // even when the client cannot establish the transaction outcome.
            let confirmed_rejection = native.as_db_error().is_some_and(|db| {
                db.severity() == "ERROR"
                    && !db.code().code().starts_with("08")
                    && db.code().code() != "40003"
            }) && matches!(
                tokio::time::timeout(Duration::from_secs(2), c.check_connection()).await,
                Ok(Ok(()))
            ) && s.transaction_status() == TransactionStatus::Idle;
            let mut e = Error::from(native);
            e.dispatched = !confirmed_rejection;
            if e.dispatched {
                e.message =
                    "The PostgreSQL commit acknowledgement was lost. Verify from a fresh session."
                        .into()
            }
            Err(e)
        }
    }
}
/// Compare a restore target with an archive's manifest in a read-only transaction. The
/// server limits each statement to 60 seconds and each lock wait to 4, but nothing here
/// bounds a connection that stops answering: the caller must, and must drop the session
/// then. The desktop's verification does, within its inspection deadline.
pub async fn verify(s: &mut Session, target: &Database, archive: &Archive) -> Result<Observation> {
    let c = readonly(s).await?;
    let result = async {
        if !target.same(&identify(c).await?) {
            return Err(Error::new(
                "The fresh session does not identify the original target and role.",
            ));
        }
        primary_only(
            c.query_one("SELECT pg_catalog.pg_is_in_recovery()", &[])
                .await?
                .get(0),
        )?;
        let actual = capture(c).await?;
        let mut differences: Vec<Difference> = archive
            .baseline
            .entries
            .keys()
            .chain(actual.entries.keys())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|key| {
                let a = archive.baseline.entries.get(key);
                let b = actual.entries.get(key);
                (a != b).then(|| Difference {
                    object: key.clone(),
                    expected: a.cloned().unwrap_or_else(|| "Absent".into()),
                    observed: b.cloned().unwrap_or_else(|| "Absent".into()),
                })
            })
            .take(24)
            .collect();
        let same_coverage = archive.baseline.unsupported == actual.unsupported;
        if !same_coverage {
            differences.push(Difference {
                object: "Categories outside verified scope".into(),
                expected: archive.baseline.unsupported.join(", "),
                observed: actual.unsupported.join(", "),
            })
        }
        let kind = if !actual.contained_objects && archive.baseline.contained_objects {
            "empty"
        } else if actual.digest == archive.baseline.digest && same_coverage {
            if actual.unsupported.is_empty() && archive.baseline.unsupported.is_empty() {
                "match"
            } else {
                "partial"
            }
        } else if empty(c).await? {
            "empty"
        } else {
            "different"
        };
        Ok(Observation {
            kind: kind.into(),
            actual,
            differences,
        })
    }
    .await;
    c.batch_execute("ROLLBACK").await?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_check_names_every_limit_it_finds() {
        assert_eq!(Scale::default().beyond_design(), None);
        let within = Scale {
            tables: 256,
            definitions: 6_000,
            sampled_values: 10_000,
            rows: 50_000_000,
            ..Scale::default()
        };
        assert_eq!(within.beyond_design(), None);
        let reason = Scale {
            tables: 1_234,
            widest: 300,
            sampled_values: 12_800,
            ..within
        }
        .beyond_design()
        .unwrap();
        assert!(reason.contains("1,234 tables (at most 256)"), "{reason}");
        assert!(reason.contains("a table with 300 columns"), "{reason}");
        // Sampled values are estimated from statistics, so they only warn.
        assert!(!reason.contains("sampled"), "{reason}");
        // Rows alone never make a database too large.
        assert!(!reason.contains("rows"), "{reason}");
        assert_eq!(within.may_exceed(), None);
        let stale = Scale {
            sampled_values: 12_800,
            ..within
        };
        assert_eq!(stale.beyond_design(), None);
        let warning = stale.may_exceed().unwrap();
        assert!(
            warning.contains("about 12,800 sampled values, which with 6,000 definitions"),
            "{warning}"
        );
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
    }

    #[test]
    fn progress_says_what_ran_and_when_the_utility_is_idle() {
        let mut p = Progress {
            step: Step::Applying,
            bytes: 3 * 1024 * 1024 + 1,
            statements: 12_345,
            idle: None,
            server: None,
        };
        assert_eq!(
            p.describe(),
            "Applied 12,345 statements from 4 MiB of decoded SQL in the restore transaction."
        );
        p.step = Step::Dumping;
        p.idle = Some(Duration::from_secs(181));
        assert_eq!(
            p.describe(),
            "pg_dump has written 4 MiB. The utility has sent no data for 3 min. Keep waiting, or stop."
        );
        p.step = Step::Applying;
        p.idle = None;
        p.server = Some(Duration::from_secs(1_830));
        assert_eq!(
            p.describe(),
            "Applied 12,345 statements from 4 MiB of decoded SQL in the restore transaction. Waiting for PostgreSQL on statement 12,345 for 30 min."
        );
    }
}
