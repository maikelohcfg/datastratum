//! The exit's own guarantee: an exit never stops running work that no approved question
//! named. These tests drive the native hooks directly on Tauri's mock runtime.
use super::{
    MAIN_WINDOW, changes, changes::last_window, destroyed, exit_began, exit_held, exit_question,
    quit_held,
};
use crate::backup_commands::Backups;
use crate::workspaces::Workspaces;
use std::path::Path;
use tauri::{App, Manager, WebviewWindowBuilder, test::MockRuntime};

fn desktop(dir: &Path) -> App<MockRuntime> {
    let app = tauri::test::mock_builder()
        .manage(Workspaces::single(crate::workbench::Workbench::new(None)))
        .manage(Backups::open(dir))
        .manage(crate::export_commands::Exports::open(dir))
        .manage(crate::import_commands::Imports::open(dir))
        .manage(super::WorkbenchWindows::default())
        .manage(crate::profiles::Profiles::new(dir.join("profiles")))
        .manage(crate::schedules::Schedules::new(dir.join("schedules")))
        .build(crate::desktop_context())
        .unwrap();
    WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    app
}

fn window(app: &App<MockRuntime>, label: &str) {
    app.state::<Workspaces>().register_window(label).unwrap();
    WebviewWindowBuilder::new(app, label, Default::default())
        .build()
        .unwrap();
}

/// Reviewer A's suspicion: two windows, each with a running backup, are each asked as not
/// the last window and approved while the other still exists. Both close; with no window
/// left Tauri requests the exit. Neither question named a quit.
#[test]
fn two_windows_approved_as_not_last_do_not_let_the_exit_stop_their_work() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    window(&app, "other");
    let backups = app.state::<Backups>();
    let _first = backups.running_in(MAIN_WINDOW);
    let _second = backups.running_in("other");
    for label in [MAIN_WINDOW, "other"] {
        assert!(changes::hold(handle, Some(label)));
        // The newest question; the other window's approved one stays beside it.
        let review = changes::shown(handle).pop().unwrap();
        assert_eq!(review["last"], false, "{label}: {review}");
        changes::confirm_shown(handle);
        changes::approve_shown(handle);
    }
    // Within one event-loop interval both approved closes are carried out: each close
    // request passes while the other window still exists, then both are destroyed.
    for label in [MAIN_WINDOW, "other"] {
        assert!(!changes::hold(handle, Some(label)));
    }
    for label in [MAIN_WINDOW, "other"] {
        destroyed(handle, label);
    }
    let held = exit_held(handle);
    println!("two windows approved as not last, then the exit request: held {held}");
    assert!(
        held,
        "the exit would stop two backups that no question said it would stop"
    );
    // No window is left to show a page, so the exit asks natively, as the quit question.
    let [[title, body, stop, keep]] = exit_question::shown(handle).try_into().unwrap();
    assert_eq!(
        (title.as_str(), stop.as_str(), keep.as_str()),
        ("Quit DataStratum?", "Stop and quit", "Keep running")
    );
    assert!(
        body.starts_with("No DataStratum window is open. Quitting stops a running backup"),
        "{body}"
    );
}

/// A window that is not a workbench window outlives the last workbench window. Production
/// builds only workbench windows today; a mock window stands in for one. The last workbench
/// window's close was asked as a quit and approved, so the exit that follows when the other
/// window closes was named.
#[test]
fn a_non_workbench_window_closing_last_lets_only_a_named_exit_pass() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    WebviewWindowBuilder::new(&app, "tool", Default::default())
        .build()
        .unwrap();
    let backups = app.state::<Backups>();
    let _job = backups.running_in(MAIN_WINDOW);
    assert!(changes::hold(handle, Some(MAIN_WINDOW)));
    let [review] = changes::shown(handle).try_into().unwrap();
    assert_eq!(review["last"], true, "{review}");
    changes::confirm_shown(handle);
    changes::approve_shown(handle);
    assert!(!changes::hold(handle, Some(MAIN_WINDOW)));
    destroyed(handle, MAIN_WINDOW);
    let named = exit_held(handle);
    assert!(exit_question::shown(handle).is_empty());
    // A backup started after that answer was not named by it.
    let _late = backups.running_in(MAIN_WINDOW);
    let unnamed = exit_held(handle);
    assert_eq!(exit_question::shown(handle).len(), 1);
    println!(
        "the non-workbench window closes last: after the approved last-window close held {named}; with a backup the answer did not name held {unnamed}"
    );
    assert!(!named, "the approved close named this exit");
    assert!(unnamed, "the exit would stop a backup no question named");
}

