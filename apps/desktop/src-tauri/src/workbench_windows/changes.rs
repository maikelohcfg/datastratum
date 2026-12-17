//! Resolve the scope of a close on the native side. A renderer can mark only
//! its own window. Only an application exit request can ask to quit all windows.
use super::{WorkbenchWindows, require_window};
use std::collections::BTreeSet;
use tauri::{AppHandle, Emitter, Manager, Runtime, State, WebviewWindow};
use uuid::Uuid;

const STALE: &str = "Work changed in an open window. Keep editing and try closing again.";

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Keep,
    Close,
    Quit,
}

#[derive(Clone, serde::Serialize)]
struct Review {
    ticket: Uuid,
    quit: bool,
    windows: usize,
    #[serde(skip)]
    owner: String,
    #[serde(skip)]
    approved: bool,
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

    fn request(&mut self, window: Option<&str>) -> Option<Review> {
        let owner = match window {
            Some(label) if self.owners.contains(label) => label,
            Some(_) => return None,
            None => self.owners.first()?.as_str(),
        };
        // Repeated OS requests must not stack dialogs or turn a one-window
        // decision into an application exit. A scheduled job can delay closing.
        if let Some(review) = &self.review {
            if !review.approved {
                return Some(review.clone());
            }
            if review.quit == window.is_none() && review.owner == owner {
                return None;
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
        };
        self.review = Some(review.clone());
        Some(review)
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
    let review = windows
        .changes
        .lock()
        .expect("window changes")
        .request(label);
    let Some(review) = review else { return false };
    if let Some(window) = app.get_webview_window(&review.owner) {
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        if !window.is_focused().unwrap_or(false) {
            let _ = window.set_focus();
        }
        let _ = app.emit_to(review.owner.as_str(), "workbench-close-review", &review);
    }
    true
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_prompted_window_can_discard_and_a_canceled_job_close_revokes_it() {
        let mut state = Unfinished::default();
        assert!(state.request(None).is_none());
        state.report("two", true);
        assert!(state.request(Some("one")).is_none());
        let prompt = state.request(Some("two")).unwrap();
        assert!(!prompt.quit);
        assert_eq!(state.request(None).unwrap().ticket, prompt.ticket);
        assert!(state.decide("one", prompt.ticket, true).is_err());
        assert_eq!(
            state.decide("two", prompt.ticket, false),
            Ok(Decision::Keep)
        );
        assert!(state.decide("two", prompt.ticket, true).is_err());
        let next = state.request(Some("two")).unwrap();
        assert_eq!(state.decide("two", next.ticket, true), Ok(Decision::Close));
        assert!(state.decide("two", next.ticket, true).is_err());
        assert!(state.request(Some("two")).is_none());
        state.revoke_approval();
        assert!(state.request(Some("two")).is_some());
        state.forget("two");
        assert!(state.request(None).is_none());
    }

    #[test]
    fn only_a_native_quit_can_cover_more_than_one_window() {
        let mut state = Unfinished::default();
        state.report("one", true);
        state.report("two", true);
        let prompt = state.request(Some("one")).unwrap();
        assert_eq!(prompt.windows, 1);
        assert_eq!(
            state.decide("one", prompt.ticket, true),
            Ok(Decision::Close)
        );
        let quit = state.request(None).unwrap();
        assert!(quit.quit);
        assert_eq!(quit.windows, 2);
        state.report("three", true);
        assert!(state.decide(&quit.owner, quit.ticket, true).is_err());
        let next = state.request(None).unwrap();
        assert_eq!(next.windows, 3);
        assert_eq!(
            state.decide(&next.owner, next.ticket, true),
            Ok(Decision::Quit)
        );
        assert!(state.request(None).is_none());
        assert!(state.request(Some("two")).is_some());
    }
}
