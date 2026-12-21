use super::*;
use portable_workspace::{schedule_folder, schedule_review, with_schedule_authority};

fn check_fingerprint(review: &ScheduleReview, fingerprint: &str) -> Result<()> {
    if !review.trusted
        || review.authority_id.is_none()
        || review.profile.is_none()
        || review.workspace_fingerprint != fingerprint
    {
        return Err(STALE.into());
    }
    Ok(())
}
fn scope(r: &ScheduleReview) -> (String, String) {
    (r.folder_identity.clone(), r.job_id.clone())
}
fn matches(a: &ScheduleReview, b: &ScheduleReview) -> bool {
    let mut old = a.clone();
    old.workspace_id.clone_from(&b.workspace_id);
    old == *b
}
fn view<R: Runtime>(app: &AppHandle<R>, r: ScheduleReview) -> Result<ScheduleView> {
    app.state::<Schedules>().access(|s| {
        let key = scope(&r);
        if s.reviews
            .get(&key)
            .is_some_and(|p| !matches(&p.config.review, &r))
        {
            s.reviews.remove(&key);
        }
        let mut phase = "inactive".to_owned();
        let mut reason = None;
        let mut next_at = None;
        let mut activation_id = None;
        let mut output_folder = None;
        if let Some(ledger::Activation {
            config: c,
            phase: old,
            reason: detail,
            next,
        }) = s.db()?.activation(&key.0, &key.1)?
        {
            phase = old;
            reason = detail;
            if phase == "active" && !matches(&c.review, &r) {
                phase = "suspended".into();
                reason = Some(STALE.into());
                s.db()?.deactivate(&c.activation, &phase, STALE)?;
            }
            if phase == "active" {
                next_at = Some(timing::iso(next)?);
            }
            activation_id = Some(c.activation);
            output_folder = Some(c.output.path.to_string_lossy().into_owned());
        }
        let review_id = s.reviews.get(&key).map(|p| {
            output_folder = Some(p.config.output.path.to_string_lossy().into_owned());
            p.id.clone()
        });
        let runs = s.db()?.runs(&key.0, &key.1)?;
        Ok(ScheduleView {
            review: r,
            phase,
            reason,
            next_at,
            output_folder,
            activation_id,
            review_id,
            runs,
        })
    })
}
#[tauri::command]
pub(crate) fn schedule_history_jobs<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
    after: Option<String>,
) -> Result<Vec<datastratum_core::PortableJob>> {
    let folder = schedule_folder(&app, &workspace_id)?;
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::Schedules,
        datastratum_core::UsageEngine::Postgresql,
    );
    app.state::<Schedules>().access(|s| {
        s.db()?
            .history_jobs(&folder, after.as_deref().unwrap_or(""))
    })
}

async fn current_or_history<R: Runtime>(
    app: &AppHandle<R>,
    workspace: &str,
    job: &str,
) -> Result<ScheduleView> {
    let issue = match schedule_review(app, workspace, job).await {
        Ok((r, _)) => return view(app, r),
        Err(e) => e,
    };
    let folder = schedule_folder(app, workspace)?;
    app.state::<Schedules>().access(|s|{
        let ledger=s.db()?;
        let old=ledger.activation(&folder,job)?.ok_or(issue)?;
        let mut review=old.config.review;
        if review.folder_identity!=folder || review.job_id!=job{return Err(STALE.into());}
        review.workspace_id=workspace.to_owned();
        // Even an unchanged historical fingerprint never confers activation authority.
        review.trusted=false;
        review.authority_id=None;
        Ok(ScheduleView{
            review,phase:"historical".into(),reason:Some("The current workspace definition is unavailable. This device retains the previously activated schedule and its run receipts.".into()),
            next_at:None,review_id:None,activation_id:matches!(old.phase.as_str(),"active"|"suspended").then_some(old.config.activation),
            output_folder:Some(old.config.output.path.to_string_lossy().into_owned()),runs:ledger.runs(&folder,job)?
        })
    })
}

