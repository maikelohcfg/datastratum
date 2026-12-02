use super::*;
use datastratum_core::ScheduleReview;

fn review(
    state: &State,
    folder: &Folder,
    snapshot: &Snapshot,
    workspace_id: &str,
    job_id: &str,
) -> Result<ScheduleReview> {
    let job = snapshot
        .jobs
        .iter()
        .find(|j| j.id == job_id)
        .ok_or("The scheduled job is no longer listed in this workspace.")?;
    let file = snapshot
        .files
        .iter()
        .find(|f| f.path == job.path)
        .ok_or(STALE)?;
    let overlay = state.overlay()?;
    let (trusted, _) = overlay.status(folder.identity(), &snapshot.fingerprint)?;
    let reference = snapshot
        .connections
        .iter()
        .find(|r| r.id == job.reference)
        .ok_or(STALE)?;
    let profile = overlay
        .mapping(folder.identity(), &job.reference)?
        .filter(|p| matches(p, &reference.driver, &reference.environment));
    let authority_id = if trusted && profile.is_some() {
        Some(overlay.schedule_authority(folder.identity(), &job.reference)?)
    } else {
        None
    };
    Ok(ScheduleReview {
        workspace_id: workspace_id.into(),
        folder_identity: folder.identity().into(),
        job_id: job.id.clone(),
        name: job.name.clone(),
        path: job.path.clone(),
        definition: file.content.clone(),
        workspace_fingerprint: snapshot.fingerprint.clone(),
        job_fingerprint: job.fingerprint.clone(),
        reference: job.reference.clone(),
        schema: job.schema.clone(),
        cron: job.cron.clone(),
        timezone: job.timezone.clone(),
        profile,
        trusted,
        authority_id,
    })
}

async fn current_profile<R: Runtime>(
    app: &AppHandle<R>,
    mut review: ScheduleReview,
) -> ScheduleReview {
    if let Some(profile) = &review.profile
        && portable_profile::lookup(&app.state::<Profiles>(), &profile.id)
            .await
            .ok()
            .as_ref()
            != Some(profile)
    {
        review.authority_id = None;
        review.profile = None;
    }
    review
}

/// Device-local history is bound to the selected physical directory. Reading
/// it does not require a shared job definition, trust, or a current mapping.
pub(crate) fn schedule_folder<R: Runtime>(
    app: &AppHandle<R>,
    workspace_id: &str,
) -> Result<String> {
    app.state::<PortableWorkspace>().inspection(|s| {
        let folder = s.active(workspace_id)?.folder.as_ref().ok_or(STALE)?;
        folder.is_current().map_err(|e| e.to_string())?;
        Ok(folder.identity().to_owned())
    })
}

pub(crate) async fn schedule_review<R: Runtime>(
    app: &AppHandle<R>,
    workspace_id: &str,
    job_id: &str,
) -> Result<(ScheduleReview, PathBuf)> {
    let (review, path) = app.state::<PortableWorkspace>().access(|s| {
        s.refresh(workspace_id)?;
        let a = s.active(workspace_id)?;
        let folder = a.folder.as_ref().ok_or(STALE)?;
        Ok((
            review(
                s,
                folder,
                a.snapshot.as_ref().ok_or(STALE)?,
                workspace_id,
                job_id,
            )?,
            folder.path().to_owned(),
        ))
    })?;
    Ok((current_profile(app, review).await, path))
}

pub(crate) async fn schedule_saved<R: Runtime>(
    app: &AppHandle<R>,
    path: &Path,
    folder_identity: &str,
    job_id: &str,
) -> Result<ScheduleReview> {
    let folder = Folder::open(path).map_err(|e| e.to_string())?;
    if folder.identity() != folder_identity {
        return Err(STALE.into());
    }
    let inspected = folder.inspect();
    let reviewed = app.state::<PortableWorkspace>().access(|s| {
        let snapshot = inspected.map_err(|e| {
            s.retire_trust(folder.identity(), TrustChange::FilesChanged)
                .err()
                .unwrap_or_else(|| e.to_string())
        })?;
        review(s, &folder, &snapshot, "", job_id)
    })?;
    Ok(current_profile(app, reviewed).await)
}

/// Serialize the local publication with device trust, mapping and profile revision.
pub(crate) fn with_schedule_authority<R: Runtime, T>(
    app: &AppHandle<R>,
    path: &Path,
    expected: &ScheduleReview,
    action: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let profile = expected
        .profile
        .as_ref()
        .filter(|_| expected.trusted && expected.authority_id.is_some())
        .ok_or(TRUST)?;
    portable_profile::with_profile(&app.state::<Profiles>(), profile, || {
        app.state::<PortableWorkspace>().access(|s| {
            let folder = Folder::open(path).map_err(|e| e.to_string())?;
            if folder.identity() != expected.folder_identity {
                return Err(STALE.into());
            }
            let snapshot = folder.inspect().map_err(|e| e.to_string())?;
            let now = review(
                s,
                &folder,
                &snapshot,
                &expected.workspace_id,
                &expected.job_id,
            )?;
            if now != *expected {
                return Err(STALE.into());
            }
            action()
        })
    })
}
