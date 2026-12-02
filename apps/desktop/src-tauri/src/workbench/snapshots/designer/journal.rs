//! Admission, COMMIT intent and observation updates use the existing private SQLite store.
use super::super::{Result, lease::WorkerLock, stale, storage};
use super::{DesignerView, Kind, Phase, Plan, Runtime, Snapshots, Verification, problem};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

pub(super) struct Record {
    pub version: u32,
    pub view: DesignerView,
    pub plan: Plan,
    pub after_hash: Option<String>,
}

fn load(db: &Connection, owner: &str, id: Option<&str>) -> Result<Option<Record>> {
    let sql = "SELECT id,version,plan,view,after_hash FROM designer_runs WHERE owner=?1 AND (?2 IS NULL OR id=?2) ORDER BY seq DESC LIMIT 1";
    let Some((id, version, plan, view, after_hash)) = db
        .query_row(sql, params![owner, id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get(4)?,
            ))
        })
        .optional()
        .map_err(|_| storage())?
    else {
        return Ok(None);
    };
    let view: DesignerView = serde_json::from_str(&view).map_err(|_| storage())?;
    let plan: Plan = serde_json::from_str(&plan).map_err(|_| storage())?;
    if view.review_id.as_deref() != Some(&id)
        || view.sql != plan.sql
        || view.draft.as_ref() != Some(&plan.draft)
        || view.baseline != super::baseline(&plan.baseline)
        || view.source.database != plan.baseline.database
        || view.source.schema != plan.baseline.schema
        || view.source.table != plan.baseline.table
    {
        return Err(storage());
    }
    Ok(Some(Record {
        version,
        view,
        plan,
        after_hash,
    }))
}

fn update(db: &Connection, r: &Record) -> Result<()> {
    let view = serde_json::to_string(&r.view).map_err(|_| storage())?;
    let changed=db.execute("UPDATE designer_runs SET view=?1, after_hash=?2,version=version+1 WHERE id=?3 AND version=?4",params![view,r.after_hash,r.view.review_id,r.version]).map_err(|_|storage())?;
    if changed != 1 {
        return Err(stale());
    }
    Ok(())
}

pub(super) async fn read(
    snaps: &Snapshots,
    owner: String,
    id: Option<String>,
) -> Result<Option<Record>> {
    let directory = snaps.designer.directory.clone();
    snaps.local()?.call(move |db| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|_| storage())?;
        let mut record = load(&tx, &owner, id.as_deref())?;
        if let Some(r) = record.as_mut() && matches!(r.view.phase, Phase::Applying | Phase::Committing) {
            let id = Uuid::parse_str(r.view.review_id.as_deref().ok_or_else(storage)?).map_err(|_| storage())?;
            if !WorkerLock::alive(&directory, "designer", id)? {
                let (phase, message) = if r.view.phase == Phase::Committing {
                    (Phase::Unknown, "The desktop lost the commit acknowledgement. Verify from a fresh connection.")
                } else {
                    (Phase::Failed, "The writer stopped before COMMIT was dispatched.")
                };
                r.view.phase = phase;
                r.view.error = Some(problem(Kind::Unavailable, message));
                update(&tx, r)?;
                r.version += 1;
            }
        }
        tx.commit().map_err(|_| storage())?;
        Ok(record)
    }).await
}

pub(super) async fn claim(
    snaps: &Snapshots,
    owner: String,
    previous: Option<String>,
    plan: Plan,
    view: DesignerView,
) -> Result<()> {
    snaps
        .local()?
        .call(move |db| {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| storage())?;
            let latest = load(&tx, &owner, None)?;
            if latest.as_ref().and_then(|r| r.view.review_id.as_ref()) != previous.as_ref()
                || latest.as_ref().is_some_and(|r| !may_start(&r.view))
            {
                return Err(stale());
            }
            tx.execute(
                "INSERT INTO designer_runs(id,owner,plan,view) VALUES(?1,?2,?3,?4)",
                params![
                    view.review_id,
                    owner,
                    serde_json::to_string(&plan).map_err(|_| storage())?,
                    serde_json::to_string(&view).map_err(|_| storage())?
                ],
            )
            .map_err(|_| storage())?;
            tx.commit().map_err(|_| storage())
        })
        .await
}

pub(super) async fn change(
    snaps: &Snapshots,
    owner: String,
    id: String,
    action: impl FnOnce(&mut Record) -> Result<()> + Send + 'static,
) -> Result<DesignerView> {
    snaps
        .local()?
        .call(move |db| {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| storage())?;
            let mut r = load(&tx, &owner, Some(&id))?.ok_or_else(stale)?;
            action(&mut r)?;
            update(&tx, &r)?;
            tx.commit().map_err(|_| storage())?;
            Ok(r.view)
        })
        .await
}

pub(super) fn may_start(view: &DesignerView) -> bool {
    view.phase == Phase::Failed
        || (matches!(view.phase, Phase::Committed | Phase::Unknown)
            && matches!(
                view.verification,
                Verification::Expected | Verification::Original | Verification::Different
            ))
}

pub(super) fn lock(runtime: &Runtime, id: Uuid) -> Result<WorkerLock> {
    WorkerLock::create(&runtime.directory, "designer", id)
}
