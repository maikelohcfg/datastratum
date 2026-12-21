//! Closing windows and quitting while a PostgreSQL import appends. A CHECK function on the
//! target waits while a gate table is empty, so the append stays in flight, before its
//! COMMIT, until the test opens the gate or something stops it.
use super::*;
use crate::editor_commands::test_invoke;
use crate::workbench_windows::{changes, destroyed, exit_held};
use crate::workspaces::{MAIN_WINDOW, Workspaces};
use datastratum_application::connection::{ConnectionMode, connect_from_environment};
use datastratum_core::{Row, Value as Cell, WorkbenchContext};
use datastratum_postgres::{Event, PageLimits, Session, TransactionStatus};
use serde_json::{Value, json};
use std::{
    fs,
    future::ready,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    thread,
};
use tauri::{
    App, Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};

pub(super) fn sql(s: &mut Session, q: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    block_on(
        s.operation()
            .unwrap()
            .run(q, &[], PageLimits::default(), |e| {
                if let Event::Page(p) = e {
                    rows.extend(p.rows);
                }
                ready(Ok(()))
            }),
    )
    .unwrap();
    rows
}

pub(super) fn count(s: &mut Session, q: &str) -> i64 {
    match sql(s, q).as_slice() {
        [row] => match row.as_slice() {
            [Cell::Int64(n)] => n.parse().unwrap(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

/// The table and its gates. Import targets may have no triggers, so the gates are a
/// CHECK constraint whose function waits while `gate` is empty, before COMMIT, and a
/// deferred foreign key to `parent`, checked at COMMIT, which waits while the test holds
/// the parent row. The import's lock timeout ends that wait after 3 seconds.
fn prepare(s: &mut Session, schema: &str) {
    for statement in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.gate(open boolean)"),
        format!("CREATE TABLE {schema}.parent(id int PRIMARY KEY)"),
        format!("INSERT INTO {schema}.parent VALUES (1)"),
        format!(
            "CREATE FUNCTION {schema}.wait(bigint) RETURNS boolean LANGUAGE plpgsql AS $$
             BEGIN
               WHILE NOT EXISTS (SELECT 1 FROM {schema}.gate) LOOP PERFORM pg_sleep(0.05); END LOOP;
               RETURN true;
             END $$"
        ),
        format!(
            "CREATE TABLE {schema}.items(id bigint PRIMARY KEY, note text,
             parent int NOT NULL DEFAULT 1 REFERENCES {schema}.parent DEFERRABLE INITIALLY DEFERRED,
             CHECK ({schema}.wait(id)))"
        ),
    ] {
        sql(s, &statement);
    }
}

pub(super) struct Desktop {
    pub(super) app: App<MockRuntime>,
    window: WebviewWindow<MockRuntime>,
    ids: Owner,
}
impl Desktop {
    /// The main window, with a Data tab on `schema.items`, and a second, empty window.
    pub(super) fn open(private: &Path, schema: &str) -> Self {
        let app = mock_builder()
            .manage(Workspaces::single_with_mongo(
                Workbench::new(Some((ConnectionMode::LoopbackFixture, private.into()))),
                crate::mongo_browser::MongoBrowser::new(None),
            ))
            .manage(Imports::open(private))
            .manage(crate::backup_commands::Backups::open(private))
            .manage(crate::export_commands::Exports::open(private))
            .manage(crate::workbench_windows::WorkbenchWindows::default())
            .manage(crate::profiles::Profiles::new(private.join("profiles")))
            .manage(crate::schedules::Schedules::new(private.join("schedules")))
            .invoke_handler(tauri::generate_handler![
                import_review,
                import_start,
                import_status,
                import_cancel
            ])
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
            .build()
            .unwrap();
        app.state::<Workspaces>().register_window("other").unwrap();
        WebviewWindowBuilder::new(&app, "other", Default::default())
            .build()
            .unwrap();
        let wb = app.state::<Workspaces>().entries_for(MAIN_WINDOW).remove(0);
        let WorkbenchContext::Connected { target } = block_on(wb.context(false)).unwrap() else {
            panic!()
        };
        let catalog = id(&target.session_id).unwrap();
        let tab = block_on(wb.open_table(catalog, Uuid::new_v4(), schema, "items")).unwrap();
        let ids = (catalog, id(&tab.tab_id).unwrap());
        Self { app, window, ids }
    }
    pub(super) fn call(&self, command: &str, mut args: Value) -> std::result::Result<Value, Value> {
        args["sessionId"] = json!(self.ids.0.to_string());
        args["tabId"] = json!(self.ids.1.to_string());
        test_invoke(&self.window, command, args)
    }
    /// Review `path` and start its append in the main window's Data tab.
    pub(super) fn start(&self, path: &Path) -> Uuid {
        let wb = self
            .app
            .state::<Workspaces>()
            .entries_for(MAIN_WINDOW)
            .remove(0);
        let file = block_on(self.app.state::<Imports>().select(
            &wb,
            self.ids,
            ExportFormat::Csv,
            path.into(),
        ))
        .unwrap();
        let review = self
            .call(
                "import_review",
                json!({"token":file.token,"mapping":file.mapping}),
            )
            .unwrap();
        let job = Uuid::new_v4();
        self.call(
            "import_start",
            json!({"jobId":job.to_string(),"reviewId":review["reviewId"]}),
        )
        .unwrap();
        job
    }
    /// The job's phase in the import journal, read without a window.
    pub(super) fn phase(&self, job: Uuid) -> String {
        let imports = self.app.state::<Imports>();
        let ledger = imports.ledger().unwrap().clone();
        let phase = block_on(ledger.call(move |s| s.phase(job))).unwrap();
        serde_json::to_value(phase)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }
    pub(super) fn wait_for(&self, job: Uuid, phases: &[&str]) -> String {
        let before = Instant::now();
        loop {
            let phase = self.phase(job);
            if phases.contains(&phase.as_str()) {
                return phase;
            }
            assert!(
                before.elapsed() < Duration::from_secs(30),
                "the import stayed {phase}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

pub(super) fn run(name: &str, test: impl FnOnce(&mut Session, &str, &Path)) {
    let (mut s, _) = block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
    let schema = format!("ds_import_exit_{}", Uuid::new_v4().simple());
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("input.csv");
    fs::write(&path, b"id,note\n1,a\n2,b\n3,c\n").unwrap();
    prepare(&mut s, &schema);
    println!("{name}: schema {schema}");
    let result = catch_unwind(AssertUnwindSafe(|| test(&mut s, &schema, &path)));
    if s.transaction_status() != TransactionStatus::Idle {
        sql(&mut s, "ROLLBACK");
    }
    // Let anything still waiting go before the schema is dropped.
    sql(&mut s, &format!("INSERT INTO {schema}.gate VALUES (true)"));
    thread::sleep(Duration::from_millis(500));
    sql(&mut s, &format!("DROP SCHEMA {schema} CASCADE"));
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}

/// Reviewer A's case: an import starts in the main window; a second window is open; the
/// main window is closed (Discard and close), then the second. Closing the second is the
/// last window's close, asked as a quit; the exit that follows must not end the import
/// unless that question named it.
#[test]
#[ignore = "requires the repository's loopback development PostgreSQL fixture owner"]
fn closing_the_window_of_a_running_import_then_the_last_window_asks_before_the_exit() {
    run("window flow", |s, schema, path| {
        let tmp = tempfile::tempdir().unwrap();
        let host = Desktop::open(&tmp.path().join("state"), schema);
        let app = host.app.handle();
        let job = host.start(path);
        host.wait_for(job, &["inserting"]);
        // The import view marks its window as having unfinished work.
        changes::report_unfinished(app, MAIN_WINDOW, true);
        assert!(changes::hold(app, Some(MAIN_WINDOW)));
        changes::confirm_shown(app);
        let review = changes::shown(app).pop().unwrap();
        assert_eq!(review["last"], false, "{review}");
        changes::approve_shown(app);
        assert!(!changes::hold(app, Some(MAIN_WINDOW)));
        destroyed(app, MAIN_WINDOW);
        // The second window is the last one.
        let asked = changes::hold(app, Some("other"));
        println!("closing the last window while the import appends: asked {asked}");
        if !asked {
            destroyed(app, "other");
        }
        let held = asked || exit_held(app);
        println!(
            "the exit after both windows closed: held {held}; the import is {}",
            host.phase(job)
        );
        assert!(held, "the exit would end the import without a question");
        // The last window asks as a quit, about the import.
        changes::confirm_shown(app);
        let review = changes::shown(app).pop().unwrap();
        assert_eq!(
            (
                review["last"].clone(),
                review["imports"].clone(),
                review["edits"].clone()
            ),
            (true.into(), 1.into(), false.into()),
            "{review}"
        );
        // Stop and quit names it: the close, then the exit, pass.
        changes::approve_shown(app);
        assert!(!changes::hold(app, Some("other")));
        destroyed(app, "other");
        assert!(!exit_held(app), "the answer named the import");
        let before = Instant::now();
        crate::workbench_windows::exiting(app);
        let phase = host.phase(job);
        println!(
            "the exit cancelled the import before its COMMIT: {phase} after {:?}",
            before.elapsed()
        );
        assert_eq!(phase, "cancelled");
        assert_eq!(
            count(s, &format!("SELECT count(*)::int8 FROM {schema}.items")),
            0
        );
    });
}

/// Start an import whose COMMIT waits for the parent row the test holds, and wait until
/// its COMMIT was authorized.
fn committing(s: &mut Session, schema: &str, path: &Path, private: &Path) -> (Desktop, Uuid) {
    sql(s, &format!("INSERT INTO {schema}.gate VALUES (true)"));
    sql(s, "BEGIN");
    sql(s, &format!("SELECT id FROM {schema}.parent FOR UPDATE"));
    let host = Desktop::open(private, schema);
    let job = host.start(path);
    host.wait_for(job, &["committing"]);
    // Give the COMMIT time to reach the server and wait on the row.
    thread::sleep(Duration::from_millis(300));
    assert_eq!(host.phase(job), "committing");
    (host, job)
}

/// Quitting while an import's COMMIT waits: the exit does not cancel it, and waits up to
/// `EXIT_WAIT` for it, so a COMMIT that finishes meanwhile is recorded as committed, not
/// left to be found unknown at the next start.
#[test]
#[ignore = "requires the repository's loopback development PostgreSQL fixture owner"]
fn quitting_waits_for_an_import_whose_commit_was_sent() {
    run("commit in flight", |s, schema, path| {
        let tmp = tempfile::tempdir().unwrap();
        let (host, job) = committing(s, schema, path, &tmp.path().join("state"));
        // Without the wait, the exit leaves it at its COMMIT: the next start would record
        // its outcome as unknown.
        let imports = host.app.state::<Imports>();
        block_on(async {
            let _ = tokio::time::timeout(Duration::ZERO, imports.stop_for_exit()).await;
        });
        println!("with no wait the import is left {}", host.phase(job));
        assert_eq!(host.phase(job), "committing");
        // The exit waits; the parent row is let go after a second.
        let app = host.app.handle().clone();
        let before = Instant::now();
        let exit = thread::spawn(move || crate::workbench_windows::exiting(&app));
        thread::sleep(Duration::from_secs(1));
        sql(s, "COMMIT");
        exit.join().unwrap();
        let (phase, took) = (host.phase(job), before.elapsed());
        println!("the exit waited for the COMMIT: {phase} after {took:?}");
        assert_eq!(phase, "committed");
        assert!(
            took >= Duration::from_secs(1) && took < EXIT_WAIT,
            "{took:?}"
        );
        assert_eq!(
            count(s, &format!("SELECT count(*)::int8 FROM {schema}.items")),
            3
        );
    });
}

/// The COMMIT's wait for the parent row reaches the import's lock timeout during the exit's
/// wait: PostgreSQL rolls the import back, and that is what is recorded.
#[test]
#[ignore = "requires the repository's loopback development PostgreSQL fixture owner"]
fn quitting_records_an_import_commit_that_postgresql_refused() {
    run("commit refused", |s, schema, path| {
        let tmp = tempfile::tempdir().unwrap();
        let (host, job) = committing(s, schema, path, &tmp.path().join("state"));
        let before = Instant::now();
        crate::workbench_windows::exiting(host.app.handle());
        let (phase, took) = (host.phase(job), before.elapsed());
        println!("the exit waited for the refused COMMIT: {phase} after {took:?}");
        sql(s, "COMMIT");
        assert_eq!(phase, "rolled_back");
        assert!(took < EXIT_WAIT, "{took:?}");
        assert_eq!(
            count(s, &format!("SELECT count(*)::int8 FROM {schema}.items")),
            0
        );
    });
}
