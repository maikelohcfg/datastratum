//! The unique claim and commit intent survive process failure and concurrent desktop instances.
use super::*;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub(super) struct WorkerLock {
    file: Option<fs::File>,
    path: PathBuf,
}
impl WorkerLock {
    fn path(directory: &Path, run: Uuid) -> PathBuf {
        directory.join(format!("migration-{run}.lock"))
    }
    pub(super) fn create(directory: &Path, run: Uuid) -> Result<Self> {
        let path = Self::path(directory, run);
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|_| storage())?;
        file.try_lock().map_err(|_| storage())?;
        Ok(Self {
            file: Some(file),
            path,
        })
    }
    pub(super) fn alive(directory: &Path, run: Uuid) -> Result<bool> {
        let path = Self::path(directory, run);
        let file = match fs::OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err(storage()),
        };
        match file.try_lock() {
            Ok(()) => Ok(false),
            Err(fs::TryLockError::WouldBlock) => Ok(true),
            Err(_) => Err(storage()),
        }
    }
}
impl Drop for WorkerLock {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}

fn encode<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|_| storage())
}
fn decode<T: serde::de::DeserializeOwned>(value: String) -> Result<T> {
    serde_json::from_str(&value).map_err(|_| storage())
}

fn active(s: Phase) -> bool {
    matches!(s, Phase::Running | Phase::Cancelling | Phase::Committing)
}
fn write(db: &Connection, s: &Status) -> Result<()> {
    let terminal_proof = matches!(
        s.verification,
        Verification::Expected | Verification::Baseline | Verification::Different
    );
    // A new reviewed pair may proceed after a definite outcome. The original
    // pair is always single-use. Only a possibly dispatched COMMIT needs this
    // cross-plan exclusion until a fresh independent observation is complete.
    let open = active(s.phase) || (s.phase == Phase::Unknown && !terminal_proof);
    let outcome =
        (!active(s.phase) && s.verification == Verification::Unchecked).then_some(&s.message);
    let n = db
        .execute(
            "UPDATE migration_runs SET status=?1,open_scope=?2,outcome_message=coalesce(outcome_message,?4) WHERE id=?3",
            params![encode(s)?, open, s.run_id, outcome],
        )
        .map_err(|_| storage())?;
    if n != 1 {
        return Err(stale());
    }
    Ok(())
}

pub(super) fn status(db: &Connection, key: &Pair) -> Result<Option<Status>> {
    let body: Option<String> = db
        .query_row(
            "SELECT status FROM migration_runs WHERE reference_id=?1 AND target_id=?2",
            params![key.0, key.1],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| storage())?;
    body.map(decode).transpose()
}

pub(super) async fn recover(snaps: &Snapshots, key: Pair) -> Result<Option<Status>> {
    let directory = snaps.apply.directory.clone();
    snaps.local()?.call(move |db| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|_| storage())?;
        let Some(mut s) = status(&tx, &key)? else { return Ok(None); };
        let run = uuid(s.run_id.as_deref().ok_or_else(storage)?)?;
        if active(s.phase) && !WorkerLock::alive(&directory, run)? {
            if s.phase == Phase::Committing {
                s.phase = Phase::Unknown;
                s.message = "The original desktop stopped while awaiting the commit reply. Verify from a fresh connection.".into();
            } else {
                s.phase = Phase::Failed;
                s.message = "The original desktop stopped before dispatching COMMIT. Verify the target from a fresh connection.".into();
            }
            write(&tx, &s)?;
        }
        tx.commit().map_err(|_| storage())?;
        Ok(Some(s))
    }).await
}

pub(super) async fn claim(
    snaps: &Snapshots,
    plan: Arc<Reviewed>,
    writer: Writer,
    s: Status,
) -> Result<(Status, bool)> {
    snaps.local()?.call(move |db| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|_|storage())?;
        if let Some(existing) = status(&tx, &s.pair())? {
            return Ok((existing, false));
        }
        comparison::migration::still_current(&tx, &plan.target)?;
        let scope = encode(&(&plan.host, plan.port, &plan.native.database, &plan.route,
            &plan.native.server, plan.native.database_oid, &plan.native.schema))?;
        let busy = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM migration_runs WHERE physical_scope=?1 AND open_scope=1)",
            [&scope], |row| row.get::<_,bool>(0)
        ).map_err(|_| storage())?;
        if busy {
            return Err(error(Kind::Denied,"A previous migration on this target still needs a fresh verification. Open its reviewed capture pair."));
        }
        tx.execute(
            "INSERT INTO migration_runs(id,reference_id,target_id,plan_hash,physical_scope,open_scope,status,writer,plan,script)
             VALUES(?1,?2,?3,?4,?5,1,?6,?7,?8,?9)",
            params![s.run_id, s.reference_id, s.target_id, s.plan_fingerprint, scope,
                encode(&s)?, encode(&writer)?, encode(plan.as_ref())?, plan.sql.as_bytes()]
        ).map_err(|_| storage())?;
        tx.commit().map_err(|_| storage())?;
        Ok((s, true))
    }).await
}

