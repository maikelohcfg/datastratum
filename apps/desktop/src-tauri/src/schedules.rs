//! App-open local scheduling. Only a reviewed native activation can claim an occurrence.
#[cfg(all(test, feature = "fixtures"))]
mod capacity_tests;
pub(crate) mod commands;
#[cfg(all(test, feature = "fixtures"))]
mod exit_fixture;
mod ledger;
mod output;
mod scratch;
#[cfg(test)]
mod tests;
mod timing;
mod worker;

use crate::{portable_workspace, profiles::Profiles};
use datastratum_core::{ScheduleReview, ScheduleRun, ScheduleStep, ScheduleView};
use datastratum_postgres::backup as pg;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Manager, Runtime};
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
const CLOCK: &str = "The system clock is unavailable.";
const STALE: &str =
    "The reviewed schedule, profile or output folder changed. Review activation again.";
const PRIVATE: &str = "The private schedule history is unavailable.";
const GAP: i64 = 15_000;
fn now() -> Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .ok_or_else(|| CLOCK.into())
}
fn id() -> String {
    Uuid::new_v4().to_string()
}
#[derive(Clone, Serialize, Deserialize)]
struct Config {
    activation: String,
    folder: PathBuf,
    review: ScheduleReview,
    output: output::Destination,
    auth: String,
    endpoint: datastratum_core::BackupEndpoint,
    origin: pg::Database,
    tools: pg::Utilities,
}
struct Preview {
    config: Config,
    id: String,
    at: Instant,
}
struct State {
    ledger: Option<ledger::Ledger>,
    reviews: HashMap<(String, String), Preview>,
    workers: HashMap<String, Arc<AtomicBool>>,
    pending: HashMap<String, worker::Finish>,
    closing: bool,
    exiting: bool,
    started_ms: i64,
    last_tick: i64,
    #[cfg(test)]
    pause_verify: bool,
}
pub(crate) struct Schedules {
    dir: PathBuf,
    state: Mutex<State>,
}
impl Schedules {
    pub(crate) fn new(dir: PathBuf) -> Self {
        let now = now().unwrap_or(i64::MAX);
        Self {
            dir,
            state: Mutex::new(State {
                ledger: None,
                reviews: HashMap::new(),
                workers: HashMap::new(),
                pending: HashMap::new(),
                exiting: false,
                closing: false,
                started_ms: now,
                last_tick: now,
                #[cfg(test)]
                pause_verify: false,
            }),
        }
    }
    fn access<T>(&self, call: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        let mut s = self.state.lock().map_err(|_| PRIVATE)?;
        if s.ledger.is_none() {
            s.ledger = Some(ledger::Ledger::open(&self.dir)?)
        }
        s.reviews
            .retain(|_, p| p.at.elapsed() < Duration::from_secs(300));
        for (run, finish) in std::mem::take(&mut s.pending) {
            if worker::finish(&s, &run, &finish).is_err() {
                s.pending.insert(run, finish);
            } else {
                s.workers.remove(&run);
            }
        }
        call(&mut s)
    }
    pub(crate) fn closing_request(&self) -> bool {
        let Ok(mut s) = self.state.lock() else {
            return true;
        };
        s.closing = true;
        !s.exiting && !s.workers.is_empty()
    }