/// Close every window, as the operating system does after approved closes.
fn close_all(app: &App<MockRuntime>) {
    let handle = app.handle();
    let labels: Vec<String> = app.webview_windows().into_keys().collect();
    for label in labels {
        destroyed(handle, &label);
        app.get_webview_window(&label).unwrap().destroy().unwrap();
    }
}

/// The workbench windows that exist.
fn open_workbenches(app: &App<MockRuntime>) -> Vec<String> {
    let workspaces = app.state::<Workspaces>();
    app.webview_windows()
        .into_keys()
        .filter(|label| workspaces.is_window(label))
        .collect()
}

#[test]
fn stop_and_quit_names_the_work_it_was_asked_about() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let backups = app.state::<Backups>();
    let _job = backups.running_in(MAIN_WINDOW);
    close_all(&app);
    assert!(exit_held(handle));
    // Repeated exit requests, such as a second Cmd+Q, are held without a second question.
    assert!(exit_held(handle));
    assert_eq!(exit_question::shown(handle).len(), 1);
    exit_question::answer_shown(handle, true);
    assert_eq!(exit_question::exit_requests(handle), 1);
    // The exit that answer requested passes.
    assert!(!exit_held(handle));
    // Work started since was not named: the exit asks again.
    let _late = backups.running_in(MAIN_WINDOW);
    assert!(exit_held(handle));
    assert_eq!(exit_question::shown(handle).len(), 1);
}

#[test]
fn keep_running_opens_an_ordinary_workbench_window_and_cancels_the_exit() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let backups = app.state::<Backups>();
    let _job = backups.running_in(MAIN_WINDOW);
    close_all(&app);
    assert!(exit_held(handle));
    exit_question::answer_shown(handle, false);
    // Nothing completes the held exit.
    assert_eq!(exit_question::exit_requests(handle), 0);
    assert!(exit_question::shown(handle).is_empty());
    let [label]: [String; 1] = open_workbenches(&app).try_into().unwrap();
    println!("keep running opened {label}");
    assert!(label.starts_with("workbench-"));
    // It is the last workbench window from the moment it exists.
    assert!(last_window(handle, &label));
    // A quit asked from it names the same work, in the window's own question.
    assert!(exit_held(handle));
    changes::confirm_shown(handle);
    let [review] = changes::shown(handle).try_into().unwrap();
    assert_eq!(review["quit"], true, "{review}");
    assert_eq!(review["backups"], 1, "{review}");
    assert!(exit_question::shown(handle).is_empty());
    changes::approve_shown(handle);
    assert!(!exit_held(handle), "the approved quit names the backup");
    // Closing it is asked as the last window's close, about the same work.
    assert!(changes::hold(handle, Some(&label)));
    changes::confirm_shown(handle);
    let review = changes::shown(handle).pop().unwrap();
    assert_eq!(review["last"], true, "{review}");
    assert_eq!(review["backups"], 1, "{review}");
}

#[test]
fn a_window_that_cannot_be_built_is_asked_again_and_never_left_without_one() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let _job = app.state::<Backups>().running_in(MAIN_WINDOW);
    close_all(&app);
    assert!(exit_held(handle));
    exit_question::fail_window_builds(handle, true);
    exit_question::answer_shown(handle, false);
    let [[_, body, stop, keep]] = exit_question::shown(handle).try_into().unwrap();
    println!("the window build failed; asked again: {body} [{stop}] [{keep}]");
    assert!(
        body.starts_with("DataStratum could not open a new window."),
        "{body}"
    );
    assert_eq!(
        (stop.as_str(), keep.as_str()),
        ("Stop and quit", "Try again")
    );
    assert!(open_workbenches(&app).is_empty());
    // The label of the window that failed is not left registered.
    assert!(changes::unnamed(handle).is_some());
    // A further exit request while the question is open is held without another.
    assert!(exit_held(handle));
    assert_eq!(exit_question::shown(handle).len(), 1);
    // Try again while building still fails: the same question.
    exit_question::answer_shown(handle, false);
    assert_eq!(exit_question::shown(handle).len(), 1);
    // Try again once a window can be built.
    exit_question::fail_window_builds(handle, false);
    exit_question::answer_shown(handle, false);
    assert!(exit_question::shown(handle).is_empty());
    assert_eq!(open_workbenches(&app).len(), 1);
    assert_eq!(exit_question::exit_requests(handle), 0);
    // Stop and quit from the second question quits.
    close_all(&app);
    assert!(exit_held(handle));
    exit_question::fail_window_builds(handle, true);
    exit_question::answer_shown(handle, false);
    exit_question::answer_shown(handle, true);
    assert_eq!(exit_question::exit_requests(handle), 1);
    assert!(!exit_held(handle));
}

