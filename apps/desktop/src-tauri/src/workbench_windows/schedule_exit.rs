//! The scheduled-run close question, with a native fallback.
//!
//! While a scheduled run is in progress, closing the last workbench window or quitting is
//! held, and the page of the window being closed asks **Keep desktop open**, **Cancel and
//! wait** or **Exit now** (`schedule-close.tsx`). A page that failed to start, froze or
//! crashed never asks, so the close and the quit would wait for good.
//!
//! Each question has a ticket. The page confirms that it shows the question by asking for
//! the runs with that ticket (`schedule_closing`). If it does not within `ANSWER_WAIT`,
//! DataStratum asks once with a native question that needs no page: **Stop and quit** or
//! **Keep running**. The timer only asks; nothing here stops a run without an answer.
//!
//! - Whether the page confirmed or the native question was asked is decided in one step
//!   under the question's lock, so a page that confirms at the moment the wait ends gets
//!   either its own dialog or nothing, never both questions.
//! - A question the page confirmed is sent again on the next close request and needs a
//!   fresh confirmation, with a fresh wait: a page can freeze after it confirmed.
//! - A reload of the window being asked restarts the wait; the new page asks for the open
//!   question when it starts (`schedule_close_pending`).
//! - Every answer, the page's or the native question's, names the ticket. Only the first
//!   answer to the open ticket is carried out. A later **Keep** does nothing, and a later
//!   stop is refused and stops nothing.
//! - **Stop and quit** names the runs listed when it was asked. A run among them that
//!   ended meanwhile is not recorded as interrupted. No new run starts while the question
//!   is open; `exit_now` still leaves any run it did not name running, and the exit is
//!   then asked about again.
//! - A native question that cannot be shown counts as **Keep running**.
use super::{WorkbenchWindows, changes::ANSWER_WAIT, close_alert, exit_question};
use datastratum_core::{ScheduleCloseQuestion, ScheduleShutdownMode};
use std::{collections::BTreeSet, time::Instant};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use uuid::Uuid;

pub(crate) const EVENT: &str = "schedule-close-request";
const ANSWERED: &str = "This question was already answered. Close again to be asked.";

#[derive(Clone, Debug)]
struct Question {
    ticket: Uuid,
    /// The window whose page is asked, and that the native question belongs to.
    host: String,
    /// When the page was last asked; the wait for its confirmation starts here.
    asked: Instant,
    acknowledged: bool,
    native: bool,
    /// The runs the native question named, listed when it was asked.
    runs: BTreeSet<String>,
    /// The page answered **Cancel and wait** and the runs are being cancelled: further
    /// close requests are held without asking.
    waiting: bool,
}

/// What a close or quit request does with the question.
#[derive(Debug, PartialEq)]
enum Ask {
    /// Send the question to the page; with a wait, start the timer for it.
    Page { ticket: Uuid, wait: Option<Instant> },
    /// The page did not confirm in time: ask natively, once.
    Native(Uuid),
    /// A native question is open, or the answer is being carried out.
    Hold,
}

/// The one open scheduled-run close question, if any.
#[derive(Debug, Default)]
pub(super) struct Questions(Option<Question>);

impl Questions {
    fn ask(&mut self, host: &str, now: Instant) -> Ask {
        if let Some(question) = self.0.as_mut().filter(|q| q.host == host) {
            if question.native || question.waiting {
                return Ask::Hold;
            }
            if question.acknowledged {
                // The page may have frozen after it confirmed: send again and wait for a
                // fresh confirmation.
                question.acknowledged = false;
                question.asked = now;
                return Ask::Page {
                    ticket: question.ticket,
                    wait: Some(now),
                };
            }
            if now.saturating_duration_since(question.asked) >= ANSWER_WAIT {
                question.native = true;
                return Ask::Native(question.ticket);
            }
            // Still within its wait, whose timer is running.
            return Ask::Page {
                ticket: question.ticket,
                wait: None,
            };
        }
        // No question, or one for a window that is gone: ask this window afresh. An answer
        // to the old ticket is stale from now on.
        let ticket = Uuid::new_v4();
        self.0 = Some(Question {
            ticket,
            host: host.to_owned(),
            asked: now,
            acknowledged: false,
            native: false,
            runs: BTreeSet::new(),
            waiting: false,
        });
        Ask::Page {
            ticket,
            wait: Some(now),
        }
    }

    /// The wait for `ticket` asked at `asked` ended: whether to ask natively now. Decided
    /// in one step with `acknowledge`, under the same lock.
    fn overdue(&mut self, ticket: Uuid, asked: Instant) -> bool {
        match self.0.as_mut() {
            Some(question)
                if question.ticket == ticket
                    && question.asked == asked
                    && !question.acknowledged
                    && !question.native
                    && !question.waiting =>
            {
                question.native = true;
                true
            }
            _ => false,
        }
    }

