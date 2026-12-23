//! Resolve the scope of a close on the native side. A renderer can mark only
//! its own window. Only an application exit request can ask to quit all windows.
//! Each window has its own close question, and a quit has one of its own, so
//! closing one window never shows or answers another window's question.
//! If the page does not confirm that it shows a question within a few seconds,
//! because it is frozen or has crashed, DataStratum asks natively instead.
use super::{WorkbenchWindows, close_alert, require_window};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, Runtime, State, WebviewWindow};
use uuid::Uuid;

const STALE: &str = "Work changed in an open window. Keep editing and try closing again.";
/// How long a page has to confirm the close question before DataStratum asks
/// natively.
pub(super) const ANSWER_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Keep,
    Close,
    Quit,
}

#[derive(Clone, Debug, serde::Serialize)]
struct Review {
    ticket: Uuid,
    quit: bool,
    windows: usize,
    /// Running table exports in the question's scope: the window's own when it
    /// closes, every one when DataStratum quits.
    exports: usize,
    /// Running backups and restores in the same scope.
    backups: usize,
    /// Running PostgreSQL imports in the same scope.
    imports: usize,
    /// What closing or quitting does to the running exports, backups and restores, and
    /// imports. Built here for the page and the native questions alike.
    stopped: String,
    /// The question's button that closes or quits: built here for every copy.
    action: &'static str,
    /// What quitting does to running work it neither stops nor waits for: transfers,
    /// data movements, migration and designer applies, index creations and assistant changes.
    /// Built here for the page and the native questions alike; empty for a window close.
    unstopped: String,
    /// The running jobs the question is about. An approval names these jobs, not a count:
    /// a job that started after it, even in place of one that ended, is asked about again.
    #[serde(skip)]
    work: Work,
    /// Whether a page reported unfinished work in the scope, besides the exports.
    edits: bool,
    /// Closing the last workbench window: DataStratum then quits, so the scope and
    /// the question are a quit's, while the decision is still this window's close.
    last: bool,
    #[serde(skip)]
    owner: String,
    #[serde(skip)]
    approved: bool,
    #[serde(skip)]
    asked: Instant,
    #[serde(skip)]
    acknowledged: bool,
    #[serde(skip)]
    native: bool,
}

#[derive(Debug)]
enum Request {
    /// Nothing unfinished: let the close or quit continue.
    Pass,
    /// Ask in the page.
    Page(Review),
    /// The page did not confirm the question in time. Ask natively.
    Native(Review),
    /// A native question is already open.
    Wait,
}

/// Running table exports, backups and restores, with the windows to ask about them.
#[derive(Debug, Default)]
struct Background {
    owners: BTreeSet<String>,
    work: Work,
    /// The window being closed is the last workbench window.
    last: bool,
}

/// Running table exports, running backups and restores, and running PostgreSQL imports,
/// by job id per kind. No id is reused within a kind: backup ids are v4 UUIDs made in
/// Rust; export and import ids are chosen by the page, and the export and import stores
/// keep every job by its id, so an id that ran once is never run again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Work {
    pub(crate) exports: BTreeSet<Uuid>,
    pub(crate) backups: BTreeSet<Uuid>,
    pub(crate) imports: BTreeSet<Uuid>,
    /// The Run and export jobs among `exports`: quitting also cancels their statements.
    pub(crate) statements: BTreeSet<Uuid>,
    /// Running work that quitting asks about but neither stops nor waits for, by kind.
    /// Only a quit's scope holds it: closing a window other than the last leaves it as is.
    pub(crate) unstopped: BTreeSet<(Unstopped, Uuid)>,
}

/// A database write that runs outside the exit's stops. Quitting asks about it; the job
/// then ends with the process and records its own outcome for the next start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Unstopped {
    Transfer,
    Movement,
    Migration,
    Designer,
    Index,
    Change,
}

impl Work {
    fn any(&self) -> bool {
        self.counts() != (0, 0, 0) || !self.unstopped.is_empty()
    }

    /// How many running jobs of `kind` the question names.
    fn unstopped_count(&self, kind: Unstopped) -> usize {
        self.unstopped.iter().filter(|(k, _)| *k == kind).count()
    }

    /// Exports, backups and restores, and imports: what the questions say.
    pub(crate) fn counts(&self) -> (usize, usize, usize) {
        (self.exports.len(), self.backups.len(), self.imports.len())
    }

    /// An answer about `self` names `running`: every running job is one it was asked about.
    /// A Run and export the answer named only as an export is not named: its question did
    /// not say that quitting cancels its statement.
    fn covers(&self, running: &Work) -> bool {
        running.exports.is_subset(&self.exports)
            && running.statements.is_subset(&self.statements)
            && running.backups.is_subset(&self.backups)
            && running.imports.is_subset(&self.imports)
            && running.unstopped.is_subset(&self.unstopped)
    }

    /// Tests: `exports` and `backups` jobs with new ids.
    #[cfg(test)]
    fn of(exports: usize, backups: usize) -> Self {
        let ids = |count| (0..count).map(|_| Uuid::new_v4()).collect();
        Self {
            exports: ids(exports),
            backups: ids(backups),
            imports: BTreeSet::new(),
            statements: BTreeSet::new(),
            unstopped: BTreeSet::new(),
        }
    }

    /// Whether quitting stops any of this work: a running export, backup, restore or
    /// import. The question's button then says Stop and quit, and otherwise Quit.
    pub(crate) fn stops(&self) -> bool {
        self.counts() != (0, 0, 0)
    }
}

#[derive(Default)]
pub(super) struct Unfinished {
    owners: BTreeSet<String>,
    /// At most one question per window close, plus at most one for quitting.
    reviews: Vec<Review>,
    /// What the latest approved quit, or approved close of the last workbench window, said
    /// the exit stops. Only an exit whose every running job it named may pass.
    named: Option<Work>,
}

impl Unfinished {
    fn report(&mut self, label: &str, pending: bool) {
        let changed = if pending {
            self.owners.insert(label.to_owned())
        } else {
            self.owners.remove(label)
        };
        if changed {
            self.reviews.retain(|r| !r.quit && r.owner != label);
        }
    }

    pub(super) fn forget(&mut self, label: &str) {
        self.report(label, false);
    }

    pub(super) fn revoke_approval(&mut self) {
        self.reviews.retain(|r| !r.approved);
        self.named = None;
    }

    /// Whether an approved answer named all of `running`: the latest approved quit or
    /// last-window close, or an approved quit question still kept.
    fn names(&self, running: &Work) -> bool {
        self.named
            .as_ref()
            .is_some_and(|named| named.covers(running))
            || self
                .reviews
                .iter()
                .any(|r| r.approved && r.quit && r.work.covers(running))
    }

    fn find(&mut self, owner: &str, ticket: Uuid) -> Option<usize> {
        self.reviews
            .iter()
            .position(|r| r.owner == owner && r.ticket == ticket && !r.approved)
    }

    #[cfg(test)]
    fn request(&mut self, window: Option<&str>, now: Instant) -> Request {
        self.ask(window, now, &Background::default(), Mode::Request)
    }

