use super::*;
use datastratum_core::MigrationVerification;
use datastratum_postgres::migration::Outcome;

async fn receipt(
    bound: &source::Bound,
    workbench: &Workbench,
    source: &DesignerSource,
    r: &journal::Record,
) -> Result<DesignerView> {
    let mut reader = bound.open().await?;
    bound.check_receipt(&mut reader, &r.plan).await?;
    bound.current(workbench, source).await?;
    let mut view = r.view.clone();
    view.source = source.clone();
    Ok(view)
}

async fn dispatch_guard(
    bound: &source::Bound,
    workbench: &Workbench,
    source: &DesignerSource,
    snapshots: &Snapshots,
    id: &str,
    hash: Option<String>,
) -> bool {
    if bound.current(workbench, source).await.is_err() {
        return false;
    }
    let Some(hash) = hash else { return true };
    journal::change(snapshots, bound.owner.clone(), id.to_owned(), move |r| {
        if r.view.phase != Phase::Applying {
            return Err(super::super::stale());
        }
        r.after_hash = Some(hash);
        r.view.phase = Phase::Committing;
        Ok(())
    })
    .await
    .is_ok()
}

#[tauri::command]
pub(crate) async fn pg_designer_status(
    workbench: crate::workspaces::Scoped<Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    source: DesignerSource,
    review_id: String,
) -> Result<DesignerView> {
    let bound = source::bind(&workbench, &source).await?;
    let slots = snapshots.designer.entries.lock().await;
    if let Some(r) = journal::read(&snapshots, bound.owner.clone(), review_id.clone())
        .await
        .map_err(local)?
    {
        drop(slots);
        return receipt(&bound, &workbench, &source, &r).await;
    }
    let entry = slots
        .iter()
        .find(|e| {
            e.view.source == source
                && e.view.review_id.as_ref() == Some(&review_id)
                && e.prepared
                    .as_ref()
                    .is_some_and(|p| Instant::now() < p.expires)
        })
        .ok_or_else(expired)?;
    bound.matches(&entry.baseline)?;
    Ok(entry.view.clone())
}

#[tauri::command]
pub(crate) async fn pg_designer_apply(
    workbench: crate::workspaces::Scoped<Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    source: DesignerSource,
    review_id: String,
) -> Result<DesignerView> {
    let bound = source::bind(&workbench, &source).await?;
    let uuid = super::super::uuid(&review_id).map_err(|_| stale())?;
    let (lease, listed, mut prepared) = {
        let mut slot = snapshots.designer.entries.lock().await;
        if let Some(r) = journal::read(&snapshots, bound.owner.clone(), review_id.clone())
            .await
            .map_err(local)?
        {
            return receipt(&bound, &workbench, &source, &r).await;
        }
        let position = slot
            .iter()
            .position(|e| e.view.source == source && e.view.review_id.as_ref() == Some(&review_id))
            .ok_or_else(expired)?;
        let entry = &mut slot[position];
        bound.matches(&entry.baseline)?;
        let prepared = entry
            .prepared
            .take()
            .filter(|p| Instant::now() < p.expires)
            .ok_or_else(expired)?;
        let lease = journal::lock(&snapshots.designer, uuid).map_err(local)?;
        // Listed before the journal says Applying and before its transaction starts, until
        // this apply returns: quitting asks about it.
        let listed = snapshots.designs.list(uuid, workbench.workspace().owner());
        let mut view = entry.view.clone();
        view.phase = Phase::Applying;
        journal::claim(
            &snapshots,
            bound.owner.clone(),
            entry.previous.clone(),
            prepared.plan.clone(),
            view,
        )
        .await
        .map_err(local)?;
        slot.remove(position);
        (lease, listed, prepared)
    };
    let outcome = designer::apply(&mut prepared.writer.session, &prepared.plan, |hash| {
        dispatch_guard(&bound, &workbench, &source, &snapshots, &review_id, hash)
    })
    .await;
    let (phase, error) = match outcome {
        Outcome::Rejected(e) | Outcome::Aborted(e) | Outcome::RolledBack(e) => {
            (Phase::Failed, Some(native(e)))
        }
        Outcome::Committed => (Phase::Committed, None),
        // The designer runs one transaction and never reports Partial. Treat it
        // conservatively as an outcome that needs a fresh verification.
        Outcome::CommitUnknown(e) | Outcome::Partial(e) => (Phase::Unknown, Some(native(e))),
    };
    drop(prepared);
    let view = journal::change(&snapshots, bound.owner.clone(), review_id, move |r| {
        r.view.phase = phase;
        r.view.error = error;
        Ok(())
    })
    .await
    .map_err(local)?;
    drop(lease);
    drop(listed);
    bound.current(&workbench, &source).await?;
    Ok(view)
}

#[tauri::command]
pub(crate) async fn pg_designer_verify(
    workbench: crate::workspaces::Scoped<Workbench>,
    snapshots: tauri::State<'_, Snapshots>,
    source: DesignerSource,
    review_id: String,
) -> Result<DesignerView> {
    let bound = source::bind(&workbench, &source).await?;
    let r = journal::read(&snapshots, bound.owner.clone(), review_id.clone())
        .await
        .map_err(local)?
        .ok_or_else(stale)?;
    if !matches!(
        r.view.phase,
        Phase::Unknown | Phase::Committed | Phase::Failed
    ) {
        return Err(problem(
            Kind::Busy,
            "The designer transaction is still running.",
        ));
    }
    let mut reader = bound.open().await?;
    bound.check_receipt(&mut reader, &r.plan).await?;
    let proof = designer::verify(&mut reader.session, &r.plan, r.after_hash.as_deref())
        .await
        .map_err(native);
    bound.current(&workbench, &source).await?;
    let mut view = journal::change(&snapshots, bound.owner, review_id, move |record| {
        if record.version != r.version {
            return Err(super::super::stale());
        }
        match proof {
            Ok(p) => {
                record.view.verification = match p.verification {
                    MigrationVerification::WriterActive => Verification::WriterActive,
                    MigrationVerification::Expected => Verification::Expected,
                    MigrationVerification::Baseline => Verification::Original,
                    MigrationVerification::Different => Verification::Different,
                    MigrationVerification::Unchecked => Verification::Unchecked,
                    MigrationVerification::Unavailable => Verification::Unavailable,
                };
                record.view.observed = p.baseline.as_ref().map(baseline);
            }
            Err(e) => {
                record.view.verification = Verification::Unavailable;
                record.view.observed = None;
                record.view.error = Some(e);
            }
        }
        Ok(())
    })
    .await
    .map_err(local)?;
    view.source = source;
    Ok(view)
}
