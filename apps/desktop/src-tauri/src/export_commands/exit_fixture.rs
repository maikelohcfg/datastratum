//! Closing a window or quitting while a PostgreSQL table export waits on the server.
//! The export reads a view whose second row waits for an advisory lock this test
//! holds, so it stays in flight, holding its snapshot, until something stops it.
use super::*;
use crate::workspaces::{MAIN_WINDOW, Workspaces};
use datastratum_application::connection::{ConnectionMode, connect_from_environment};
use datastratum_core::{Row, WorkbenchContext};
use datastratum_postgres::{Event, PageLimits, Session};
use std::{
    env, fs,
    future::ready,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::PathBuf,
    process::Command,
};
use tauri::{
    App, Manager, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use tokio::time::{sleep, timeout};

const LOCK_CLASS: i32 = 164173631;
const CHILD: &str = "DATASTRATUM_EXPORT_EXIT_CHILD";

async fn sql(session: &mut Session, query: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    session
        .operation()
        .unwrap()
        .run(query, &[], PageLimits::default(), |event| {
            if let Event::Page(page) = event {
                rows.extend(page.rows);
            }
            ready(Ok(()))
        })
        .await
        .unwrap();
    rows
}

fn int(rows: &[Row]) -> Option<i64> {
    match rows {
        [row] => match row.as_slice() {
            [Value::Int64(n)] => n.parse().ok(),
            _ => None,
        },
        _ => None,
    }
}

/// The export's backend, while it waits for the test's lock.
fn waiting(owner: i32) -> String {
    format!(
        "SELECT pid::int8 FROM pg_catalog.pg_locks WHERE locktype='advisory'
         AND database=(SELECT oid FROM pg_catalog.pg_database WHERE datname=current_database())
         AND classid={LOCK_CLASS} AND objid={owner} AND objsubid=2 AND NOT granted"
    )
}

fn connected(pid: i64) -> String {
    format!("SELECT count(*)::int8 FROM pg_catalog.pg_stat_activity WHERE pid={pid}")
}

/// A desktop with one workbench window and the export store in `directory`.
fn desktop(directory: &Path) -> App<MockRuntime> {
    let app = mock_builder()
        .manage(Workspaces::single_with_mongo(
            Workbench::new(Some((ConnectionMode::LoopbackFixture, directory.into()))),
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .manage(Exports::open(directory))
        .manage(crate::workbench_windows::WorkbenchWindows::default())
        .manage(crate::profiles::Profiles::new(directory.join("profiles")))
        .manage(crate::schedules::Schedules::new(
            directory.join("schedules"),
        ))
        .build(crate::desktop_context())
        .unwrap();
    WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    app
}

/// Start a CSV export of `schema.items` from a Data tab, as the page does.
async fn start(app: &App<MockRuntime>, schema: &str, destination: &Path) -> String {
    let host = app.state::<Workspaces>().sole();
    let exports = app.state::<Exports>();
    let WorkbenchContext::Connected { target } = host.context(false).await.unwrap() else {
        panic!("expected a connected fixture catalog");
    };
    let catalog = id(&target.session_id).unwrap();
    let opened = host
        .open_table(catalog, Uuid::new_v4(), schema, "items")
        .await
        .unwrap();
    let tab = id(&opened.tab_id).unwrap();
    let token = Uuid::new_v4();
    // Exactly the grant that the native save dialog would have captured.
    exports.grants.lock().unwrap().insert(
        token,
        Grant {
            catalog,
            tab,
            format: ExportFormat::Csv,
            chosen: Destination::capture(destination, ExportFormat::Csv).unwrap(),
            created: Instant::now(),
        },
    );
    let job = Uuid::new_v4().to_string();
    export_start(
        crate::workspaces::Scoped::sole(app.handle()),
        exports.clone(),
        target.session_id.clone(),
        opened.tab_id,
        job.clone(),
        token.to_string(),
        ExportFormat::Csv,
        TableQuery::default(),
        false,
    )
    .await
    .unwrap();
    job
}

/// The export's backend once it waits for the lock.
async fn reached(observer: &mut Session, owner: i32) -> i64 {
    timeout(Duration::from_secs(20), async {
        loop {
            if let Some(pid) = int(&sql(observer, &waiting(owner)).await) {
                break pid;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the export must reach the fixture's lock in PostgreSQL")
}

fn partials(directory: &Path) -> Vec<String> {
    fs::read_dir(directory)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".partial"))
        .collect()
}

/// The development fixture: a schema with a view whose second row waits for
/// `pg_advisory_xact_lock_shared(LOCK_CLASS, owner)`, where owner is the observer's pid.
fn with_fixture(test: impl FnOnce(&mut Session, &str, i32)) {
    let (mut observer, _) =
        block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
    let identity = block_on(sql(
        &mut observer,
        "SELECT current_database()::text, target, pg_backend_pid()::int8 FROM ds_fixture_control.identity",
    ));
    let [
        Value::Text(database),
        Value::Text(target),
        Value::Int64(pid),
    ] = &identity[0][..]
    else {
        panic!("expected the development fixture identity and backend PID");
    };
    assert_eq!(
        (database.as_str(), target.as_str()),
        ("datastratum_fixture", "development")
    );
    let owner: i32 = pid.parse().unwrap();
    let schema = format!("ds_export_exit_{}", Uuid::new_v4().simple());
    block_on(async {
        sql(&mut observer, &format!("CREATE SCHEMA {schema}")).await;
        sql(
            &mut observer,
            &format!(
                "CREATE VIEW {schema}.items AS SELECT id,
                 CASE WHEN id=2 THEN (SELECT 2 FROM pg_advisory_xact_lock_shared({LOCK_CLASS}, {owner}))
                      ELSE id END AS value FROM (VALUES (1),(2),(3)) rows(id)"
            ),
        )
        .await;
        sql(
            &mut observer,
            &format!("SELECT 1 FROM pg_advisory_lock({LOCK_CLASS}, {owner})"),
        )
        .await;
    });
    let result = catch_unwind(AssertUnwindSafe(|| test(&mut observer, &schema, owner)));
    block_on(async {
        sql(&mut observer, "SELECT 1 FROM pg_advisory_unlock_all()").await;
        sql(&mut observer, &format!("DROP SCHEMA {schema} CASCADE")).await;
    });
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}

/// Quit with the export waiting on the server: the child process asks the quit
/// question, runs the exit, and ends as the app does. This process then looks at
/// the server, the destination folder, and the job as the next start sees it.
#[test]
#[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
fn quitting_stops_a_running_table_export() {
    if let Some(directory) = env::var_os(CHILD) {
        quit_in_child(PathBuf::from(directory));
        return;
    }
    with_fixture(|observer, schema, owner| {
        let directory = tempfile::tempdir().unwrap();
        let child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "export_commands::exit_fixture::quitting_stops_a_running_table_export",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, directory.path())
            .env("DS_EXPORT_EXIT_SCHEMA", schema)
            .env("DS_EXPORT_EXIT_OWNER", owner.to_string())
            .output()
            .unwrap();
        let ended = Instant::now();
        let out = String::from_utf8_lossy(&child.stdout);
        print!("{out}");
        eprint!("{}", String::from_utf8_lossy(&child.stderr));
        let pid: i64 = out
            .lines()
            .find_map(|line| line.split_once("export backend ").map(|(_, pid)| pid))
            .expect("the child reached the lock")
            .trim()
            .parse()
            .unwrap();
        // What the server and the folder show after the app has ended.
        let gone = block_on(async {
            loop {
                if int(&sql(observer, &connected(pid)).await) == Some(0) {
                    break Some(ended.elapsed());
                }
                if ended.elapsed() > Duration::from_secs(5) {
                    break None;
                }
                sleep(Duration::from_millis(25)).await;
            }
        });
        let left = partials(directory.path());
        // The next start reads the journal.
        let store = Store::open(directory.path()).unwrap();
        let jobs = store.list().unwrap();
        let [job] = jobs.as_slice() else {
            panic!("one export job, not {}", jobs.len())
        };
        println!(
            "after the app ended: export backend {pid} {}; .partial files {left:?}; next start: {:?} {:?}",
            gone.map_or("still connected after 5 s".to_owned(), |t| format!(
                "gone after {t:?}"
            )),
            job.phase,
            job.message,
        );
        assert!(child.status.success(), "the child failed");
        assert!(out.contains("exit_held: true"), "quitting asked nothing");
        assert!(gone.is_some(), "the export's backend outlived the app");
        assert_eq!(left, Vec::<String>::new());
        assert_eq!(job.phase, ExportPhase::Cancelled, "{:?}", job.message);
    });
}

fn quit_in_child(directory: PathBuf) {
    let schema = env::var("DS_EXPORT_EXIT_SCHEMA").unwrap();
    let owner: i32 = env::var("DS_EXPORT_EXIT_OWNER").unwrap().parse().unwrap();
    let app = desktop(&directory);
    let destination = directory.join("export.csv");
    let (mut probe, _) =
        block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
    let job = block_on(start(&app, &schema, &destination));
    let pid = block_on(reached(&mut probe, owner));
    drop(probe);
    println!("export backend {pid}");
    let held = crate::workbench_windows::exit_held(app.handle());
    crate::workbench_windows::changes::confirm_shown(app.handle());
    println!("exit_held: {held}");
    let exiting = Instant::now();
    crate::workbench_windows::exiting(app.handle());
    let exited = exiting.elapsed();
    let phase = app
        .state::<Exports>()
        .store()
        .unwrap()
        .get(id(&job).unwrap())
        .unwrap()
        .map(|job| job.phase);
    println!("exiting returned after {exited:?}; job phase then {phase:?}");
    // The app ends here: tao ends the process without running destructors.
    std::process::exit(0);
}

/// Closing only the window asks first, and the export runs on and publishes.
#[test]
#[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
fn closing_the_window_asks_and_the_table_export_publishes() {
    with_fixture(|observer, schema, owner| {
        let directory = tempfile::tempdir().unwrap();
        let app = desktop(directory.path());
        let destination = directory.path().join("export.csv");
        let job = block_on(start(&app, schema, &destination));
        let pid = block_on(reached(observer, owner));
        // Another workbench window stays open, so this close does not end DataStratum.
        app.state::<Workspaces>()
            .register_window("other-workbench")
            .unwrap();
        WebviewWindowBuilder::new(&app, "other-workbench", Default::default())
            .build()
            .unwrap();
        let held = crate::workbench_windows::changes::hold(app.handle(), Some(MAIN_WINDOW));
        let question = crate::workbench_windows::changes::shown(app.handle());
        crate::workbench_windows::changes::confirm_shown(app.handle());
        println!(
            "closing the window with export backend {pid} waiting: held {held}, question {question:?}"
        );
        let [review] = question.as_slice() else {
            panic!("one question: {question:?}")
        };
        assert_eq!(review["last"], false);
        crate::workbench_windows::destroyed(app.handle(), MAIN_WINDOW);
        // The export still waits after the window is gone; then the lock is released.
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(
            block_on(async { int(&sql(observer, &waiting(owner)).await) }),
            Some(pid)
        );
        block_on(sql(
            observer,
            &format!("SELECT 1 FROM pg_advisory_unlock({LOCK_CLASS}, {owner})"),
        ));
        let exports = app.state::<Exports>();
        let published = block_on(async {
            timeout(Duration::from_secs(20), async {
                loop {
                    let record = export_job(exports.clone(), job.clone())
                        .await
                        .unwrap()
                        .unwrap();
                    // Publishing is not an end: wait until the file is saved or the job ends.
                    if !matches!(
                        record.phase,
                        ExportPhase::Queued | ExportPhase::Streaming | ExportPhase::Publishing
                    ) {
                        break record;
                    }
                    sleep(Duration::from_millis(25)).await;
                }
            })
            .await
        })
        .expect("the export finished");
        println!(
            "after the window closed: export {:?}, {} rows",
            published.phase, published.rows
        );
        assert!(held, "closing the window asked nothing");
        assert_eq!(
            published.phase,
            ExportPhase::Published,
            "{:?}",
            published.message
        );
        assert_eq!(fs::read_to_string(&destination).unwrap().lines().count(), 4);
    });
}

/// Closing the only workbench window ends DataStratum: Tauri then requests the exit, and
/// the exit stops the export. The window's question must say so.
#[test]
#[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
fn closing_the_last_window_is_asked_as_a_quit() {
    with_fixture(|observer, schema, owner| {
        let directory = tempfile::tempdir().unwrap();
        let app = desktop(directory.path());
        let destination = directory.path().join("export.csv");
        let job = block_on(start(&app, schema, &destination));
        let pid = block_on(reached(observer, owner));
        // Open in New Window has registered a window that is still connecting (F3).
        app.state::<Workspaces>()
            .register_window("workbench-connecting")
            .unwrap();
        let held = crate::workbench_windows::changes::hold(app.handle(), Some(MAIN_WINDOW));
        let question = crate::workbench_windows::changes::shown(app.handle());
        crate::workbench_windows::changes::confirm_shown(app.handle());
        println!(
            "closing the only window with export backend {pid} waiting: held {held}, question {question:?}"
        );
        // The person answers Stop and quit, and the window closes; with no workbench window
        // left, Tauri requests the exit. An exit no answer named is held (exit_tests.rs).
        crate::workbench_windows::changes::approve_shown(app.handle());
        crate::workbench_windows::destroyed(app.handle(), MAIN_WINDOW);
        let exit_held = crate::workbench_windows::exit_held(app.handle());
        crate::workbench_windows::exiting(app.handle());
        let phase = app
            .state::<Exports>()
            .store()
            .unwrap()
            .get(id(&job).unwrap())
            .unwrap()
            .map(|job| job.phase);
        println!("then the exit request: held {exit_held}; after the exit the export is {phase:?}");
        assert!(held, "closing the window asked nothing");
        let [review] = question.as_slice() else {
            panic!("one question: {question:?}")
        };
        assert_eq!(
            review["last"], true,
            "the question says the window closes and the export keeps running: {review}"
        );
        assert_eq!(review["exports"], 1);
        assert!(!exit_held, "the approved close was asked again as a quit");
        assert_eq!(phase, Some(ExportPhase::Cancelled));
        assert!(!destination.exists());
    });
}

/// Window A's close was asked and approved while window B was open, so the question said
/// the export keeps running. B closes before A's close is carried out: A is then the last
/// window, and its close must be asked again as a quit.
#[test]
#[ignore = "requires the DataStratum development PostgreSQL fixture owner"]
fn a_window_that_becomes_the_last_is_asked_again() {
    use crate::workbench_windows::changes;
    with_fixture(|observer, schema, owner| {
        let directory = tempfile::tempdir().unwrap();
        let app = desktop(directory.path());
        let destination = directory.path().join("export.csv");
        let job = block_on(start(&app, schema, &destination));
        let pid = block_on(reached(observer, owner));
        app.state::<Workspaces>()
            .register_window("other-workbench")
            .unwrap();
        WebviewWindowBuilder::new(&app, "other-workbench", Default::default())
            .build()
            .unwrap();
        let first = changes::hold(app.handle(), Some(MAIN_WINDOW));
        let asked = changes::shown(app.handle());
        changes::confirm_shown(app.handle());
        changes::approve_shown(app.handle());
        // B closes before the operating system carries out A's approved close.
        crate::workbench_windows::destroyed(app.handle(), "other-workbench");
        let again = changes::hold(app.handle(), Some(MAIN_WINDOW));
        let reasked = changes::shown(app.handle());
        changes::confirm_shown(app.handle());
        println!(
            "export backend {pid}: A's close held {first} with {asked:?}; after B closed, A's approved close held {again} with {reasked:?}"
        );
        assert!(first);
        assert_eq!(asked[0]["last"], false);
        assert!(
            again,
            "the close approved as \"keeps running\" went through as a quit"
        );
        let [review] = reasked.as_slice() else {
            panic!("one question: {reasked:?}")
        };
        assert_eq!(review["last"], true);
        assert_ne!(review["ticket"], asked[0]["ticket"]);
        changes::approve_shown(app.handle());
        assert!(!changes::hold(app.handle(), Some(MAIN_WINDOW)));
        crate::workbench_windows::destroyed(app.handle(), MAIN_WINDOW);
        assert!(!crate::workbench_windows::exit_held(app.handle()));
        crate::workbench_windows::exiting(app.handle());
        let phase = app
            .state::<Exports>()
            .store()
            .unwrap()
            .get(id(&job).unwrap())
            .unwrap()
            .map(|job| job.phase);
        println!("after the quit the export is {phase:?}");
        assert_eq!(phase, Some(ExportPhase::Cancelled));
    });
}
