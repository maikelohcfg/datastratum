//! A custom PostgreSQL archive and its independently observed, bounded baseline.
//! The external dumper imports the same exported snapshot as the baseline. The
//! decoder never receives a writable database connection. The authenticated native
//! backend checks the target and applies its decoded SQL in one transaction.
mod catalog;
mod utility;

use crate::{Session, TransactionStatus};
use catalog::{capture, client, empty, identify};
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Database {
    pub cluster: String,
    pub oid: u32,
    pub name: String,
    pub role: String,
    pub major: u32,
    pub tables: u32,
    pub estimated_bytes: u64,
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
            identify(tx.client()).await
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
    let transport = s.transport.clone();
    let c = readonly(s).await?;
    let res = async {
        check_stop(stop)?;
        let actual = identify(c).await?;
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
        let baseline = capture(c).await?;
        let (bytes, sha256) =
            utility::create(c, path, &snap, tools, access, stop, transport).await?;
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
        _=stopped(stop)=>{s.retire();return Err(Error::new("The backup was stopped."))},
        _=tokio::time::sleep(Duration::from_secs(900))=>{s.retire();return Err(Error::new("The backup exceeded its execution deadline."))},
        r=res=>r
    };
    c.batch_execute("ROLLBACK").await?;
    result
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
    check_writer(writer)?;
    check_stop(stop)?;
    // Decode only bytes verified against the original app receipt. No network or
    // credentials are given to pg_restore. A partial decode can never be applied.
    let sql = tokio::select! {
        biased; _=stopped(stop)=>return Err(Error::new("The restore was stopped before database dispatch.")),
        _=tokio::time::sleep(Duration::from_secs(900))=>return Err(Error::new("Archive validation exceeded its time limit.")),
        checked=utility::restore_sql(archive, tools, stop)=>checked?
    };
    if tools.major != target.major {
        return Err(Error::new(
            "The PostgreSQL utility major changed after target review.",
        ));
    }
    let apply = apply(s, target, archive, writer, stop, &sql, on_commit).await;
    apply.map_err(|mut e| {
        e.exit_code = Some(0);
        e
    })
}
async fn apply(
    s: &mut Session,
    target: &Database,
    archive: &Archive,
    writer: &str,
    stop: &AtomicBool,
    sql: &str,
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
        c.batch_execute(sql).await?;
        c.batch_execute(SETTINGS).await?;
        if capture(c).await?.digest != archive.baseline.digest {
            return Err(Error::new(
                "The staged definitions or sampled rows differ from the archive. The transaction was rolled back.",
            ));
        }
        check_stop(stop)
    };
    let result = tokio::select! { biased; _=stopped(stop)=>{ s.retire(); return Err(Error::new("The native writer was closed before COMMIT.")); }, _=tokio::time::sleep(Duration::from_secs(300))=>{s.retire();return Err(Error::new("The restore exceeded its execution deadline before COMMIT."));}, r=work=>r };
    if let Err(e) = result {
        let _ = c.batch_execute("ROLLBACK").await;
        return Err(e);
    }
    if s.transaction_status() != TransactionStatus::Active || !on_commit() {
        let _ = c.batch_execute("ROLLBACK").await;
        return Err(Error::new(
            "The durable restore decision or target authority changed before COMMIT.",
        ));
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
