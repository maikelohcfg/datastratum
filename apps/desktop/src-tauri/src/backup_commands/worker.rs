use super::*;
use routes::Connection;
use std::fs::File;

/// A restore or backup admitted before the exit began but reaching its start after the
/// exit's snapshot: nothing was sent to its database and its review is unchanged.
pub(super) const NOT_STARTED_RESTORE: &str =
    "DataStratum is quitting. The restore was not started and nothing was sent to the target.";
pub(super) const NOT_STARTED_BACKUP: &str = "DataStratum is quitting. The backup was not started.";

pub(super) async fn launch(
    app: &Backups,
    profiles: &Profiles,
    jobs: &crate::background_jobs::Jobs,
    window: &str,
    id: Uuid,
    mut r: Record,
    lease: File,
) -> Result<BackupStatus> {
    let permit = app.workers.clone().try_acquire_owned().map_err(
        |_| "Two backup or restore jobs are already running. Wait for a utility to finish.",
    )?;
    let global = jobs.admit()?;
    let restore = r.status.operation == Op::Restore;
    let (endpoint, auth) = if restore {
        (
            r.status.target.as_ref().ok_or(STALE)?,
            r.target_auth.as_deref().ok_or(STALE)?,
        )
    } else {
        (&r.status.source, r.source_auth.as_str())
    };
    let current_tools = discover(r.tools.major).await?;
    if r.tools.version != current_tools.version
        || r.tools.dump != current_tools.dump
        || r.tools.restore != current_tools.restore
    {
        return Err("The reviewed PostgreSQL utilities changed. Prepare a fresh review.".into());
    }
    let connection = open_connection(profiles, endpoint, auth, false, !restore).await?;
    let archive = if restore {
        Some(
            app.require_archive(uuid(r.status.archive_id.as_deref().ok_or(STALE)?)?)?
                .1,
        )
    } else {
        None
    };
    connection.check(profiles)?;
    if restore && !current(&r.status) {
        return Err(STALE.into());
    }
    r.held = restore;
    r.status.approval_id = None;
    if restore {
        stage(
            &mut r.status,
            Phase::Restoring,
            "Restoring archive",
            "Rechecking the selected archive, target and restore role before applying the single transaction.",
        );
    } else {
        stage(
            &mut r.status,
            Phase::Dumping,
            "Creating backup",
            "Reading a consistent PostgreSQL snapshot and checking the custom archive before publication.",
        );
    }
    // Listed before anything records it as started or sends a statement to the database:
    // the last point at which a refusal still means nothing was written. A restore has
    // only opened its connection to the target, read nothing from the archive into it and
    // run no `pg_restore`; a backup has started no `pg_dump`. Returning drops the
    // connection, and the ledger keeps the review as it was, never Unknown.
    let (stop, entries) = app.list(id, window, restore)?;
    app.ledger()?.save(&mut r)?;
    let response = r.status.clone();
    let app = app.clone();
    let profiles = profiles.clone();
    let progress = app.progress.clone();
    let report = move |p: &pg::Progress| {
        if let Ok(mut progress) = progress.lock() {
            progress.insert(id, p.describe());
        }
    };
    tauri::async_runtime::spawn(async move {
        let (_lease, _permit, _global) = (lease, permit, global);
        let _entries = entries;
        let original_id = r.status.id.clone();
        let on_commit = || {
            // Held while the record is written, so an exit either stops this restore
            // before the record or leaves it to commit.
            let Ok(mut committing) = app.committing.lock() else {
                return false;
            };
            if stop.load(Ordering::Acquire) {
                return false;
            }
            // Persist intent and the decoder's successful exit while the job lease is held.
            // No COMMIT can reach PostgreSQL if this update fails.
            let persist = || -> Result<()> {
                let mut intent = app.ledger()?.read(uuid(&original_id)?)?;
                let target = intent.status.target.as_ref().ok_or(STALE)?;
                profiles.check_migration_profile(
                    (uuid(&target.profile_id)?, target.revision),
                    intent.target_auth.as_deref().ok_or(STALE)?,
                )?;
                intent.commit_possible = true;
                intent.status.exit_code = Some(0);
                stage(
                    &mut intent.status,
                    Phase::Restoring,
                    "Waiting for PostgreSQL commit",
                    "pg_restore finished decoding the archive. Waiting for PostgreSQL to acknowledge the transaction.",
                );
                app.ledger()?.save(&mut intent)
            };
            let persisted = persist().is_ok();
            if persisted {
                committing.insert(id);
            }
            // The commit stage replaces the progress of the applied statements.
            if let Ok(mut progress) = app.progress.lock() {
                progress.remove(&id);
            }
            persisted
        };
        let started = std::time::Instant::now();
        let result = run(&mut r, connection, archive, &stop, &on_commit, &report).await;
        {
            use datastratum_core::{UsageOperationKind, UsageOutcome};
            crate::usage_statistics::finished(
                if restore {
                    UsageOperationKind::Restore
                } else {
                    UsageOperationKind::Backup
                },
                datastratum_core::UsageEngine::Postgresql,
                match &result {
                    Ok(_) => UsageOutcome::Completed,
                    Err(e) if restore && e.dispatched => UsageOutcome::Unknown,
                    Err(_) if stop.load(Ordering::Acquire) => UsageOutcome::Cancelled,
                    Err(_) => UsageOutcome::Failed,
                },
                None,
                started.elapsed(),
            );
        }
        if let Err(e) = result {
            r.status.exit_code = e.exit_code;
            r.status.sqlstate = e.sqlstate.clone();
            r.status.unknown_outcome = restore && e.dispatched;
            let (phase, label) = if !restore {
                (Phase::Incomplete, "Backup incomplete")
            } else if e.dispatched {
                (Phase::Unknown, "Restore outcome unknown")
            } else {
                (Phase::Failed, "Restore failed")
            };
            stage(&mut r.status, phase, label, message(&e));
        }
        // A failure to persist the terminal outcome leaves the durable intent available to recovery.
        let _ = app.ledger().and_then(|s| s.save(&mut r));
    });
    Ok(response)
}

