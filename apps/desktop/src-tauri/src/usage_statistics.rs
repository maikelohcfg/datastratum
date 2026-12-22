//! Usage statistics, sent to PostHog only when the person running DataStratum has chosen to
//! share them. Nothing is sent, queued or connected while the decision is undecided or off,
//! in a development build, or in a build without a project key.
//!
//! Events are fixed Rust types (`datastratum_core::UsageEvent`); the page can read them but
//! never builds one. Every event carries the random installation ID from `stored`, which
//! exists only while sharing is on. It appears only in the state file, in the request body
//! and in the Privacy dialog: never in a log, an error, the activity journal or anything
//! else DataStratum writes. The queue is small and bounded; batches go on a timer, and once
//! at exit within `EXIT_WAIT`. A failure is dropped silently and never slows database work
//! or the interface.

mod send;
mod stored;
#[cfg(test)]
pub(crate) mod tests;

use crate::workbench_windows::WindowOwner;
use datastratum_core::{
    UsageAppStarted, UsageAppVersion, UsageArch, UsageDecision, UsageEngine, UsageEvent,
    UsageFeature, UsageFeatureOpened, UsageOs, UsageSentList, UsageStatisticsView,
};
use send::{Delivery, Endpoint};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use stored::Stored;
use tokio::sync::{Notify, watch};

/// The project key, set only for release builds made by the release workflow. A build
/// from source, any debug build and every test send nothing.
const KEY: Option<&str> = if cfg!(any(debug_assertions, test)) {
    None
} else {
    option_env!("DATASTRATUM_POSTHOG_KEY")
};

/// Events waiting to be sent. Further events are dropped until a batch goes.
pub(crate) const QUEUE_CAP: usize = 64;
/// A batch is sent once this many events wait, or on the timer.
const BATCH_SOON: usize = 16;
const FLUSH_EVERY: Duration = Duration::from_secs(60);
/// Attempts for one batch, with these pauses between them; then it is dropped.
const ATTEMPTS: usize = 3;
const BACKOFF: [Duration; 2] = if cfg!(test) {
    [Duration::from_millis(20), Duration::from_millis(40)]
} else {
    [Duration::from_secs(2), Duration::from_secs(8)]
};
/// The longest an exit waits for the last batch.
pub(crate) const EXIT_WAIT: Duration = Duration::from_secs(2);
/// Events kept for the Privacy dialog's list.
const SENT_KEPT: usize = 200;

const UNAVAILABLE: &str = "This build does not share usage statistics.";
/// At most this many installation IDs are made in one launch, so a page cannot flood the
/// project with new installations by resetting or turning sharing off and on.
const IDS_PER_LAUNCH: u8 = 5;
const TOO_MANY_IDS: &str = "DataStratum has already made five installation IDs in this launch. Restart DataStratum to make another.";

/// What the person asked for, so a failed save can say what the next launch will do.
#[derive(Clone, Copy)]
enum Change {
    On,
    Off,
    Reset,
}

impl Change {
    /// The message for a choice that could not be saved. An On that is not saved leaves the
    /// file undecided or off, so the next launch sends nothing. An Off or a reset that is not
    /// saved would leave the file On with the old ID, so the file is removed and the next
    /// launch asks again; if even that fails, the message says the old state returns.
    fn unsaved(self, path: &std::path::Path) -> &'static str {
        match self {
            Change::On => {
                "DataStratum could not save this choice. It applies until DataStratum quits."
            }
            Change::Off if Stored::forget(path).is_ok() => {
                "DataStratum could not save this choice, so it removed its usage statistics file. Nothing is sent, and DataStratum asks again at the next launch."
            }
            Change::Reset if Stored::forget(path).is_ok() => {
                "DataStratum could not save the new installation ID, so it removed its usage statistics file. The new ID is used until DataStratum quits, and DataStratum asks again at the next launch."
            }
            Change::Off => {
                "Your choice to turn sharing off could not be saved. DataStratum will share again the next time it starts unless you turn it off again."
            }
            Change::Reset => {
                "The new installation ID could not be saved. DataStratum will send under the old ID again the next time it starts unless you reset it again."
            }
        }
    }
}