#[tauri::command]
pub(crate) async fn schedule_view<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
    job_id: String,
) -> Result<ScheduleView> {
    current_or_history(&app, &workspace_id, &job_id).await
}
/// Get the immutable definition and mapped profile that the original worker saw.
#[tauri::command]
pub(crate) async fn schedule_run_review<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
    job_id: String,
    run_id: String,
) -> Result<ScheduleReview> {
    let folder = schedule_folder(&app, &workspace_id)?;
    app.state::<Schedules>().access(|s| {
        let mut original = s.db()?.run(&run_id)?.0.review;
        if original.folder_identity != folder || original.job_id != job_id {
            return Err(STALE.into());
        }
        original.workspace_id = workspace_id;
        Ok(original)
    })
}
#[tauri::command]
pub(crate) async fn schedule_choose_output(
    app: AppHandle,
    window: tauri::WebviewWindow,
    workspace_id: String,
    job_id: String,
    fingerprint: String,
) -> Result<Option<ScheduleView>> {
    let (r, folder) = schedule_review(&app, &workspace_id, &job_id).await?;
    check_fingerprint(&r, &fingerprint)?;
    let Some(path) = crate::export_picker::choose_schedule_folder(window).await? else {
        return Ok(None);
    };
    selected(&app, r, folder, path).await.map(Some)
}
pub(super) async fn selected<R: Runtime>(
    app: &AppHandle<R>,
    r: ScheduleReview,
    folder: PathBuf,
    path: PathBuf,
) -> Result<ScheduleView> {
    with_schedule_authority(app, &folder, &r, || Ok(()))?;
    let dest = output::Destination::select(&path, &folder)?;
    if !output::outside(&dest.path, &app.state::<Schedules>().dir)? {
        return Err("Choose an output folder outside private application state.".into());
    }
    let c = worker::prepare(app, r.clone(), folder.clone(), dest).await?;
    with_schedule_authority(app, &folder, &r, || {
        app.state::<Schedules>().access(|s| {
            if s.closing {
                return Err("The desktop is closing.".into());
            }
            let key = scope(&r);
            if s.db()?
                .activation(&key.0, &key.1)?
                .is_some_and(|a| a.phase == "active")
            {
                return Err("Disable the active schedule before changing its activation.".into());
            }
            if s.reviews.len() >= 16 && !s.reviews.contains_key(&key) {
                return Err("Finish an existing schedule activation review first.".into());
            }
            s.reviews.insert(
                key,
                Preview {
                    config: c,
                    id: id(),
                    at: Instant::now(),
                },
            );
            Ok(())
        })
    })?;
    view(app, r)
}
#[tauri::command]
pub(crate) async fn schedule_enable<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
    job_id: String,
    fingerprint: String,
    review_id: String,
    consent: bool,
) -> Result<ScheduleView> {
    if !consent {
        return Err("Confirm the reviewed local schedule activation.".into());
    }
    let (r, folder) = schedule_review(&app, &workspace_id, &job_id).await?;
    check_fingerprint(&r, &fingerprint)?;
    let key = scope(&r);
    let schedules = app.state::<Schedules>();
    let c = schedules.access(|s| {
        s.reviews
            .get(&key)
            .filter(|p| p.id == review_id && p.config.review == r)
            .map(|p| p.config.clone())
            .ok_or_else(|| STALE.into())
    })?;
    worker::inspect(&app, &c).await?;
    with_schedule_authority(&app, &folder, &r, || {
        schedules.access(|s| {
            c.output.open()?;
            if s.closing
                || s.reviews.get(&key).is_none_or(|p| p.id != review_id)
                || s.db()?
                    .activation(&key.0, &key.1)?
                    .is_some_and(|a| a.phase == "active")
            {
                return Err(STALE.into());
            }
            s.db()?.enable(&c, now()?)?;
            s.reviews.remove(&key);
            Ok(())
        })
    })?;
    view(&app, r)
}
#[tauri::command]
pub(crate) async fn schedule_disable<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
    job_id: String,
    activation_id: String,
) -> Result<ScheduleView> {
    let folder = schedule_folder(&app, &workspace_id)?;
    app.state::<Schedules>().access(|s| {
        let key = (folder.clone(), job_id.clone());
        let c = s.db()?.activation(&folder, &job_id)?.ok_or(STALE)?.config;
        if c.activation != activation_id {
            return Err(STALE.into());
        }
        s.db()?.deactivate(
            &activation_id,
            "disabled",
            "Future occurrences have been disabled on this device.",
        )?;
        s.reviews.remove(&key);
        Ok(())
    })?;
    current_or_history(&app, &workspace_id, &job_id).await
}
#[tauri::command]
pub(crate) async fn schedule_cancel<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
    job_id: String,
    run_id: String,
) -> Result<ScheduleView> {
    let folder = schedule_folder(&app, &workspace_id)?;
    app.state::<Schedules>().access(|s| {
        let (c, receipt, _) = s.db()?.run(&run_id)?;
        if c.review.folder_identity != folder
            || c.review.job_id != job_id
            || !matches!(receipt.phase.as_str(), "running" | "cancelling")
        {
            return Err(STALE.into());
        }
        let stop = s
            .workers
            .get(&run_id)
            .ok_or("The worker has already ended.")?;
        s.db()?.edit(&run_id, |r| {
            r.phase = "cancelling".into();
            Ok(())
        })?;
        stop.store(true, Ordering::Release);
        Ok(())
    })?;
    current_or_history(&app, &workspace_id, &job_id).await
}
#[tauri::command]
pub(crate) async fn schedule_verify<R: Runtime>(
    app: AppHandle<R>,
    workspace_id: String,
    job_id: String,
    run_id: String,
) -> Result<ScheduleView> {
    let folder = schedule_folder(&app, &workspace_id)?;
    let schedules = app.state::<Schedules>();
    let (c, e, snapshot) = schedules.access(|s| {
        let (c, run, e) = s.db()?.run(&run_id)?;
        if c.review.folder_identity != folder
            || c.review.job_id != job_id
            || run.phase != "uncertain"
            || s.workers.contains_key(&run_id)
        {
            return Err("Wait for the original worker to end before checking its output.".into());
        }
        Ok((c, e, s.db()?.snapshot_digest(&run_id)?))
    })?;
    // Checking a completed or absent local file needs no connection credentials.
    let scratch = scratch::Area::new(&schedules.dir)?;
    let checked = worker::check_archive(
        &c,
        &run_id,
        e.as_ref(),
        Arc::new(AtomicBool::new(false)),
        scratch.path(),
    )
    .await
    .map_err(worker::Finish::message)?;
    let reason = if checked.is_some() {
        "The original worker has ended. Its archive bytes and table of contents were verified."
    } else {
        "The original worker has ended. No final archive was present at the original output."
    };
    let folder = c.output.open()?;
    let mut reason = reason.to_owned();
    if let Some(digest) = snapshot {
        reason.push_str(if folder.snapshot_present(&run_id, &digest)? {
            " The original schema snapshot fingerprint was verified."
        } else {
            " The recorded schema snapshot was absent."
        });
    }
    folder.discard_partial(&run_id)?;
    schedules.access(|s| s.db()?.observe(&run_id, reason))?;
    current_or_history(&app, &workspace_id, &job_id).await
}
/// The page of `caller` shows the scheduled-run close question `ticket`: the runs in
/// progress, or `None` when it must not show it, because DataStratum already asked
/// natively or the ticket is not the open question.
#[tauri::command]
pub(crate) async fn schedule_closing<R: Runtime>(
    app: AppHandle<R>,
    caller: crate::workbench_windows::WindowOwner,
    ticket: String,
) -> Result<Option<Vec<String>>> {
    use crate::workbench_windows::schedule_exit;
    if schedule_exit::acknowledge(&app, caller.label(), &ticket).is_none() {
        return Ok(None);
    }
    app.state::<Schedules>()
        .access(|s| Ok(Some(s.workers.keys().cloned().collect())))
}
/// The scheduled-run close question open for `caller`'s page, for a page that starts
/// while it is open: after a reload, the question it was sent went to the old page.
#[tauri::command]
pub(crate) fn schedule_close_pending<R: Runtime>(
    app: AppHandle<R>,
    caller: crate::workbench_windows::WindowOwner,
) -> Option<datastratum_core::ScheduleCloseQuestion> {
    crate::workbench_windows::schedule_exit::pending(&app, caller.label())
}
/// The page's answer to the scheduled-run close question `ticket`. Only the first answer
/// to the open question is carried out: a later **Keep desktop open** does nothing, and a
/// later stop is refused and stops nothing.
#[tauri::command]
pub(crate) async fn schedule_shutdown<R: Runtime>(
    app: AppHandle<R>,
    caller: crate::workbench_windows::WindowOwner,
    ticket: String,
    mode: datastratum_core::ScheduleShutdownMode,
) -> Result<()> {
    use crate::workbench_windows::schedule_exit;
    use datastratum_core::ScheduleShutdownMode;
    crate::workbench_windows::require_exit_review_owner(&app, &caller)?;
    if !schedule_exit::decide(&app, caller.label(), &ticket, mode)? {
        return Ok(());
    }
    let schedules = app.state::<Schedules>();
    match mode {
        ScheduleShutdownMode::KeepOpen => {
            schedule_exit::keep_running(&app, caller.label());
            Ok(())
        }
        ScheduleShutdownMode::LeaveUncertain => schedules.access(|s| {
            let runs = s.workers.keys().cloned().collect::<Vec<_>>();
            s.db()?.interrupt(&runs)?;
            s.closing = true;
            s.exiting = true;
            for stop in s.workers.values() {
                stop.store(true, Ordering::Release)
            }
            Ok(())
        }),
        ScheduleShutdownMode::CancelWait => {
            let cancelled = async {
                schedules.access(|s| {
                    s.closing = true;
                    for (run, stop) in &s.workers {
                        if matches!(s.db()?.run(run)?.1.phase.as_str(), "running" | "cancelling") {
                            s.db()?.edit(run, |r| {
                                r.phase = "cancelling".into();
                                Ok(())
                            })?;
                        }
                        stop.store(true, Ordering::Release);
                    }
                    Ok(())
                })?;
                loop {
                    if schedules.access(|s| Ok(s.workers.is_empty()))? {
                        return Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            .await;
            schedule_exit::waited(&app, caller.label(), &ticket);
            cancelled
        }
    }
}
