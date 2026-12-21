//! Stopping an import while PostgreSQL stops answering it. The desktop runs in a child
//! process whose connections pass through a proxy in this test. The test silences the proxy
//! once the import waits on a lock this test holds. The child then quits as a person does, or
//! presses Cancel. Before the COPY, the import ends by itself within seconds and records that
//! its rollback was not confirmed. After its COMMIT was sent, the exit returns at
//! `EXIT_WAIT`. Then the child process ends, and this test opens the same import journal as
//! the next start does. That records what `limits.md` says, and the table is counted on the
//! server.
use super::exit_fixture::{Desktop, count, run, sql};
use super::*;
use crate::workbench_windows::{changes, destroyed, exit_held};
use crate::workspaces::MAIN_WINDOW;
use datastratum_application::connection::{ConnectionMode, connect_from_environment};
use std::{
    env, fs,
    net::ToSocketAddrs,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
};
use tauri::{Manager, async_runtime::block_on};

const CHILD: &str = "DS_IMPORT_BOUND_CHILD";
/// What the child does once the proxy is silent: `quit`, or `cancel` the import.
const ACTION: &str = "DS_IMPORT_BOUND_ACTION";
/// The record of an import whose session ended before its rollback was confirmed.
const UNCONFIRMED: &str =
    "The PostgreSQL session ended without a rollback acknowledgment. No COMMIT was sent.";