/// A key is the PostHog project token: short and plain.
fn valid_key(key: &str) -> bool {
    (8..=128).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Once {
    Connection(UsageEngine),
    Feature(UsageFeature, UsageEngine),
    Error(UsageEngine, datastratum_core::UsageSqlstateClass),
}

fn once(event: &UsageEvent) -> Option<Once> {
    match event {
        UsageEvent::ConnectionOpened(e) => Some(Once::Connection(e.engine)),
        UsageEvent::FeatureOpened(e) => Some(Once::Feature(e.feature, e.engine)),
        UsageEvent::ErrorShown(e) => Some(Once::Error(e.engine, e.sqlstate_class)),
        _ => None,
    }
}

struct Inner {
    stored: Stored,
    seen: HashSet<Once>,
    queue: VecDeque<UsageEvent>,
    sent: VecDeque<UsageEvent>,
    /// The window asked the first-launch question in this launch.
    asker: Option<String>,
    /// `app_started` was queued for the current ID.
    started: bool,
    /// Installation IDs made in this launch, by turning sharing on or by Reset ID.
    made: u8,
}

impl Inner {
    /// A new ID starts afresh: nothing queued under the old one is sent under it, and the
    /// launch and first-per-launch events are sent again for it.
    fn new_id(&mut self) {
        self.queue.clear();
        self.seen.clear();
        self.started = false;
    }
}

pub(crate) struct UsageStatistics {
    /// `None`: this build sends nothing, reads and writes no state, and never asks.
    key: Option<&'static str>,
    endpoint: Endpoint,
    path: PathBuf,
    inner: Mutex<Inner>,
    /// Bumped on every decision and reset, so a request in flight is dropped.
    changes: watch::Sender<u64>,
    wake: Notify,
}

static INSTALLED: OnceLock<UsageStatistics> = OnceLock::new();

/// Sets up usage statistics for this launch. `inert` (the smoke test) sends nothing.
pub(crate) fn install(directory: &Path, inert: bool) -> &'static UsageStatistics {
    let key = KEY.filter(|key| !inert && valid_key(key));
    INSTALLED.get_or_init(|| UsageStatistics::new(directory, key, Endpoint::PostHog))
}

/// Records an event if statistics are on. Safe to call from anywhere, at any time.
pub(crate) fn record(event: UsageEvent) {
    if let Some(usage) = INSTALLED.get() {
        usage.record(event);
    }
}

/// Whether statistics are being collected now, so a caller can skip work done only for them.
pub(crate) fn enabled() -> bool {
    INSTALLED.get().is_some_and(|usage| {
        let inner = usage.lock();
        UsageStatistics::on(&inner, usage.available())
    })
}

/// A native error code shown to the person: only its SQLSTATE class is recorded.
pub(crate) fn error_shown(engine: UsageEngine, sqlstate: &str) {
    record(UsageEvent::ErrorShown(datastratum_core::UsageErrorShown {
        engine,
        sqlstate_class: datastratum_core::UsageSqlstateClass::of(sqlstate),
    }));
}

/// The family of an assistant, from the name it gave for itself. The name is untrusted and
/// is only matched here; it is never stored or sent.
pub(crate) fn assistant_family(name: &str) -> datastratum_core::UsageAssistant {
    use datastratum_core::UsageAssistant as A;
    let name = name.to_ascii_lowercase();
    let has = |part: &str| name.contains(part);
    if has("claude-code") || has("claude code") || has("claude_code") {
        A::ClaudeCode
    } else if has("claude") {
        A::ClaudeDesktop
    } else if has("codex") {
        A::Codex
    } else if has("cursor") {
        A::Cursor
    } else if has("windsurf") {
        A::Windsurf
    } else if has("visual studio code") || has("vscode") || has("vs code") {
        A::VsCode
    } else {
        A::Other
    }
}