    /// **Keep running** or **Keep desktop open** answered the close question: new
    /// scheduled runs may start again. No run is touched.
    pub(crate) fn keep_running(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.closing = false;
        }
    }

    /// The scheduled runs in progress, unless **Exit now** already let the exit end them.
    pub(crate) fn unconfirmed_runs(&self) -> BTreeSet<String> {
        self.state
            .lock()
            .map(|s| {
                if s.exiting {
                    BTreeSet::new()
                } else {
                    s.workers.keys().cloned().collect()
                }
            })
            .unwrap_or_default()
    }

    /// **Stop and quit** in the exit question asked with no window open, for the runs it
    /// named: as **Exit now** does, record them as uncertain and stop their workers. Only
    /// when no other run is in progress may the exit end them without asking again. A run
    /// that could not be recorded here is recorded as uncertain at the next start.
    pub(crate) fn exit_now(&self, named: &BTreeSet<String>) {
        let runs: Vec<String> = self.state.lock().map_or_else(
            |_| Vec::new(),
            |s| {
                s.workers
                    .keys()
                    .filter(|run| named.contains(*run))
                    .cloned()
                    .collect()
            },
        );
        if let Err(error) = self.access(|s| s.db()?.interrupt(&runs)) {
            eprintln!(
                "DataStratum could not record the scheduled runs stopped by quitting: {error}"
            );
        }
        if let Ok(mut s) = self.state.lock() {
            for run in &runs {
                if let Some(stop) = s.workers.get(run) {
                    stop.store(true, Ordering::Release);
                }
            }
            if s.workers.keys().all(|run| named.contains(run)) {
                (s.closing, s.exiting) = (true, true);
            }
        }
    }

    pub(crate) fn exit_confirmed(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|s| s.closing && (s.exiting || s.workers.is_empty()))
    }

    /// Tests elsewhere: a scheduled run is in progress, without a ledger or a worker. The
    /// flag is the run's stop signal.
    #[cfg(test)]
    pub(crate) fn pretend_running(&self, run: &str) -> Arc<AtomicBool> {
        let mut s = self.state.lock().expect("schedules");
        let stop = Arc::<AtomicBool>::default();
        s.workers.insert(run.to_owned(), stop.clone());
        stop
    }

    /// Tests elsewhere: the run's worker ended, as a finished run's does.
    #[cfg(test)]
    pub(crate) fn pretend_finished(&self, run: &str) {
        let mut s = self.state.lock().expect("schedules");
        s.workers.remove(run);
    }

    /// Tests elsewhere: new scheduled runs are held back, because a close question is open
    /// or the exit was decided.
    #[cfg(test)]
    pub(crate) fn is_closing(&self) -> bool {
        self.state.lock().expect("schedules").closing
    }

    /// Tests elsewhere: **Exit now** or an answered quit let the exit end the runs.
    #[cfg(test)]
    pub(crate) fn is_exiting(&self) -> bool {
        self.state.lock().expect("schedules").exiting
    }

    /// Tests elsewhere: the person chose to exit from the scheduled-jobs dialog, as
    /// **Exit now** records it.
    #[cfg(test)]
    pub(crate) fn pretend_exit_now(&self) {
        let mut s = self.state.lock().expect("schedules");
        (s.closing, s.exiting) = (true, true);
    }
}
impl State {
    fn db(&self) -> Result<&ledger::Ledger> {
        self.ledger.as_ref().ok_or_else(|| PRIVATE.into())
    }
}
pub(crate) fn start<R: Runtime>(app: AppHandle<R>) {
    tauri::async_runtime::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            let _ = tick(&app, now().unwrap_or_default());
        }
    });
}
fn tick<R: Runtime>(app: &AppHandle<R>, at: i64) -> Result<()> {
    let work = app.state::<Schedules>().access(|s| {
        if s.closing || at <= 0 {
            return Ok(vec![]);
        }
        let awake = s.last_tick <= at && at.saturating_sub(s.last_tick) <= GAP;
        let workspaces = app.state::<crate::workspaces::Workspaces>();
        let claims = s.db()?.due(at, s.started_ms, awake, workspaces.jobs())?;
        s.last_tick = at;
        Ok(claims
            .into_iter()
            .map(|(config, run, permit)| {
                let stop = Arc::new(AtomicBool::new(false));
                s.workers.insert(run.clone(), stop.clone());
                (config, run, stop, permit)
            })
            .collect::<Vec<_>>())
    })?;
    for (config, run, stop, permit) in work {
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let _permit = permit;
            worker::execute(handle, config, run, stop).await
        });
    }
    Ok(())
}
