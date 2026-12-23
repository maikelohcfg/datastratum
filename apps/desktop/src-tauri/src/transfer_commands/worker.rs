use super::*;
use scan::{chunk, difference, same_source};
use sha2::{Digest, Sha256};
use store::{Lease, Record, mark};

pub(super) fn start(
    jobs: &crate::background_jobs::Jobs,
    app: &Transfers,
    profiles: &Profiles,
    id: Uuid,
    approval: &str,
    resume: bool,
    owner: &str,
) -> Result<TransferStatus> {
    let mut drafts = app.drafts()?;
    let Some(d) = drafts.live.get(&id) else {
        drop(drafts);
        // A repeated start can inspect the existing receipt, but cannot schedule another write.
        return app.status(id);
    };
    let allowed = if resume {
        matches!(d.status.phase, Phase::Resumable | Phase::Retryable)
    } else {
        d.status.phase == Phase::Ready
    };
    if !allowed || d.status.approval_id.as_deref() != Some(approval) {
        return Err(STALE.into());
    }
    validate(profiles, &d.status, &d.plan)?;
    let permit = jobs.admit()?;
    let store = app.ledger()?;
    let lease = store.lease(id)?;
    let mut s = d.status.clone();
    s.phase = Phase::Running;
    s.message = "Transferring approved customer chunks.".into();
    s.approval_id = None;
    s.native_code = None;
    s.sqlstate = None;
    s.conflict = None;
    s.proof = None;
    // Listed before the receipt says Running and before the first chunk's write, until
    // the worker ends: quitting asks about it.
    let listed = app.running.list(id, owner);
    if resume {
        store.edit(id, |_, r| {
            if r.status.approval_id.as_deref() != Some(approval)
                || r.status.phase != d.status.phase
                || r.pending.is_some()
            {
                return Err(STALE.into());
            }
            r.status = s.clone();
            Ok(())
        })?;
    } else {
        store.admit(&d.plan, s.clone())?
    }
    let draft = drafts.live.remove(&id).expect("checked draft");
    drop(drafts);
    let app = app.clone();
    let profiles = profiles.clone();
    tauri::async_runtime::spawn(async move {
        let _permit = permit;
        let _listed = listed;
        run(app, profiles, id, draft, lease, resume).await;
    });
    Ok(s)
}
async fn target(
    profiles: &Profiles,
    s: &TransferStatus,
    plan: &Plan,
    writes: bool,
) -> Result<(MysqlConnection, my::Target)> {
    if writes {
        validate(profiles, s, plan)?;
    }
    let mut observed = s.destination.clone();
    if !writes {
        let id = uuid(&observed.profile_id)?;
        let (revision, _, _, auth) = profiles.run(move |r| r.migration_profile(id)).await?;
        if auth != plan.destination_auth || revision < observed.revision {
            return Err(
                "The original MySQL authority changed. Restore the bound destination to verify."
                    .into(),
            );
        }
        observed.revision = revision;
    }
    let mut c = mysql(profiles, &observed, &plan.destination_auth).await?;
    let t = my::inspect(&mut c, &s.destination.table, writes)
        .await
        .map_err(db_error)?;
    if t.identity != plan.mysql_identity
        || t.server_uuid != plan.server
        || t.role != s.destination.role
        || t.database != s.destination.database
    {
        return Err(STALE.into());
    }
    Ok((c, t))
}
async fn run(
    app: Transfers,
    profiles: Profiles,
    id: Uuid,
    mut d: Draft,
    _lease: Lease,
    resume: bool,
) {
    let started = std::time::Instant::now();
    let applied = apply(&app, &profiles, id, &mut d, resume).await;
    let failed = applied.is_err();
    if let Err(message) = applied
        && let Ok(store) = app.ledger()
    {
        let _ = store.edit(id, |_, r| {
            if matches!(r.status.phase, Phase::Running | Phase::Stopping) {
                r.status.phase = if r.pending.is_some() {
                    Phase::Unknown
                } else {
                    Phase::Paused
                };
                if let Some(code) = pg_code(&message) {
                    r.status.sqlstate = Some(code)
                }
                r.status.message = message;
            }
            Ok(())
        });
    }
    // The customer transfer reads from PostgreSQL and writes to MySQL.
    if crate::usage_statistics::enabled()
        && let Ok(status) = app
            .ledger()
            .and_then(|store| store.read(id))
            .map(|r| r.status)
    {
        use datastratum_core::UsageOutcome;
        crate::usage_statistics::finished(
            datastratum_core::UsageOperationKind::Transfer,
            datastratum_core::UsageEngine::Postgresql,
            match status.phase {
                Phase::Unknown => UsageOutcome::Unknown,
                _ if failed => UsageOutcome::Failed,
                Phase::Transferred | Phase::Verified => UsageOutcome::Completed,
                // Stopped after the last completed chunk.
                Phase::Paused => UsageOutcome::Cancelled,
                _ => UsageOutcome::Failed,
            },
            Some(u64::from(status.acknowledged_rows)),
            started.elapsed(),
        );
    }
}