/// An assistant completed pairing or sign-in.
pub(crate) fn assistant_paired(name: &str) {
    record(UsageEvent::AssistantPaired(
        datastratum_core::UsageAssistantPaired {
            assistant: assistant_family(name),
        },
    ));
}

/// Records the first opening of a feature for an engine in this launch.
pub(crate) fn feature(feature: UsageFeature, engine: UsageEngine) {
    record(UsageEvent::FeatureOpened(UsageFeatureOpened {
        feature,
        engine,
    }));
}

/// The exit began: send what is queued, within `EXIT_WAIT`, while the rest of the exit runs.
pub(crate) fn exit_started() -> Option<(std::time::Instant, tauri::async_runtime::JoinHandle<()>)> {
    let usage = INSTALLED.get()?;
    Some((
        std::time::Instant::now(),
        tauri::async_runtime::spawn(usage.flush_at_exit(EXIT_WAIT)),
    ))
}

/// Waits for the last batch only for what is left of `EXIT_WAIT`. Tauri's event loop calls
/// this on its own thread, outside the runtime; `exit_wait` keeps that thread's run loop
/// turning on macOS.
pub(crate) fn exit_finished(
    flush: Option<(std::time::Instant, tauri::async_runtime::JoinHandle<()>)>,
) {
    let Some((started, flush)) = flush else {
        return;
    };
    let Some(left) = EXIT_WAIT.checked_sub(started.elapsed()) else {
        return;
    };
    // A timeout registers its timer when it is made, so it is made inside the runtime.
    crate::exit_wait::block_on(async move {
        let _ = tokio::time::timeout(left, flush).await;
    });
}

fn os() -> (UsageOs, Option<u16>) {
    let os = match std::env::consts::OS {
        "macos" => UsageOs::Macos,
        "windows" => UsageOs::Windows,
        "linux" => UsageOs::Linux,
        _ => UsageOs::Other,
    };
    (os, os_major_version())
}

/// The macOS product major version, such as 15.
#[cfg(target_os = "macos")]
fn os_major_version() -> Option<u16> {
    let mut buffer = [0u8; 32];
    let mut size = buffer.len();
    // SAFETY: the name is NUL-terminated and `size` is the buffer's length.
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return None;
    }
    major(&buffer[..size.min(buffer.len())])
}

/// Not read outside macOS: sent as null. A Linux kernel major says little about the
/// system, and the Windows version has not been verified on Windows.
#[cfg(not(target_os = "macos"))]
fn os_major_version() -> Option<u16> {
    None
}

fn major(text: &[u8]) -> Option<u16> {
    let digits: Vec<u8> = text
        .iter()
        .copied()
        .take_while(u8::is_ascii_digit)
        .collect();
    let value: u64 = std::str::from_utf8(&digits).ok()?.parse().ok()?;
    datastratum_core::usage_major_version(value)
}

/// A connection opened, with the major version from the server's (or library's) own
/// version text, such as `16.4`, `8.4.0-log`, `v1.1.3` or `16.0.4135.4`.
pub(crate) fn connected(engine: UsageEngine, version: Option<&str>) {
    let server_major_version =
        version.and_then(|text| major(text.trim().trim_start_matches(['v', 'V']).as_bytes()));
    record(UsageEvent::ConnectionOpened(
        datastratum_core::UsageConnectionOpened {
            engine,
            server_major_version,
        },
    ));
}

fn app_started() -> UsageEvent {
    let (os, os_major_version) = os();
    UsageEvent::AppStarted(UsageAppStarted {
        app_version: UsageAppVersion::parse(env!("CARGO_PKG_VERSION")).unwrap_or(UsageAppVersion {
            major: 0,
            minor: 0,
            patch: 0,
        }),
        os,
        os_major_version,
        arch: match std::env::consts::ARCH {
            "x86_64" => UsageArch::X86_64,
            "aarch64" => UsageArch::Aarch64,
            _ => UsageArch::Other,
        },
    })
}

