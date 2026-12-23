//! The exit's own question. Running table exports, backups, restores and imports that no
//! approved question named hold the exit. With a workbench window open, that window asks,
//! through `changes::hold`. With none, nothing can show a page, so DataStratum asks with
//! an app-modal native question that needs no window: **Stop and quit** or **Keep
//! running**, as the quit question does. With no window open it also asks about running
//! scheduled runs, which a window's scheduled-jobs dialog asks about otherwise.
//!
//! **Keep running** cancels the exit that was held: no later code completes it. DataStratum
//! then opens a new, empty workbench window at once, so it never runs on with no window and
//! no way to quit. If that window cannot be built, it asks again with **Stop and quit** or
//! **Try again**, until a window opens or the person quits.
//!
//! Tests replace the native question and the application exit with a recording, since a
//! test cannot answer a native dialog and Tauri's mock runtime cannot exit.
use super::{
    WorkbenchWindows,
    changes::{self, Work},
    close_alert::{Alert, Done},
};
use std::{collections::BTreeSet, sync::atomic::Ordering};
use tauri::{AppHandle, Manager, Runtime};

/// What the question is about: running work no approved answer named, if any, and the
/// scheduled runs in progress.
struct Asked {
    work: Option<Work>,
    runs: BTreeSet<String>,
}

/// Hold the exit for `work` and `runs` and ask about them, once: a further exit request
/// while the question is open is held without asking again.
pub(super) fn ask<R: Runtime>(app: &AppHandle<R>, work: Option<Work>, runs: BTreeSet<String>) {
    let windows = app.state::<WorkbenchWindows>();
    if windows.exit_asking.swap(true, Ordering::SeqCst) {
        return;
    }
    show(app, Asked { work, runs }, false);
}

/// What quitting does to scheduled runs, as the scheduled-jobs dialog says it.
pub(super) fn scheduled_note(runs: usize) -> String {
    match runs {
        0 => String::new(),
        1 => "1 scheduled job is active. Quitting now can leave its outcome unconfirmed.".into(),
        n => format!(
            "{n} scheduled jobs are active. Quitting now can leave their outcomes unconfirmed."
        ),
    }
}

fn show<R: Runtime>(app: &AppHandle<R>, asked: Asked, retry: bool) {
    let stops = asked.work.as_ref().is_some_and(Work::stops) || !asked.runs.is_empty();
    let alert = Alert {
        title: "Quit DataStratum?",
        body: [
            if retry {
                "DataStratum could not open a new window.".into()
            } else {
                "No DataStratum window is open.".into()
            },
            asked
                .work
                .as_ref()
                .map(|work| changes::stopped_note(true, work))
                .unwrap_or_default(),
            asked
                .work
                .as_ref()
                .map(changes::unstopped_note)
                .unwrap_or_default(),
            scheduled_note(asked.runs.len()),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<String>>()
        .join(" "),
        discard: changes::action(true, false, stops),
        keep: if retry { "Try again" } else { "Keep running" },
    };
    let answered = app.clone();
    prompt(
        app,
        alert,
        Box::new(move |stop| answer(&answered, asked, stop)),
    );
}

fn answer<R: Runtime>(app: &AppHandle<R>, asked: Asked, stop: bool) {
    let windows = app.state::<WorkbenchWindows>();
    if stop {
        // The answer names the work and the runs it was asked about. What started while
        // the question was open is asked about again when the exit is requested.
        if let Some(work) = asked.work {
            changes::name(app, work);
        }
        if !asked.runs.is_empty() {
            app.state::<crate::schedules::Schedules>()
                .exit_now(&asked.runs);
        }
        windows.exit_asking.store(false, Ordering::SeqCst);
        quit(app);
        return;
    }
    // Build the window from another thread, as Open in New Window does from its async
    // command: Tauri documents that building one synchronously in an event handler on the
    // main thread can deadlock on Windows.
    let app = app.clone();
    std::thread::spawn(move || match super::open_fresh(&app) {
        Ok(_) => {
            let windows = app.state::<WorkbenchWindows>();
            windows.exit_asking.store(false, Ordering::SeqCst);
        }
        Err(_) => show(&app, asked, true),
    });
}

/// Ask from another thread. Called on the main thread, `run_on_main_thread` would run the
/// question at once, inside the exit request or AppKit's terminate request. Queued from
/// another thread, it opens on a later turn of the event loop, after the exit was held, as
/// the window question's native fallback does.
#[cfg(not(test))]
fn prompt<R: Runtime>(app: &AppHandle<R>, alert: Alert, done: Done) {
    let app = app.clone();
    std::thread::spawn(move || {
        if super::close_alert::ask_app(&app, alert, done).is_err() {
            // The event loop has ended, so the process is ending and nothing can be held.
            let windows = app.state::<WorkbenchWindows>();
            windows.exit_asking.store(false, Ordering::SeqCst);
            eprintln!("DataStratum could not ask before quitting: the application is ending.");
        }
    });
}

#[cfg(not(test))]
pub(super) fn quit<R: Runtime>(app: &AppHandle<R>) {
    app.exit(0);
}

/// Tests: the question waits for `answer_shown`.
#[cfg(test)]
fn prompt<R: Runtime>(app: &AppHandle<R>, alert: Alert, done: Done) {
    let windows = app.state::<WorkbenchWindows>();
    windows
        .exit_prompts
        .lock()
        .expect("exit prompts")
        .push((alert, done));
}

/// Tests: record the exit instead of requesting it.
#[cfg(test)]
pub(super) fn quit<R: Runtime>(app: &AppHandle<R>) {
    let windows = app.state::<WorkbenchWindows>();
    windows.exit_requests.fetch_add(1, Ordering::SeqCst);
}

/// Tests: the open exit questions, as title, text and the two answers.
#[cfg(test)]
pub(crate) fn shown<R: Runtime>(app: &AppHandle<R>) -> Vec<[String; 4]> {
    let windows = app.state::<WorkbenchWindows>();
    let prompts = windows.exit_prompts.lock().expect("exit prompts");
    prompts
        .iter()
        .map(|(alert, _)| {
            [
                alert.title.to_owned(),
                alert.body.clone(),
                alert.discard.to_owned(),
                alert.keep.to_owned(),
            ]
        })
        .collect()
}

/// Tests: answer the oldest open exit question, as the person does, and wait until the
/// answer is carried out: the question closed, or the next one is open.
#[cfg(test)]
pub(crate) fn answer_shown<R: Runtime>(app: &AppHandle<R>, stop: bool) {
    let windows = app.state::<WorkbenchWindows>();
    let (_, done) = {
        let mut prompts = windows.exit_prompts.lock().expect("exit prompts");
        assert!(!prompts.is_empty(), "no exit question is open");
        prompts.remove(0)
    };
    done(stop);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while windows.exit_asking.load(Ordering::SeqCst)
        && windows
            .exit_prompts
            .lock()
            .expect("exit prompts")
            .is_empty()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the answer was not carried out"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Tests: how many times an answer requested the application exit.
#[cfg(test)]
pub(crate) fn exit_requests<R: Runtime>(app: &AppHandle<R>) -> usize {
    let windows = app.state::<WorkbenchWindows>();
    windows.exit_requests.load(Ordering::SeqCst)
}

/// Tests: building the next workbench windows fails, or works again.
#[cfg(test)]
pub(crate) fn fail_window_builds<R: Runtime>(app: &AppHandle<R>, fail: bool) {
    let windows = app.state::<WorkbenchWindows>();
    windows.fail_builds.store(fail, Ordering::SeqCst);
}