/// An approved last-window close stops naming the exit once another workbench window
/// opens: closing it no longer ends DataStratum.
#[test]
fn an_approved_last_window_close_does_not_name_a_later_exit() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let _job = app.state::<Backups>().running_in(MAIN_WINDOW);
    assert!(changes::hold(handle, Some(MAIN_WINDOW)));
    changes::confirm_shown(handle);
    changes::approve_shown(handle);
    // Before the close is carried out, another workbench window is built.
    let other = super::open_fresh(handle).unwrap();
    // Both windows are then each closed as not the last, within one event-loop interval.
    for label in [MAIN_WINDOW, other.as_str()] {
        if changes::hold(handle, Some(label)) {
            changes::confirm_shown(handle);
            changes::approve_shown(handle);
        }
    }
    for label in [MAIN_WINDOW, other.as_str()] {
        assert!(!changes::hold(handle, Some(label)));
    }
    close_all(&app);
    assert!(
        exit_held(handle),
        "the earlier last-window answer was not about this exit"
    );
    assert_eq!(exit_question::shown(handle).len(), 1);
}

/// With nothing running, the exit passes without a question, as before.
#[test]
fn an_exit_with_nothing_running_is_not_asked() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    close_all(&app);
    assert!(!exit_held(handle));
    assert!(exit_question::shown(handle).is_empty());
}

/// The quit question stays open in one window while a backup it counted ends and another
/// starts in a second window. Approving it names the first backup only: the exit it
/// requests asks again, in a window, about the second.
#[test]
fn a_quit_answer_does_not_name_a_backup_started_while_it_was_open() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    window(&app, "other");
    changes::report_unfinished(handle, MAIN_WINDOW, true);
    let backups = app.state::<Backups>();
    let first = backups.running_in("other");
    // Cmd+Q: the quit question opens in the window with the unfinished work.
    assert!(exit_held(handle));
    changes::confirm_shown(handle);
    let [asked] = changes::shown(handle).try_into().unwrap();
    assert_eq!(
        (asked["quit"].clone(), asked["backups"].clone()),
        (true.into(), 1.into())
    );
    // In the other window the backup ends and another starts: one backup still runs.
    drop(first);
    let _second = backups.running_in("other");
    // Discard and quit, then the exit that answer requests.
    changes::approve_shown(handle);
    let held = exit_held(handle);
    println!("the quit question was answered after its backup was replaced: held {held}");
    assert!(held, "the exit would stop a backup the answer never named");
    assert!(
        exit_question::shown(handle).is_empty(),
        "asked in the window"
    );
    changes::confirm_shown(handle);
    let [again] = changes::shown(handle).try_into().unwrap();
    assert_ne!(again["ticket"], asked["ticket"]);
    assert_eq!(again["backups"], 1);
}

