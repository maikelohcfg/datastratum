use super::*;
use tauri::{AppHandle, Manager, Runtime, State};

async fn status(
    proposals: &IndexProposals,
    w: &Workbench,
    p: &Profiles,
    session: &str,
    id: &str,
) -> Result<IndexProposal> {
    let r = proposals.read(id)?;
    let target = w.saved_postgres_target().await;
    let matches = target.as_ref().is_some_and(|t| {
        t.session_id == session
            && t.connection_id == r.intent.profile
            && t.connection_revision >= r.intent.revision
            && t.environment == r.intent.environment
            && t.database == r.intent.native.database
    }) && p
        .check_migration_profile(
            (
                Uuid::parse_str(&r.intent.profile).map_err(|_| UNAVAILABLE)?,
                target
                    .as_ref()
                    .map(|t| t.connection_revision)
                    .unwrap_or(r.intent.revision),
            ),
            &r.intent.authority,
        )
        .is_ok();
    if session != r.intent.session {
        if !matches {
            return Err(UNAVAILABLE.into());
        }
        let source = Source::capture(w, p, session).await?;
        if !r.intent.saved_route(&source) {
            return Err(UNAVAILABLE.into());
        }
        return source
            .with_authority(w, p, || proposals.session_view(r, false))
            .await;
    }
    let original = matches && target.is_some_and(|t| t.connection_revision == r.intent.revision);
    proposals.session_view(r, original)
}

impl IndexProposals {
    fn session_view(&self, mut r: Record, original: bool) -> Result<IndexProposal> {
        if r.stage == "review" && !original {
            self.with_store(|s| {
                s.advance(&r.intent.id, "review", "changed", "desktop policy", STALE)
            })?;
            r = self.read(&r.intent.id)?;
        }
        self.view(r)
    }
}

#[tauri::command]
pub(crate) async fn index_proposal_status(
    proposals: State<'_, IndexProposals>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    proposal_id: String,
) -> Result<IndexProposal> {
    status(&proposals, &workbench, &profiles, &session_id, &proposal_id).await
}

#[tauri::command]
pub(crate) async fn index_proposal_list(
    proposals: State<'_, IndexProposals>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    schema: Option<String>,
    table: Option<String>,
) -> Result<Vec<IndexProposal>> {
    if schema.is_some() != table.is_some()
        || [schema.as_ref(), table.as_ref()]
            .into_iter()
            .flatten()
            .any(|s| s.is_empty() || s.len() > 63)
    {
        return Err(UNAVAILABLE.into());
    }
    let source = Source::capture(&workbench, &profiles, &session_id).await?;
    source
        .with_authority(&workbench, &profiles, || {
            let mut result = Vec::new();
            let ids =
                proposals.with_store(|s| s.list(&source, schema.as_deref(), table.as_deref()))?;
            for id in ids {
                let r = proposals.read(&id)?;
                if r.intent.saved_route(&source) {
                    let original = r.intent.session == session_id && r.intent.matches(&source);
                    result.push(proposals.session_view(r, original)?);
                }
            }
            Ok(result)
        })
        .await
}

#[tauri::command]
pub(crate) async fn index_proposal_decline(
    proposals: State<'_, IndexProposals>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    proposal_id: String,
    digest: String,
) -> Result<IndexProposal> {
    let source = Source::capture(&workbench, &profiles, &session_id).await?;
    let r = proposals.read(&proposal_id)?;
    if !r.intent.matches(&source) {
        return Err(STALE.into());
    }
    source
        .with_authority(&workbench, &profiles, || {
            proposals.decide(
                &proposal_id,
                &digest,
                &session_id,
                "declined",
                "Proposal declined before dispatch.",
            )
        })
        .await
}

#[tauri::command]
pub(crate) async fn index_proposal_approve<R: Runtime>(
    app: AppHandle<R>,
    proposals: State<'_, IndexProposals>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    proposal_id: String,
    digest: String,
) -> Result<IndexProposal> {
    let source = Source::capture(&workbench, &profiles, &session_id).await?;
    let r = proposals.read(&proposal_id)?;
    if !r.intent.matches(&source) {
        return Err(STALE.into());
    }
    let slot = proposals
        .slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| "The desktop already has four index operations in progress.")?;
    let worker = proposals.workers.take(&proposal_id)?;
    let desktop_slot = workbench.jobs.admit()?;
    // Listed before the approval is recorded and before the writer starts, until its
    // outcome is recorded: quitting asks about it.
    let listed = proposals.running.list(
        Uuid::parse_str(&proposal_id).map_err(|_| STALE)?,
        workbench.workspace().owner(),
    );
    let view = source
        .with_authority(&workbench, &profiles, || {
            proposals.decide(
                &proposal_id,
                &digest,
                &session_id,
                "checking",
                "Approval recorded. Checking the writer and reviewed table.",
            )
        })
        .await?;
    tauri::async_runtime::spawn(async move {
        let _slot = slot;
        let _desktop_slot = desktop_slot;
        let _worker = worker;
        let _listed = listed;
        run(&app, source, r).await;
    });
    Ok(view)
}