    /// The page of `owner` shows the question `ticket`: true if it may, false if the
    /// native question was asked first or the ticket is not the open question.
    fn acknowledge(&mut self, owner: &str, ticket: Uuid) -> bool {
        match self.0.as_mut() {
            Some(question)
                if question.ticket == ticket
                    && question.host == owner
                    && !question.native
                    && !question.waiting =>
            {
                question.acknowledged = true;
                true
            }
            _ => false,
        }
    }

    /// The page of `owner` answered `ticket` with `mode`: whether to carry it out.
    /// A stale **Keep desktop open** does nothing; a stale stop is refused.
    fn decide_page(
        &mut self,
        owner: &str,
        ticket: Uuid,
        mode: ScheduleShutdownMode,
    ) -> Result<bool, String> {
        let open = self
            .0
            .as_ref()
            .is_some_and(|q| q.ticket == ticket && q.host == owner && !q.native && !q.waiting);
        if !open {
            return match mode {
                ScheduleShutdownMode::KeepOpen => Ok(false),
                _ => Err(ANSWERED.into()),
            };
        }
        match mode {
            ScheduleShutdownMode::CancelWait => {
                if let Some(question) = self.0.as_mut() {
                    question.waiting = true;
                }
            }
            ScheduleShutdownMode::KeepOpen | ScheduleShutdownMode::LeaveUncertain => {
                self.0 = None;
            }
        }
        Ok(true)
    }

    /// **Cancel and wait** ended, by its runs ending or by an error.
    fn waited(&mut self, owner: &str, ticket: Uuid) {
        if self
            .0
            .as_ref()
            .is_some_and(|q| q.ticket == ticket && q.host == owner && q.waiting)
        {
            self.0 = None;
        }
    }

    /// The native question `ticket` was answered: the window and the runs it named, if it
    /// is still the open question.
    fn decide_native(&mut self, ticket: Uuid) -> Option<(String, BTreeSet<String>)> {
        let question = self.0.take_if(|q| q.ticket == ticket && q.native)?;
        Some((question.host, question.runs))
    }

    /// The page of `label` was replaced: the page that was asked is gone. Restart the
    /// wait; returns the timer to start.
    fn replaced(&mut self, label: &str, now: Instant) -> Option<(Uuid, Instant)> {
        let question = self
            .0
            .as_mut()
            .filter(|q| q.host == label && !q.native && !q.waiting)?;
        question.acknowledged = false;
        question.asked = now;
        Some((question.ticket, now))
    }

    /// The question open for `owner`'s page, for a page that starts while it is open.
    fn pending(&self, owner: &str) -> Option<Uuid> {
        self.0
            .as_ref()
            .filter(|q| q.host == owner && !q.native && !q.waiting)
            .map(|q| q.ticket)
    }

    /// Record the runs the native question `ticket` names; false if it is not open.
    fn set_runs(&mut self, ticket: Uuid, runs: BTreeSet<String>) -> bool {
        match self.0.as_mut().filter(|q| q.ticket == ticket && q.native) {
            Some(question) => {
                question.runs = runs;
                true
            }
            None => false,
        }
    }
}

fn questions<R: Runtime>(app: &AppHandle<R>) -> std::sync::MutexGuard<'_, Questions> {
    app.state::<WorkbenchWindows>()
        .inner()
        .schedule_questions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// A close of the last window, or a quit, is held for running scheduled runs: ask `host`'s
/// page, or natively if it did not confirm an earlier asking in time.
pub(crate) fn ask<R: Runtime>(app: &AppHandle<R>, host: &str) {
    let asked = questions(app).ask(host, Instant::now());
    match asked {
        Ask::Hold => {}
        Ask::Native(ticket) => ask_natively(app, host, ticket),
        Ask::Page { ticket, wait } => {
            let question = ScheduleCloseQuestion {
                ticket: ticket.to_string(),
            };
            let _ = app.emit_to(host, EVENT, &question);
            if let Some(asked) = wait {
                wait_for(app, ticket, asked);
            }
        }
    }
}

fn wait_for<R: Runtime>(app: &AppHandle<R>, ticket: Uuid, asked: Instant) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(ANSWER_WAIT);
        let due = {
            let mut questions = questions(&app);
            questions
                .overdue(ticket, asked)
                .then(|| questions.0.as_ref().map(|q| q.host.clone()))
                .flatten()
        };
        if let Some(host) = due {
            ask_natively(&app, &host, ticket);
        }
    });
}