/// A running job's entries, removed when its worker ends, also by a panic, so an
/// ended job never keeps the close and quit question asking or the exit waiting.
impl Backups {
    /// List job `id`, started in `window`, under the lock the exit's `stop_for_exit` takes:
    /// either the exit's snapshot lists it (asked about, stopped and waited for), or it is
    /// refused here, once the exit has taken that snapshot.
    pub(super) fn list(
        &self,
        id: Uuid,
        window: &str,
        restore: bool,
    ) -> Result<(Arc<AtomicBool>, Entries)> {
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut running = self
                .running
                .lock()
                .map_err(|_| "The backup service stopped.")?;
            if self.closed.load(Ordering::Acquire) {
                return Err(if restore {
                    NOT_STARTED_RESTORE
                } else {
                    NOT_STARTED_BACKUP
                }
                .into());
            }
            running.insert(id, stop.clone());
        }
        let entries = Entries {
            backups: self.clone(),
            id,
        };
        if let Ok(mut windows) = self.windows.lock() {
            windows.insert(id, window.to_owned());
        }
        Ok((stop, entries))
    }
}

pub(super) struct Entries {
    pub(super) backups: Backups,
    pub(super) id: Uuid,
}

impl Drop for Entries {
    fn drop(&mut self) {
        let (backups, id) = (&self.backups, &self.id);
        if let Ok(mut windows) = backups.windows.lock() {
            windows.remove(id);
        }
        if let Ok(mut running) = backups.running.lock() {
            running.remove(id);
        }
        if let Ok(mut committing) = backups.committing.lock() {
            committing.remove(id);
        }
        if let Ok(mut progress) = backups.progress.lock() {
            progress.remove(id);
        }
    }
}
async fn run(
    r: &mut Record,
    mut db: Connection,
    archive: Option<pg::Archive>,
    stop: &AtomicBool,
    on_commit: &(dyn Fn() -> bool + Send + Sync),
    report: &(dyn Fn(&pg::Progress) + Send + Sync),
) -> std::result::Result<(), pg::Error> {
    if let Some(a) = archive {
        let target = r
            .target
            .as_ref()
            .expect("a ready restore has a checked target");
        pg::restore_with(
            &mut db.live.session,
            target,
            &r.tools,
            &a,
            &r.status.id,
            stop,
            on_commit,
            report,
        )
        .await?;
        r.status.exit_code = Some(0);
        r.held = false;
        stage(
            &mut r.status,
            Phase::Restored,
            "Restore completed",
            "pg_restore decoded the archive and PostgreSQL acknowledged the transaction. Verify the result through a fresh connection.",
        );
    } else {
        let access = pg::Access {
            host: &db.host,
            hostaddr: None,
            port: db.endpoint.port,
            database: &db.endpoint.database,
            user: &db.endpoint.role,
            password: db.secret.as_ref().map(|s| s.expose()).unwrap_or_default(),
            ca_pem: db.ca.as_deref(),
        };

        let a = pg::dump_with(
            &mut db.live.session,
            &r.origin,
            &access,
            &r.tools,
            &r.path,
            stop,
            report,
        )
        .await?;
        r.status.archive_bytes = Some(a.bytes.to_string());
        r.status.archive_hash = Some(a.sha256.clone());
        r.status.baseline_hash = Some(a.baseline.digest.clone());
        r.status.checks = checks(&a.baseline, None);
        for scope in &a.baseline.unsupported {
            r.status.checks.push(BackupCheck {
                label: scope.clone(),
                expected: "Covered by restore verification".into(),
                observed: "Outside the supported restore scope".into(),
                matched: None,
            });
        }
        r.status.exit_code = Some(0);
        r.archive = Some(a);
        stage(
            &mut r.status,
            Phase::Saved,
            "Archive saved",
            "The custom archive passed the decode check and was published to the chosen location.",
        );
    }
    Ok(())
}