async fn apply(
    app: &Transfers,
    profiles: &Profiles,
    id: Uuid,
    d: &mut Draft,
    resume: bool,
) -> Result<()> {
    let ledger = app.ledger()?;
    let (mut db, t) = target(profiles, &d.status, &d.plan, true).await?;
    if resume {
        // Repeat the completed-range check after the user confirms and before appending.
        let checked = scan::scan(&mut d.source, &mut db, &t).await?;
        if !same_source(&d.status, &d.plan, &checked)
            || !complete_ranges(&d.plan, &checked, d.status.completed_chunks)
        {
            return Err("The source manifest or an earlier destination range has changed. Review the fresh observation.".into());
        }
        if d.status.phase == Phase::Retryable
            && checked
                .ranges
                .get(d.status.completed_chunks as usize)
                .is_some_and(|r| r.present != 0)
        {
            return Err(
                "A key in the range approved for a fresh attempt is now present. Verify it again."
                    .into(),
            );
        }
    }
    for (n, c) in d
        .plan
        .chunks
        .iter()
        .enumerate()
        .skip(d.status.completed_chunks as usize)
    {
        let last = if n == 0 {
            None
        } else {
            Some(d.plan.chunks[n - 1].last)
        };
        let rows = pg::page(&mut d.source.live.session, &d.source.native, last)
            .await
            .map_err(pg_error)?;
        if &chunk(&rows)? != c {
            return Err(STALE.into());
        }
        validate(profiles, &d.status, &d.plan)?;
        let state = ledger.intent(
            id,
            n as u32,
            c,
            t.writer,
            rows.iter().map(|r| r.id).collect(),
            rows.iter()
                .map(|r| format!("{:x}", Sha256::digest(r.canonical_bytes())))
                .collect(),
        )?;
        if state.phase == Phase::Stopping {
            break;
        }
        #[cfg(test)]
        app.hooks.before_stage(n as u32).await;
        #[cfg(test)]
        if app.hooks.lose_before_insert(n as u32) {
            return Err("The desktop stopped before dispatching a chunk.".into());
        }
        let stage = my::stage(&mut db, &t, &rows).await;
        if let Err(e) = stage {
            let rolled = my::rollback(&mut db).await.is_ok();
            let duplicate = e.code == Some(1062);
            let diagnostic = db_error(e.clone());
            let conflict = if duplicate && rolled {
                read_conflict(profiles, &d.status, &d.plan, &rows)
                    .await
                    .unwrap_or(None)
            } else {
                None
            };
            let outcome = if rolled {
                "rolled_back"
            } else {
                "rollback_unconfirmed"
            };
            let (phase, message) = if !rolled {
                (
                    Phase::Unknown,
                    format!("{diagnostic} The writer did not confirm rollback."),
                )
            } else if duplicate {
                (
                    Phase::Conflict,
                    "MySQL rejected a duplicate key and confirmed rollback of the chunk.".into(),
                )
            } else {
                (
                    Phase::Paused,
                    format!("{diagnostic} MySQL confirmed rollback of the chunk."),
                )
            };
            ledger.edit(id, |tx, r| {
                mark(
                    tx,
                    &r.status.id,
                    r.pending.as_ref().ok_or(STALE)?,
                    Some(outcome),
                    None,
                )?;
                if rolled {
                    r.pending = None;
                }
                r.status.phase = phase;
                r.status.message = message;
                r.status.sqlstate = e.sqlstate;
                r.status.native_code = e.code;
                r.status.conflict = conflict;
                Ok(())
            })?;
            return Ok(());
        }
        // A saved authority may have changed during the INSERT. Never commit after that veto.
        if let Err(reason) = validate(profiles, &d.status, &d.plan) {
            let rolled = my::rollback(&mut db).await.is_ok();
            ledger.edit(id, |tx, r| {
                let p = r.pending.as_ref().ok_or(STALE)?;
                mark(
                    tx,
                    &r.status.id,
                    p,
                    Some(if rolled {
                        "rolled_back"
                    } else {
                        "rollback_unconfirmed"
                    }),
                    None,
                )?;
                if rolled {
                    r.pending = None
                }
                r.status.phase = if rolled {
                    Phase::Paused
                } else {
                    Phase::Unknown
                };
                r.status.message = reason;
                Ok(())
            })?;
            return Ok(());
        }
        ledger.edit(id, |tx, r| {
            let pending = r.pending.as_mut().ok_or(STALE)?;
            pending.commit_intent = true;
            mark(tx, &r.status.id, pending, Some("commit_pending"), None)
        })?;
        #[cfg(test)]
        app.hooks.before_commit(n as u32, t.writer).await;
        let result = my::commit(&mut db).await;
        #[cfg(test)]
        if result.is_ok() && app.hooks.lose_terminal(n as u32) {
            return Err("The desktop stopped before recording the commit acknowledgement.".into());
        }
        ledger.edit(id, |tx, r| {
            let pending = r.pending.as_ref().ok_or(STALE)?;
            match result {
                Ok(()) => {
                    mark(tx, &r.status.id, pending, Some("acknowledged"), None)?;
                    r.pending = None;
                    r.status.completed_chunks += 1;
                    r.status.acknowledged_rows += c.rows;
                }
                Err(e) => {
                    mark(tx, &r.status.id, pending, Some("unknown"), None)?;
                    r.status.phase = Phase::Unknown;
                    r.status.native_code = e.code;
                    r.status.sqlstate = e.sqlstate;
                    r.status.message =
                        "MySQL did not acknowledge COMMIT. Verify this chunk.".into();
                }
            }
            Ok(())
        })?;
        let s = ledger.read(id)?.status;
        if matches!(s.phase, Phase::Unknown | Phase::Stopping) {
            break;
        }
    }
    ledger.edit(id, |_, r| {
        if r.pending.is_none() {
            if r.status.completed_chunks == r.status.chunks {
                r.status.phase = Phase::Transferred;
                r.status.message =
                    "All chunks are accounted for. Reconcile on fresh connections.".into();
            } else {
                r.status.phase = Phase::Paused;
                r.status.message =
                    "Stopped after the last completed chunk. Check its saved ranges.".into();
            }
        }
        Ok(())
    })?;
    Ok(())
}
fn complete_ranges(plan: &Plan, s: &scan::Scan, n: u32) -> bool {
    (n as usize) <= plan.chunks.len()
        && s.ranges
            .iter()
            .zip(&plan.chunks)
            .take(n as usize)
            .all(|(proof, c)| proof.matched == c.rows)
}
async fn read_conflict(
    profiles: &Profiles,
    s: &TransferStatus,
    plan: &Plan,
    rows: &[TransferCustomer],
) -> Result<Option<TransferDifference>> {
    let (mut db, t) = target(profiles, s, plan, false).await?;
    my::begin_read(&mut db, &t).await.map_err(db_error)?;
    let result = find_conflict(&mut db, &t, rows).await;
    let _ = my::end_read(&mut db).await;
    result
}
async fn find_conflict(
    db: &mut MysqlConnection,
    t: &my::Target,
    rows: &[TransferCustomer],
) -> Result<Option<TransferDifference>> {
    let ids: Vec<_> = rows.iter().map(|r| r.id).collect();
    // A destination row may have grown since approval. At most four supported
    // rows (two MySQL TEXT fields each) fit comfortably below the native byte cap.
    for group in ids.chunks(4) {
        if let Some(actual) = my::by_keys(db, t, group).await.map_err(db_error)?.first() {
            let pos = ids.binary_search(&actual.id).map_err(|_| STALE)?;
            let row = &rows[pos];
            return Ok(Some(difference(row, actual).unwrap_or_else(|| {
                TransferDifference {
                    key: row.id.to_string(),
                    column: "id".into(),
                    expected: "Unused primary key".into(),
                    observed: actual.id.to_string(),
                }
            })));
        }
    }
    // Use MySQL's own collation to identify the exact conflicting source email.
    let mut found = Vec::new();
    let mut index = 0;
    for group in rows.chunks(4) {
        let emails: Vec<_> = group.iter().map(|r| r.email.clone()).collect();
        if !my::by_emails(db, t, &emails)
            .await
            .map_err(db_error)?
            .is_empty()
        {
            for email in &emails {
                found = my::by_emails(db, t, std::slice::from_ref(email))
                    .await
                    .map_err(db_error)?;
                if !found.is_empty() {
                    break;
                }
                index += 1;
            }
            break;
        }
        index += group.len();
    }

    Ok(found.first().map(|a| TransferDifference {
        key: rows[index].id.to_string(),
        column: "email".into(),
        expected: scan::field(&rows[index], "email"),
        observed: format!("{} (key {})", scan::field(a, "email"), a.id),
    }))
}
pub(super) async fn verify(
    app: &Transfers,
    profiles: &Profiles,
    id: Uuid,
) -> Result<TransferStatus> {
    let ledger = app.ledger()?;
    let r = ledger.read(id)?;
    if matches!(r.status.phase, Phase::Running | Phase::Stopping) {
        return Ok(r.status);
    }
    let lease = ledger.lease(id)?;
    // Reload under the process lease because another instance can have advanced it.
    let r = ledger.read(id)?;
    let plan = ledger.plan(id)?;
    match observe(app, profiles, id, r, plan, &lease).await {
        Ok(s) => Ok(s),
        Err(message) => ledger.edit(id, |_, r| {
            r.status.message = format!("Verification unavailable. {message}");
            r.status.approval_id = None;
            if matches!(r.status.phase, Phase::Resumable | Phase::Retryable) {
                r.status.phase = Phase::Paused
            }
            Ok(())
        }),
    }
}
async fn observe(
    app: &Transfers,
    profiles: &Profiles,
    id: Uuid,
    r: Record,
    plan: Plan,
    _lease: &Lease,
) -> Result<TransferStatus> {
    let ledger = app.ledger()?;
    let (mut db, t) = target(profiles, &r.status, &plan, false).await?;
    if let Some(p) = &r.pending
        && my::writer_active(&mut db, &t, p.writer)
            .await
            .map_err(db_error)?
    {
        return ledger.edit(id, |_, r| {
            r.status.phase = Phase::WriterActive;
            r.status.approval_id = None;
            r.status.message =
                "The original MySQL writer is still active. Verify again after it exits.".into();
            Ok(())
        });
    }
    let observed = async {
        let mut source = open_pg(profiles, &r.status.source, &plan.source_auth, plan.oid).await?;
        if source.native.identity != plan.pg_identity {
            return Err(STALE.into());
        }
        let fresh = scan::scan(&mut source, &mut db, &t).await?;
        Ok::<_, String>((source, fresh))
    }
    .await;
    let (mut source, mut fresh) = match observed {
        Ok(pair) => pair,
        Err(e) => return evidence_without_source(app, profiles, id, &r, &plan, &e).await,
    };
    if !same_source(&r.status, &plan, &fresh) || validate(profiles, &r.status, &plan).is_err() {
        return evidence_without_source(
            app,
            profiles,
            id,
            &r,
            &plan,
            "The source or saved authority has changed. A new review is required.",
        )
        .await;
    }
    fresh.proof.destination_only_unchanged =
        fresh.extra_hash == plan.extra_hash && fresh.proof.destination_only == plan.extras;
    let next = r.status.completed_chunks as usize;
    let mut conflict = None;
    if (r.status.native_code == Some(1062) || r.pending.is_some())
        && let Some(c) = plan.chunks.get(next)
        && fresh
            .ranges
            .get(next)
            .is_some_and(|range| range.present == 0)
        && same_source(&r.status, &plan, &fresh)
    {
        let after = next.checked_sub(1).map(|n| plan.chunks[n].last);
        let rows = pg::page(&mut source.live.session, &source.native, after)
            .await
            .map_err(pg_error)?;
        if chunk(&rows)? != *c {
            return Err(STALE.into());
        }
        conflict = read_conflict(profiles, &r.status, &plan, &rows).await?;
    }
    validate(profiles, &r.status, &plan)?;
    let status = ledger.edit(id, |tx, current| {
        record_proof(tx, current, &plan, &fresh, conflict)
    })?;
    if matches!(status.phase, Phase::Resumable | Phase::Retryable) {
        app.put(Draft {
            source,
            plan,
            status: status.clone(),
            when: Instant::now(),
        })?
    }
    Ok(status)
}