/// Reviewer A's sequence: an approved quit is held by the scheduled-jobs dialog, the backup
/// it counted ends, another starts in a second window, then Exit now. The exit asks again.
#[test]
fn an_approved_quit_held_by_scheduled_jobs_does_not_name_a_later_backup() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    window(&app, "other");
    let schedules = app.state::<crate::schedules::Schedules>();
    schedules.pretend_running("scheduled-run");
    // 1. The first window has an unsaved draft and a running backup.
    changes::report_unfinished(handle, MAIN_WINDOW, true);
    let backups = app.state::<Backups>();
    let counted = backups.running_in(MAIN_WINDOW);
    // 2. Cmd+Q asks in the first window.
    assert!(exit_held(handle));
    changes::confirm_shown(handle);
    // 3. Discard and quit. Its exit request is held by "Close with a running scheduled job?".
    changes::approve_shown(handle);
    assert!(
        exit_held(handle),
        "the scheduled job holds the approved quit"
    );
    assert!(exit_question::shown(handle).is_empty());
    // 4. The counted backup ends; another starts in the second window.
    drop(counted);
    let _later = backups.running_in("other");
    // 5. Exit now in the scheduled-jobs dialog requests the exit again.
    schedules.pretend_exit_now();
    let held = exit_held(handle);
    println!("Exit now after the counted backup was replaced: held {held}");
    assert!(held, "the exit would stop a backup no question named");
    changes::confirm_shown(handle);
    let open: Vec<_> = changes::shown(handle);
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(
        (open[0]["quit"].clone(), open[0]["backups"].clone()),
        (true.into(), 1.into())
    );
}

/// The plain case, through each answer that names work for the exit: it names {X}; X ends
/// and Y starts; the exit is held.
#[test]
fn a_job_that_replaces_a_named_one_is_not_named() {
    // Stop and quit in the native question.
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let backups = app.state::<Backups>();
    let x = backups.running_in(MAIN_WINDOW);
    close_all(&app);
    assert!(exit_held(handle));
    exit_question::answer_shown(handle, true);
    assert!(!exit_held(handle), "the answer names X");
    drop(x);
    let _y = backups.running_in(MAIN_WINDOW);
    assert!(exit_held(handle), "Stop and quit named X, not Y");

    // An approved close of the last workbench window.
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let exports = app.state::<crate::export_commands::Exports>();
    let backups = app.state::<Backups>();
    let x = backups.running_in(MAIN_WINDOW);
    assert!(changes::hold(handle, Some(MAIN_WINDOW)));
    changes::confirm_shown(handle);
    changes::approve_shown(handle);
    drop(x);
    let _y = backups.running_in(MAIN_WINDOW);
    // The close request that carries the answer out asks again, in the window.
    assert!(changes::hold(handle, Some(MAIN_WINDOW)));
    changes::confirm_shown(handle);
    let review = changes::shown(handle).pop().unwrap();
    assert_eq!(
        (review["last"].clone(), review["backups"].clone()),
        (true.into(), 1.into())
    );
    // Even if the window went away before that, the exit holds Y.
    close_all(&app);
    assert!(exit_held(handle), "the last-window answer named X, not Y");
    assert!(exports.running_jobs().is_empty());
}

/// A scheduled run is in progress and no workbench window is open, so the scheduled-jobs
/// dialog has no window to ask in. The exit is asked about natively instead of ending
/// the run without a question.
#[test]
fn a_scheduled_run_with_no_window_open_is_asked_about_natively() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    app.state::<crate::schedules::Schedules>()
        .pretend_running("scheduled-run");
    close_all(&app);
    let held = exit_held(handle);
    println!("a scheduled run with no window open, then the exit request: held {held}");
    assert!(
        held,
        "the exit would end the scheduled run without a question"
    );
    let [[title, body, stop, keep]] = exit_question::shown(handle).try_into().unwrap();
    assert_eq!(
        (title.as_str(), stop.as_str(), keep.as_str()),
        ("Quit DataStratum?", "Stop and quit", "Keep running")
    );
    assert!(body.contains("1 scheduled job is active."), "{body}");
}

