use super::*;
use datastratum_sqlite::Failure;
use std::sync::atomic::{AtomicU8, Ordering};

const PREPARING: u8 = 0;
const CANCELLED: u8 = 1;
const PUBLISHING: u8 = 2;
const UNCONFIRMED: &str =
    "Publication could not be confirmed. Verify the selected file before making another fixture.";
const CANCELLED_MESSAGE: &str =
    "Cancelled before publication. No fixture was published by this run.";

async fn current_key(fixtures: &PrivateFixtures, review: &Review) -> Result<()> {
    let dir = fixtures.directory.clone();
    let keys = fixtures.keys.clone();
    let profile = review.source.target.connection_id.clone();
    let key = review.view.key.id.clone();
    let stamp = blocking(move || {
        let (_, s) = keys.resolve(&Store::open(&dir)?, &profile, &key)?;
        Ok(keys::stamp(&s))
    })
    .await?;
    if stamp != review.key_stamp {
        return Err(KEY.into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn private_fixture_create<R: Runtime>(
    app: tauri::AppHandle<R>,
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
    preview_id: String,
) -> Result<FixtureReceipt> {
    let id = parse(&preview_id)?;
    let mut store = fixtures.store()?;
    if store.get(id)?.is_some() {
        let record = fixtures
            .authorized_record(&w, &profiles, &session_id, id)
            .await?;
        return Ok(store.recovered(record)?.receipt);
    }
    let review = fixtures
        .state()?
        .choices
        .values()
        .find_map(|c| {
            (c.generation == id && c.source.target.session_id == session_id)
                .then(|| c.review.clone())
                .flatten()
        })
        .ok_or(STALE)?;
    review.source.check(&w, &profiles).await?;
    let flag = Arc::new(AtomicU8::new(PREPARING));
    let (record, lease, permit) = {
        let mut state = fixtures.state()?;
        if let Some(record) = store.get(id)? {
            if record.session != session_id {
                return Err(STALE.into());
            }
            return Ok(store.recovered(record)?.receipt);
        }
        let choice_id = parse(&review.view.destination.id)?;
        let c = state
            .choices
            .get(&choice_id)
            .filter(|c| c.generation == id && c.review.is_some())
            .ok_or(STALE)?;
        let permit = w.jobs.admit()?;
        let lease = store
            .lease("writer.lock")?
            .ok_or("Another fixture file is being prepared. Wait for it to finish.")?;
        let v = &review.view;
        let receipt = FixtureReceipt {
            id: preview_id,
            phase: FixturePhase::Writing,
            key_label: v.key.label.clone(),
            destination_name: v.destination.name.clone(),
            destination_folder: v.destination.folder.clone(),
            customers: v.rows.customers.len() as u32,
            orders: v.rows.orders.len() as u32,
            message: "Preparing the reviewed SQLite file.".into(),
        };
        let record = Record {
            session: session_id,
            scope: review.source.scope()?,
            path: c.destination.path().to_owned(),
            grant: c.destination.grant().map_err(local_error)?,
            digest: sqlite::digest(&v.rows).map_err(local_error)?,
            receipt,
        };
        store.admit(&record)?;
        state.choices.remove(&choice_id);
        state.active.insert(id, flag.clone());
        (record, lease, permit)
    };
    let answer = record.receipt.clone();
    let session = record.session.clone();
    tauri::async_runtime::spawn(async move {
        let _permit = permit;
        let fixtures = app.state::<PrivateFixtures>();
        let w = app
            .state::<crate::workspaces::Workspaces>()
            .for_session(&session)
            .await;
        let p = app.state::<Profiles>();
        finish(&fixtures, &w, &p, id, review, flag, record, lease).await;
    });
    Ok(answer)
}

type Outcome = (FixturePhase, String);
fn file_failure(error: datastratum_sqlite::Error) -> Outcome {
    match error.kind {
        Failure::Occupied => (
            FixturePhase::Occupied,
            "The destination is occupied. Choose an unused file and review the sample again."
                .into(),
        ),
        Failure::CreateUncertain => (FixturePhase::Unverified, UNCONFIRMED.into()),
        _ => (FixturePhase::Failed, local_error(error)),
    }
}
async fn recheck(
    fixtures: &PrivateFixtures,
    w: &Workbench,
    p: &Profiles,
    review: &Review,
) -> Result<()> {
    current_key(fixtures, review).await?;
    let live = review.source.live(p).await?;
    let observed = tokio::time::timeout(
        Duration::from_secs(35),
        datastratum_postgres::private_fixture::inspect(live.session),
    )
    .await
    .map_err(|_| "The PostgreSQL source check timed out.")?
    .map_err(source::error)?;
    if !review.source.matches_read(&observed) || review.shape != observed.identity {
        return Err(STALE.into());
    }
    review.source.check(w, p).await?;
    Ok(())
}

async fn prepare(
    fixtures: &PrivateFixtures,
    w: &Workbench,
    p: &Profiles,
    review: Arc<Review>,
) -> std::result::Result<sqlite::Prepared, Outcome> {
    let target = review.clone();
    let prepared =
        tokio::task::spawn_blocking(move || target.destination.prepare(&target.view.rows))
            .await
            .map_err(|_| {
                (
                    FixturePhase::Failed,
                    "The local fixture writer stopped before publication.".into(),
                )
            })?
            .map_err(file_failure)?;
    recheck(fixtures, w, p, &review)
        .await
        .map_err(|message| (FixturePhase::Failed, message))?;
    Ok(prepared)
}

#[allow(clippy::too_many_arguments)]
async fn finish(
    fixtures: &PrivateFixtures,
    w: &Workbench,
    p: &Profiles,
    id: Uuid,
    review: Arc<Review>,
    flag: Arc<AtomicU8>,
    mut record: Record,
    _lease: store::Lease,
) {
    #[cfg(test)]
    fixtures.wait_before_publication(id, &flag).await;
    let prepared = if flag.load(Ordering::Acquire) == CANCELLED {
        Err((FixturePhase::Cancelled, CANCELLED_MESSAGE.to_owned()))
    } else {
        prepare(fixtures, w, p, review).await
    };
    let outcome = match prepared {
        Err(outcome) if flag.load(Ordering::Acquire) != CANCELLED => outcome,
        Err(_) => (FixturePhase::Cancelled, CANCELLED_MESSAGE.into()),
        Ok(_)
            if flag
                .compare_exchange(PREPARING, PUBLISHING, Ordering::AcqRel, Ordering::Acquire)
                .is_err() =>
        {
            (FixturePhase::Cancelled, CANCELLED_MESSAGE.into())
        }
        Ok(file) => {
            // Once publication starts a late cancellation always observes the actual outcome.
            match tokio::task::spawn_blocking(move || file.publish()).await {
                Ok(Ok(())) => {
                    #[cfg(test)]
                    if fixtures.lost_acknowledgement(id) {
                        if let Ok(mut state) = fixtures.state() {
                            state.active.remove(&id);
                        }
                        // Leave the admitted row exactly as a process exit would.
                        return;
                    }
                    (FixturePhase::Published, "The reviewed file was published. Verify it through a fresh read-only handle.".into())
                }
                Ok(Err(error)) => file_failure(error),
                Err(_) => (FixturePhase::Unverified, UNCONFIRMED.into()),
            }
        }
    };
    record.set(outcome.0, &outcome.1);
    // If the local journal cannot acknowledge the result, its original Writing row
    // remains durable. After lease release it becomes Unverified.
    let _ = fixtures.store().and_then(|s| s.save(&record));
    if let Ok(mut state) = fixtures.state() {
        state.active.remove(&id);
    }
}
#[tauri::command]
pub(crate) async fn private_fixture_status(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
    run_id: String,
) -> Result<FixtureReceipt> {
    let r = fixtures
        .authorized_record(&w, &profiles, &session_id, parse(&run_id)?)
        .await?;
    Ok(fixtures.store()?.recovered(r)?.receipt)
}
#[tauri::command]
pub(crate) async fn private_fixture_cancel(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
    run_id: String,
) -> Result<FixtureReceipt> {
    let id = parse(&run_id)?;
    let r = fixtures
        .authorized_record(&w, &profiles, &session_id, id)
        .await?;
    let active = fixtures.state()?.active.get(&id).cloned();
    if let Some(flag) = &active {
        let _ = flag.compare_exchange(PREPARING, CANCELLED, Ordering::AcqRel, Ordering::Acquire);
    }
    let store = fixtures.store()?;
    let mut receipt = store.recovered(store.get(id)?.unwrap_or(r))?.receipt;
    if receipt.phase == FixturePhase::Writing {
        receipt.message = match active.as_deref().map(|flag| flag.load(Ordering::Acquire)) {
            Some(CANCELLED) => "Cancellation was requested. Waiting for temporary work to stop.",
            Some(_) => "Publication has already started. Wait for its outcome.",
            None => {
                "Another desktop instance owns this writer. Stop it there or refresh this receipt."
            }
        }
        .into();
    }
    Ok(receipt)
}

#[tauri::command]
pub(crate) async fn private_fixture_verify(
    w: crate::workspaces::Scoped<Workbench>,
    profiles: State<'_, Profiles>,
    fixtures: State<'_, PrivateFixtures>,
    session_id: String,
    run_id: String,
) -> Result<FixtureReceipt> {
    let id = parse(&run_id)?;
    fixtures
        .authorized_record(&w, &profiles, &session_id, id)
        .await?;
    let dir = fixtures.directory.clone();
    blocking(move || {
        let store = Store::open(&dir)?;
        let _lease = store.lease("verification.lock")?.ok_or("Another fixture verification is in progress.")?;
        let record = store.get(id)?.ok_or(STALE)?;
        let mut record = store.recovered(record)?;
        if !matches!(record.receipt.phase, FixturePhase::Published | FixturePhase::Unverified | FixturePhase::Verified) {
            return Err("Verification is available after publication or an interrupted acknowledgement.".into());
        }
        match sqlite::verify(&record.path, &dir, &record.digest, &record.grant) {
            Ok(()) => record.set(FixturePhase::Verified,
                "SQLite integrity, foreign keys, schema and reviewed rows matched on a fresh read."),
            Err(error) => {
                let message = match error.kind {
                    Failure::Missing => "The selected file is missing. Publication remains unverified.".into(),
                    Failure::Invalid | Failure::Changed => "The selected file differs from the reviewed fixture. Its contents have been preserved.".into(),
                    _ => format!("The selected file could not be verified. {}", local_error(error)),
                };
                record.set(FixturePhase::Unverified, &message);
            }
        }
        store.save(&record)?;
        Ok(record.receipt)
    }).await
}