// A lost source snapshot can prevent another write without preventing an independent
// read of the exact destination keys and retained canonical digest already approved.
async fn evidence_without_source(
    app: &Transfers,
    profiles: &Profiles,
    id: Uuid,
    r: &Record,
    plan: &Plan,
    reason: &str,
) -> Result<TransferStatus> {
    let observed = if let Some(p) = &r.pending {
        let (mut db, t) = target(profiles, &r.status, plan, false).await?;
        if my::writer_active(&mut db, &t, p.writer)
            .await
            .map_err(db_error)?
        {
            return Err("The original writer is still active.".into());
        }
        my::begin_read(&mut db, &t).await.map_err(db_error)?;
        let c = plan.chunks.get(p.ordinal as usize).ok_or(STALE)?;
        let mut matched = 0;
        let mut present = 0;
        for group in p.keys.chunks(4) {
            let rows = my::by_keys(&mut db, &t, group).await.map_err(db_error)?;
            present += rows.len() as u32;
            for row in rows {
                let i = p.keys.binary_search(&row.id).map_err(|_| STALE)?;
                if p.hashes.get(i).ok_or(STALE)?
                    == &format!("{:x}", Sha256::digest(row.canonical_bytes()))
                {
                    matched += 1;
                }
            }
        }
        my::end_read(&mut db).await.map_err(db_error)?;
        let proof = range_proof(c, p.ordinal, matched, present);
        let outcome = if present == 0 {
            "all_absent"
        } else if matched == c.rows {
            "all_match"
        } else {
            "mixed"
        };
        let dst = uuid(&r.status.destination.profile_id)?;
        let (_, _, _, current) = profiles.run(move |s| s.migration_profile(dst)).await?;
        if current != plan.destination_auth {
            return Err(STALE.into());
        }
        Some((outcome, proof))
    } else {
        None
    };
    app.ledger()?.edit(id, |tx, r| {
        if let Some((_, ref proof)) = observed {
            r.status.recovery = Some(proof.clone());
        }
        let note = settle(tx, r, plan, observed.map(|(label, _)| label))?;
        r.status.phase = Phase::Different;
        r.status.approval_id = None;
        r.status.proof = None;
        r.status.message = format!("{reason} {note}");
        Ok(())
    })
}