    fn ask(
        &mut self,
        window: Option<&str>,
        now: Instant,
        background: &Background,
        mode: Mode,
    ) -> Request {
        let edits = match window {
            Some(label) => self.owners.contains(label),
            None => !self.owners.is_empty(),
        };
        let owners: BTreeSet<&str> = self
            .owners
            .iter()
            .chain(&background.owners)
            .map(String::as_str)
            .collect();
        let owner = match window {
            Some(label) if owners.contains(label) => label.to_owned(),
            Some(_) => return Request::Pass,
            None => match self.owners.first().or(background.owners.first()) {
                Some(owner) => owner.clone(),
                None => return Request::Pass,
            },
        };
        let owner = owner.as_str();
        // Only windows with unfinished page work count in "unfinished work in N windows".
        let windows = if window.is_some() {
            1
        } else {
            self.owners.len()
        };
        // Repeated OS requests must not stack dialogs or turn a one-window
        // decision into an application exit. A scheduled job can delay closing.
        let quit = window.is_none();
        let scope = self
            .reviews
            .iter()
            .position(|r| r.quit == quit && (quit || r.owner == owner));
        if mode == Mode::Refresh && scope.is_none_or(|index| self.reviews[index].approved) {
            // Answered meanwhile: a refresh must not bring the question back.
            return Request::Pass;
        }
        if let Some(index) = scope {
            let review = &mut self.reviews[index];
            if review.approved {
                // An approval answered the question as it was asked. A close approved
                // while another window was open is not a quit's approval, and the
                // reverse, so a change of the last window asks again.
                // Nor does it stop work that started after the question was answered.
                if review.owner == owner
                    && review.last == background.last
                    && review.work.covers(&background.work)
                {
                    return Request::Pass;
                }
                let dropped = self.reviews.remove(index);
                if dropped.quit || dropped.last {
                    // Its answer no longer says what the exit stops.
                    self.named = None;
                }
            } else {
                if review.native {
                    return Request::Wait;
                }
                (review.windows, review.edits) = (windows, edits);
                (review.exports, review.backups, review.imports) = background.work.counts();
                review.stopped = stopped_note(review.quit || background.last, &background.work);
                review.action = action(
                    review.quit || background.last,
                    edits,
                    background.work.stops(),
                );
                review.unstopped = unstopped_note(&background.work);
                review.work = background.work.clone();
                review.last = background.last;
                if review.acknowledged {
                    // A page can stop listening after it confirmed, so every
                    // re-sent question needs a fresh confirmation.
                    review.acknowledged = false;
                    review.asked = now;
                } else if now.saturating_duration_since(review.asked) >= ANSWER_WAIT {
                    review.native = true;
                    return Request::Native(review.clone());
                }
                return Request::Page(review.clone());
            }
        }
        let review = Review {
            ticket: Uuid::new_v4(),
            quit: window.is_none(),
            windows,
            exports: background.work.exports.len(),
            backups: background.work.backups.len(),
            imports: background.work.imports.len(),
            stopped: stopped_note(window.is_none() || background.last, &background.work),
            action: action(
                window.is_none() || background.last,
                edits,
                background.work.stops(),
            ),
            unstopped: unstopped_note(&background.work),
            work: background.work.clone(),
            edits,
            last: background.last,
            owner: owner.to_owned(),
            approved: false,
            asked: now,
            acknowledged: false,
            native: false,
        };
        self.reviews.push(review.clone());
        Request::Page(review)
    }

    /// The question the page has not confirmed in time, to ask natively once.
    fn overdue(&mut self, ticket: Uuid, asked: Instant) -> Option<Review> {
        let review = self.reviews.iter_mut().find(|r| {
            r.ticket == ticket && r.asked == asked && !r.approved && !r.acknowledged && !r.native
        })?;
        review.native = true;
        Some(review.clone())
    }

    /// The page shows the question. Only the window that was asked counts.
    fn acknowledge(&mut self, owner: &str, ticket: Uuid) {
        if let Some(index) = self.find(owner, ticket) {
            self.reviews[index].acknowledged = true;
        }
    }

    fn decide(&mut self, owner: &str, ticket: Uuid, discard: bool) -> Result<Decision, String> {
        let Some(index) = self.find(owner, ticket) else {
            return if discard {
                Err(STALE.into())
            } else {
                Ok(Decision::Keep)
            };
        };
        if !discard {
            self.reviews.remove(index);
            return Ok(Decision::Keep);
        }
        let review = &mut self.reviews[index];
        review.native = false;
        review.approved = true;
        if review.quit || review.last {
            // The exit that follows may stop what this answer was asked about.
            self.named = Some(review.work.clone());
        }
        Ok(if review.quit {
            Decision::Quit
        } else {
            Decision::Close
        })
    }
}

#[tauri::command]
pub(crate) fn workbench_window_changes<R: Runtime>(
    window: WebviewWindow<R>,
    windows: State<'_, WorkbenchWindows>,
    pending: bool,
) -> Result<(), String> {
    require_window(&window)?;
    let mut changes = windows.changes.lock().expect("window changes");
    changes.report(window.label(), pending);
    Ok(())
}

/// The running table and query exports, backups and restores a close of `label`, or a quit,
/// asks about. A window asks about the work it started. Quitting asks about all of it,
/// in the windows that started it, or in another open workbench window when theirs
/// have closed.
fn background<R: Runtime>(app: &AppHandle<R>, label: Option<&str>) -> Background {
    let (exports, backups, imports) = running_jobs(app);
    let in_scope = |jobs: &[(Uuid, String)]| {
        jobs.iter()
            .filter(|(_, owner)| label.is_none_or(|label| owner == label))
            .map(|(id, _)| *id)
            .collect()
    };
    let exports_in_scope: BTreeSet<Uuid> = in_scope(&exports);
    let work = Work {
        statements: statements(app, &exports_in_scope),
        exports: exports_in_scope,
        backups: in_scope(&backups),
        imports: in_scope(&imports),
        // Closing a window other than the last does not end these jobs, and its question
        // is unchanged; quitting, or closing the last window, asks about all of them.
        unstopped: if label.is_none() {
            unstopped_jobs(app)
                .into_iter()
                .map(|(kind, id, _)| (kind, id))
                .collect()
        } else {
            BTreeSet::new()
        },
    };
    let mut owners: BTreeSet<String> = match label {
        Some(label) => BTreeSet::from([label.to_owned()]),
        None => exports
            .into_iter()
            .chain(backups)
            .chain(imports)
            .map(|(_, owner)| owner)
            .chain(unstopped_jobs(app).into_iter().map(|(_, _, owner)| owner))
            .collect(),
    };
    owners.retain(|owner| super::registered(app, owner));
    let running = work.any();
    if label.is_none() && running && owners.is_empty() {
        let windows = app.webview_windows();
        let mut open = windows
            .values()
            .filter(|window| super::registered(app, window.label()));
        if let Some(window) = open
            .clone()
            .find(|window| window.is_focused().unwrap_or(false))
            .or_else(|| open.next())
        {
            owners.insert(window.label().to_owned());
        }
    }
    if !running || owners.is_empty() {
        // With no workbench window open, no page can ask: the exit asks natively.
        return Background::default();
    }
    Background {
        owners,
        work,
        last: false,
    }
}

/// The id and starting window of every running table or query export, of every running backup
/// and restore, and of every running import.
type Jobs = Vec<(Uuid, String)>;
fn running_jobs<R: Runtime>(app: &AppHandle<R>) -> (Jobs, Jobs, Jobs) {
    (
        app.try_state::<crate::export_commands::Exports>()
            .map(|exports| exports.running_jobs())
            .unwrap_or_default(),
        app.try_state::<crate::backup_commands::Backups>()
            .map(|backups| backups.running_jobs())
            .unwrap_or_default(),
        app.try_state::<crate::import_commands::Imports>()
            .map(|imports| imports.running_jobs())
            .unwrap_or_default(),
    )
}