fn wait_file(path: &Path, limit: Duration) -> String {
    let before = Instant::now();
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && text.ends_with('\n')
        {
            return text;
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

/// The child: the desktop, an import, and a quit through the windows' questions once the
/// test has silenced the proxy. It reports how long `exiting` took and the job's phase in
/// the journal, then waits for the word to end the process.
fn child(dir: &Path) {
    let schema = env::var("DS_IMPORT_BOUND_SCHEMA").unwrap();
    let host = Desktop::open(&dir.join("state"), &schema);
    let app = host.app.handle();
    let job = host.start(&dir.join("input.csv"));
    let scope = {
        let imports = app.state::<Imports>();
        let running = imports.running.lock().unwrap();
        running[&job].1.clone()
    };
    write_file(&dir.join("job"), &format!("{job}\t{scope}"));
    wait_file(&dir.join("silenced"), Duration::from_secs(60));
    if env::var(ACTION).as_deref() == Ok("cancel") {
        // The person presses Cancel in the import view.
        let before = Instant::now();
        let answer = host
            .call(
                "import_cancel",
                serde_json::json!({"jobId": job.to_string()}),
            )
            .unwrap();
        println!("child: Cancel answered {answer}");
        let phase = host.wait_for(
            job,
            &[
                "cancelled",
                "rolled_back",
                "rejected",
                "committed",
                "commit_unknown",
            ],
        );
        let took = before.elapsed();
        println!("child: the import ended {phase} {took:?} after Cancel");
        write_file(
            &dir.join("exited"),
            &format!("{}\t{phase}", took.as_millis()),
        );
        wait_file(&dir.join("end"), Duration::from_secs(120));
        std::process::exit(0);
    }
    // The person closes the main window, then the last one, and answers Stop and quit: the
    // flow of `closing_the_window_of_a_running_import_then_the_last_window_asks_before_the_exit`.
    assert!(changes::hold(app, Some(MAIN_WINDOW)));
    changes::confirm_shown(app);
    changes::approve_shown(app);
    destroyed(app, MAIN_WINDOW);
    assert!(changes::hold(app, Some("other")));
    changes::confirm_shown(app);
    let review = changes::shown(app).pop().unwrap();
    assert_eq!(
        (review["last"].clone(), review["imports"].clone()),
        (true.into(), 1.into())
    );
    changes::approve_shown(app);
    destroyed(app, "other");
    assert!(!exit_held(app));
    let before = Instant::now();
    crate::workbench_windows::exiting(app);
    let took = before.elapsed();
    let phase = host.phase(job);
    println!("child: exiting returned after {took:?}; the journal holds the import as {phase}");
    write_file(
        &dir.join("exited"),
        &format!("{}\t{phase}", took.as_millis()),
    );
    wait_file(&dir.join("end"), Duration::from_secs(120));
    // What Tauri does after `RunEvent::Exit`: the process ends.
    std::process::exit(0);
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Case {
    /// The import waits for its table's insert lock, before COPY: the exit cancels it.
    BeforeCommit,
    /// The same wait, and the person presses Cancel instead of quitting.
    CancelBeforeCommit,
    /// The import's COMMIT was sent, and its deferred foreign key waits for the parent
    /// row: the exit cannot cancel it and waits for the COMMIT's answer.
    CommitSent,
}

fn parent(name: &str, test: &str, case: Case) {
    run(name, |s, schema, input| {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        fs::copy(input, dir.join("input.csv")).unwrap();
        sql(s, &format!("INSERT INTO {schema}.gate VALUES (true)"));
        let (mut watch, _) =
            block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
        let holder = count(s, "SELECT pg_backend_pid()::int8");
        sql(s, "BEGIN");
        match case {
            Case::BeforeCommit | Case::CancelBeforeCommit => {
                sql(s, &format!("LOCK TABLE {schema}.items IN SHARE MODE"))
            }
            Case::CommitSent => sql(s, &format!("SELECT id FROM {schema}.parent FOR UPDATE")),
        };
        let upstream = (
            env::var("PGHOST").unwrap(),
            env::var("PGPORT").unwrap().parse::<u16>().unwrap(),
        )
            .to_socket_addrs()
            .unwrap()
            .next()
            .unwrap();
        let proxy = crate::silent_proxy::SilentProxy::start(upstream);
        let log = dir.join("child.log");
        let mut process = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                test,
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, dir)
            .env("DS_IMPORT_BOUND_SCHEMA", schema)
            .env(
                ACTION,
                if case == Case::CancelBeforeCommit {
                    "cancel"
                } else {
                    "quit"
                },
            )
            .env("PGHOST", "127.0.0.1")
            .env("PGPORT", proxy.port.to_string())
            .stdout(fs::File::create(&log).unwrap())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let ended = AssertUnwindSafe(|| {
            let job = wait_file(&dir.join("job"), Duration::from_secs(60));
            let (job, scope) = job.trim_end().split_once('\t').unwrap();
            let (job, scope) = (Uuid::parse_str(job).unwrap(), scope.to_owned());
            // The import's session waits on this test's lock.
            let waiting = format!(
                "SELECT count(*)::int8 FROM pg_stat_activity WHERE {holder} = ANY(pg_blocking_pids(pid))"
            );
            let before = Instant::now();
            while count(&mut watch, &waiting) == 0 {
                assert!(
                    before.elapsed() < Duration::from_secs(30),
                    "the import never waited"
                );
                thread::sleep(Duration::from_millis(10));
            }
            let backend = count(
                &mut watch,
                &format!(
                    "SELECT pid::int8 FROM pg_stat_activity WHERE {holder} = ANY(pg_blocking_pids(pid))"
                ),
            );
            proxy.silence();
            let statement = sql(
                &mut watch,
                &format!("SELECT query FROM pg_stat_activity WHERE pid = {backend}"),
            );
            println!(
                "{name}: the import waits on the test's lock in {statement:?}; the proxy is silent"
            );
            if case == Case::CommitSent {
                // Let the COMMIT finish on the server, unheard by the desktop.
                sql(s, "COMMIT");
                let before = Instant::now();
                while count(
                    &mut watch,
                    &format!("SELECT count(*)::int8 FROM {schema}.items"),
                ) != 3
                {
                    assert!(
                        before.elapsed() < Duration::from_secs(10),
                        "the COMMIT did not finish"
                    );
                    thread::sleep(Duration::from_millis(20));
                }
                println!("{name}: PostgreSQL committed the 3 rows; the desktop heard nothing");
            }
            write_file(&dir.join("silenced"), "");
            let exited = wait_file(&dir.join("exited"), Duration::from_secs(60));
            let (took, left) = exited.trim_end().split_once('\t').unwrap();
            let took = Duration::from_millis(took.parse().unwrap());
            println!("{name}: the stop returned after {took:?}, leaving the import {left}");
            match case {
                // Before the COPY, each step watches Cancel: the worker sends a cancel
                // request, waits up to a second each for it and for the statement's answer,
                // then up to 3 seconds for ROLLBACK, and records the outcome itself.
                Case::BeforeCommit | Case::CancelBeforeCommit => {
                    assert!(took < Duration::from_secs(7), "{took:?}");
                    assert_eq!(left, "rejected");
                }
                Case::CommitSent => {
                    assert!(
                        took >= EXIT_WAIT && took < EXIT_WAIT + Duration::from_secs(2),
                        "{took:?}"
                    );
                    assert_eq!(left, "committing");
                }
            }
            // The next start opens the same journal. While the old process lives, its worker
            // still holds the job's lease, and recovery leaves the job alone.
            let next = Imports::open(&dir.join("state"));
            let ledger = next.ledger().unwrap().clone();
            let read = |ledger: &store::Ledger| {
                let (scope, ledger) = (scope.clone(), ledger.clone());
                block_on(ledger.call(move |s| s.record(&scope, job)))
                    .unwrap()
                    .job
            };
            let alive = read(&ledger);
            println!(
                "{name}: read while the old process lives: {:?}",
                alive.phase
            );
            assert_eq!(serde_json::to_value(alive.phase).unwrap(), left);
            write_file(&dir.join("end"), "");
            let status = process.wait().unwrap();
            assert!(status.success(), "{status}");
            let recovered = read(&ledger);
            let message = recovered.problem.as_ref().map(|p| p.message.clone());
            let phase = serde_json::to_value(recovered.phase).unwrap();
            println!("{name}: after the process ended, recovery records {phase}: {message:?}");
            if case != Case::CommitSent {
                sql(s, "ROLLBACK");
            }
            // The old session's backend ends once it sees its connection closed.
            let gone = format!("SELECT count(*)::int8 FROM pg_stat_activity WHERE pid = {backend}");
            let before = Instant::now();
            while count(&mut watch, &gone) != 0 {
                assert!(
                    before.elapsed() < Duration::from_secs(10),
                    "the import's backend stayed"
                );
                thread::sleep(Duration::from_millis(50));
            }
            let rows = count(
                &mut watch,
                &format!("SELECT count(*)::int8 FROM {schema}.items"),
            );
            println!("{name}: the table holds {rows} rows");
            match case {
                Case::BeforeCommit | Case::CancelBeforeCommit => {
                    assert_eq!(phase, "rejected");
                    assert_eq!(message.as_deref(), Some(UNCONFIRMED));
                    assert_eq!(rows, 0);
                }
                Case::CommitSent => {
                    assert_eq!(phase, "commit_unknown");
                    assert_eq!(
                        message.as_deref(),
                        Some(
                            "The desktop stopped after commit was authorized. Verify the reviewed rows in a fresh session."
                        )
                    );
                    assert_eq!(rows, 3);
                }
            }
        });
        let result = catch_unwind(ended);
        if result.is_err() {
            let _ = process.kill();
            let _ = process.wait();
        }
        print!("{}", fs::read_to_string(&log).unwrap_or_default());
        if let Err(panic) = result {
            resume_unwind(panic);
        }
    });
}

fn child_dir() -> Option<PathBuf> {
    env::var_os(CHILD).map(PathBuf::from)
}

/// Before its COPY: PostgreSQL stops answering while the import waits for its insert lock.
/// The exit's cancel reaches the worker, which ends within seconds, well inside the exit's
/// bound, and records that its rollback was not confirmed and no COMMIT was sent. The table
/// is unchanged.
#[test]
#[ignore = "requires the repository's loopback development PostgreSQL fixture owner"]
fn quitting_ends_an_import_whose_session_went_silent_before_its_copy() {
    if let Some(dir) = child_dir() {
        return child(&dir);
    }
    parent(
        "quit before the copy",
        "import_commands::tests::exit_bound::quitting_ends_an_import_whose_session_went_silent_before_its_copy",
        Case::BeforeCommit,
    );
}

/// The same import, stopped by Cancel in the import view instead of a quit: it ends within
/// seconds with the same record.
#[test]
#[ignore = "requires the repository's loopback development PostgreSQL fixture owner"]
fn cancel_ends_an_import_whose_session_went_silent_before_its_copy() {
    if let Some(dir) = child_dir() {
        return child(&dir);
    }
    parent(
        "cancel before the copy",
        "import_commands::tests::exit_bound::cancel_ends_an_import_whose_session_went_silent_before_its_copy",
        Case::CancelBeforeCommit,
    );
}

/// After its COMMIT was sent: PostgreSQL commits, but its answer never arrives. The exit
/// returns at the bound, and the next start records the outcome as unknown, to be
/// verified. The rows are in the table.
#[test]
#[ignore = "requires the repository's loopback development PostgreSQL fixture owner"]
fn quitting_leaves_an_import_whose_commit_was_not_answered_to_recovery() {
    if let Some(dir) = child_dir() {
        return child(&dir);
    }
    parent(
        "bound after commit",
        "import_commands::tests::exit_bound::quitting_leaves_an_import_whose_commit_was_not_answered_to_recovery",
        Case::CommitSent,
    );
}