/// Imports are a third kind, named by id like the others: two windows approved as not
/// last, each with a running import, leave the exit to ask natively; Stop and quit names
/// those imports, and an import that replaces one of them is asked about again.
#[test]
fn running_imports_are_asked_about_and_named_by_job() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    window(&app, "other");
    let imports = app.state::<crate::import_commands::Imports>();
    let first = imports.running_in(MAIN_WINDOW);
    let _second = imports.running_in("other");
    // Closing a window that started an import, not the last, asks: the import goes on.
    assert!(changes::hold(handle, Some("other")));
    changes::confirm_shown(handle);
    let review = changes::shown(handle).pop().unwrap();
    assert_eq!(
        (
            review["last"].clone(),
            review["imports"].clone(),
            review["edits"].clone()
        ),
        (false.into(), 1.into(), false.into())
    );
    changes::approve_shown(handle);
    assert!(!changes::hold(handle, Some("other")));
    destroyed(handle, "other");
    // Closing the last window asks as a quit about both imports.
    assert!(changes::hold(handle, Some(MAIN_WINDOW)));
    changes::confirm_shown(handle);
    let review = changes::shown(handle).pop().unwrap();
    assert_eq!(
        (review["last"].clone(), review["imports"].clone()),
        (true.into(), 2.into())
    );
    // The window goes away without that answer, and the exit asks natively.
    close_all(&app);
    assert!(exit_held(handle));
    let [[_, body, _, _]] = exit_question::shown(handle).try_into().unwrap();
    assert_eq!(
        body,
        "No DataStratum window is open. Quitting cancels the running imports, and PostgreSQL \
         rolls them back. An import already at its commit step is given up to 10 seconds to finish."
    );
    exit_question::answer_shown(handle, true);
    assert_eq!(exit_question::exit_requests(handle), 1);
    assert!(!exit_held(handle), "Stop and quit named both imports");
    // One ends and another starts: still two, but the new one was never asked about.
    drop(first);
    let _third = imports.running_in(MAIN_WINDOW);
    let held = exit_held(handle);
    println!("an import replaced after Stop and quit: held {held}");
    assert!(held, "the exit would cancel an import no question named");
}

/// Stop and quit with a scheduled run and no window open records the run as Exit now does,
/// and lets the exit end it. A run that started while the question was open is asked
/// about again; Keep running opens a window and leaves the runs alone.
#[test]
fn stop_and_quit_ends_only_the_scheduled_runs_it_named() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let schedules = app.state::<crate::schedules::Schedules>();
    schedules.pretend_running("first");
    close_all(&app);
    // Keep running: a window opens, and the run is still unconfirmed.
    assert!(exit_held(handle));
    exit_question::answer_shown(handle, false);
    assert_eq!(open_workbenches(&app).len(), 1);
    assert_eq!(schedules.unconfirmed_runs().len(), 1);
    close_all(&app);
    // Stop and quit, after another run started while the question was open. The first
    // run's stand-in has no worker to stop, so it is still listed when asked again.
    assert!(exit_held(handle));
    schedules.pretend_running("second");
    exit_question::answer_shown(handle, true);
    assert_eq!(exit_question::exit_requests(handle), 1);
    assert!(!schedules.exit_confirmed(), "the second run was not named");
    let held = exit_held(handle);
    println!("a scheduled run that started while the question was open: held {held}");
    assert!(held);
    let [[_, body, _, _]] = exit_question::shown(handle).try_into().unwrap();
    assert!(
        body.ends_with(
            "2 scheduled jobs are active. Quitting now can leave their outcomes unconfirmed."
        ),
        "{body}"
    );
    exit_question::answer_shown(handle, true);
    assert!(schedules.unconfirmed_runs().is_empty());
    assert!(!exit_held(handle), "both runs were named");
}

/// Review note N5: a quit with a scheduled run in progress asks the window's page. A page
/// that failed to start or froze never answers, so the quit waited for good. After a few
/// seconds without the page's confirmation, DataStratum asks natively instead, and only
/// asks: the run is not stopped until the person answers.
#[test]
fn a_scheduled_run_question_the_page_never_answers_is_asked_natively() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let schedules = app.state::<crate::schedules::Schedules>();
    schedules.pretend_running("scheduled-run");
    assert!(exit_held(handle), "the scheduled run holds the quit");
    // The page never confirms. The native question follows the page's 3 s.
    std::thread::sleep(std::time::Duration::from_millis(3600));
    let shown = exit_question::shown(handle);
    println!("a quit whose page never answers, after 3.6 s: {shown:?}");
    let [[title, body, stop, keep]] = shown.try_into().expect("one native question");
    assert_eq!(
        (title.as_str(), stop.as_str(), keep.as_str()),
        ("Quit DataStratum?", "Stop and quit", "Keep running")
    );
    assert_eq!(
        body,
        "The window is not responding to the close question. 1 scheduled job is active. \
         Quitting now can leave its outcome unconfirmed."
    );
    assert_eq!(exit_question::exit_requests(handle), 0, "it only asked");
    assert_eq!(schedules.unconfirmed_runs().len(), 1);
}

