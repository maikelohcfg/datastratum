//! Quitting with no window open while a real scheduled backup runs, on the disposable
//! PostgreSQL of `exit_acceptance.py`.
//!
//! The backup's real pg_dump process is held for as long as the test wants. The backup
//! role can read `ds_hold.waiting`. The dump step's own session holds that table's share
//! lock from its first statement until pg_dump has finished. Once it does, the test asks
//! for the table in ACCESS EXCLUSIVE mode. The request queues behind that session, and
//! pg_dump's own lock request queues behind it. The profile connects through a proxy in
//! the test. While pg_dump waits there, the test silences pg_dump's connection, so pg_dump
//! never hears the end of its 5-second lock wait.
//!
//! The desktop runs in a child process: the schedule store excludes a second live desktop,
//! so the next start can open it only once that process has ended. The parent watches the
//! server and opens the store as the next start does.
//!
//! The dump step's own session keeps answering. Silencing it as well reproduces a worker
//! that never ends; see
//! `a_stopped_backup_ends_after_its_own_session_went_silent`.
use super::*;
use crate::{
    editor_commands::test_invoke, mongo_browser::MongoBrowser, profile_fixture,
    silent_proxy::SilentProxy, workbench::Workbench, workbench_windows,
};
use datastratum_core::{ProfileEnvironment, Value as Cell};
use datastratum_postgres::{Config, Event, PageLimits, Session};
use serde_json::{Value, json};
use std::{
    env, fs,
    future::ready,
    net::SocketAddr,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};
use tauri::{WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};

const CHILD: &str = "DS_SCHEDULE_EXIT_CHILD";
/// Which flow the child runs: [`QUIT`] or [`SILENT_SESSION`].
const CASE: &str = "DS_SCHEDULE_EXIT_CASE";
const QUIT: &str = "schedules::exit_fixture::quitting_with_no_window_stops_a_real_scheduled_backup";
const SILENT_SESSION: &str =
    "schedules::exit_fixture::a_stopped_backup_ends_after_its_own_session_went_silent";
/// As long as the exit waits for imports: a run whose worker is not stopped is still
/// running after it.
const BOUND: Duration = crate::import_commands::EXIT_WAIT;