/// Ask natively about the runs in progress now, for the question `ticket`, already marked
/// native. If it was replaced meanwhile, the new question has its own wait.
fn ask_natively<R: Runtime>(app: &AppHandle<R>, host: &str, ticket: Uuid) {
    let runs = app
        .state::<crate::schedules::Schedules>()
        .unconfirmed_runs();
    if !questions(app).set_runs(ticket, runs.clone()) {
        return;
    }
    let alert = close_alert::Alert {
        title: "Quit DataStratum?",
        body: [
            "The window is not responding to the close question.".to_owned(),
            exit_question::scheduled_note(runs.len()),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" "),
        // Quitting stops the runs it names; with none, the button only quits.
        discard: super::changes::action(true, false, !runs.is_empty()),
        keep: "Keep running",
    };
    let answered = app.clone();
    prompt(
        app,
        host,
        alert,
        Box::new(move |stop| answer_native(&answered, ticket, stop)),
    );
}

fn answer_native<R: Runtime>(app: &AppHandle<R>, ticket: Uuid, stop: bool) {
    // A stale answer, to a question that was answered or replaced meanwhile, does nothing.
    let Some((host, runs)) = questions(app).decide_native(ticket) else {
        return;
    };
    let windows = app.state::<WorkbenchWindows>();
    if !stop {
        keep_running(app, &host);
        return;
    }
    // Only the runs it named, and only those still in progress: `exit_now` records a run
    // that already ended as nothing. A run it did not name keeps the exit held, and is
    // asked about again.
    app.state::<crate::schedules::Schedules>().exit_now(&runs);
    windows.release_exit(&host);
    exit_question::quit(app);
}

/// **Keep running** or **Keep desktop open**: no run is touched, new scheduled runs may
/// start again, and the window stays open.
pub(crate) fn keep_running<R: Runtime>(app: &AppHandle<R>, host: &str) {
    app.state::<crate::schedules::Schedules>().keep_running();
    let windows = app.state::<WorkbenchWindows>();
    windows.release_exit(host);
    // Keeping the app open cancels any earlier decision to discard work.
    windows
        .changes
        .lock()
        .expect("window changes")
        .revoke_approval();
}

/// The page of `owner` confirms that it shows `ticket`: the runs to ask about, or `None`
/// if it must not show the question.
pub(crate) fn acknowledge<R: Runtime>(
    app: &AppHandle<R>,
    owner: &str,
    ticket: &str,
) -> Option<Vec<String>> {
    let ticket = Uuid::parse_str(ticket).ok()?;
    if !questions(app).acknowledge(owner, ticket) {
        return None;
    }
    Some(
        app.state::<crate::schedules::Schedules>()
            .unconfirmed_runs()
            .into_iter()
            .collect(),
    )
}

/// The page of `owner` answered `ticket`: whether to carry out `mode`.
pub(crate) fn decide<R: Runtime>(
    app: &AppHandle<R>,
    owner: &str,
    ticket: &str,
    mode: ScheduleShutdownMode,
) -> Result<bool, String> {
    let ticket = Uuid::parse_str(ticket).map_err(|_| ANSWERED.to_owned())?;
    questions(app).decide_page(owner, ticket, mode)
}

/// **Cancel and wait** ended.
pub(crate) fn waited<R: Runtime>(app: &AppHandle<R>, owner: &str, ticket: &str) {
    if let Ok(ticket) = Uuid::parse_str(ticket) {
        questions(app).waited(owner, ticket);
    }
}

/// The question open for `owner`'s page.
pub(crate) fn pending<R: Runtime>(
    app: &AppHandle<R>,
    owner: &str,
) -> Option<ScheduleCloseQuestion> {
    questions(app)
        .pending(owner)
        .map(|ticket| ScheduleCloseQuestion {
            ticket: ticket.to_string(),
        })
}

/// The page of `label` was replaced: restart the wait for the question it was asked.
pub(super) fn page_replaced<R: Runtime>(app: &AppHandle<R>, label: &str) {
    if app.try_state::<WorkbenchWindows>().is_none() {
        return;
    }
    let restarted = questions(app).replaced(label, Instant::now());
    if let Some((ticket, asked)) = restarted {
        wait_for(app, ticket, asked);
    }
}

#[cfg(not(test))]
fn prompt<R: Runtime>(
    app: &AppHandle<R>,
    host: &str,
    alert: close_alert::Alert,
    done: close_alert::Done,
) {
    match app.get_webview_window(host) {
        Some(window) => close_alert::ask(window, alert, done),
        // The window is gone: a question cannot be shown, which counts as Keep running.
        None => done(false),
    }
}

/// Tests: the question is recorded with the exit's own questions; `exit_question`'s test
/// helpers show and answer it.
#[cfg(test)]
fn prompt<R: Runtime>(
    app: &AppHandle<R>,
    _host: &str,
    alert: close_alert::Alert,
    done: close_alert::Done,
) {
    let windows = app.state::<WorkbenchWindows>();
    if windows
        .fail_prompts
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        done(false);
        return;
    }
    windows
        .exit_prompts
        .lock()
        .expect("exit prompts")
        .push((alert, done));
}

#[cfg(test)]
mod tests;