/// `through` is a saved profile the operator chose because the receipt's own
/// profile was edited or deleted. A fresh session through it must identify
/// the same cluster, database and role, and the original writer must have
/// ended, before the receipt records an outcome and releases its target.
pub(super) async fn verify(
    app: &Backups,
    profiles: &Profiles,
    id: Uuid,
    through: Option<(BackupEndpoint, String)>,
) -> Result<BackupStatus> {
    let store = app.ledger()?;
    let _lease = store.lease(id)?;
    let mut r = store.read(id)?;
    if r.status.operation != Op::Restore
        || !matches!(
            r.status.phase,
            Phase::Restored
                | Phase::Failed
                | Phase::Unknown
                | Phase::WriterActive
                | Phase::Partial
                | Phase::Verified
                | Phase::Empty
                | Phase::Different
                | Phase::Unavailable
        )
    {
        return Err("This receipt has no restore outcome to verify.".into());
    }
    let archive = app
        .require_archive(uuid(r.status.archive_id.as_deref().ok_or(STALE)?)?)?
        .1;
    let bound = (r.status.target.clone(), r.target_auth.clone());
    if let Some((endpoint, auth)) = through {
        if !r.held {
            return Err(
                "This restore does not hold its target. Verify it with its own profile.".into(),
            );
        }
        let original = r.status.target.as_ref().ok_or(STALE)?;
        r.status.target = Some(BackupEndpoint {
            database: original.database.clone(),
            version: original.version.clone(),
            ..endpoint
        });
        r.target_auth = Some(auth);
    }
    let result = observe(profiles, &r, &archive).await;
    if result.is_err() {
        // Only a session that identified the original target rebinds the receipt.
        (r.status.target, r.target_auth) = bound;
    }
    r.status.checks.clear();
    r.status.differences.clear();
    r.status.baseline_samples.clear();
    r.status.target_samples.clear();
    match result {
        Ok(None) => stage(
            &mut r.status,
            Phase::WriterActive,
            "Original writer still active",
            "Wait for the original PostgreSQL writer to finish before verifying.",
        ),
        Ok(Some(obs)) => {
            r.status.checks = checks(&archive.baseline, Some(&obs.actual));
            r.status.baseline_samples = samples(&archive.baseline);
            r.status.target_samples = samples(&obs.actual);
            for scope in archive
                .baseline
                .unsupported
                .iter()
                .chain(&obs.actual.unsupported)
                .collect::<std::collections::BTreeSet<_>>()
            {
                r.status.checks.push(BackupCheck {
                    label: scope.clone(),
                    expected: "Coverage".into(),
                    observed: "Outside the verified scope".into(),
                    matched: None,
                });
            }
            r.status.differences = obs
                .differences
                .into_iter()
                .map(|d| BackupDifference {
                    object: d.object,
                    expected: d.expected,
                    observed: d.observed,
                })
                .collect();
            let (phase, label, msg) = match obs.kind.as_str() {
                "partial" => (
                    Phase::Partial,
                    "Covered checks match",
                    "The supported checks match. Some archive categories are outside verification coverage.",
                ),
                "match" => (
                    Phase::Verified,
                    "Recovery verified",
                    "A fresh read found the archived definitions and sampled values.",
                ),
                "empty" => (
                    Phase::Empty,
                    "Empty target observed",
                    "The target is still empty. Any further restore requires a new review.",
                ),
                "different" => (
                    Phase::Different,
                    "Verification found differences",
                    "The observed target differs from the archived baseline.",
                ),
                _ => return Err("The verification observation was unavailable.".into()),
            };
            r.held = false;
            stage(&mut r.status, phase, label, msg);
        }
        Err(e) => stage(
            &mut r.status,
            Phase::Unavailable,
            "Verification unavailable",
            e,
        ),
    }
    store.save(&mut r)?;
    Ok(r.status)
}
async fn observe(
    profiles: &Profiles,
    r: &Record,
    archive: &pg::Archive,
) -> Result<Option<pg::Observation>> {
    let read = async {
        let target = r.target.as_ref().ok_or(STALE)?;
        let mut db = open_connection(
            profiles,
            r.status.target.as_ref().ok_or(STALE)?,
            r.target_auth.as_deref().ok_or(STALE)?,
            true,
            false,
        )
        .await?;
        if pg::writer_active(&mut db.live.session, target, &r.status.id)
            .await
            .map_err(|e| message(&e))?
        {
            return Ok(None);
        }
        let observation = pg::verify(&mut db.live.session, target, archive)
            .await
            .map_err(|e| message(&e))?;
        db.check(profiles)?;
        Ok(Some(observation))
    };
    // Dropping this read closes its dedicated PostgreSQL session and SSH route.
    tokio::time::timeout(INSPECTION_DEADLINE, read)
        .await
        .unwrap_or_else(|_| Err("Fresh verification timed out. Check the target again.".into()))
}
fn samples(m: &pg::Manifest) -> Vec<datastratum_core::BackupTableSample> {
    m.samples
        .iter()
        .map(|s| datastratum_core::BackupTableSample {
            relation: s.relation.clone(),
            key_columns: s.key_columns.clone(),
            keys: s.keys.clone(),
            total: s.total.to_string(),
        })
        .collect()
}

fn checks(expected: &pg::Manifest, observed: Option<&pg::Manifest>) -> Vec<BackupCheck> {
    fn dimensions(m: &pg::Manifest) -> [(&'static str, u64); 6] {
        [
            ("Tables", m.tables.into()),
            ("Columns", m.columns.into()),
            ("Constraints", m.constraints.into()),
            ("Indexes", m.indexes.into()),
            ("Rows", m.rows),
            ("Sampled rows", m.sampled),
        ]
    }
    let actual = observed.map(dimensions);
    dimensions(expected)
        .into_iter()
        .enumerate()
        .map(|(i, (label, value))| {
            let seen = actual.as_ref().map(|v| v[i].1);
            BackupCheck {
                label: label.into(),
                expected: value.to_string(),
                observed: seen.map_or_else(|| "Captured".into(), |v| v.to_string()),
                matched: seen.map(|v| v == value),
            }
        })
        .collect()
}