fn wait_file(path: &Path, limit: Duration) -> String {
    let before = Instant::now();
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && text.ends_with('\n')
        {
            return text.trim_end().to_owned();
        }
        assert!(
            before.elapsed() < limit,
            "{} did not appear",
            path.display()
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn write_file(path: &Path, text: &str) {
    let staged = path.with_extension("tmp");
    fs::write(&staged, format!("{text}\n")).unwrap();
    fs::rename(staged, path).unwrap();
}

fn query(s: &mut Session, q: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    block_on(
        s.operation()
            .unwrap()
            .run(q, &[], PageLimits::default(), |e| {
                if let Event::Page(p) = e {
                    rows.extend(p.rows.into_iter().map(|row| {
                        row.into_iter()
                            .map(|cell| match cell {
                                Cell::Text(text) => text,
                                other => format!("{other:?}"),
                            })
                            .collect::<Vec<_>>()
                    }));
                }
                ready(Ok(()))
            }),
    )
    .unwrap();
    rows
}

fn fixture_port() -> u16 {
    env::var("DS_TLS_FIXTURE_PORT").unwrap().parse().unwrap()
}

/// A direct session of the role that may lock `ds_hold.waiting` and read every session's
/// activity.
fn holder() -> Session {
    let mut config = Config::new();
    config
        .host("localhost")
        .port(fixture_port())
        .user("ds_exit_holder")
        .password(env::var("DS_EXIT_HOLDER_PASSWORD").unwrap())
        .dbname("postgres");
    let ca = fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap();
    block_on(Session::connect(config, Some(&ca))).unwrap()
}

/// The backup's pg_dump sessions on the server, as pid, state and wait.
fn dumps(watch: &mut Session) -> Vec<Vec<String>> {
    query(
        watch,
        "SELECT pid::text, state, coalesce(wait_event_type, '') FROM pg_catalog.pg_stat_activity \
         WHERE application_name LIKE 'ds\\_backup\\_%' ORDER BY pid",
    )
}

fn count(s: &mut Session, q: &str) -> usize {
    query(s, q)[0][0].parse().unwrap_or_else(|_| panic!("{q}"))
}

/// Ask for `ds_hold.waiting` in ACCESS EXCLUSIVE mode on a session of its own. The request
/// waits behind the dump step's session; sending on the returned channel ends the hold once
/// it was granted.
fn hold(mut session: Session) -> (mpsc::Sender<()>, thread::JoinHandle<()>) {
    let (release, released) = mpsc::channel();
    let thread = thread::spawn(move || {
        query(&mut session, "BEGIN");
        query(
            &mut session,
            "LOCK TABLE ds_hold.waiting IN ACCESS EXCLUSIVE MODE",
        );
        let _ = released.recv();
        query(&mut session, "ROLLBACK");
    });
    (release, thread)
}

/// The child: the desktop with an active schedule, then the flow of `case`.
fn child(dir: &Path, case: &str) {
    let workspace = dir.join("workspace");
    let state = dir.join("state");
    let output = dir.join("output");
    crate::private_state::private_dir(&output).unwrap();
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../examples/workspaces/ecommerce-jobs")
        .canonicalize()
        .unwrap();
    let example = datastratum_workspace::Folder::open(&example)
        .unwrap()
        .inspect()
        .unwrap();
    for source in example.files {
        let file = workspace.join(source.path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, source.content).unwrap();
    }
    let proxy = SilentProxy::start(SocketAddr::from(([127, 0, 0, 1], fixture_port())));
    let app = mock_builder()
        .manage(Profiles::with_fixture_ca(
            state.clone(),
            fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
        ))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .manage(crate::workbench::snapshots::Snapshots::open(&state))
        .manage(portable_workspace::PortableWorkspace::new(state.clone()))
        .manage(Schedules::new(state.clone()))
        .manage(crate::backup_commands::Backups::open(&state))
        .manage(crate::export_commands::Exports::open(&state))
        .manage(crate::import_commands::Imports::open(&state))
        .manage(workbench_windows::WorkbenchWindows::default())
        .invoke_handler(tauri::generate_handler![
            portable_workspace::portable_trust,
            portable_workspace::portable_map,
            commands::schedule_view,
            commands::schedule_enable,
            commands::schedule_verify,
        ])
        .build(crate::desktop_context())
        .unwrap();
    let handle = app.handle();
    let window =
        WebviewWindowBuilder::new(&app, crate::workspaces::MAIN_WINDOW, Default::default())
            .build()
            .unwrap();
    let call = |name, args| test_invoke(&window, name, args);
    let w = app.state::<crate::workspaces::Workspaces>().sole();
    let profiles = app.state::<Profiles>();
    let mut fields = profile_fixture::fields(false);
    fields.environment = ProfileEnvironment::Development;
    // The profile, and so the backup and its pg_dump, reach PostgreSQL through the proxy.
    fields.port = proxy.port;
    let (owner, existing) = block_on(profile_fixture::connect_fixture_fields(
        &w, &profiles, None, fields,
    ));
    block_on(w.disconnect(owner, Uuid::parse_str(&existing).unwrap())).unwrap();
    let ws = block_on(portable_workspace::open_folder(handle, workspace.clone())).unwrap();
    let job = &ws.jobs[0].id;
    let args = json!({"workspaceId":ws.id,"jobId":job});
    call(
        "portable_trust",
        json!({"workspaceId":ws.id,"fingerprint":ws.fingerprint,"consent":true}),
    )
    .unwrap();
    call("portable_map", json!({"workspaceId":ws.id,"fingerprint":ws.fingerprint,"reference":ws.jobs[0].reference,"profileId":owner,"revision":ws.profiles[0].revision})).unwrap();
    let (review, path) =
        block_on(portable_workspace::schedule_review(handle, &ws.id, job)).unwrap();
    let preview = block_on(commands::selected(handle, review, path, output.clone())).unwrap();
    let enabled = call("schedule_enable", json!({"workspaceId":ws.id,"jobId":job,"fingerprint":ws.fingerprint,"reviewId":preview.review_id,"consent":true})).unwrap();
    assert_eq!(enabled["phase"], "active");
    let show = || call("schedule_view", args.clone()).unwrap();
    let sched = app.state::<Schedules>();
    let registered = |run: &str| sched.access(|s| Ok(s.workers.contains_key(run))).unwrap();
    let receipt = |run: &str| -> Value {
        sched
            .access(|s| Ok(serde_json::to_value(s.db()?.run(run)?.1).unwrap()))
            .unwrap()
    };
    let ended = |run: &str| {
        let before = Instant::now();
        while registered(run) {
            assert!(
                before.elapsed() < Duration::from_secs(10),
                "the worker of {run} did not end"
            );
            thread::sleep(Duration::from_millis(10));
        }
        before.elapsed()
    };
    let mut probe = holder();
    let held = "SELECT count(*)::text FROM pg_catalog.pg_locks \
                WHERE relation = 'ds_hold.waiting'::regclass AND granted AND pid <> pg_backend_pid()";
    let dump_waits = "SELECT count(*)::text FROM pg_catalog.pg_locks l \
                      JOIN pg_catalog.pg_stat_activity a USING (pid) \
                      WHERE l.relation = 'ds_hold.waiting'::regclass AND NOT l.granted \
                      AND a.application_name LIKE 'ds\\_backup\\_%'";
    // Fire the next occurrence and hold its pg_dump, as the module explains. Only pg_dump's
    // connection is silenced, or with `everything` also the dump step's own session.
    let start = |probe: &mut Session, everything: bool| {
        let session = holder();
        let at = show()["nextAt"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        sched
            .access(|s| {
                s.last_tick = at - 1_000;
                Ok(())
            })
            .unwrap();
        tick(handle, at).unwrap();
        tick(handle, at).unwrap();
        let run = sched
            .access(|s| Ok(s.workers.keys().next().cloned()))
            .unwrap()
            .expect("a run was claimed");
        let before = Instant::now();
        while !(receipt(&run)["steps"][1]["phase"] == "running" && count(probe, held) > 0) {
            assert!(
                before.elapsed() < Duration::from_secs(60) && receipt(&run)["phase"] == "running",
                "the dump step never held the table: {}",
                receipt(&run)
            );
            thread::sleep(Duration::from_millis(1));
        }
        // The dump step's session was opened before; pg_dump connects after this.
        let dump = proxy.opened();
        let lock = hold(session);
        let before = Instant::now();
        while count(probe, dump_waits) == 0 {
            assert!(
                before.elapsed() < Duration::from_secs(4) && receipt(&run)["phase"] == "running",
                "pg_dump never waited: {}",
                receipt(&run)
            );
            thread::sleep(Duration::from_millis(5));
        }
        proxy.silence_from(if everything { 0 } else { dump });
        (run, lock)
    };

    if case == SILENT_SESSION {
        let (run, _lock) = start(&mut probe, true);
        // pg_dump ends on its own, as a network failure can end it, while the dump step's
        // session gets no answers. Then the person stops the run.
        let killed = Command::new("pkill")
            .args(["-KILL", "-P", &std::process::id().to_string(), "pg_dump"])
            .status()
            .unwrap();
        assert!(killed.success(), "no pg_dump to end");
        thread::sleep(Duration::from_secs(2));
        let stopped = sched
            .access(|s| {
                Ok(s.workers
                    .get(&run)
                    .map(|stop| stop.store(true, Ordering::Release)))
            })
            .unwrap();
        let took = ended(&run);
        println!(
            "child: the worker {} after {took:?}",
            if stopped.is_some() {
                "was stopped and ended"
            } else {
                "had already ended"
            }
        );
        std::process::exit(0);
    }

    // Control: record the run as uncertain, as Exit now does, but leave its stop flag. The
    // worker is still running after the bound.
    let (control, lock) = start(&mut probe, false);
    write_file(&dir.join("control"), &control);
    wait_file(&dir.join("control-waits"), Duration::from_secs(30));
    sched
        .access(|s| s.db()?.interrupt(std::slice::from_ref(&control)))
        .unwrap();
    thread::sleep(BOUND);
    let still = registered(&control);
    println!(
        "child: control: {BOUND:?} after the run was recorded {} without its stop flag, its worker is registered: {still}",
        receipt(&control)["phase"]
    );
    assert!(still, "the worker ended without its stop flag");
    write_file(&dir.join("control-checked"), "");
    wait_file(&dir.join("control-confirmed"), Duration::from_secs(30));
    // End it as Exit now would, let the table go, and confirm the run's output as the
    // person does, so the next occurrence may run.
    sched
        .access(|s| {
            s.workers[&control].store(true, Ordering::Release);
            Ok(())
        })
        .unwrap();
    let took = ended(&control);
    println!("child: control: its stop flag ended the worker after {took:?}");
    write_file(&dir.join("control-ended"), "");
    wait_file(&dir.join("control-observed"), Duration::from_secs(30));
    lock.0.send(()).unwrap();
    lock.1.join().unwrap();
    let verified = call(
        "schedule_verify",
        json!({"workspaceId":ws.id,"jobId":job,"runId":control}),
    )
    .unwrap();
    assert_eq!(verified["runs"][0]["phase"], "uncertain");

    // The quit: every window closes, and Tauri asks to exit.
    let (run, _lock) = start(&mut probe, false);
    write_file(&dir.join("run"), &run);
    wait_file(&dir.join("run-waits"), Duration::from_secs(30));
    let labels: Vec<String> = app.webview_windows().into_keys().collect();
    for label in labels {
        workbench_windows::destroyed(handle, &label);
        app.get_webview_window(&label).unwrap().destroy().unwrap();
    }
    assert!(workbench_windows::exit_held(handle));
    let [[title, body, stop, _]] = workbench_windows::exit_questions(handle)
        .try_into()
        .unwrap();
    println!("child: with no window open the exit asks natively: {title}: {body}");
    assert_eq!(stop, "Stop and quit");
    assert!(body.contains("1 scheduled job is active."), "{body}");
    let before = Instant::now();
    workbench_windows::answer_exit_question(handle, true);
    assert_eq!(workbench_windows::exit_requests(handle), 1);
    let took = before.elapsed() + ended(&run);
    let recorded = receipt(&run);
    println!(
        "child: Stop and quit ended the worker after {took:?}; the run is {}: {}",
        recorded["phase"], recorded["reason"]
    );
    assert_eq!(recorded["phase"], "uncertain");
    // What Tauri does on `RunEvent::Exit`, then the process ends.
    workbench_windows::exiting(handle);
    write_file(&dir.join("exited"), "");
    wait_file(&dir.join("end"), Duration::from_secs(60));
    std::process::exit(0);
}

/// Wait until no pg_dump session of the backup is left on the server, for up to 10 seconds.
fn wait_for_no_dumps(watch: &mut Session) -> Vec<Vec<String>> {
    let before = Instant::now();
    loop {
        let found = dumps(watch);
        if found.is_empty() || before.elapsed() > Duration::from_secs(10) {
            return found;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Quitting with no window open asks natively about a real scheduled backup. Stop and quit
/// stops its worker and its pg_dump, and records the run as uncertain. The next start shows
/// it so. A control run recorded the same way, without its stop flag, is still running
/// after the bound.
#[test]
#[ignore = "Run schedules/exit_acceptance.py against the disposable PostgreSQL fixture."]
fn quitting_with_no_window_stops_a_real_scheduled_backup() {
    if let Some(dir) = env::var_os(CHILD) {
        return child(Path::new(&dir), &env::var(CASE).unwrap());
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut watch = holder();
    let log = dir.join("child.log");
    let mut process = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            QUIT,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, dir)
        .env(CASE, QUIT)
        .stdout(fs::File::create(&log).unwrap())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let result = catch_unwind(AssertUnwindSafe(|| {
        let control = wait_file(&dir.join("control"), Duration::from_secs(180));
        let first = dumps(&mut watch);
        println!("control run {control}: pg_dump on the server: {first:?}");
        assert_eq!(first.len(), 1);
        write_file(&dir.join("control-waits"), "");
        wait_file(&dir.join("control-checked"), Duration::from_secs(60));
        let still = dumps(&mut watch);
        println!("control run: after the bound, pg_dump on the server: {still:?}");
        assert_eq!(still.len(), 1);
        assert_eq!(
            still[0][0], first[0][0],
            "the control's pg_dump session ended"
        );
        write_file(&dir.join("control-confirmed"), "");
        wait_file(&dir.join("control-ended"), Duration::from_secs(60));
        let after = wait_for_no_dumps(&mut watch);
        println!("control run: after its stop flag, pg_dump on the server: {after:?}");
        write_file(&dir.join("control-observed"), "");
        let run = wait_file(&dir.join("run"), Duration::from_secs(120));
        let first = dumps(&mut watch);
        println!("run {run}: pg_dump on the server: {first:?}");
        assert_eq!(first.len(), 1);
        write_file(&dir.join("run-waits"), "");
        wait_file(&dir.join("exited"), Duration::from_secs(60));
        let left = wait_for_no_dumps(&mut watch);
        println!("run {run}: after Stop and quit, pg_dump on the server: {left:?}");
        write_file(&dir.join("end"), "");
        let status = process.wait().unwrap();
        assert!(status.success(), "{status}");
        // The next start opens the same store.
        let next = Schedules::new(dir.join("state"));
        for id in [&control, &run] {
            let (_, receipt, _) = next.access(|s| s.db()?.run(id)).unwrap();
            println!(
                "the next start shows run {id} as {}: {:?}",
                receipt.phase, receipt.reason
            );
            assert_eq!(receipt.phase, "uncertain");
        }
        let (_, receipt, _) = next.access(|s| s.db()?.run(&run)).unwrap();
        assert_eq!(
            receipt.reason.as_deref(),
            Some(
                "The desktop closed before the original worker confirmed its outcome. Check the local output."
            )
        );
        assert!(
            after.is_empty() && left.is_empty(),
            "a stopped pg_dump is still on the server"
        );
    }));
    if result.is_err() {
        let _ = process.kill();
        let _ = process.wait();
    }
    print!("{}", fs::read_to_string(&log).unwrap_or_default());
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}

/// Reproduces a stopped backup worker that never ends. pg_dump ends while the dump step's
/// own session gets no answers, and the person then stops the run. The dump step's error
/// path sends `ROLLBACK` on that session with no time limit, so the worker stays
/// registered and its stop flag has no effect. The stop path that wins the race in
/// `dump_inner` settles the session instead; this one does not. Fails today.
#[test]
#[ignore = "Run schedules/exit_acceptance.py silent-session against the disposable PostgreSQL fixture."]
fn a_stopped_backup_ends_after_its_own_session_went_silent() {
    if let Some(dir) = env::var_os(CHILD) {
        return child(Path::new(&dir), &env::var(CASE).unwrap());
    }
    let temp = tempfile::tempdir().unwrap();
    let output = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            SILENT_SESSION,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, temp.path())
        .env(CASE, SILENT_SESSION)
        .output()
        .unwrap();
    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{}", output.status);
}