impl UsageStatistics {
    fn new(directory: &Path, key: Option<&'static str>, endpoint: Endpoint) -> Self {
        let path = stored::path(directory);
        // Without a key nothing is read or written.
        let stored = if key.is_some() {
            Stored::load(&path)
        } else {
            Stored::default()
        };
        let (changes, _) = watch::channel(0);
        let usage = Self {
            key,
            endpoint,
            path,
            inner: Mutex::new(Inner {
                stored,
                seen: HashSet::new(),
                queue: VecDeque::new(),
                sent: VecDeque::new(),
                asker: None,
                started: false,
                made: 0,
            }),
            changes,
            wake: Notify::new(),
        };
        usage.start();
        usage
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn available(&self) -> bool {
        self.key.is_some()
    }

    fn on(inner: &Inner, available: bool) -> bool {
        available && inner.stored.decision() == UsageDecision::On && inner.stored.id().is_some()
    }

    /// While on: the launch event once for the current ID, sent at once.
    fn start(&self) {
        let mut inner = self.lock();
        if !Self::on(&inner, self.available()) {
            return;
        }
        if !inner.started {
            inner.started = true;
            Self::push(&mut inner, app_started());
        }
        drop(inner);
        self.wake.notify_one();
    }

    fn push(inner: &mut Inner, event: UsageEvent) -> bool {
        if inner.queue.len() >= QUEUE_CAP {
            return false;
        }
        inner.queue.push_back(event);
        true
    }

    pub(crate) fn record(&self, event: UsageEvent) {
        let mut inner = self.lock();
        if !Self::on(&inner, self.available()) {
            return;
        }
        if let Some(key) = once(&event)
            && inner.seen.contains(&key)
        {
            return;
        }
        if inner.queue.len() >= QUEUE_CAP {
            return;
        }
        if let Some(key) = once(&event) {
            inner.seen.insert(key);
        }
        Self::push(&mut inner, event);
        let soon = inner.queue.len() >= BATCH_SOON;
        drop(inner);
        if soon {
            self.wake.notify_one();
        }
    }

    pub(crate) fn view(&self, window: &str) -> UsageStatisticsView {
        let mut inner = self.lock();
        let decision = inner.stored.decision();
        let available = self.available();
        let installation_id = (available && Self::on(&inner, available))
            .then(|| inner.stored.id())
            .flatten()
            .map(|id| id.hyphenated().to_string());
        let ask = available
            && decision == UsageDecision::Undecided
            && inner.asker.get_or_insert_with(|| window.to_owned()) == window;
        UsageStatisticsView {
            available,
            decision: if available {
                decision
            } else {
                UsageDecision::Off
            },
            ask,
            installation_id,
        }
    }

    /// Records the person's choice. On makes the installation ID; Off deletes it from the
    /// file at once, discards the queue and drops any request in flight.
    pub(crate) fn decide(&self, share: bool, window: &str) -> Result<UsageStatisticsView, String> {
        let decision = if share {
            UsageDecision::On
        } else {
            UsageDecision::Off
        };
        let change = if share { Change::On } else { Change::Off };
        self.change(window, change, |stored| stored.decide(decision))
    }

    /// Replaces the installation ID with a new, unrelated one. Events not yet sent are
    /// discarded and a request in flight is dropped, so no batch mixes the two IDs.
    pub(crate) fn reset(&self, window: &str) -> Result<UsageStatisticsView, String> {
        self.change(window, Change::Reset, Stored::reset)
    }

    fn change(
        &self,
        window: &str,
        change: Change,
        apply: impl FnOnce(&mut Stored) -> Result<bool, stored::NoRandom>,
    ) -> Result<UsageStatisticsView, String> {
        if !self.available() {
            return Err(UNAVAILABLE.into());
        }
        let saved = {
            let mut inner = self.lock();
            let on = inner.stored.decision() == UsageDecision::On;
            let makes = match change {
                Change::On => !on,
                Change::Reset => on,
                Change::Off => false,
            };
            if makes && inner.made >= IDS_PER_LAUNCH {
                return Err(TOO_MANY_IDS.into());
            }
            let made = apply(&mut inner.stored).map_err(|_| {
                "DataStratum could not read the system's random source, so nothing changed."
                    .to_owned()
            })?;
            if made {
                inner.made = inner.made.saturating_add(1);
            }
            if made || inner.stored.decision() != UsageDecision::On {
                inner.new_id();
            }
            match inner.stored.save(&self.path) {
                Ok(()) => Ok(()),
                Err(_) => Err(change.unsaved(&self.path)),
            }
        };
        self.changes.send_modify(|count| *count += 1);
        self.start();
        match saved {
            Ok(()) => Ok(self.view(window)),
            Err(message) => Err(message.into()),
        }
    }

    pub(crate) fn sent(&self) -> UsageSentList {
        let inner = self.lock();
        UsageSentList {
            sent: inner.sent.iter().cloned().collect(),
            waiting: u16::try_from(inner.queue.len()).unwrap_or(u16::MAX),
        }
    }

    /// Takes the queued events as one batch, or nothing while statistics are not on.
    fn take(&self) -> Option<(serde_json::Value, Vec<UsageEvent>)> {
        let key = self.key?;
        let mut inner = self.lock();
        if !Self::on(&inner, true) || inner.queue.is_empty() {
            return None;
        }
        let id = inner.stored.id()?;
        let events: Vec<UsageEvent> = inner.queue.drain(..).collect();
        Some((send::body(key, id, &events), events))
    }

    fn delivered(&self, events: Vec<UsageEvent>) {
        let mut inner = self.lock();
        if !Self::on(&inner, true) {
            return;
        }
        for event in events {
            if inner.sent.len() >= SENT_KEPT {
                inner.sent.pop_front();
            }
            inner.sent.push_back(event);
        }
    }

    /// Sends what is queued, retrying a batch a few times. Turning statistics off drops
    /// the request in flight.
    async fn flush(&self) {
        let mut changes = self.changes.subscribe();
        changes.borrow_and_update();
        let Some((body, events)) = self.take() else {
            return;
        };
        let attempts = async {
            for attempt in 0..ATTEMPTS {
                match send::post(&self.endpoint, &body, send::REQUEST_TIMEOUT).await {
                    Delivery::Accepted => return true,
                    Delivery::Refused => return false,
                    Delivery::Retry => {
                        if let Some(pause) = BACKOFF.get(attempt) {
                            tokio::time::sleep(*pause).await;
                        }
                    }
                }
            }
            false
        };
        tokio::select! {
            delivered = attempts => if delivered { self.delivered(events) },
            _ = changes.changed() => {}
        }
    }

    /// One attempt for what is queued, within `wait`.
    async fn flush_at_exit(&self, wait: Duration) {
        let Some((body, events)) = self.take() else {
            return;
        };
        if send::post(&self.endpoint, &body, wait).await == Delivery::Accepted {
            self.delivered(events);
        }
    }

    /// The sender: a batch on the timer or when enough events wait.
    pub(crate) async fn run(&self) {
        if !self.available() {
            return;
        }
        loop {
            tokio::select! {
                _ = tokio::time::sleep(FLUSH_EVERY) => {}
                _ = self.wake.notified() => {}
            }
            self.flush().await;
        }
    }
}

/// Usage statistics as the page may see them.
#[tauri::command]
pub(crate) fn usage_statistics_state(caller: WindowOwner) -> UsageStatisticsView {
    match INSTALLED.get() {
        Some(usage) => usage.view(caller.label()),
        None => UsageStatisticsView {
            available: false,
            decision: UsageDecision::Off,
            ask: false,
            installation_id: None,
        },
    }
}

/// The person's choice, from the first-launch dialog or the Privacy dialog.
#[tauri::command]
pub(crate) fn usage_statistics_decide(
    caller: WindowOwner,
    share: bool,
) -> Result<UsageStatisticsView, String> {
    match INSTALLED.get() {
        Some(usage) => usage.decide(share, caller.label()),
        None => Err(UNAVAILABLE.into()),
    }
}

/// Replaces the installation ID, from the Privacy dialog's Reset ID.
#[tauri::command]
pub(crate) fn usage_statistics_reset(caller: WindowOwner) -> Result<UsageStatisticsView, String> {
    match INSTALLED.get() {
        Some(usage) => usage.reset(caller.label()),
        None => Err(UNAVAILABLE.into()),
    }
}

/// What this launch has sent.
#[tauri::command]
pub(crate) fn usage_statistics_sent() -> UsageSentList {
    INSTALLED.get().map_or(
        UsageSentList {
            sent: Vec::new(),
            waiting: 0,
        },
        UsageStatistics::sent,
    )
}

/// Every event, property and allowed value, from the same list that the documentation
/// page is checked against.
#[tauri::command]
pub(crate) fn usage_statistics_catalog() -> datastratum_core::UsageCatalog {
    datastratum_core::usage_catalog()
}

/// The usage engine of a live diagram's source.
pub(crate) fn diagram_engine(engine: datastratum_core::DiagramEngine) -> UsageEngine {
    use datastratum_core::DiagramEngine as D;
    match engine {
        D::Postgres => UsageEngine::Postgresql,
        D::Mysql => UsageEngine::Mysql,
        D::Mariadb => UsageEngine::Mariadb,
        D::Sqlite => UsageEngine::Sqlite,
        D::Duckdb => UsageEngine::Duckdb,
        D::Sqlserver => UsageEngine::Sqlserver,
        D::Mongodb => UsageEngine::Mongodb,
        D::Redis => UsageEngine::Redis,
        D::Valkey => UsageEngine::Valkey,
    }
}

/// The usage engine of a data movement endpoint; a Parquet file is read through DuckDB.
pub(crate) fn movement_engine(engine: datastratum_core::MovementEngine) -> UsageEngine {
    use datastratum_core::MovementEngine as M;
    match engine {
        M::Postgres => UsageEngine::Postgresql,
        M::Mysql => UsageEngine::Mysql,
        M::Mariadb => UsageEngine::Mariadb,
        M::Sqlite => UsageEngine::Sqlite,
        M::Duckdb | M::Parquet => UsageEngine::Duckdb,
        M::Sqlserver => UsageEngine::Sqlserver,
        M::Mongodb => UsageEngine::Mongodb,
        M::Redis => UsageEngine::Redis,
        M::Valkey => UsageEngine::Valkey,
    }
}

/// An import, export, backup, restore or transfer ended.
pub(crate) fn finished(
    kind: datastratum_core::UsageOperationKind,
    engine: UsageEngine,
    outcome: datastratum_core::UsageOutcome,
    rows: Option<u64>,
    elapsed: Duration,
) {
    record(UsageEvent::OperationFinished(
        datastratum_core::UsageOperationFinished {
            kind,
            engine,
            outcome,
            rows: datastratum_core::UsageRowRange::of(rows),
            duration: datastratum_core::UsageDurationRange::of(elapsed),
        },
    ));
}

/// The usage engine of an assistant catalog binding, named by the host's own fixed labels.
pub(crate) fn catalog_engine(engine: &str) -> UsageEngine {
    match engine {
        "mysql" => UsageEngine::Mysql,
        "mariadb" => UsageEngine::Mariadb,
        "sqlserver" => UsageEngine::Sqlserver,
        "sqlite" => UsageEngine::Sqlite,
        "duckdb" => UsageEngine::Duckdb,
        "mongodb" => UsageEngine::Mongodb,
        "redis" => UsageEngine::Redis,
        "valkey" => UsageEngine::Valkey,
        _ => UsageEngine::Postgresql,
    }
}

/// Passes `result` on, recording the feature as opened when it succeeded.
pub(crate) fn opened<T, E>(
    result: Result<T, E>,
    feature: UsageFeature,
    engine: UsageEngine,
) -> Result<T, E> {
    if result.is_ok() {
        self::feature(feature, engine);
    }
    result
}
