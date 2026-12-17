//! Resolve the scope of a close on the native side. A renderer can mark only
//! its own window. Only an application exit request can ask to quit all windows.
//! If the page never confirms that it is showing the question, because it is
//! frozen or has crashed, a later close or quit request asks natively instead.
use super::{WorkbenchWindows, close_alert, require_window};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, Runtime, State, WebviewWindow};
use uuid::Uuid;

const STALE: &str = "Work changed in an open window. Keep editing and try closing again.";
/// How long a page has to confirm the close question before a repeated
/// request asks natively.
const ANSWER_WAIT: Duration = Duration::from_secs(3);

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

#[derive(Default)]
pub(super) struct Unfinished {
    owners: BTreeSet<String>,
    review: Option<Review>,
}

impl Unfinished {
    fn report(&mut self, label: &str, pending: bool) {
        let changed = if pending {
            self.owners.insert(label.to_owned())
        } else {
            self.owners.remove(label)
        };
        if changed {
            self.review.take_if(|r| r.quit || r.owner == label);
        }
    }

    pub(super) fn forget(&mut self, label: &str) {
        self.report(label, false);
    }

    pub(super) fn revoke_approval(&mut self) {
        self.review.take_if(|r| r.approved);
    }

    fn request(&mut self, window: Option<&str>, now: Instant) -> Request {
        let owner = match window {
            Some(label) if self.owners.contains(label) => label,
            Some(_) => return Request::Pass,
            None => match self.owners.first() {
                Some(owner) => owner.as_str(),
                None => return Request::Pass,
            },
        };
        // Repeated OS requests must not stack dialogs or turn a one-window
        // decision into an application exit. A scheduled job can delay closing.
        if let Some(review) = &mut self.review {
            if !review.approved {
                if review.native {
                    return Request::Wait;
                }
                // Measure from the first request, so a page that never
                // answers still gets its native question on a later one.
                let unanswered = now.saturating_duration_since(review.asked) >= ANSWER_WAIT;
                if !review.acknowledged && unanswered {
                    review.native = true;
                    return Request::Native(review.clone());
                }
                return Request::Page(review.clone());
            }
            if review.quit == window.is_none() && review.owner == owner {
                return Request::Pass;
            }
        }
        let review = Review {
            ticket: Uuid::new_v4(),
            quit: window.is_none(),
            windows: if window.is_some() {
                1
            } else {
                self.owners.len()
            },
            owner: owner.to_owned(),
            approved: false,
            asked: now,
            acknowledged: false,
            native: false,
        };
        self.review = Some(review.clone());
        Request::Page(review)
    }

    /// The page shows the question. Only the window that was asked counts.
    fn acknowledge(&mut self, owner: &str, ticket: Uuid) {
        if let Some(review) = self
            .review
            .as_mut()
            .filter(|r| r.owner == owner && r.ticket == ticket && !r.approved)
        {
            review.acknowledged = true;
        }
    }

    fn decide(&mut self, owner: &str, ticket: Uuid, discard: bool) -> Result<Decision, String> {
        let Some(review) = self
            .review
            .as_mut()
            .filter(|r| r.owner == owner && r.ticket == ticket && !r.approved)
        else {
            return if discard {
                Err(STALE.into())
            } else {
                Ok(Decision::Keep)
            };
        };
        if !discard {
            self.review = None;
            return Ok(Decision::Keep);
        }
        review.native = false;
        review.approved = true;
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

pub(crate) fn hold<R: Runtime>(app: &AppHandle<R>, label: Option<&str>) -> bool {
    let windows = app.state::<WorkbenchWindows>();
    let request = windows
        .changes
        .lock()
        .expect("window changes")
        .request(label, Instant::now());
    let (review, native) = match request {
        Request::Pass => return false,
        Request::Wait => return true,
        Request::Page(review) => (review, false),
        Request::Native(review) => (review, true),
    };
    let Some(window) = app.get_webview_window(&review.owner) else {
        return true;
    };
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    if !window.is_focused().unwrap_or(false) {
        let _ = window.set_focus();
    }
    if !native {
        let _ = app.emit_to(review.owner.as_str(), "workbench-close-review", &review);
        return true;
    }
    let scope = match (review.quit, review.windows) {
        (false, _) => "this window".to_owned(),
        (true, 1) => "one window".to_owned(),
        (true, count) => format!("{count} windows"),
    };
    let alert = close_alert::Alert {
        title: if review.quit {
            "Quit DataStratum?"
        } else {
            "Close this window?"
        },
        body: format!(
            "The window is not responding to the close question. You have unfinished work in {scope}. \
             Unsaved queries, edits and plans will be lost. If you were saving data, check the database \
             before trying again."
        ),
        discard: if review.quit {
            "Discard and quit"
        } else {
            "Discard and close"
        },
    };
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
    true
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

    #[test]
    fn only_the_prompted_window_can_discard_and_a_canceled_job_close_revokes_it() {
        let mut state = Unfinished::default();
        assert!(page(&mut state, None).is_none());
        state.report("two", true);
        assert!(page(&mut state, Some("one")).is_none());
        let prompt = page(&mut state, Some("two")).unwrap();
        assert!(!prompt.quit);
        assert_eq!(page(&mut state, None).unwrap().ticket, prompt.ticket);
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
        // Further requests neither stack questions nor close.
        assert!(matches!(
            state.request(Some("frozen"), later),
            Request::Wait
        ));
        assert!(matches!(state.request(None, later), Request::Wait));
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
    fn a_page_that_shows_the_question_keeps_it_in_the_page() {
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
        assert!(!state.review.as_ref().unwrap().acknowledged);
        state.acknowledge("live", review.ticket);
        let much_later = start + ANSWER_WAIT * 10;
        assert!(matches!(
            state.request(Some("live"), much_later),
            Request::Page(again) if again.ticket == review.ticket
        ));
    }
}
