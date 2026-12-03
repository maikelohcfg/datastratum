use super::*;
use datastratum_postgres::row_proposal::{self, Failure, Observation, Outcome};

pub(super) struct Work {
    pub audit: Audit,
    pub source: Arc<ChangeSource>,
    pub session: String,
    pub replacement: String,
    pub writer_key: i64,
    pub job: String,
}

async fn execute<R: Runtime>(
    app: &AppHandle<R>,
    op: &Work,
) -> Result<(&'static str, Option<String>)> {
    let clients = app.state::<McpClients>();
    let w = app
        .state::<crate::workspaces::Workspaces>()
        .for_session(&op.source.target.session_id)
        .await;
    let p = app.state::<Profiles>();
    clients.access(|r, _| r.change(&op.session, &op.audit.grant).map(|_| ()))?;
    let mut live = op.source.connect_writer(&w, &p).await?;
    let prepared = match row_proposal::stage(
        &mut live.session,
        &op.source.native,
        &op.source.guard,
        &op.replacement,
        op.writer_key,
    )
    .await
    {
        Ok(prepared) => prepared,
        Err(Failure::Conflict) => return Ok(("conflict", None)),
        Err(Failure::Rejected(e)) => return Err(e),
    };
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    {
        let pause = clients.change_gate.lock().unwrap().take();
        if let Some((arrived, release)) = pause {
            let _ = arrived.send(());
            let _ = release.await;
        }
    }
    let commit = op
        .source
        .with_authority(&w, &p, || {
            clients.access(|r, _| {
                let g = r.change(&op.session, &op.audit.grant)?;
                if g.view.phase != "running" || g.view.job_id.as_ref() != Some(&op.job) {
                    return Err(CHANGED.into());
                }
                let deadline = g.deadline.clone();
                prepared.ready_to_dispatch()?;
                r.store.advance_job(
                    &op.job,
                    "checking",
                    "dispatching",
                    &op.audit,
                    "Staging commit dispatch recorded",
                    None,
                )?;
                // The journal may have blocked on disk. Check the exact grant clock a
                // final time while native authorization and revocation remain locked.
                let time_left = clients
                    .clock
                    .now()
                    .is_ok_and(|now| clients.clock.remaining(&deadline, now) > 0);
                if !time_left {
                    return Ok(Err(row_proposal::DispatchFailure::BeforeEnqueue(
                        CHANGED.into(),
                    )));
                }
                Ok(prepared.dispatch())
            })
        })
        .await?;
    let outcome = match commit {
        Ok(commit) => commit.finish().await,
        Err(row_proposal::DispatchFailure::BeforeEnqueue(e)) => {
            return Ok(("denied", sqlstate(&e)));
        }
        Err(row_proposal::DispatchFailure::Uncertain(_)) => return Ok(("unknown", None)),
    };
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    if clients
        .lose_change
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        return Ok(("unknown", None));
    }
    Ok(match outcome {
        Outcome::Committed => ("committed", None),
        Outcome::RolledBack(e) => ("failed", sqlstate(&e)),
        Outcome::Unknown => ("unknown", None),
    })
}

