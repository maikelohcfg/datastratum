//! The scheduled-run close question and its native fallback, on Tauri's mock runtime. No
//! test opens a window on screen or a native dialog: the native question is recorded with
//! the exit's own questions and answered through `exit_question`'s test helpers.
use super::*;
use crate::workbench_windows::{
    MAIN_WINDOW, destroyed, exit_held, exit_question,
    page::tests::{current, invoke_as, refused},
    page_loaded,
};
use crate::workspaces::Workspaces;
use std::{
    path::Path,
    sync::{Arc, Barrier, Mutex, atomic::Ordering},
    time::Duration,
};
use tauri::{App, WebviewWindowBuilder, test::MockRuntime};

/// Longer than the page's wait, so the timer has fired.
const PAST_WAIT: Duration = Duration::from_millis(3600);

/// The state the exit tests' desktop manages (`exit_tests`).
fn builder(dir: &Path) -> tauri::Builder<MockRuntime> {
    tauri::test::mock_builder()
        .manage(Workspaces::single(crate::workbench::Workbench::new(None)))
        .manage(crate::backup_commands::Backups::open(dir))
        .manage(crate::export_commands::Exports::open(dir))
        .manage(crate::import_commands::Imports::open(dir))
        .manage(WorkbenchWindows::default())
        .manage(crate::profiles::Profiles::new(dir.join("profiles")))
        .manage(crate::schedules::Schedules::new(dir.join("schedules")))
}

fn desktop(dir: &Path) -> App<MockRuntime> {
    let app = builder(dir).build(crate::desktop_context()).unwrap();
    WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    app
}

fn open(app: &App<MockRuntime>) -> Option<Question> {
    questions(app.handle()).0.clone()
}

fn schedules(app: &App<MockRuntime>) -> tauri::State<'_, crate::schedules::Schedules> {
    app.state::<crate::schedules::Schedules>()
}

/// The page shows the open question, as `schedule_closing` does for it.
fn confirm(app: &App<MockRuntime>, owner: &str) -> bool {
    let ticket = open(app).expect("a question is open").ticket.to_string();
    acknowledge(app.handle(), owner, &ticket).is_some()
}

#[test]
fn the_wait_and_the_page_confirmation_are_decided_once_in_either_order() {
    let start = Instant::now();
    // The page confirms first: the wait's end asks nothing.
    let mut first = Questions::default();
    let Ask::Page { ticket, wait } = first.ask("main", start) else {
        panic!("asked the page")
    };
    assert!(first.acknowledge("main", ticket));
    assert!(!first.overdue(ticket, wait.unwrap()));
    // The wait ends first: the page's confirmation then gets nothing to show.
    let mut second = Questions::default();
    let Ask::Page { ticket, wait } = second.ask("main", start) else {
        panic!("asked the page")
    };
    assert!(second.overdue(ticket, wait.unwrap()));
    assert!(!second.acknowledge("main", ticket));
    // Both at once, many times: exactly one of them wins each time.
    for round in 0..500 {
        let shared = Arc::new(Mutex::new(Questions::default()));
        let Ask::Page { ticket, wait } = shared.lock().unwrap().ask("main", start) else {
            panic!("asked the page")
        };
        let barrier = Arc::new(Barrier::new(2));
        let (page, timer) = (
            (shared.clone(), barrier.clone()),
            (shared.clone(), barrier.clone()),
        );
        let page = std::thread::spawn(move || {
            page.1.wait();
            page.0.lock().unwrap().acknowledge("main", ticket)
        });
        let timer = std::thread::spawn(move || {
            timer.1.wait();
            timer.0.lock().unwrap().overdue(ticket, wait.unwrap())
        });
        let (shown, native) = (page.join().unwrap(), timer.join().unwrap());
        assert!(
            shown != native,
            "round {round}: page {shown}, native {native}"
        );
    }
}