fn settle(
    tx: &rusqlite::Transaction<'_>,
    r: &mut Record,
    plan: &Plan,
    observed: Option<&str>,
) -> Result<&'static str> {
    let Some(p) = r.pending.as_ref() else {
        return Ok("");
    };
    if !p.commit_intent {
        mark(
            tx,
            &r.status.id,
            p,
            Some("ended_before_commit"),
            Some("writer_ended"),
        )?;
        r.pending = None;
        return Ok(
            "The writer ended before any COMMIT was dispatched. No rows were credited to that attempt.",
        );
    }
    let observed = observed.ok_or(STALE)?;
    mark(tx, &r.status.id, p, Some("unknown"), Some(observed))?;
    match observed {
        "all_match" => {
            let c = plan.chunks.get(p.ordinal as usize).ok_or(STALE)?;
            if p.ordinal != r.status.completed_chunks {
                return Err(STALE.into());
            }
            r.status.completed_chunks += 1;
            r.status.observed_rows += c.rows;
            r.pending = None;
            Ok(
                "All values in the uncertain chunk were observed. Its original commit acknowledgement remains unknown.",
            )
        }
        "all_absent" => {
            r.pending = None;
            Ok(
                "Every key in the uncertain chunk is absent. Its original commit acknowledgement remains unknown.",
            )
        }
        "mixed" => {
            Ok("The uncertain range contains partial or different values and remains protected.")
        }
        _ => Err(STALE.into()),
    }
}