fn sqlstate(diagnostic: &str) -> Option<String> {
    let (_, suffix) = diagnostic.rsplit_once("[SQLSTATE ")?;
    let code = suffix.strip_suffix("].")?;
    (code.len() == 5
        && code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
    .then(|| code.to_owned())
}
/// Once the native outcome is known, retain it independently of both the client
/// transport and the writeability of the receipt journal. At most 256 admitted
/// jobs may exist in that journal; future admission stops when storage is full.
pub(in crate::mcp_clients) struct Finish {
    pub audit: Audit,
    pub native: Option<&'static str>,
    pub code: Option<String>,
}
impl Registry {
    pub(in crate::mcp_clients) fn retry_job_receipts(&mut self) {
        for (job, outcome) in std::mem::take(&mut self.changes.finishing) {
            if self.save_job_outcome(&job, &outcome).is_err() {
                self.changes.finishing.insert(job, outcome);
            }
        }
    }
    fn save_job_outcome(&mut self, job: &str, outcome: &Finish) -> Result<()> {
        let phase = self.store.job_phase(job)?;
        let next = match (phase.as_str(), outcome.native) {
            ("dispatching", Some("committed")) => "committed",
            ("dispatching", Some("failed")) => "failed",
            ("dispatching", Some("denied")) => "denied",
            ("dispatching", _) => "unknown",
            ("checking", Some("conflict")) => "conflict",
            ("checking", _) => "denied",
            _ => phase.as_str(), // A previous SQLite commit may already have succeeded.
        };
        if next != phase {
            let event = match next {
                "committed" => "Staging commit acknowledged",
                "failed" => "Staging transaction rolled back",
                "unknown" => "Staging commit outcome unknown",
                "conflict" => "Staging row conflicted; no commit",
                "denied" => "Staging job stopped before dispatch",
                _ => return Err(CHANGED.into()),
            };
            self.store.advance_job(
                job,
                &phase,
                next,
                &outcome.audit,
                event,
                outcome.code.as_deref(),
            )?;
        }
        if let Some(g) = self.changes.grants.get_mut(&outcome.audit.grant) {
            g.view.phase = next.into()
        }
        Ok(())
    }
}
pub(super) async fn run<R: Runtime>(app: AppHandle<R>, op: Work) {
    let (native, code) = match tokio::time::timeout(TOOL_LIMIT, execute(&app, &op)).await {
        Ok(Ok((phase, code))) => (Some(phase), code),
        Ok(Err(e)) => (None, sqlstate(&e)),
        Err(_) => (None, None),
    };
    let clients = app.state::<McpClients>();
    {
        // Register in memory before any fallible journal/pruning work. A client
        // disconnect has no bearing on recording a known writer outcome.
        let Ok(mut inner) = clients.inner.lock() else {
            return;
        };
        let Some(r) = inner.as_mut() else { return };
        r.changes.finishing.insert(
            op.job.clone(),
            Finish {
                audit: op.audit,
                native,
                code,
            },
        );
        r.retry_job_receipts();
    }
    if native == Some("conflict") {
        // A transient journal failure can also surface on this access. The durable
        // conflict receipt keeps manual verification available after recovery.
        let _ = verify(&app, &op.job).await;
    }
}

pub(super) async fn verify<R: Runtime>(app: &AppHandle<R>, job: &str) -> Result<()> {
    let clients = app.state::<McpClients>();
    let _permit = clients
        .readers
        .try_acquire()
        .map_err(|_| "Other local verification reads are in progress.")?;
    let (phase, recovery) = clients.access(|r, _| r.store.recover_job(job))?;
    let result = recovery
        .source
        .verify(&app.state::<Profiles>(), recovery.writer_key)
        .await;
    let (observation, value) = match result {
        Ok(Observation::WriterActive) => ("busy", None),
        Ok(Observation::Missing) => ("missing", None),
        Ok(Observation::Value(v)) => {
            let state = if v == recovery.replacement {
                "intended"
            } else if v == recovery.original {
                "original"
            } else {
                "different"
            };
            (state, Some(v))
        }
        Ok(Observation::Oversized) => ("different", None),
        Err(_) => ("unavailable", None),
    };
    clients.access(|r, _| {
        r.store.observe_job(job, &phase, observation)?;
        if let Some(g) = r
            .changes
            .grants
            .values_mut()
            .find(|g| g.view.job_id.as_deref() == Some(job))
        {
            g.view.observation = Some(observation.into());
            g.view.observed = value;
        }
        Ok(())
    })
}
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
impl McpClients {
    pub(crate) fn hold_next_change_commit(&self) -> comparison::HeldComparison {
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, gate) = tokio::sync::oneshot::channel();
        *self.change_gate.lock().unwrap() = Some((arrived, gate));
        comparison::HeldComparison { ready, release }
    }
    pub(crate) fn lose_next_change_commit(&self) {
        self.lose_change
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
