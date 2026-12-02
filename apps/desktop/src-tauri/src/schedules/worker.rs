use super::*;
use crate::backup_commands::routes;
use datastratum_postgres::snapshot;
use tokio::task::spawn_blocking;

pub(super) fn authority<R: Runtime, T>(
    app: &AppHandle<R>,
    c: &Config,
    action: impl FnOnce() -> Result<T>,
) -> Result<T> {
    portable_workspace::with_schedule_authority(app, &c.folder, &c.review, action)
}
async fn discover(major: u32) -> Result<pg::Utilities> {
    spawn_blocking(move || pg::discover(major))
        .await
        .map_err(|_| "PostgreSQL utility discovery stopped.")?
        .map_err(|e| e.message)
}
fn same_db(a: &pg::Database, b: &pg::Database) -> bool {
    a.cluster == b.cluster
        && a.oid == b.oid
        && a.name == b.name
        && a.role == b.role
        && a.major == b.major
}
pub(super) async fn prepare<R: Runtime>(
    app: &AppHandle<R>,
    review: ScheduleReview,
    folder: PathBuf,
    output: output::Destination,
) -> Result<Config> {
    portable_workspace::with_schedule_authority(app, &folder, &review, || Ok(()))?;
    let p = review.profile.as_ref().ok_or(STALE)?;
    let profiles = app.state::<Profiles>();
    let (_, endpoint, auth, _) = routes::profile(
        &profiles,
        Uuid::parse_str(&p.id).map_err(|_| STALE)?,
        Some(p.revision),
    )
    .await?;
    portable_workspace::with_schedule_authority(app, &folder, &review, || Ok(()))?;
    let mut conn = routes::open_connection(&profiles, &endpoint, &auth, false, true).await?;
    let origin = pg::probe(&mut conn.live.session)
        .await
        .map_err(|e| e.message)?;
    if origin.name != p.database || origin.role != endpoint.role {
        return Err(STALE.into());
    }
    let tools = discover(origin.major).await?;
    let c = Config {
        activation: id(),
        folder,
        review,
        output,
        auth,
        endpoint,
        origin,
        tools,
    };
    authority(app, &c, || {
        c.output.open()?;
        Ok(())
    })?;
    Ok(c)
}
pub(super) async fn inspect<R: Runtime>(
    app: &AppHandle<R>,
    c: &Config,
) -> Result<routes::Connection> {
    let mut fresh = portable_workspace::schedule_saved(
        app,
        &c.folder,
        &c.review.folder_identity,
        &c.review.job_id,
    )
    .await?;
    fresh.workspace_id.clone_from(&c.review.workspace_id);
    if fresh != c.review {
        return Err(STALE.into());
    }
    authority(app, c, || {
        c.output.open()?;
        Ok(())
    })?;
    if discover(c.origin.major).await? != c.tools {
        return Err(STALE.into());
    }
    authority(app, c, || Ok(()))?;
    let mut connection =
        routes::open_connection(&app.state::<Profiles>(), &c.endpoint, &c.auth, false, true)
            .await?;
    let origin = pg::probe(&mut connection.live.session)
        .await
        .map_err(|e| e.message)?;
    if !same_db(&origin, &c.origin) {
        return Err(STALE.into());
    }
    authority(app, c, || Ok(()))?;
    Ok(connection)
}