fn range_proof(c: &Chunk, ordinal: u32, matched: u32, present: u32) -> TransferRangeProof {
    TransferRangeProof {
        chunk: ordinal + 1,
        first_key: c.first.to_string(),
        last_key: c.last.to_string(),
        matched,
        missing: c.rows - present,
        different: present - matched,
    }
}

fn record_proof(
    tx: &rusqlite::Transaction<'_>,
    r: &mut Record,
    plan: &Plan,
    fresh: &scan::Scan,
    conflict: Option<TransferDifference>,
) -> Result<()> {
    let range_outcome = match r.pending.as_ref() {
        Some(p) => {
            let i = p.ordinal as usize;
            if p.ordinal != r.status.completed_chunks {
                return Err(STALE.into());
            }
            let c = plan.chunks.get(i).ok_or(STALE)?;
            let range = fresh.ranges.get(i).ok_or(STALE)?;
            r.status.recovery = Some(range_proof(c, p.ordinal, range.matched, range.present));
            Some(if range.matched == c.rows {
                "all_match"
            } else if range.present == 0 {
                "all_absent"
            } else {
                "mixed"
            })
        }
        None => None,
    };
    let note = settle(tx, r, plan, range_outcome)?;
    let s = &mut r.status;
    s.approval_id = None;
    s.proof = Some(fresh.proof.clone());
    let next = s.completed_chunks as usize;
    let (phase, message) = if r.pending.is_some() {
        (
            Phase::Different,
            "Inspect the destination before making a new decision.",
        )
    } else if !complete_ranges(plan, fresh, s.completed_chunks) {
        (
            Phase::Different,
            "An earlier completed range has missing or different rows. Review a new transfer.",
        )
    } else if s.completed_chunks == s.chunks {
        if fresh.proof.destination_only_unchanged {
            (
                Phase::Verified,
                "Fresh reads reconciled all approved keys, values and original destination-only rows.",
            )
        } else {
            (
                Phase::Different,
                "Destination-only rows have changed since approval. Inspect reconciliation.",
            )
        }
    } else {
        let retry: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM attempt WHERE run=?1 AND ordinal=?2)",
                rusqlite::params![s.id, s.completed_chunks],
                |row| row.get(0),
            )
            .map_err(|_| STALE)?;
        if (retry && fresh.ranges[next].present > 0) || conflict.is_some() {
            if conflict.is_some() {
                s.conflict = conflict;
            }
            (
                Phase::Conflict,
                "The next attempted range still contains conflicting keys. Existing rows are preserved.",
            )
        } else if retry {
            (
                Phase::Retryable,
                "The affected range is clear. Review and confirm a fresh attempt.",
            )
        } else {
            (
                Phase::Resumable,
                "The source manifest and completed ranges match. Continue at the next chunk.",
            )
        }
    };
    s.phase = phase;
    s.message = if note.is_empty() {
        message.into()
    } else {
        format!("{note} {message}")
    };
    if matches!(phase, Phase::Resumable | Phase::Retryable) {
        s.approval_id = Some(Uuid::new_v4().to_string());
    }
    Ok(())
}