#[test]
fn an_answer_to_a_question_answered_otherwise_is_stale() {
    use ScheduleShutdownMode::*;
    let start = Instant::now();
    let mut questions = Questions::default();
    let Ask::Page { ticket, wait } = questions.ask("main", start) else {
        panic!("asked the page")
    };
    assert!(questions.overdue(ticket, wait.unwrap()));
    // The native question is up: the page's late answers stop nothing.
    assert_eq!(questions.decide_page("main", ticket, KeepOpen), Ok(false));
    assert_eq!(
        questions.decide_page("main", ticket, LeaveUncertain),
        Err(ANSWERED.into())
    );
    assert_eq!(
        questions.decide_page("main", ticket, CancelWait),
        Err(ANSWERED.into())
    );
    assert!(questions.decide_native(ticket).is_some());
    // Answered: a second native answer to the same ticket is stale too.
    assert!(questions.decide_native(ticket).is_none());
    // The page answers first: the native question is never asked for that ticket.
    let Ask::Page { ticket, wait } = questions.ask("main", start) else {
        panic!("asked the page")
    };
    assert!(questions.acknowledge("main", ticket));
    assert_eq!(questions.decide_page("main", ticket, KeepOpen), Ok(true));
    assert!(!questions.overdue(ticket, wait.unwrap()));
    assert!(questions.decide_native(ticket).is_none());
}

/// A page that confirmed and then froze: the next close request sends the question again,
/// which needs a fresh confirmation within a fresh wait.
#[test]
fn a_page_that_confirmed_then_froze_is_asked_natively_after_the_next_request() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    schedules(&app).pretend_running("run");
    assert!(exit_held(handle));
    assert!(confirm(&app, MAIN_WINDOW));
    std::thread::sleep(PAST_WAIT);
    assert!(
        exit_question::shown(handle).is_empty(),
        "the page confirmed"
    );
    // The page froze; the person quits again.
    assert!(exit_held(handle));
    assert!(!open(&app).unwrap().acknowledged);
    std::thread::sleep(PAST_WAIT);
    let shown = exit_question::shown(handle);
    println!("confirmed, then frozen, then a second quit: {shown:?}");
    assert_eq!(shown.len(), 1, "one native question");
}

#[test]
fn keep_running_leaves_the_run_running_and_the_window_open() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let stop = schedules(&app).pretend_running("run");
    assert!(exit_held(handle));
    let asked = open(&app).unwrap().ticket;
    assert!(
        schedules(&app).is_closing(),
        "new runs wait while it is asked"
    );
    std::thread::sleep(PAST_WAIT);
    exit_question::answer_shown(handle, false);
    println!(
        "Keep running: run stopped {}, new runs held back {}, exit requests {}",
        stop.load(Ordering::SeqCst),
        schedules(&app).is_closing(),
        exit_question::exit_requests(handle)
    );
    assert!(!stop.load(Ordering::SeqCst), "the run was stopped");
    assert_eq!(schedules(&app).unconfirmed_runs().len(), 1);
    assert!(!schedules(&app).is_closing(), "new runs may start again");
    assert_eq!(exit_question::exit_requests(handle), 0);
    assert!(app.get_webview_window(MAIN_WINDOW).is_some());
    assert!(open(&app).is_none());
    // The next quit asks afresh.
    assert!(exit_held(handle));
    assert_ne!(open(&app).unwrap().ticket, asked);
}

#[test]
fn stop_and_quit_stops_the_runs_it_named_and_asks_again_about_a_later_one() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let first = schedules(&app).pretend_running("first");
    assert!(exit_held(handle));
    std::thread::sleep(PAST_WAIT);
    let second = schedules(&app).pretend_running("second");
    exit_question::answer_shown(handle, true);
    println!(
        "Stop and quit with a run that started after the question: first stopped {}, second stopped {}, exit requests {}",
        first.load(Ordering::SeqCst),
        second.load(Ordering::SeqCst),
        exit_question::exit_requests(handle)
    );
    assert!(first.load(Ordering::SeqCst));
    assert!(
        !second.load(Ordering::SeqCst),
        "a run it did not name was stopped"
    );
    assert_eq!(exit_question::exit_requests(handle), 1);
    assert!(!schedules(&app).is_exiting());
    // The exit that follows is held for the second run and asked about again.
    assert!(exit_held(handle));
    std::thread::sleep(PAST_WAIT);
    assert_eq!(exit_question::shown(handle).len(), 1);
}