/// A held exit answered with Keep running leaves usage statistics as they were: nothing is
/// flushed for an exit that did not happen, and the sender goes on sending afterwards.
#[test]
fn keep_running_leaves_usage_statistics_sending() {
    let mut usage = crate::usage_statistics::tests::Running::start();
    // Turning sharing on wakes the sender: its first batch goes at once.
    assert_eq!(usage.received(), ["app_started"]);
    assert_eq!(usage.connections(), 1);
    usage.record();
    assert_eq!(usage.waiting(), 1);
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let backups = app.state::<Backups>();
    let _job = backups.running_in(MAIN_WINDOW);
    close_all(&app);
    assert!(exit_held(handle));
    exit_question::answer_shown(handle, false);
    assert_eq!(exit_question::exit_requests(handle), 0);
    assert_eq!(usage.connections(), 1, "a held exit sent the last batch");
    assert_eq!(usage.waiting(), 1, "a held exit took the queue");
    usage.wake();
    let sent = usage.received();
    println!("after Keep running the sender sent {sent:?}");
    assert_eq!(sent, ["connection_opened"]);
    assert_eq!(usage.connections(), 2);
    assert_eq!(usage.waiting(), 0);
}

/// A second quit from AppKit (Dock Quit, logout) once the exit has begun is held without
/// asking anything, even with work running that would otherwise be asked about. Before the
/// exit began, the same request is answered as before.
#[test]
fn a_quit_after_the_exit_began_is_held_and_asks_nothing() {
    for running in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let app = desktop(directory.path());
        let handle = app.handle();
        let _job = running.then(|| app.state::<Backups>().running_in(MAIN_WINDOW));
        close_all(&app);
        exit_began(handle);
        assert!(quit_held(handle), "running {running}: the quit is held");
        assert!(
            exit_question::shown(handle).is_empty(),
            "running {running}: asked"
        );
        assert!(
            changes::shown(handle).is_empty(),
            "running {running}: asked"
        );
    }
    // The negative controls: without `exit_began`, nothing running passes and a running
    // backup is asked about once.
    for running in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let app = desktop(directory.path());
        let handle = app.handle();
        let _job = running.then(|| app.state::<Backups>().running_in(MAIN_WINDOW));
        close_all(&app);
        assert_eq!(quit_held(handle), running);
        assert_eq!(exit_question::shown(handle).len(), usize::from(running));
    }
}

/// Asked with no window open, the quit question says what it does to a Run and export's
/// statement, and its button says Stop only while it stops something: with only work it
/// neither stops nor waits for, the button is Quit.
#[test]
fn the_no_window_question_names_statements_and_says_stop_only_when_it_stops() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let exports = app.state::<crate::export_commands::Exports>();
    let id = uuid::Uuid::new_v4();
    let _export = exports.list(id, MAIN_WINDOW).unwrap();
    let _statement = exports.statements.list(id, MAIN_WINDOW);
    close_all(&app);
    assert!(exit_held(handle));
    let [[_, body, stop, _]] = exit_question::shown(handle).try_into().unwrap();
    println!("a Run and export with no window open: {body} [{stop}]");
    assert_eq!(stop, "Stop and quit");
    assert_eq!(
        body,
        "No DataStratum window is open. Quitting stops the running export. Its file is not \
         saved unless it is already being saved. Quitting asks the database to cancel the Run \
         and export's statement. A write it completed before the cancel arrived keeps its effect if it was committed; one in a transaction that is still open is rolled back."
    );

    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    app.manage(crate::transfer_commands::Transfers::open(
        &directory.path().join("transfers"),
    ));
    let _transfer = app
        .state::<crate::transfer_commands::Transfers>()
        .running
        .list(uuid::Uuid::new_v4(), MAIN_WINDOW);
    close_all(&app);
    assert!(exit_held(handle));
    let [[_, body, stop, keep]] = exit_question::shown(handle).try_into().unwrap();
    println!("a transfer with no window open: {body} [{stop}]");
    assert_eq!((stop.as_str(), keep.as_str()), ("Quit", "Keep running"));
    assert!(
        body.starts_with(
            "No DataStratum window is open. Quitting does not stop the running transfer."
        ),
        "{body}"
    );
}