/// The kind, id and starting window of every running transfer, data movement, migration
/// apply, designer apply, index being created and approved assistant change being committed: the work quitting
/// asks about but does not stop. Each service lists a job before its first write and
/// unlists it when it ends.
fn unstopped_jobs<R: Runtime>(app: &AppHandle<R>) -> Vec<(Unstopped, Uuid, String)> {
    let mut jobs = Vec::new();
    let mut add = |kind, listed: Jobs| {
        jobs.extend(listed.into_iter().map(|(id, owner)| (kind, id, owner)));
    };
    if let Some(transfers) = app.try_state::<crate::transfer_commands::Transfers>() {
        add(Unstopped::Transfer, transfers.running.jobs());
    }
    if let Some(movement) = app.try_state::<crate::data_movement::DataMovement>() {
        add(Unstopped::Movement, movement.running_jobs());
    }
    if let Some(snapshots) = app.try_state::<crate::workbench::snapshots::Snapshots>() {
        add(Unstopped::Migration, snapshots.migrations.jobs());
        add(Unstopped::Designer, snapshots.designs.jobs());
    }
    if let Some(proposals) = app.try_state::<crate::index_proposals::IndexProposals>() {
        add(Unstopped::Index, proposals.running.jobs());
    }
    if let Some(clients) = app.try_state::<crate::mcp_clients::McpClients>() {
        add(Unstopped::Change, clients.running.jobs());
    }
    jobs
}

/// Every running table or query export, backup, restore and import, whichever window
/// started it, and every running job quitting asks about but does not stop.
fn running<R: Runtime>(app: &AppHandle<R>) -> Work {
    let (exports, backups, imports) = running_jobs(app);
    let ids = |jobs: Jobs| jobs.into_iter().map(|(id, _)| id).collect();
    let exports: BTreeSet<Uuid> = ids(exports);
    Work {
        statements: statements(app, &exports),
        exports,
        backups: ids(backups),
        imports: ids(imports),
        unstopped: unstopped_jobs(app)
            .into_iter()
            .map(|(kind, id, _)| (kind, id))
            .collect(),
    }
}

/// The running work an exit would stop that no approved question named, if any.
pub(crate) fn unnamed<R: Runtime>(app: &AppHandle<R>) -> Option<Work> {
    let running = running(app);
    let windows = app.state::<WorkbenchWindows>();
    let changes = windows.changes.lock().expect("window changes");
    (running.any() && !changes.names(&running)).then_some(running)
}

/// The person approved stopping `work` from the exit's own question.
pub(crate) fn name<R: Runtime>(app: &AppHandle<R>, work: Work) {
    let windows = app.state::<WorkbenchWindows>();
    windows.changes.lock().expect("window changes").named = Some(work);
}

/// A workbench window was built. An approved close of the last window no longer ends
/// DataStratum, so its answer no longer names what an exit stops; an open last-window
/// question says so.
pub(crate) fn opened<R: Runtime>(app: &AppHandle<R>) {
    {
        let windows = app.state::<WorkbenchWindows>();
        windows.changes.lock().expect("window changes").named = None;
    }
    refresh_open(app);
}

/// Whether closing `label` ends DataStratum: with no workbench window left, Tauri
/// requests the exit, and the exit stops the running work. Only windows that exist count:
/// Open in New Window registers its label before it connects and builds the window.
pub(crate) fn last_window<R: Runtime>(app: &AppHandle<R>, label: &str) -> bool {
    super::registered(app, label)
        && !app
            .webview_windows()
            .keys()
            .any(|other| other != label && super::registered(app, other))
}

/// A workbench window opened or closed. A close question still open in a window that
/// became, or stopped being, the last workbench window is sent again with its current
/// scope under the same ticket, as a repeated close request does, so its text and buttons
/// say what the answer will do and the person is not asked twice. A native question
/// cannot change; its answer is asked again instead.
pub(crate) fn refresh_open<R: Runtime>(app: &AppHandle<R>) {
    let open: Vec<(String, bool)> = {
        let windows = app.state::<WorkbenchWindows>();
        let changes = windows.changes.lock().expect("window changes");
        changes
            .reviews
            .iter()
            .filter(|review| !review.quit && !review.approved && !review.native)
            .map(|review| (review.owner.clone(), review.last))
            .collect()
    };
    for (owner, last) in open {
        if last != last_window(app, &owner) {
            send(app, Some(&owner), Mode::Refresh);
        }
    }
}

/// How a question is asked.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    /// A close or quit request: ask, or ask again.
    Request,
    /// The scope of a question still open changed: send it again, or nothing if it was
    /// answered meanwhile. A refresh never creates a question.
    Refresh,
}

pub(crate) fn hold<R: Runtime>(app: &AppHandle<R>, label: Option<&str>) -> bool {
    send(app, label, Mode::Request)
}

fn send<R: Runtime>(app: &AppHandle<R>, label: Option<&str>, mode: Mode) -> bool {
    let last = label.is_some_and(|label| last_window(app, label));
    // Closing the last window quits: ask about everything a quit stops, in this window.
    let background = if last {
        Background {
            last,
            ..background(app, None)
        }
    } else {
        background(app, label)
    };
    let windows = app.state::<WorkbenchWindows>();
    let request = windows.changes.lock().expect("window changes").ask(
        label,
        Instant::now(),
        &background,
        mode,
    );
    let (review, native) = match request {
        Request::Pass => return false,
        Request::Wait => return true,
        Request::Page(review) => (review, false),
        Request::Native(review) => (review, true),
    };
    let Some(window) = app.get_webview_window(&review.owner) else {
        return true;
    };
    // A refresh takes focus only when the question became a quit, never from a window
    // that just opened.
    if mode == Mode::Request || review.last {
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        if !window.is_focused().unwrap_or(false) {
            let _ = window.set_focus();
        }
    }
    if native {
        ask_natively(window, review);
        return true;
    }
    let _ = app.emit_to(review.owner.as_str(), "workbench-close-review", &review);
    // Ask natively without another click if the page does not confirm in time.
    let (app, ticket, asked) = (app.clone(), review.ticket, review.asked);
    std::thread::spawn(move || {
        std::thread::sleep(ANSWER_WAIT);
        let windows = app.state::<WorkbenchWindows>();
        let due = windows
            .changes
            .lock()
            .expect("window changes")
            .overdue(ticket, asked);
        if let Some(review) = due
            && let Some(window) = app.get_webview_window(&review.owner)
        {
            ask_natively(window, review);
        }
    });
    true
}