/// What the page's dialog does on main: its answers act on the runs in progress when it is
/// answered (`schedule_shutdown`), so a run that ended meanwhile is not recorded or stopped.
/// The native question matches: a run it named that ended before Stop and quit is neither
/// stopped nor recorded as interrupted (`exit_now` takes only runs still in progress, and
/// the ledger changes only a running run), and with none left it just quits.
#[test]
fn a_run_that_ends_before_stop_and_quit_is_left_alone_and_the_app_quits() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let stop = schedules(&app).pretend_running("only");
    assert!(exit_held(handle));
    std::thread::sleep(PAST_WAIT);
    assert_eq!(exit_question::shown(handle).len(), 1);
    schedules(&app).pretend_finished("only");
    exit_question::answer_shown(handle, true);
    println!(
        "a run that ended before Stop and quit: stopped {}, exiting {}, exit requests {}",
        stop.load(Ordering::SeqCst),
        schedules(&app).is_exiting(),
        exit_question::exit_requests(handle)
    );
    assert!(!stop.load(Ordering::SeqCst));
    assert!(schedules(&app).is_exiting());
    assert_eq!(exit_question::exit_requests(handle), 1);
    assert!(!exit_held(handle), "nothing is left to ask about");
}

#[test]
fn a_page_that_confirms_in_time_gets_no_native_question() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    schedules(&app).pretend_running("run");
    assert!(exit_held(handle));
    assert!(confirm(&app, MAIN_WINDOW));
    std::thread::sleep(PAST_WAIT);
    assert!(exit_question::shown(handle).is_empty());
    // A second confirmation of the same asking is harmless.
    assert!(confirm(&app, MAIN_WINDOW));
}

#[test]
fn a_late_page_after_the_native_question_shows_nothing_and_stops_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    let stop = schedules(&app).pretend_running("run");
    assert!(exit_held(handle));
    let ticket = open(&app).unwrap().ticket.to_string();
    std::thread::sleep(PAST_WAIT);
    assert_eq!(exit_question::shown(handle).len(), 1);
    // The page comes back: no second question, and its answers stop nothing.
    assert_eq!(acknowledge(handle, MAIN_WINDOW, &ticket), None);
    for mode in [
        ScheduleShutdownMode::LeaveUncertain,
        ScheduleShutdownMode::CancelWait,
    ] {
        assert_eq!(
            decide(handle, MAIN_WINDOW, &ticket, mode),
            Err(ANSWERED.into())
        );
    }
    assert_eq!(
        decide(handle, MAIN_WINDOW, &ticket, ScheduleShutdownMode::KeepOpen),
        Ok(false)
    );
    assert!(!stop.load(Ordering::SeqCst));
    // The native question still decides.
    exit_question::answer_shown(handle, false);
    assert!(!stop.load(Ordering::SeqCst));
    assert!(open(&app).is_none());
}

#[test]
fn a_reload_restarts_the_wait_for_the_new_page() {
    let directory = tempfile::tempdir().unwrap();
    // The new page does not ask for the open question: asked natively.
    let app = desktop(directory.path());
    let handle = app.handle();
    schedules(&app).pretend_running("run");
    page_loaded(handle, MAIN_WINDOW);
    assert!(exit_held(handle));
    assert!(confirm(&app, MAIN_WINDOW));
    page_loaded(handle, MAIN_WINDOW);
    std::thread::sleep(PAST_WAIT);
    let unanswered = exit_question::shown(handle).len();
    // The new page asks for it when it starts and shows it: not asked natively.
    let other = tempfile::tempdir().unwrap();
    let app = desktop(other.path());
    let handle = app.handle();
    schedules(&app).pretend_running("run");
    page_loaded(handle, MAIN_WINDOW);
    assert!(exit_held(handle));
    assert!(confirm(&app, MAIN_WINDOW));
    page_loaded(handle, MAIN_WINDOW);
    let question = pending(handle, MAIN_WINDOW).expect("the open question");
    assert!(acknowledge(handle, MAIN_WINDOW, &question.ticket).is_some());
    std::thread::sleep(PAST_WAIT);
    let answered = exit_question::shown(handle).len();
    println!(
        "a reload of the asked window: native questions when the new page does not ask {unanswered}, when it does {answered}"
    );
    assert_eq!(unanswered, 1);
    assert_eq!(answered, 0);
}