#[derive(Clone)]
pub(super) struct Finish {
    phase: &'static str,
    reason: Option<String>,
    sqlstate: Option<String>,
    exit: Option<i32>,
}
impl Finish {
    fn failed(reason: String) -> Self {
        Self {
            phase: "failed",
            reason: Some(reason),
            sqlstate: None,
            exit: None,
        }
    }
    fn pg(e: pg::Error) -> Self {
        Self {
            phase: "failed",
            reason: Some(e.message),
            sqlstate: e.sqlstate,
            exit: e.exit_code,
        }
    }
    fn publication(reason: String, possibly_published: bool) -> Self {
        let mut result = Self::failed(reason);
        if possibly_published {
            result.phase = "uncertain";
        }
        result
    }
    fn cancelled() -> Self {
        Self {
            phase: "cancelled",
            reason: Some("The worker stopped after cancellation was requested.".into()),
            sqlstate: None,
            exit: None,
        }
    }
}
impl From<String> for Finish {
    fn from(reason: String) -> Self {
        Self::failed(reason)
    }
}
pub(super) fn finish(s: &State, run: &str, end: &Finish) -> Result<()> {
    if !matches!(s.db()?.run(run)?.1.phase.as_str(), "running" | "cancelling") {
        return Ok(());
    }
    s.db()?.edit(run, |r| {
        if let Some(step) = r.steps.iter_mut().find(|step| step.phase == "running") {
            step.exit_code = end.exit;
            step.sqlstate = end.sqlstate.clone();
        }
        ledger::terminal(r, end.phase, end.reason.clone(), now()?)
    })
}
pub(super) async fn execute<R: Runtime>(
    app: AppHandle<R>,
    c: Config,
    run: String,
    stop: Arc<AtomicBool>,
) {
    let result = perform(&app, &c, &run, &stop).await;
    let finish_result = match result {
        Ok(()) => Finish {
            phase: "completed",
            reason: Some(
                "The custom archive passed its size, digest and table of contents checks.".into(),
            ),
            sqlstate: None,
            exit: None,
        },
        Err(mut e) => {
            if e.phase != "uncertain" && stop.load(Ordering::Acquire) {
                e = Finish::cancelled()
            }
            e
        }
    };
    let _ = app.state::<Schedules>().access(|s| {
        if finish(s, &run, &finish_result).is_err() {
            s.pending.insert(run, finish_result);
        } else {
            s.workers.remove(&run);
        }
        Ok(())
    });
}
fn step<R: Runtime>(
    app: &AppHandle<R>,
    run: &str,
    idx: usize,
    phase: &str,
    detail: Option<String>,
    exit: Option<i32>,
) -> Result<()> {
    app.state::<Schedules>().access(|s| {
        s.db()?.edit(run, |r| {
            if r.phase != "running" {
                return Err("Cancellation was requested.".into());
            }
            let x = r.steps.get_mut(idx).ok_or(PRIVATE)?;
            x.phase = phase.into();
            x.detail = detail;
            x.exit_code = exit;
            Ok(())
        })
    })
}
async fn stopped(stop: &AtomicBool) {
    while !stop.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(75)).await
    }
}
fn eligible<R: Runtime>(
    app: &AppHandle<R>,
    c: &Config,
    run: &str,
    stop: &AtomicBool,
) -> Result<()> {
    authority(app, c, || {
        app.state::<Schedules>().access(|s| {
            if s.exiting || stop.load(Ordering::Acquire) || s.db()?.run(run)?.1.phase != "running" {
                return Err("The run was stopped.".into());
            }
            Ok(())
        })
    })
}
async fn perform<R: Runtime>(
    app: &AppHandle<R>,
    c: &Config,
    run: &str,
    stop: &Arc<AtomicBool>,
) -> std::result::Result<(), Finish> {
    let mut db = tokio::select! {
        biased; _=stopped(stop)=>return Err(Finish::cancelled()),
        r=inspect(app,c)=>match r{Ok(db)=>db,Err(reason)=>{
            app.state::<Schedules>().access(|s|{let _=s.db()?.deactivate(&c.activation,"suspended",&reason);Ok(())})?;
            return Err(reason.into())
        }}
    };
    eligible(app, c, run, stop)?;
    step(app, run, 0, "running", None, None)?;
    let snap = tokio::select! {
        biased; _=stopped(stop)=>return Err(Finish::cancelled()),
        r=snapshot::capture(&mut db.live.session,&c.review.schema)=>r.map_err(|e|Finish{phase:"failed",reason:Some("The PostgreSQL schema snapshot could not be captured.".into()),sqlstate:e.sqlstate().map(str::to_owned),exit:None})?
    };
    if snap.database != c.origin.name
        || snap.database_oid != c.origin.oid
        || snap.role != c.origin.role
    {
        return Err(STALE.to_owned().into());
    }
    let snapshot = snapshot::PortableCapture::from(snap);
    eligible(app, c, run, stop)?;
    let staged = c.output.open()?.stage_snapshot(run, &snapshot)?;
    let detail = format!(
        "{} · SHA-256 {}",
        staged.path().display(),
        snapshot.fingerprint
    );
    let mut published = false;
    authority(app, c, || {
        app.state::<Schedules>().access(|s| {
            if stop.load(Ordering::Acquire) || s.exiting {
                return Err("The run stopped before publishing its snapshot.".into());
            }
            s.db()?.snapshot_pending(run, &snapshot.fingerprint)?;
            s.db()?.edit(run, |r| {
                r.steps[0].detail = Some(detail);
                Ok(())
            })?;
            staged.publish(&mut published)?;
            s.db()?.edit(run, |r| {
                r.steps[0].phase = "completed".into();
                Ok(())
            })
        })
    })
    .map_err(|reason| Finish::publication(reason, published))?;
    drop(staged);
    eligible(app, c, run, stop)?;
    step(app, run, 1, "running", None, None)?;
    let private = scratch::Area::new(&app.state::<Schedules>().dir)?;
    let port = db.live.tunnel.as_ref().map_or(db.endpoint.port, |t| t.port);
    let access = pg::Access {
        host: &db.host,
        hostaddr: db.live.tunnel.as_ref().map(|_| "127.0.0.1"),
        port,
        database: &db.endpoint.database,
        user: &db.endpoint.role,
        password: db.secret.as_ref().map(|s| s.expose()).unwrap_or_default(),
        ca_pem: db.ca.as_deref(),
    };
    let archive = pg::dump(
        &mut db.live.session,
        &c.origin,
        &access,
        &c.tools,
        &private.path().join("backup.dump"),
        stop,
    )
    .await
    .map_err(Finish::pg)?;
    drop(db);
    let evidence = ledger::Evidence {
        bytes: archive.bytes,
        sha256: archive.sha256.clone(),
    };
    eligible(app, c, run, stop)?;
    let bound = c.output.open()?;
    let path = archive.path.clone();
    let key = run.to_owned();
    let cancel = stop.clone();
    let e = evidence.clone();
    let staged = spawn_blocking(move || bound.stage(&path, &key, &e, &cancel))
        .await
        .map_err(|_| PRIVATE.to_owned())??;
    let archive_name = c.output.archive(run)?.to_string_lossy().into_owned();
    let mut attempted = false;
    authority(app, c, || {
        app.state::<Schedules>().access(|s| {
            if s.exiting || stop.load(Ordering::Acquire) {
                return Err("Cancellation was requested.".into());
            }
            let ledger = s.db()?;
            ledger.publishing(run, &evidence)?;
            ledger.edit(run, |r| {
                r.archive = Some(archive_name);
                Ok(())
            })?;
            staged.publish(&mut attempted)?;
            ledger.edit(run, |r| {
                r.steps[1].phase = "completed".into();
                r.steps[1].detail = Some(format!(
                    "{} bytes · SHA-256 {}",
                    archive.bytes, archive.sha256
                ));
                r.steps[1].exit_code = Some(0);
                Ok(())
            })
        })
    })
    .map_err(|reason| Finish::publication(reason, attempted))?;
    drop(staged);
    step(app, run, 2, "running", None, None)?;
    #[cfg(test)]
    if app.state::<Schedules>().access(|s| Ok(s.pause_verify))? {
        stopped(stop).await;
        return Err(Finish::cancelled());
    }
    check_archive(c, run, Some(&evidence), stop.clone(), private.path())
        .await?
        .ok_or_else(|| Finish::failed("The published archive is missing.".into()))?;
    step(
        app,
        run,
        2,
        "completed",
        Some("pg_restore read the archive table of contents.".into()),
        Some(0),
    )?;
    Ok(())
}
pub(super) async fn check_archive(
    c: &Config,
    run: &str,
    e: Option<&ledger::Evidence>,
    stop: Arc<AtomicBool>,
    scratch: &Path,
) -> std::result::Result<Option<()>, Finish> {
    let bound = c.output.open()?;
    let key = run.to_owned();
    let expected = e.cloned();
    let token = stop.clone();
    let scratch = scratch.to_owned();
    let copy = spawn_blocking(move || bound.read(&key, expected.as_ref(), &token, &scratch))
        .await
        .map_err(|_| PRIVATE.to_owned())??;
    let Some(copy) = copy else { return Ok(None) };
    let e = e.ok_or_else(|| PRIVATE.to_owned())?;
    let observed = pg::Archive {
        path: copy.path().to_owned(),
        bytes: e.bytes,
        sha256: e.sha256.clone(),
        origin: c.origin.clone(),
        baseline: Default::default(),
    };
    pg::verify_archive_toc(&observed, &c.tools, &stop)
        .await
        .map_err(Finish::pg)?;
    Ok(Some(()))
}
impl Finish {
    pub fn message(self) -> String {
        self.reason
            .unwrap_or_else(|| "The archive verification did not complete.".into())
    }
}