/// What closing or quitting does to running table and query exports, backups, restores and
/// imports, as the page also says it.
pub(super) fn background_note(
    quit: bool,
    (exports, backups, imports): (usize, usize, usize),
) -> String {
    let exports = match (quit, exports) {
        (_, 0) => "",
        (false, 1) => {
            "An export started in this window keeps running and saves its file after the window closes."
        }
        (false, _) => {
            "The exports started in this window keep running and save their files after the window closes."
        }
        (true, 1) => {
            "Quitting stops the running export. Its file is not saved unless it is already being saved."
        }
        (true, _) => {
            "Quitting stops the running exports. Their files are not saved unless they are already being saved."
        }
    };
    let backups = match (quit, backups) {
        (_, 0) => "",
        (false, 1) => {
            "A backup or restore started in this window keeps running after the window closes."
        }
        (false, _) => {
            "The backups and restores started in this window keep running after the window closes."
        }
        (true, _) => {
            "Quitting stops a running backup, and a restore that has not reached its commit step. A restore at its commit step is left to finish."
        }
    };
    let imports = match (quit, imports) {
        (_, 0) => "",
        (false, 1) => {
            "An import started in this window keeps running after the window closes. Its Cancel import is in a Data tab on the same table, from the same saved connection."
        }
        (false, _) => {
            "The imports started in this window keep running after the window closes. Each one's Cancel import is in a Data tab on its table, from the same saved connection."
        }
        (true, 1) => {
            "Quitting cancels the running import, and PostgreSQL rolls it back. An import already at its commit step is given up to 10 seconds to finish."
        }
        (true, _) => {
            "Quitting cancels the running imports, and PostgreSQL rolls them back. An import already at its commit step is given up to 10 seconds to finish."
        }
    };
    [exports, backups, imports]
        .into_iter()
        .filter(|note| !note.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The Run and export jobs among `exports`.
fn statements<R: Runtime>(app: &AppHandle<R>, exports: &BTreeSet<Uuid>) -> BTreeSet<Uuid> {
    app.try_state::<crate::export_commands::Exports>()
        .map(|registry| {
            registry
                .statements
                .jobs()
                .into_iter()
                .map(|(id, _)| id)
                .filter(|id| exports.contains(id))
                .collect()
        })
        .unwrap_or_default()
}

/// The button that closes or quits, in every copy of the question. Unfinished work is
/// discarded; quitting says Stop only when it stops running work.
pub(crate) fn action(quit: bool, edits: bool, stops: bool) -> &'static str {
    match (quit, edits, stops) {
        (true, true, _) => "Discard and quit",
        (false, true, _) => "Discard and close",
        (true, false, true) => "Stop and quit",
        (true, false, false) => "Quit",
        (false, false, _) => "Close window",
    }
}

/// What closing (`quit` false) or quitting does to the running exports, backups and
/// restores, and imports, and for a quit to the statements of the Run and export jobs.
pub(crate) fn stopped_note(quit: bool, work: &Work) -> String {
    let statements = match (quit, work.statements.len()) {
        (false, _) | (_, 0) => "",
        (true, 1) => {
            "Quitting asks the database to cancel the Run and export's statement. A write it completed before the cancel arrived keeps its effect if it was committed; one in a transaction that is still open is rolled back."
        }
        (true, _) => {
            "Quitting asks the databases to cancel the Run and export statements. A write one completed before its cancel arrived keeps its effect if it was committed; one in a transaction that is still open is rolled back."
        }
    };
    [background_note(quit, work.counts()), statements.to_owned()]
        .into_iter()
        .filter(|note| !note.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What quitting does to the running work it neither stops nor waits for, one sentence
/// per kind, in the order the question lists them. The page shows this text as it is.
pub(crate) fn unstopped_note(work: &Work) -> String {
    let note = |kind, one: &'static str, many: &'static str| match work.unstopped_count(kind) {
        0 => "",
        1 => one,
        _ => many,
    };
    [
        note(
            Unstopped::Transfer,
            "Quitting does not stop the running transfer. It ends with DataStratum, and at the next start it shows as paused, or with one chunk to verify if a chunk was being written.",
            "Quitting does not stop the running transfers. They end with DataStratum, and at the next start each shows as paused, or with one chunk to verify if a chunk was being written.",
        ),
        note(
            Unstopped::Movement,
            "Quitting does not stop the running data movement. It ends with DataStratum, and at the next start its receipt shows its last confirmed progress, with a write whose outcome was not confirmed marked for checking.",
            "Quitting does not stop the running data movements. They end with DataStratum, and at the next start each receipt shows its last confirmed progress, with a write whose outcome was not confirmed marked for checking.",
        ),
        note(
            Unstopped::Migration,
            "Quitting does not stop the running migration. It ends with DataStratum and may be left not applied, applied, or partly applied. At the next start DataStratum shows which is known and asks you to verify the target.",
            "Quitting does not stop the running migrations. They end with DataStratum and may each be left not applied, applied, or partly applied. At the next start DataStratum shows which is known and asks you to verify each target.",
        ),
        note(
            Unstopped::Designer,
            "Quitting does not stop the running designer change. It ends with DataStratum. PostgreSQL applies it entirely or not at all; if its commit was under way, it shows as unknown at the next start, to verify.",
            "Quitting does not stop the running designer changes. They end with DataStratum. PostgreSQL applies each entirely or not at all; one whose commit was under way shows as unknown at the next start, to verify.",
        ),
        note(
            Unstopped::Index,
            "Quitting does not stop the index being created. It ends with DataStratum. PostgreSQL creates it entirely or not at all; at the next start it shows as Precondition changed if it was not yet sent, or as Outcome unknown, to verify.",
            "Quitting does not stop the indexes being created. They end with DataStratum. PostgreSQL creates each entirely or not at all; at the next start each shows as Precondition changed if it was not yet sent, or as Outcome unknown, to verify.",
        ),
        note(
            Unstopped::Change,
            "Quitting does not wait for the approved assistant change being committed. If DataStratum ends before its outcome is recorded, the next start shows it as Request denied if it was not yet sent, or as Commit outcome unknown, to verify on a fresh session.",
            "Quitting does not wait for the approved assistant changes being committed. If DataStratum ends before their outcomes are recorded, the next start shows each as Request denied if it was not yet sent, or as Commit outcome unknown, to verify on a fresh session.",
        ),
    ]
    .into_iter()
    .filter(|note| !note.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

/// Tests: a window's page reports unfinished work, as `workbench_window_changes` does.
#[cfg(test)]
pub(crate) fn report_unfinished<R: Runtime>(app: &AppHandle<R>, label: &str, pending: bool) {
    let windows = app.state::<WorkbenchWindows>();
    windows
        .changes
        .lock()
        .expect("window changes")
        .report(label, pending);
}

/// Tests: confirm every open question as a page does once it shows it, so DataStratum
/// does not ask natively a few seconds later from a test process.
#[cfg(test)]
pub(crate) fn confirm_shown<R: Runtime>(app: &AppHandle<R>) {
    let windows = app.state::<WorkbenchWindows>();
    let mut changes = windows.changes.lock().expect("window changes");
    for review in &mut changes.reviews {
        review.acknowledged = true;
    }
}

/// Tests: answer every open question with its destructive choice, as the person does
/// with **Close window** or **Stop and quit**, without carrying the answer out.
#[cfg(test)]
pub(crate) fn approve_shown<R: Runtime>(app: &AppHandle<R>) {
    let windows = app.state::<WorkbenchWindows>();
    let mut changes = windows.changes.lock().expect("window changes");
    let open: Vec<(String, Uuid)> = changes
        .reviews
        .iter()
        .filter(|review| !review.approved)
        .map(|review| (review.owner.clone(), review.ticket))
        .collect();
    for (owner, ticket) in open {
        changes.decide(&owner, ticket, true).expect("approve");
    }
}

/// Tests: the open questions, as the page receives them.
#[cfg(test)]
pub(crate) fn shown<R: Runtime>(app: &AppHandle<R>) -> Vec<serde_json::Value> {
    let windows = app.state::<WorkbenchWindows>();
    let changes = windows.changes.lock().expect("window changes");
    changes
        .reviews
        .iter()
        .map(|review| serde_json::to_value(review).expect("review"))
        .collect()
}

/// The native copy of a close or quit question, asked when its page does not confirm it.
fn native_alert(review: &Review) -> close_alert::Alert {
    // Closing the last window quits, and is asked as a quit.
    let quit = review.quit || review.last;
    let scope = match (review.quit, review.windows) {
        (false, _) => "this window".to_owned(),
        (true, 1) => "one window".to_owned(),
        (true, count) => format!("{count} windows"),
    };
    close_alert::Alert {
        title: if quit {
            "Quit DataStratum?"
        } else {
            "Close this window?"
        },
        body: format!(
            "The window is not responding to the close question. {}{}{}",
            if review.last {
                "Closing the last window quits DataStratum. "
            } else {
                ""
            },
            if review.edits {
                format!(
                    "You have unfinished work in {scope}. Unsaved queries, edits and plans will be lost. \
                     If you were saving data, check the database before trying again. "
                )
            } else {
                String::new()
            },
            [review.stopped.clone(), review.unstopped.clone()]
                .into_iter()
                .filter(|note| !note.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
        ),
        discard: review.action,
        keep: match (quit, review.edits) {
            (_, true) => "Keep editing",
            (true, false) => "Keep running",
            (false, false) => "Keep window open",
        },
    }
}

fn ask_natively<R: Runtime>(window: WebviewWindow<R>, review: Review) {
    let alert = native_alert(&review);
    let (owner, ticket) = (review.owner, review.ticket);
    let answered = window.clone();
    close_alert::ask(
        window,
        alert,
        Box::new(move |discard| {
            let windows = answered.state::<WorkbenchWindows>();
            let decision = windows
                .changes
                .lock()
                .expect("window changes")
                .decide(&owner, ticket, discard);
            // A stale or failed answer keeps the window open.
            if let Ok(decision) = decision {
                let _ = carry_out(&answered, &windows, decision);
            }
        }),
    );
}

#[tauri::command]
pub(crate) fn workbench_window_acknowledge<R: Runtime>(
    window: WebviewWindow<R>,
    windows: State<'_, WorkbenchWindows>,
    ticket: Uuid,
) -> Result<(), String> {
    require_window(&window)?;
    windows
        .changes
        .lock()
        .expect("window changes")
        .acknowledge(window.label(), ticket);
    Ok(())
}

fn carry_out<R: Runtime>(
    window: &WebviewWindow<R>,
    windows: &WorkbenchWindows,
    decision: Decision,
) -> Result<(), String> {
    match decision {
        Decision::Keep => {}
        Decision::Quit => window.app_handle().exit(0),
        Decision::Close => {
            if window.close().is_err() {
                windows
                    .changes
                    .lock()
                    .expect("window changes")
                    .revoke_approval();
                return Err("The workbench window could not be closed.".into());
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn workbench_window_decide<R: Runtime>(
    window: WebviewWindow<R>,
    windows: State<'_, WorkbenchWindows>,
    ticket: Uuid,
    discard: bool,
) -> Result<(), String> {
    require_window(&window)?;
    let decision =
        windows
            .changes
            .lock()
            .expect("window changes")
            .decide(window.label(), ticket, discard)?;
    carry_out(&window, &windows, decision)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(state: &mut Unfinished, window: Option<&str>) -> Option<Review> {
        match state.request(window, Instant::now()) {
            Request::Page(review) => Some(review),
            Request::Pass => None,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Closing the only workbench window quits DataStratum, so its question covers what a
    /// quit stops, says so, and still decides only this window's close.
    #[test]
    fn closing_the_last_window_with_a_running_backup_is_asked_as_a_quit() {
        use crate::workbench_windows::MAIN_WINDOW;
        use tauri::Manager;
        let directory = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .manage(crate::workspaces::Workspaces::single(
                crate::workbench::Workbench::new(None),
            ))
            .manage(crate::backup_commands::Backups::open(directory.path()))
            .manage(WorkbenchWindows::default())
            .build(crate::desktop_context())
            .unwrap();
        let app = app.handle();
        let backups = app.state::<crate::backup_commands::Backups>();
        assert!(!last_window(app, "elsewhere"));
        assert!(last_window(app, MAIN_WINDOW));
        let job = backups.running_in(MAIN_WINDOW);
        // An entry from a window that is no longer registered is still stopped by a quit.
        let orphan = backups.running_in("closed-window");
        let close = background(app, Some(MAIN_WINDOW));
        assert_eq!((close.work.backups.len(), close.owners.len()), (1, 1));
        let quit = background(app, None);
        assert_eq!(quit.work.backups.len(), 2);
        assert_eq!(quit.owners, BTreeSet::from([MAIN_WINDOW.to_owned()]));

        assert!(hold(app, Some(MAIN_WINDOW)));
        let [review] = shown(app).try_into().unwrap();
        assert_eq!(
            review["quit"], false,
            "the decision is still this window's close"
        );
        assert_eq!(review["last"], true);
        assert_eq!(review["backups"], 2);
        assert_eq!(review["edits"], false);
        assert_eq!(review["windows"], 1);
        confirm_shown(app);

        // A question still open follows the last window: another window opens, and the
        // same question, under the same ticket, now says the window closes alone.
        let workspaces = app.state::<crate::workspaces::Workspaces>();
        workspaces.register_window("other").unwrap();
        // While the new window connects it does not exist yet: the question is unchanged.
        refresh_open(app);
        let [open] = shown(app).try_into().unwrap();
        assert_eq!(open["last"], true);
        tauri::WebviewWindowBuilder::new(app, "other", Default::default())
            .build()
            .unwrap();
        refresh_open(app);
        let [open] = shown(app).try_into().unwrap();
        assert_eq!(
            (open["ticket"].clone(), open["last"].clone()),
            (review["ticket"].clone(), false.into())
        );
        confirm_shown(app);
        // That window closes again before the answer: the question says it quits again.
        workspaces.revoke_window("other");
        refresh_open(app);
        let [open] = shown(app).try_into().unwrap();
        assert_eq!(
            (open["ticket"].clone(), open["last"].clone()),
            (review["ticket"].clone(), true.into())
        );
        confirm_shown(app);
        // Answered as shown, the close is not asked twice.
        approve_shown(app);
        assert!(!hold(app, Some(MAIN_WINDOW)));
        // Work that starts after the answer was not named in it: the close is asked again.
        let late = backups.running_in(MAIN_WINDOW);
        assert!(hold(app, Some(MAIN_WINDOW)));
        let [grown] = shown(app).try_into().unwrap();
        assert_eq!(grown["backups"], 3);
        assert_ne!(grown["ticket"], review["ticket"]);
        confirm_shown(app);
        approve_shown(app);
        assert!(!hold(app, Some(MAIN_WINDOW)));
        drop(late);
        // Work that ended meanwhile does not ask again.
        assert!(!hold(app, Some(MAIN_WINDOW)));

        // A dropped job, also one ended by a panic, leaves nothing to ask about.
        drop((job, orphan));
        assert!(backups.running_jobs().is_empty());
        let quit = background(app, None);
        assert_eq!((quit.work.backups.len(), quit.owners.len()), (0, 0));
    }

    /// An answer that named a Run and export only as an export, because its question was
    /// built before its statement was listed, does not name it: the exit asks again, so it
    /// never cancels a statement the question did not mention.
    #[test]
    fn an_export_named_without_its_statement_is_asked_about_again() {
        let id = Uuid::new_v4();
        let named = Work {
            exports: BTreeSet::from([id]),
            ..Work::default()
        };
        let running = Work {
            statements: BTreeSet::from([id]),
            ..named.clone()
        };
        assert!(!named.covers(&running));
        assert!(running.covers(&running));
        assert!(
            running.covers(&named),
            "fewer running jobs than named still pass"
        );
    }

    /// Quitting names the running work it neither stops nor waits for, each kind in its
    /// own sentence: transfers, data movements, migration and designer applies, index
    /// proposals being created, and approved assistant changes being committed. With none running the question is as
    /// before; closing a window other than the last does not name them; and Keep running
    /// changes nothing, leaves them listed and does not begin the exit.
    #[test]
    fn quitting_names_running_work_that_it_does_not_stop() {
        use crate::workbench_windows::MAIN_WINDOW;
        use tauri::Manager;
        let directory = tempfile::tempdir().unwrap();
        let dir = |name: &str| directory.path().join(name);
        let app = tauri::test::mock_builder()
            .manage(crate::workspaces::Workspaces::single(
                crate::workbench::Workbench::new(None),
            ))
            .manage(crate::backup_commands::Backups::open(&dir("backups")))
            .manage(crate::export_commands::Exports::open(&dir("exports")))
            .manage(crate::transfer_commands::Transfers::open(&dir("transfers")))
            .manage(crate::data_movement::DataMovement::open(&dir("movement")))
            .manage(crate::workbench::snapshots::Snapshots::open(&dir(
                "snapshots",
            )))
            .manage(crate::mcp_clients::McpClients::new(dir("mcp")))
            .manage(crate::index_proposals::IndexProposals::new(dir("indexes")))
            .manage(WorkbenchWindows::default())
            .build(crate::desktop_context())
            .unwrap();
        let app = app.handle();
        let began = || {
            app.state::<WorkbenchWindows>()
                .exit_began
                .load(std::sync::atomic::Ordering::Acquire)
        };
        // The native copy of the open question, as it would be asked; nothing is shown.
        let native = || {
            let windows = app.state::<WorkbenchWindows>();
            let changes = windows.changes.lock().unwrap();
            native_alert(changes.reviews.last().expect("an open question"))
        };
        let keep = |review: &serde_json::Value| {
            let ticket = Uuid::parse_str(review["ticket"].as_str().unwrap()).unwrap();
            let windows = app.state::<WorkbenchWindows>();
            let mut changes = windows.changes.lock().unwrap();
            let decision = changes.decide(MAIN_WINDOW, ticket, false);
            assert!(matches!(decision, Ok(Decision::Keep)));
        };

        // Nothing running: nothing to ask. A running backup alone: the question as before.
        assert!(!hold(app, None));
        let backup = app
            .state::<crate::backup_commands::Backups>()
            .running_in(MAIN_WINDOW);
        assert!(hold(app, None));
        let [before] = shown(app).try_into().unwrap();
        assert_eq!(
            (before["backups"].clone(), before["unstopped"].clone()),
            (1.into(), "".into())
        );
        // Quitting stops it: the button says so, in the page's copy and the native one.
        assert_eq!(before["action"], "Stop and quit");
        assert_eq!(native().discard, "Stop and quit");
        keep(&before);
        drop(backup);
        // A Run and export is listed with the exports (commit 2): the question names it
        // as a running export, which quitting cancels.
        let export = app
            .state::<crate::export_commands::Exports>()
            .list(Uuid::new_v4(), MAIN_WINDOW)
            .unwrap();
        assert!(hold(app, None));
        let [exporting] = shown(app).try_into().unwrap();
        assert_eq!(
            (exporting["exports"].clone(), exporting["unstopped"].clone()),
            (1.into(), "".into())
        );
        // An export of a shown result runs no statement of its own: the plain export line.
        let plain = "Quitting stops the running export. Its file is not saved unless it is already being saved.";
        assert_eq!(exporting["stopped"], plain);
        keep(&exporting);
        drop(export);
        // A Run and export: quitting also asks the database to cancel its statement.
        let (one, two) = (Uuid::new_v4(), Uuid::new_v4());
        let exports = app.state::<crate::export_commands::Exports>();
        let runs = [(
            exports.list(one, MAIN_WINDOW).unwrap(),
            exports.statements.list(one, MAIN_WINDOW),
        )];
        assert!(hold(app, None));
        let [statement] = shown(app).try_into().unwrap();
        let note = format!(
            "{plain} Quitting asks the database to cancel the Run and export's statement. \
             A write it completed before the cancel arrived keeps its effect if it was committed; one in a transaction that is still open is rolled back."
        );
        assert_eq!(statement["stopped"], note.as_str());
        assert_eq!(statement["action"], "Stop and quit");
        let alert = native();
        assert!(alert.body.ends_with(&note), "{}", alert.body);
        println!("a Run and export: {note}");
        keep(&statement);
        let more = (
            exports.list(two, MAIN_WINDOW).unwrap(),
            exports.statements.list(two, MAIN_WINDOW),
        );
        assert!(hold(app, None));
        let [statements] = shown(app).try_into().unwrap();
        let note = "Quitting stops the running exports. Their files are not saved unless they are already being saved. \
             Quitting asks the databases to cancel the Run and export statements. \
             A write one completed before its cancel arrived keeps its effect if it was committed; one in a transaction that is still open is rolled back.";
        assert_eq!(statements["stopped"], note);
        // Closing a window other than the last lets them finish: no statement is cancelled.
        assert!(!stopped_note(false, &background(app, Some(MAIN_WINDOW)).work).contains("cancel"));
        keep(&statements);
        drop((runs, more));

        let movement = app.state::<crate::data_movement::DataMovement>();
        let snapshots = app.state::<crate::workbench::snapshots::Snapshots>();
        let transfers = app.state::<crate::transfer_commands::Transfers>();
        let clients = app.state::<crate::mcp_clients::McpClients>();
        let proposals = app.state::<crate::index_proposals::IndexProposals>();
        let kinds: [(&str, Start); 6] = [
            (
                "the running transfer",
                Box::new(|| Box::new(transfers.running.list(Uuid::new_v4(), MAIN_WINDOW))),
            ),
            (
                "the running data movement",
                Box::new(|| {
                    let id = movement.running_in(MAIN_WINDOW);
                    Box::new(Ended(movement.inner().clone(), id))
                }),
            ),
            (
                "the running migration",
                Box::new(|| Box::new(snapshots.migrations.list(Uuid::new_v4(), MAIN_WINDOW))),
            ),
            (
                "the running designer change",
                Box::new(|| Box::new(snapshots.designs.list(Uuid::new_v4(), MAIN_WINDOW))),
            ),
            (
                "the index being created",
                Box::new(|| Box::new(proposals.running.list(Uuid::new_v4(), MAIN_WINDOW))),
            ),
            (
                "the approved assistant change",
                Box::new(|| Box::new(clients.running.list(Uuid::new_v4(), MAIN_WINDOW))),
            ),
        ];
        for (named, start) in &kinds {
            let job = start();
            // A window that is not the last closes without naming it.
            assert!(background(app, Some(MAIN_WINDOW)).work.unstopped.is_empty());
            assert!(hold(app, None), "{named} is not asked about");
            let [review] = shown(app).try_into().unwrap();
            assert_eq!(review["quit"], true);
            let note = review["unstopped"].as_str().unwrap().to_owned();
            assert!(note.contains(named), "{named}: {note}");
            // Quitting stops none of it: the button only quits, in both copies.
            assert_eq!(
                (review["action"].clone(), review["stopped"].clone()),
                ("Quit".into(), "".into())
            );
            assert_eq!(native().discard, "Quit");
            assert_eq!(note.matches("Quitting does not").count(), 1, "{note}");
            assert_eq!(note, unstopped_note(&background(app, None).work));
            println!("{named}: {note}");
            // Keep running: nothing changed, the job is still listed, the exit not begun.
            keep(&review);
            assert!(shown(app).is_empty());
            assert!(!began());
            assert_eq!(background(app, None).work.unstopped.len(), 1);
            // Answered Stop and quit, it is named; one starting after that is asked again.
            assert!(hold(app, None));
            confirm_shown(app);
            approve_shown(app);
            assert!(!hold(app, None));
            assert!(unnamed(app).is_none());
            let late = start();
            assert!(
                unnamed(app).is_some(),
                "{named} started after the answer is not asked about"
            );
            drop(late);
            drop(job);
            assert!(
                background(app, None).work.unstopped.is_empty(),
                "{named} still listed"
            );
            app.state::<WorkbenchWindows>()
                .changes
                .lock()
                .unwrap()
                .named = None;
            app.state::<WorkbenchWindows>()
                .changes
                .lock()
                .unwrap()
                .reviews
                .clear();
        }
        let running: Vec<_> = kinds.iter().map(|(_, start)| start()).collect();
        // All six at once: one sentence each, in the question's order.
        assert!(hold(app, None));
        let [all] = shown(app).try_into().unwrap();
        let note = all["unstopped"].as_str().unwrap();
        let at: Vec<usize> = kinds
            .iter()
            .map(|(named, _)| note.find(named).unwrap())
            .collect();
        assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "{note}");
        assert!(!began());
        drop(running);
    }

    /// Tests: start a running job of one kind; it ends when the returned value drops.
    type Start<'a> = Box<dyn Fn() -> Box<dyn std::any::Any> + 'a>;

    /// Tests: a data movement whose worker published its outcome when this drops.
    struct Ended(crate::data_movement::DataMovement, Uuid);
    impl Drop for Ended {
        fn drop(&mut self) {
            self.0
                .end_for_test(self.1, datastratum_core::MovementPhase::Verified);
        }
    }

    /// Open in New Window registers the new window's label, then connects, and only then
    /// builds the window. While it connects, the only window that exists is still the last.
    #[test]
    fn a_window_registered_but_not_built_does_not_count_as_open() {
        use crate::workbench_windows::MAIN_WINDOW;
        use tauri::Manager;
        let directory = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .manage(crate::workspaces::Workspaces::single(
                crate::workbench::Workbench::new(None),
            ))
            .manage(crate::backup_commands::Backups::open(directory.path()))
            .manage(WorkbenchWindows::default())
            .build(crate::desktop_context())
            .unwrap();
        tauri::WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
            .build()
            .unwrap();
        let app = app.handle();
        let backups = app.state::<crate::backup_commands::Backups>();
        let workspaces = app.state::<crate::workspaces::Workspaces>();
        let _job = backups.running_in(MAIN_WINDOW);
        workspaces.register_window("workbench-connecting").unwrap();
        let held = hold(app, Some(MAIN_WINDOW));
        let asked = shown(app);
        confirm_shown(app);
        println!("closing the only built window while another connects: held {held}, {asked:?}");
        assert!(held);
        let [review] = asked.as_slice() else {
            panic!("one question: {asked:?}")
        };
        assert_eq!(
            review["last"], true,
            "the close was asked as \"keeps running\": {review}"
        );
        // The connect fails and no window is built: nothing is left counting as open.
        workspaces.revoke_window("workbench-connecting");
        assert!(last_window(app, MAIN_WINDOW));
    }

    /// A window can become the last one, or stop being it, after its close was approved:
    /// the approval answered another question, so the close is asked again.
    #[test]
    fn an_approved_close_is_asked_again_when_the_last_window_changes() {
        let now = Instant::now();
        let mut state = Unfinished::default();
        let mut scope = Background {
            owners: BTreeSet::from(["a".to_owned()]),
            work: Work::of(1, 0),
            ..Background::default()
        };
        let Request::Page(first) = state.ask(Some("a"), now, &scope, Mode::Request) else {
            panic!("closing the exporting window asks");
        };
        assert!(!first.last);
        assert!(matches!(
            state.decide("a", first.ticket, true),
            Ok(Decision::Close)
        ));
        // Window B closes before A's approved close is carried out: A is now the last.
        scope.last = true;
        let again = state.ask(Some("a"), now, &scope, Mode::Request);
        let Request::Page(again) = again else {
            panic!("the close approved as \"keeps running\" was let through as a quit: {again:?}");
        };
        assert!(again.last);
        assert_ne!(again.ticket, first.ticket);
        assert!(matches!(
            state.decide("a", again.ticket, true),
            Ok(Decision::Close)
        ));
        assert!(matches!(
            state.ask(Some("a"), now, &scope, Mode::Request),
            Request::Pass
        ));

        // The reverse: another window opens after a last-window close was approved.
        scope.last = false;
        let reverse = state.ask(Some("a"), now, &scope, Mode::Request);
        let Request::Page(reverse) = reverse else {
            panic!("the close approved as a quit was let through as a close: {reverse:?}");
        };
        assert!(!reverse.last);
        assert_eq!(state.reviews.len(), 1, "the stale approval is dropped");

        // A refresh never creates a question: not after Keep, nor for an approved one.
        assert_eq!(state.decide("a", reverse.ticket, false), Ok(Decision::Keep));
        assert!(matches!(
            state.ask(Some("a"), now, &scope, Mode::Refresh),
            Request::Pass
        ));
        assert!(
            state.reviews.is_empty(),
            "Keep was answered; the refresh brought it back"
        );
        let Request::Page(open) = state.ask(Some("a"), now, &scope, Mode::Request) else {
            panic!("a close request asks");
        };
        scope.last = true;
        let Request::Page(refreshed) = state.ask(Some("a"), now, &scope, Mode::Refresh) else {
            panic!("an open question is sent again");
        };
        assert_eq!((refreshed.ticket, refreshed.last), (open.ticket, true));
        assert_eq!(state.decide("a", open.ticket, true), Ok(Decision::Close));
        assert!(matches!(
            state.ask(Some("a"), now, &scope, Mode::Refresh),
            Request::Pass
        ));
        assert!(
            state.reviews[0].approved,
            "a refresh leaves an approval alone"
        );

        // An approved quit that names fewer exports or backups than are now running
        // is asked again.
        let mut quit_scope = Background {
            owners: BTreeSet::from(["a".to_owned()]),
            work: Work::of(1, 1),
            ..Background::default()
        };
        let Request::Page(quit) = state.ask(None, now, &quit_scope, Mode::Request) else {
            panic!("quitting asks");
        };
        assert_eq!(state.decide("a", quit.ticket, true), Ok(Decision::Quit));
        quit_scope.work.backups.insert(Uuid::new_v4());
        assert!(matches!(
            state.ask(None, now, &quit_scope, Mode::Request),
            Request::Page(_)
        ));
    }

    /// followups6's re-ask rule, by job: an approved close or quit passes only while every
    /// job running in its scope is one it was asked about. A job that replaces one that
    /// ended is asked about again, though the count is the same.
    #[test]
    fn an_approval_names_jobs_not_counts() {
        let now = Instant::now();
        for window in [Some("a"), None] {
            let mut state = Unfinished::default();
            let mut scope = Background {
                owners: BTreeSet::from(["a".to_owned()]),
                work: Work::of(1, 1),
                ..Background::default()
            };
            let Request::Page(first) = state.ask(window, now, &scope, Mode::Request) else {
                panic!("{window:?} asks");
            };
            assert!(state.decide("a", first.ticket, true).is_ok());
            assert!(matches!(
                state.ask(window, now, &scope, Mode::Request),
                Request::Pass
            ));
            // The backup ends and another starts: still one backup.
            scope.work.backups = BTreeSet::from([Uuid::new_v4()]);
            let again = state.ask(window, now, &scope, Mode::Request);
            let Request::Page(again) = again else {
                panic!("{window:?}: a replaced backup was let through: {again:?}");
            };
            assert_ne!(again.ticket, first.ticket);
            assert_eq!((again.exports, again.backups), (1, 1));
            // Fewer jobs than were named still pass, as before.
            assert!(state.decide("a", again.ticket, true).is_ok());
            scope.work.exports.clear();
            assert!(matches!(
                state.ask(window, now, &scope, Mode::Request),
                Request::Pass
            ));
        }
    }

    #[test]
    fn running_exports_backups_and_restores_are_asked_about_in_their_scope() {
        let mut state = Unfinished::default();
        let one = Background {
            owners: BTreeSet::from(["one".to_owned()]),
            work: Work::of(2, 1),
            ..Background::default()
        };
        let Request::Page(close) = state.ask(Some("one"), Instant::now(), &one, Mode::Request)
        else {
            panic!("closing the exporting window asks");
        };
        assert_eq!(
            (close.quit, close.exports, close.backups, close.edits),
            (false, 2, 1, false)
        );
        assert!(matches!(
            state.ask(
                Some("two"),
                Instant::now(),
                &Background::default(),
                Mode::Request
            ),
            Request::Pass
        ));
        state.report("two", true);
        let Request::Page(quit) = state.ask(None, Instant::now(), &one, Mode::Request) else {
            panic!("quitting asks");
        };
        // "Unfinished work in N windows" counts only the window with edits, not "one",
        // which has only the running exports and backup.
        assert_eq!((quit.windows, quit.exports, quit.edits), (1, 2, true));
        // The same question again carries the current counts.
        let fewer = Background {
            owners: BTreeSet::from(["one".to_owned()]),
            work: Work {
                exports: one.work.exports.iter().take(1).copied().collect(),
                ..Work::default()
            },
            ..Background::default()
        };
        let Request::Page(again) = state.ask(None, Instant::now(), &fewer, Mode::Request) else {
            panic!("the quit question is asked again");
        };
        assert_eq!(
            (again.ticket, again.exports, again.backups),
            (quit.ticket, 1, 0)
        );
    }

    #[test]
    fn only_the_prompted_window_can_discard_and_a_canceled_job_close_revokes_it() {
        let mut state = Unfinished::default();
        assert!(page(&mut state, None).is_none());
        state.report("two", true);
        assert!(page(&mut state, Some("one")).is_none());
        let prompt = page(&mut state, Some("two")).unwrap();
        assert!(!prompt.quit);
        assert_eq!(page(&mut state, Some("two")).unwrap().ticket, prompt.ticket);
        assert!(state.decide("one", prompt.ticket, true).is_err());
        assert_eq!(
            state.decide("two", prompt.ticket, false),
            Ok(Decision::Keep)
        );
        assert!(state.decide("two", prompt.ticket, true).is_err());
        let next = page(&mut state, Some("two")).unwrap();
        assert_eq!(state.decide("two", next.ticket, true), Ok(Decision::Close));
        assert!(state.decide("two", next.ticket, true).is_err());
        assert!(page(&mut state, Some("two")).is_none());
        state.revoke_approval();
        assert!(page(&mut state, Some("two")).is_some());
        state.forget("two");
        assert!(page(&mut state, None).is_none());
    }

    #[test]
    fn only_a_native_quit_can_cover_more_than_one_window() {
        let mut state = Unfinished::default();
        state.report("one", true);
        state.report("two", true);
        let prompt = page(&mut state, Some("one")).unwrap();
        assert_eq!(prompt.windows, 1);
        assert_eq!(
            state.decide("one", prompt.ticket, true),
            Ok(Decision::Close)
        );
        let quit = page(&mut state, None).unwrap();
        assert!(quit.quit);
        assert_eq!(quit.windows, 2);
        state.report("three", true);
        assert!(state.decide(&quit.owner, quit.ticket, true).is_err());
        let next = page(&mut state, None).unwrap();
        assert_eq!(next.windows, 3);
        assert_eq!(
            state.decide(&next.owner, next.ticket, true),
            Ok(Decision::Quit)
        );
        assert!(page(&mut state, None).is_none());
        assert!(page(&mut state, Some("two")).is_some());
    }

    #[test]
    fn each_window_gets_its_own_question() {
        let mut state = Unfinished::default();
        state.report("a", true);
        state.report("b", true);
        let a = page(&mut state, Some("a")).unwrap();
        // Closing B while A's question is open asks B, not A.
        let b = page(&mut state, Some("b")).unwrap();
        assert_eq!(b.owner, "b");
        assert_ne!(b.ticket, a.ticket);
        // A quit is a separate question, shown in the first window.
        let quit = page(&mut state, None).unwrap();
        assert!(quit.quit && quit.ticket != a.ticket && quit.ticket != b.ticket);
        // Answering B leaves A's question and the quit untouched.
        assert_eq!(state.decide("b", b.ticket, false), Ok(Decision::Keep));
        assert_eq!(page(&mut state, Some("a")).unwrap().ticket, a.ticket);
        assert_eq!(page(&mut state, None).unwrap().ticket, quit.ticket);
        // B cannot answer A's question.
        assert!(state.decide("b", a.ticket, true).is_err());
        assert_eq!(state.decide("a", a.ticket, true), Ok(Decision::Close));
        assert!(page(&mut state, Some("a")).is_none());
        assert_eq!(page(&mut state, None).unwrap().ticket, quit.ticket);
    }

    #[test]
    fn an_unanswered_page_gets_one_native_question_and_never_an_automatic_discard() {
        let start = Instant::now();
        let mut state = Unfinished::default();
        state.report("frozen", true);
        let Request::Page(first) = state.request(Some("frozen"), start) else {
            panic!("ask the page first")
        };
        // A quick repeat asks the page again with the same question.
        let Request::Page(again) = state.request(Some("frozen"), start + ANSWER_WAIT / 2) else {
            panic!("repeat in the page")
        };
        assert_eq!(again.ticket, first.ticket);
        let later = start + ANSWER_WAIT;
        let Request::Native(native) = state.request(Some("frozen"), later) else {
            panic!("ask natively after the wait")
        };
        assert_eq!(native.ticket, first.ticket);
        // Further requests neither stack questions nor close, and the timer
        // of the first request does not ask a second time.
        assert!(matches!(
            state.request(Some("frozen"), later),
            Request::Wait
        ));
        assert!(state.overdue(first.ticket, first.asked).is_none());
        // Keeping clears the question. The next request asks the page again.
        assert_eq!(
            state.decide("frozen", native.ticket, false),
            Ok(Decision::Keep)
        );
        let Request::Page(fresh) = state.request(Some("frozen"), later) else {
            panic!("a new page question")
        };
        assert_ne!(fresh.ticket, native.ticket);
        // A native discard for the old question is stale and keeps the window.
        assert!(state.decide("frozen", native.ticket, true).is_err());
        let Request::Native(second) = state.request(Some("frozen"), later + ANSWER_WAIT) else {
            panic!("ask natively again")
        };
        assert_eq!(
            state.decide("frozen", second.ticket, true),
            Ok(Decision::Close)
        );
        assert!(matches!(
            state.request(Some("frozen"), later + ANSWER_WAIT),
            Request::Pass
        ));
    }

    #[test]
    fn the_timer_asks_natively_only_for_the_unconfirmed_question_it_started_with() {
        let start = Instant::now();
        let mut state = Unfinished::default();
        state.report("live", true);
        state.report("other", true);
        let Request::Page(review) = state.request(Some("live"), start) else {
            panic!("ask the page")
        };
        // Another window cannot acknowledge, and a wrong ticket is ignored.
        state.acknowledge("other", review.ticket);
        state.acknowledge("live", Uuid::new_v4());
        assert!(state.overdue(review.ticket, review.asked).is_some());
        assert!(state.overdue(review.ticket, review.asked).is_none());
        assert_eq!(
            state.decide("live", review.ticket, false),
            Ok(Decision::Keep)
        );

        let Request::Page(shown) = state.request(Some("live"), start) else {
            panic!("ask the page")
        };
        state.acknowledge("live", shown.ticket);
        assert!(state.overdue(shown.ticket, shown.asked).is_none());
        // A re-send needs a new confirmation. The old timer no longer applies.
        let resent_at = start + ANSWER_WAIT * 10;
        let Request::Page(resent) = state.request(Some("live"), resent_at) else {
            panic!("re-send in the page")
        };
        assert_eq!(resent.ticket, shown.ticket);
        assert!(state.overdue(shown.ticket, shown.asked).is_none());
        // Without a confirmation the re-sent question goes native in time.
        assert!(state.overdue(resent.ticket, resent.asked).is_some());
        assert!(matches!(
            state.request(Some("live"), resent_at),
            Request::Wait
        ));
    }

    #[test]
    fn a_page_that_confirms_each_question_keeps_it_in_the_page() {
        let start = Instant::now();
        let mut state = Unfinished::default();
        state.report("live", true);
        let Request::Page(review) = state.request(Some("live"), start) else {
            panic!("ask the page")
        };
        state.acknowledge("live", review.ticket);
        for step in 1..5 {
            let at = start + ANSWER_WAIT * step * 2;
            let Request::Page(again) = state.request(Some("live"), at) else {
                panic!("stay in the page")
            };
            assert_eq!(again.ticket, review.ticket);
            state.acknowledge("live", again.ticket);
        }
    }
}