#[test]
fn a_question_moved_to_another_window_makes_the_old_answer_stale() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    app.state::<Workspaces>().register_window("other").unwrap();
    WebviewWindowBuilder::new(&app, "other", Default::default())
        .build()
        .unwrap();
    let stop = schedules(&app).pretend_running("run");
    assert!(exit_held(handle));
    let host = open(&app).unwrap().host;
    std::thread::sleep(PAST_WAIT);
    assert_eq!(exit_question::shown(handle).len(), 1);
    // The asked window closes: the question moves to the other one, with a new ticket.
    app.get_webview_window(&host).unwrap().destroy().unwrap();
    destroyed(handle, &host);
    let moved = open(&app).unwrap();
    assert_ne!(moved.host, host);
    assert!(!moved.native);
    // The first window's native question is answered late: Stop and quit does nothing.
    exit_question::answer_shown(handle, true);
    println!(
        "the old window's Stop and quit after the question moved: run stopped {}, exit requests {}",
        stop.load(Ordering::SeqCst),
        exit_question::exit_requests(handle)
    );
    assert!(!stop.load(Ordering::SeqCst));
    assert_eq!(exit_question::exit_requests(handle), 0);
    // The other window's page does not answer either: asked natively there.
    std::thread::sleep(PAST_WAIT);
    assert_eq!(exit_question::shown(handle).len(), 1);
    assert!(open(&app).unwrap().native);
}

#[test]
fn a_native_question_that_cannot_be_shown_counts_as_keep_running() {
    let directory = tempfile::tempdir().unwrap();
    let app = desktop(directory.path());
    let handle = app.handle();
    app.state::<WorkbenchWindows>()
        .fail_prompts
        .store(true, Ordering::SeqCst);
    let stop = schedules(&app).pretend_running("run");
    assert!(exit_held(handle));
    std::thread::sleep(PAST_WAIT);
    assert!(exit_question::shown(handle).is_empty());
    assert!(!stop.load(Ordering::SeqCst));
    assert!(!schedules(&app).is_closing());
    assert_eq!(exit_question::exit_requests(handle), 0);
    assert!(open(&app).is_none());
}

/// The three commands pass `authorize` and the page gate, and none is on the stop list:
/// a replaced page gets the gate's refusal for each.
#[test]
fn a_replaced_page_gets_the_gates_refusal_for_the_close_question() {
    use crate::workbench_windows::{authorize, page::STOPS};
    use serde_json::json;
    let directory = tempfile::tempdir().unwrap();
    let app = builder(directory.path())
        .invoke_handler(authorize(tauri::generate_handler![
            crate::schedules::commands::schedule_closing,
            crate::schedules::commands::schedule_close_pending,
            crate::schedules::commands::schedule_shutdown,
        ]))
        .build(crate::desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    page_loaded(app.handle(), MAIN_WINDOW);
    let replaced = current(&main);
    page_loaded(app.handle(), MAIN_WINDOW);
    let shown = current(&main);
    let ticket = Uuid::new_v4().to_string();
    let requests = [
        ("schedule_closing", json!({"ticket":ticket})),
        ("schedule_close_pending", json!({})),
        (
            "schedule_shutdown",
            json!({"ticket":ticket,"mode":"leave_uncertain"}),
        ),
    ];
    for (command, args) in &requests {
        assert!(!STOPS.contains(command), "{command} is on the stop list");
        assert_eq!(
            invoke_as(&main, Some(replaced.as_str()), command, args.clone()),
            Err(refused(command, MAIN_WINDOW)),
            "{command}"
        );
    }
    // From the page the window shows, each reaches its command.
    assert_eq!(
        invoke_as(
            &main,
            Some(shown.as_str()),
            "schedule_close_pending",
            json!({})
        ),
        Ok(serde_json::Value::Null)
    );
    assert_eq!(
        invoke_as(
            &main,
            Some(shown.as_str()),
            "schedule_closing",
            json!({"ticket":ticket})
        ),
        Ok(serde_json::Value::Null),
        "a ticket that is not the open question shows nothing"
    );
}