async fn run<R: Runtime>(app: &AppHandle<R>, source: Source, r: Record) {
    let proposals = app.state::<IndexProposals>();
    let w = app
        .state::<crate::workspaces::Workspaces>()
        .for_session(&source.target.session_id)
        .await;
    let p = app.state::<Profiles>();
    let i = &r.intent;
    let operation = async {
        source.check(&w, &p).await?;
        let mut live = source.connect_live(&w).await?;
        if metadata_authority(&source, &mut live, &i.review.spec).await? != i.metadata_authority {
            return Err(STALE.into());
        }
        let writer = driver::stage(&mut live.session, &i.native, &i.review, i.writer_key).await?;
        // PostgreSQL now holds the reviewed table and per-proposal transaction lock. The native
        // decision, saved-profile authority and journal jointly admit exactly one dispatch.
        source
            .with_authority(&w, &p, || proposals.consume(&i.id))
            .await?;
        let outcome = writer.execute().await;
        #[cfg(all(test, feature = "fixtures"))]
        let outcome = proposals.faults.after_execute(outcome).await;
        let (to, note) = match outcome {
            driver::Outcome::Acknowledged => (
                "ack",
                "PostgreSQL acknowledged the commit. Verify the index from a fresh session."
                    .to_owned(),
            ),
            driver::Outcome::RolledBack(reason) => ("failed", reason),
            driver::Outcome::Unknown => (
                "unknown",
                "The commit outcome is unknown. Verify before considering a fresh proposal."
                    .to_owned(),
            ),
        };
        proposals.advance(&i.id, "running", to, "PostgreSQL writer", &note)
    }
    .await;
    if let Err(reason) = operation {
        // Store failures after dispatch cannot turn an uncertain outcome into a preflight denial.
        let _ = proposals.with_store(|s| {
            if !s.advance(&i.id, "checking", "stale", "desktop preflight", &reason)? {
                s.advance(
                    &i.id,
                    "running",
                    "unknown",
                    "desktop recovery",
                    "The final commit receipt is unavailable. Verify the index in a fresh session.",
                )?;
            }
            Ok(())
        });
    }
}

#[tauri::command]
pub(crate) async fn index_proposal_verify(
    proposals: State<'_, IndexProposals>,
    workbench: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    session_id: String,
    proposal_id: String,
) -> Result<IndexProposal> {
    let r = proposals.read(&proposal_id)?;
    if !matches!(r.stage.as_str(), "ack" | "unknown" | "busy" | "unavailable") {
        return Err("This receipt is not awaiting an index verification.".into());
    }
    let source = match Source::capture(&workbench, &profiles, &session_id).await {
        Ok(source) if r.intent.can_verify(&source) => source,
        Ok(source) if r.intent.saved_route(&source) => {
            return source.with_authority(&workbench, &profiles, || {
                proposals.with_store(|s| {
                    s.advance(&proposal_id, &r.stage, "unavailable", "desktop verifier",
                        "The saved route reopened, but its PostgreSQL server start or native identity changed. The original index outcome cannot be verified.")?;
                    proposals.view(s.get(&proposal_id)?)
                })
            }).await;
        }
        // The original session may be disconnected. Its receipt can report the failed read
        // without treating an unverified replacement connection as the original database.
        _ if session_id == r.intent.session => {
            return proposals.with_store(|s| {
                s.advance(&proposal_id, &r.stage, "unavailable", "desktop verifier",
                    "Could not verify the original PostgreSQL target. Reopen the saved connection and check again.")?;
                proposals.view(s.get(&proposal_id)?)
            });
        }
        _ => return Err(STALE.into()),
    };
    let _slot = proposals
        .slots
        .try_acquire()
        .map_err(|_| "Index verification is busy. Try again shortly.")?;
    let verify = async {
        let mut live = source.connect_live(&workbench).await?;
        driver::verify(
            &mut live.session,
            &r.intent.native,
            &r.intent.review,
            r.intent.writer_key,
        )
        .await
    }
    .await;
    let (stage, note) = match verify {
        Ok(driver::Verification::Matches) if r.acknowledged => (
            "verified",
            "A fresh session verified the exact valid, ready index after the acknowledged commit.",
        ),
        Ok(driver::Verification::Matches) => (
            "observed",
            "A fresh session observed the exact index. The original commit acknowledgement remains unknown.",
        ),
        Ok(driver::Verification::Absent) => (
            "absent",
            "The original writer ended and a fresh session found the index absent.",
        ),
        Ok(driver::Verification::Different) => (
            "conflict",
            "A fresh session found a different definition at the requested index name.",
        ),
        Ok(driver::Verification::WriterActive) => (
            "busy",
            "The original writer is still active. Check again after it ends.",
        ),
        Err(ref why) => ("unavailable", why.as_str()),
    };
    source
        .with_authority(&workbench, &profiles, || {
            proposals.with_store(|s| {
                // Simultaneous read-only verifications may race. Preserve the first terminal evidence.
                s.advance(&proposal_id, &r.stage, stage, "fresh verifier", note)?;
                proposals.view(s.get(&proposal_id)?)
            })
        })
        .await
}