pub(super) async fn payload(snaps: &Snapshots, key: Pair) -> Result<Option<(Reviewed, Writer)>> {
    snaps
        .local()?
        .call(move |db| {
            let row: Option<(String, String)> = db
                .query_row(
                    "SELECT plan,writer FROM migration_runs WHERE reference_id=?1 AND target_id=?2",
                    params![key.0, key.1],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|_| storage())?;
            row.map(|(p, w)| Ok((decode(p)?, decode(w)?))).transpose()
        })
        .await
}

pub(super) async fn update<F>(
    snaps: &Snapshots,
    key: Pair,
    run: String,
    change: F,
) -> Result<Status>
where
    F: FnOnce(&Connection, &mut Status) -> Result<()> + Send + 'static,
{
    snaps
        .local()?
        .call(move |db| {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| storage())?;
            let mut s = status(&tx, &key)?.ok_or_else(stale)?;
            if s.run_id.as_deref() != Some(&run) {
                return Err(stale());
            }
            change(&tx, &mut s)?;
            write(&tx, &s)?;
            tx.commit().map_err(|_| storage())?;
            Ok(s)
        })
        .await
}

pub(super) fn put_proof(db: &Connection, run: &str, proof: &[(Section, Item)]) -> Result<()> {
    db.execute("DELETE FROM migration_observations WHERE run_id=?1", [run])
        .map_err(|_| storage())?;
    let mut counts = [0u32; 3];
    let mut statement = db
        .prepare_cached(
            "INSERT INTO migration_observations(run_id,section,ordinal,item) VALUES(?1,?2,?3,?4)",
        )
        .map_err(|_| storage())?;
    for (section, item) in proof {
        let (i, kind) = section_key(*section);
        statement
            .execute(params![run, kind, counts[i], encode(item)?])
            .map_err(|_| storage())?;
        counts[i] += 1;
    }
    Ok(())
}
fn section_key(s: Section) -> (usize, &'static str) {
    match s {
        Section::Steps => (0, "steps"),
        Section::Omissions => (1, "omissions"),
        Section::Unexpected => (2, "unexpected"),
    }
}
pub(super) async fn proof_page(
    snaps: &Snapshots,
    run: String,
    section: Section,
    offset: u32,
) -> Result<(Vec<Item>, Option<u32>)> {
    snaps.local()?.call(move |db|{
        let mut query=db.prepare_cached("SELECT item FROM migration_observations WHERE run_id=?1 AND section=?2 AND ordinal>=?3 ORDER BY ordinal LIMIT 33").map_err(|_|storage())?;
        let results=query.query_map(params![run,section_key(section).1,offset],|r|r.get::<_,String>(0)).map_err(|_|storage())?;
        let mut page=Vec::new();
        let mut bytes=0;
        for item in results {
            let item=item.map_err(|_|storage())?;
            if page.len()==32 || (bytes+item.len()>512*1024 && !page.is_empty()){return Ok((page.clone(),Some(offset+page.len() as u32)))}
            bytes+=item.len(); page.push(decode(item)?);
        }
        Ok((page,None))
    }).await
}

pub(super) async fn sql_page(
    snaps: &Snapshots,
    key: Pair,
    hash: String,
    offset: u32,
) -> Result<Option<MigrationSqlPage>> {
    snaps
        .local()?
        .call(move |db| {
            let row: Option<(String, u32, Vec<u8>)> = db
                .query_row(
                    "SELECT plan_hash,length(script),substr(script,?3,32768) FROM migration_runs
             WHERE reference_id=?1 AND target_id=?2",
                    params![key.0, key.1, i64::from(offset) + 1],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|_| storage())?;
            let Some((stored, len, bytes)) = row else {
                return Ok(None);
            };
            if stored != hash {
                return Err(stale());
            }
            if offset >= len {
                return Err(error(Kind::Invalid, "Invalid SQL byte offset."));
            }
            let chunk = match std::str::from_utf8(&bytes) {
                Ok(text) => text,
                Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 => {
                    std::str::from_utf8(&bytes[..e.valid_up_to()]).map_err(|_| storage())?
                }
                _ => {
                    return Err(error(
                        Kind::Invalid,
                        "Choose a valid UTF-8 SQL byte offset.",
                    ));
                }
            };
            let end = offset + chunk.len() as u32;
            Ok(Some(MigrationSqlPage {
                reference_id: key.0,
                target_id: key.1,
                plan_fingerprint: hash,
                offset,
                text: chunk.into(),
                next_offset: (end < len).then_some(end),
            }))
        })
        .await
}
