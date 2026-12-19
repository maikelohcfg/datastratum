use super::*;
use crate::editor_commands::test_invoke;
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
    Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};

fn sql(s: &mut Session, q: &str) -> Vec<Row> {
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

struct Desktop {
    app: tauri::App<MockRuntime>,
    window: WebviewWindow<MockRuntime>,
    ids: Owner,
}
impl Desktop {
    fn open(private: &Path, schema: &str) -> Self {
        let app = mock_builder()
            .manage(crate::workspaces::Workspaces::single_with_mongo(
                Workbench::new(Some((ConnectionMode::LoopbackFixture, private.into()))),
                crate::mongo_browser::MongoBrowser::new(None),
            ))
            .manage(Imports::open(private))
            .invoke_handler(tauri::generate_handler![
                import_release,
                import_status,
                import_review,
                import_start,
                import_list,
                import_cancel,
                import_verify,
                import_stop
            ])
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let wb = app.state::<crate::workspaces::Workspaces>().sole();
        let WorkbenchContext::Connected { target } = block_on(wb.context(false)).unwrap() else {
            panic!()
        };
        let catalog = id(&target.session_id).unwrap();
        let tab = block_on(wb.open_table(catalog, Uuid::new_v4(), schema, "items")).unwrap();
        let ids = (catalog, id(&tab.tab_id).unwrap());
        Self { app, window, ids }
    }
    /// Open the table in a new Data tab, as a reloaded page does.
    fn reopen(&mut self, schema: &str) {
        let wb = self.app.state::<crate::workspaces::Workspaces>().sole();
        let tab = block_on(wb.open_table(self.ids.0, Uuid::new_v4(), schema, "items")).unwrap();
        self.ids.1 = id(&tab.tab_id).unwrap();
    }
    fn pick(&self, path: &Path) -> ImportSelection {
        let wb = self.app.state::<crate::workspaces::Workspaces>().sole();
        let service = self.app.state::<Imports>();
        block_on(service.select(&wb, self.ids, ExportFormat::Csv, path.into())).unwrap()
    }
    fn call(&self, command: &str, mut args: Value) -> std::result::Result<Value, Value> {
        args["sessionId"] = json!(self.ids.0.to_string());
        args["tabId"] = json!(self.ids.1.to_string());
        test_invoke(&self.window, command, args)
    }
    fn review(&self, f: &ImportSelection) -> Value {
        self.call(
            "import_review",
            json!({"token":f.token,"mapping":f.mapping}),
        )
        .unwrap()
    }
    fn start(&self, review: &Value, id: Uuid) -> std::result::Result<Value, Value> {
        self.call(
            "import_start",
            json!({"jobId":id.to_string(),"reviewId":review["reviewId"]}),
        )
    }
    fn receipt(&self, id: Uuid) -> Value {
        let before = Instant::now();
        loop {
            let job = self
                .call("import_status", json!({"jobId":id.to_string()}))
                .unwrap();
            if !matches!(
                job["phase"].as_str().unwrap(),
                "queued" | "inserting" | "committing" | "cancelling"
            ) {
                return job;
            }
            assert!(
                before.elapsed() < Duration::from_secs(20),
                "the native job was still active"
            );
            thread::sleep(Duration::from_millis(15));
        }
    }
}
#[test]
#[ignore = "requires the repository's loopback development PostgreSQL fixture owner"]
fn import_commands_append_rollback_cancel_and_recover_using_real_sessions() {
    let (mut s, _) = block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
    assert_eq!(
        sql(
            &mut s,
            "SELECT current_database()::text,target FROM ds_fixture_control.identity"
        ),
        vec![vec![
            Cell::Text("datastratum_fixture".into()),
            Cell::Text("development".into())
        ]]
    );
    let schema = format!("ds_import_ipc_{}", Uuid::new_v4().simple());
    sql(&mut s, &format!("CREATE SCHEMA {schema}"));
    let result = catch_unwind(AssertUnwindSafe(|| exercise(&mut s, &schema)));
    if s.transaction_status() != TransactionStatus::Idle {
        sql(&mut s, "ROLLBACK");
    }
    sql(&mut s, &format!("DROP SCHEMA {schema} CASCADE"));
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}
/// The text a stored row must have: `(id, amount, note)`.
type Stored = (i64, Option<&'static str>, Option<String>);

/// A CSV file whose `note` values contain every character COPY escapes, and
/// the rows it must store.
fn escapes() -> (Vec<u8>, Vec<Stored>) {
    // The largest field a file may hold, with escaped characters throughout.
    let long = "a\\b\tc\r\nd".repeat(64 * 1024 / 8);
    assert_eq!(long.len(), 64 * 1024);
    let quoted_long = format!("\"{long}\"");
    let cases: Vec<(i64, &str, Option<String>)> = vec![
        (1, "\"back\\slash\"", Some("back\\slash".into())),
        (2, "\"tab\there\"", Some("tab\there".into())),
        (3, "\"line\nfeed\"", Some("line\nfeed".into())),
        (4, "\"carriage\rreturn\"", Some("carriage\rreturn".into())),
        (5, "\"crlf\r\ninside\"", Some("crlf\r\ninside".into())),
        (6, "\\.", Some("\\.".into())),
        (7, "\\N", Some("\\N".into())),
        (8, "\\\\N", Some("\\\\N".into())),
        (9, "\"\"", Some(String::new())),
        (10, "\"Grüße, 東京, 😀\"", Some("Grüße, 東京, 😀".into())),
        (11, "\"\\x41\\t\\\\\"", Some("\\x41\\t\\\\".into())),
        (12, &quoted_long, Some(long.clone())),
    ];
    let mut csv = String::from("id,amount,note\n");
    let mut expected = Vec::new();
    for (id, field, text) in &cases {
        // Row 9 puts an unquoted empty field (NULL) next to a quoted one ("").
        csv.push_str(&format!("{id},,{field}\n"));
        expected.push((*id, None, text.clone()));
    }
    // An unquoted empty field alone is SQL NULL.
    csv.push_str("13,1.5,\n");
    expected.push((13, Some("1.500000000000000000"), None));
    (csv.into_bytes(), expected)
}

#[test]
#[ignore = "requires the repository's loopback development PostgreSQL fixture owner"]
fn import_stores_the_reviewed_text_of_values_copy_escapes() {
    let (mut s, _) = block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
    let schema = format!("ds_import_escape_{}", Uuid::new_v4().simple());
    sql(&mut s, &format!("CREATE SCHEMA {schema}"));
    let result = catch_unwind(AssertUnwindSafe(|| {
        sql(
            &mut s,
            &format!(
                "CREATE TABLE {schema}.items(id bigint PRIMARY KEY,amount numeric(38,18),note text)"
            ),
        );
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("escapes.csv");
        let (data, expected) = escapes();
        fs::write(&path, data).unwrap();
        let host = Desktop::open(&tmp.path().join("state"), &schema);
        let file = host.pick(&path);
        let review = host.review(&file);
        assert_eq!(review["rows"], expected.len(), "{review}");
        let id = Uuid::new_v4();
        host.start(&review, id).unwrap();
        assert_eq!(host.receipt(id)["phase"], "committed");
        let stored = sql(
            &mut s,
            &format!(
                "SELECT id::text AS key,amount::text,note::text FROM {schema}.items ORDER BY id"
            ),
        );
        let wanted = expected
            .iter()
            .map(|(id, amount, note)| {
                vec![
                    Cell::Text(id.to_string()),
                    amount.map_or(Cell::Null, |a| Cell::Text(a.into())),
                    note.clone().map_or(Cell::Null, Cell::Text),
                ]
            })
            .collect::<Vec<_>>();
        assert_eq!(stored, wanted);
    }));
    sql(&mut s, &format!("DROP SCHEMA {schema} CASCADE"));
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}

fn exercise(s: &mut Session, schema: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let private = tmp.path().join("state");
    let path = tmp.path().join("input.csv");
    let data=b"id,amount,note\n9007199254741101,1234.123456789012345678,secret-local-needle\n9007199254741102,0.000000000000000001,\"\"\n";
    sql(
        s,
        &format!(
            "CREATE TABLE {schema}.items(id bigint PRIMARY KEY,amount numeric(38,18),note text)"
        ),
    );
    fs::write(&path, data).unwrap();
    let mut host = Desktop::open(&private, schema);
    let file = host.pick(&path);
    assert_eq!(file.mapping, vec![Some(1), Some(2), Some(3)]);
    let review = host.review(&file);
    assert_eq!(review["rows"], 2);
    assert_eq!(review["preview"][0][0]["value"], "9007199254741101");
    let invalid = host
        .call(
            "import_review",
            json!({"token":file.token,"mapping":[1,1,3]}),
        )
        .unwrap();
    assert!(invalid["problem"].is_object() && invalid["reviewId"].is_null());
    assert!(host.start(&review, Uuid::new_v4()).unwrap_err()["message"].is_string());
    // The review reads every row and reports the first rejected one with the total.
    let rejected = tmp.path().join("rejected.csv");
    fs::write(
        &rejected,
        b"id,amount,note\n1,1,a\n2,not-a-number,b\n3,3,c\nx,4,d\n",
    )
    .unwrap();
    let bad = host.pick(&rejected);
    assert_eq!(bad.rows, 4);
    let refused = host.review(&bad);
    assert!(refused["reviewId"].is_null());
    assert_eq!(refused["problem"]["row"], 2);
    assert!(
        refused["problem"]["message"]
            .as_str()
            .unwrap()
            .ends_with("2 rows in the file cannot be appended."),
        "{}",
        refused["problem"]
    );
    host.call("import_release", json!({"token":bad.token}))
        .unwrap();
    // A new selection replaces the tab's earlier one.
    let file = host.pick(&path);
    let review = host.review(&file);
    let first = Uuid::new_v4();
    host.start(&review, first).unwrap();
    assert_eq!(host.receipt(first)["phase"], "committed");
    host.call("import_release", json!({"token":file.token}))
        .unwrap();
    assert_eq!(host.start(&review, first).unwrap()["phase"], "committed");
    assert_eq!(
        sql(s, &format!("SELECT count(*) FROM {schema}.items")),
        vec![vec![Cell::Int64("2".into())]]
    );
    let rows = sql(
        s,
        &format!("SELECT id::text,amount::text,note FROM {schema}.items ORDER BY id"),
    );
    assert_eq!(rows[0][1], Cell::Text("1234.123456789012345678".into()));
    assert_eq!(rows[1][2], Cell::Text(String::new()));

    let restore = tmp.path().join("rollback.csv");
    fs::write(
        &restore,
        b"id,amount,note\n9007199254741103,3,\n9007199254741102,2,collision\n",
    )
    .unwrap();
    let f = host.pick(&restore);
    let r = host.review(&f);
    let duplicate = Uuid::new_v4();
    host.start(&r, duplicate).unwrap();
    let rolled = host.receipt(duplicate);
    assert_eq!(rolled["phase"], "rolled_back");
    assert_eq!(rolled["problem"]["sqlstate"], "23505");
    assert_eq!(rolled["problem"]["row"], 2);
    assert_eq!(
        sql(s, &format!("SELECT count(*) FROM {schema}.items")),
        vec![vec![Cell::Int64("2".into())]]
    );
    // Hold the unique index entry inside our observer transaction. The worker can insert
    // its first row but cannot acknowledge its second row without the cancellation signal.
    sql(s, "BEGIN");
    sql(
        s,
        &format!("INSERT INTO {schema}.items(id) VALUES(9007199254741104)"),
    );
    fs::write(
        &restore,
        b"id,amount,note\n9007199254741103,3,\n9007199254741104,4,\n",
    )
    .unwrap();
    let f = host.pick(&restore);
    let r = host.review(&f);
    let cancel = Uuid::new_v4();
    host.start(&r, cancel).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let waiting = sql(
            s,
            "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE pid<>pg_backend_pid() AND NOT granted AND locktype='transactionid' AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
        );
        if waiting == vec![vec![Cell::Bool(true)]] {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the owned row lock was never reached"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        host.call("import_cancel", json!({"jobId":cancel.to_string()}))
            .unwrap()["phase"],
        "cancelling"
    );
    let cancelled = host.receipt(cancel);
    assert_eq!(cancelled["phase"], "cancelled", "{}", cancelled["problem"]);
    sql(s, "ROLLBACK");
    assert_eq!(
        sql(s, &format!("SELECT count(*) FROM {schema}.items")),
        vec![vec![Cell::Int64("2".into())]]
    );
    fs::write(&restore, b"id,note\n24,reviewed\n").unwrap();
    let f = host.pick(&restore);
    let r = host.review(&f);
    fs::write(&restore, b"id,note\n24,replaced\n").unwrap();
    let changed = Uuid::new_v4();
    host.start(&r, changed).unwrap();
    assert_eq!(host.receipt(changed)["phase"], "rejected");

    let service = host.app.state::<Imports>();
    let wb = host.app.state::<crate::workspaces::Workspaces>().sole();
    let target = block_on(capture(&wb, host.ids)).unwrap();
    let scope = scope(&target).unwrap();
    let ledger = service.ledger().unwrap();
    let mut restored = ledger.record(&scope, first).unwrap();
    let original = restored.original.take().unwrap();
    let interrupted = Uuid::new_v4();
    restored.job.id = interrupted.to_string();
    restored.job.phase = ImportPhase::Queued;
    restored.job.sent = 0;
    restored.review = Uuid::new_v4().to_string();
    let generation = ledger.before_review(&scope).unwrap();
    let Admission::New(lease, _) = ledger.admit(restored, generation).unwrap() else {
        panic!()
    };
    assert!(ledger.preparing(interrupted, original).unwrap());
    assert!(ledger.checkpoint(interrupted, 2, true).unwrap());
    drop(lease); // Process loss after COMMIT checkpoint, no in-memory source for this job.
    let job = json!({"jobId":interrupted.to_string()});
    assert!(
        host.call("import_status", job.clone()).unwrap()["requiresSource"]
            .as_bool()
            .unwrap()
    );
    let pending = host.call("import_verify", job.clone()).unwrap();
    assert_eq!(pending["phase"], "verification_pending");
    let impostor = tmp.path().join("copied.csv");
    fs::write(&impostor, data).unwrap();
    let wrong = host.pick(&impostor);
    assert!(
        host.call(
            "import_verify",
            json!({"jobId":interrupted.to_string(),"token":wrong.token})
        )
        .is_err()
    );
    let same = host.pick(&path);
    assert!(
        host.call(
            "import_review",
            json!({"token":same.token,"mapping":same.mapping})
        )
        .is_err()
    );
    sql(
        s,
        &format!(
            "UPDATE {schema}.items SET note='changed independently' WHERE id=9007199254741102"
        ),
    );
    let verified = host
        .call(
            "import_verify",
            json!({"jobId":interrupted.to_string(),"token":same.token}),
        )
        .unwrap();
    assert_eq!(verified["phase"], "verified_mixed");
    assert_eq!(verified["matched"], 1);
    assert_eq!(verified["different"], 1);
    assert_eq!(verified["observations"].as_array().unwrap().len(), 2);
    assert_eq!(
        host.call("import_status", job.clone()).unwrap()["observations"],
        json!([])
    );
    sql(
        s,
        &format!("UPDATE {schema}.items SET note='' WHERE id=9007199254741102"),
    );
    // A verification waiting for a lock ends when the person stops it, and its
    // statement is cancelled on the server rather than left waiting.
    let waiters = format!(
        "SELECT count(*) FROM pg_locks WHERE NOT granted AND relation='{schema}.items'::regclass"
    );
    sql(s, "BEGIN");
    sql(
        s,
        &format!("LOCK TABLE {schema}.items IN ACCESS EXCLUSIVE MODE"),
    );
    let imports = host.app.state::<Imports>().inner().clone();
    let ids = host.ids;
    let watched = waiters.clone();
    let watcher = thread::spawn(move || {
        let (mut w, _) =
            block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while sql(&mut w, &watched) != vec![vec![Cell::Int64("1".into())]] {
            assert!(
                Instant::now() < deadline,
                "the verification never waited for the lock"
            );
            thread::sleep(Duration::from_millis(20));
        }
        let at = Instant::now();
        imports.stop_reads(ids, Reading::Verification).unwrap();
        (w, at)
    });
    let stopped = host.call("import_verify", job.clone()).unwrap();
    let returned = Instant::now();
    let (mut w, at) = watcher.join().unwrap();
    assert_eq!(stopped["phase"], "verification_pending");
    assert!(
        stopped["problem"]["message"]
            .as_str()
            .unwrap()
            .contains("verification was stopped"),
        "{}",
        stopped["problem"]
    );
    assert!(
        returned - at < Duration::from_secs(2),
        "{:?}",
        returned - at
    );
    // The cancel was signalled before the command returned; the backend ends
    // its wait at once, while this session still holds the lock.
    let deadline = Instant::now() + Duration::from_secs(1);
    while sql(&mut w, &waiters) != vec![vec![Cell::Int64("0".into())]] {
        assert!(
            Instant::now() < deadline,
            "the stopped verification still waits on the server"
        );
        thread::sleep(Duration::from_millis(20));
    }
    // A replaced page has lost the tab id that Stop verification names. The
    // page-load handler stops the window's import reads as Stop would, before it
    // closes the Data tabs that own them.
    let app = host.app.handle().clone();
    let watched = waiters.clone();
    let watcher = thread::spawn(move || {
        let (mut w, _) =
            block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while sql(&mut w, &watched) != vec![vec![Cell::Int64("1".into())]] {
            assert!(
                Instant::now() < deadline,
                "the verification never waited for the lock"
            );
            thread::sleep(Duration::from_millis(20));
        }
        let at = Instant::now();
        crate::workbench_windows::page_loaded(&app, "main");
        (w, at)
    });
    let stopped = host.call("import_verify", job.clone());
    let returned = Instant::now();
    let (mut w, at) = watcher.join().unwrap();
    // The verification answers that it stopped, or fails once its tab is closing.
    let message = match &stopped {
        Ok(job) => job["problem"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        Err(error) => error.to_string(),
    };
    assert!(
        message.contains("verification was stopped") || message.contains("Data tab is closed"),
        "{stopped:?}"
    );
    assert!(
        returned - at < Duration::from_secs(2),
        "{:?}",
        returned - at
    );
    let deadline = Instant::now() + Duration::from_secs(1);
    while sql(&mut w, &waiters) != vec![vec![Cell::Int64("0".into())]] {
        assert!(
            Instant::now() < deadline,
            "the replaced page's verification still waits on the server"
        );
        thread::sleep(Duration::from_millis(20));
    }
    println!(
        "page_loaded: verification ended {:?} after the reload with {message}",
        returned - at
    );
    assert!(
        host.call("import_status", job.clone()).is_err(),
        "the old tab is closed"
    );
    sql(s, "ROLLBACK");
    // The new page opens the table again and reaches the job by its table.
    host.reopen(schema);
    assert_eq!(
        host.call("import_status", job.clone()).unwrap()["phase"],
        "verification_pending"
    );
    let matched = host.call("import_verify", job).unwrap();
    assert_eq!(matched["phase"], "verified_match");
    assert_eq!(matched["matched"], 2);
    let bytes = fs::read(private.join("imports.sqlite")).unwrap();
    assert!(!bytes.windows(19).any(|w| w == b"secret-local-needle"));
    assert!(!bytes.windows(16).any(|w| w == b"9007199254741101"));
    let list = host.call("import_list", json!({})).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 5);
    // Through IPC, Stop names its kind and reaches only a tab of this window's
    // workspace.
    for kind in ["file", "verification"] {
        host.call("import_stop", json!({ "kind": kind })).unwrap();
    }
    assert!(
        host.call("import_stop", json!({ "kind": "append" }))
            .is_err()
    );
    let elsewhere = test_invoke(
        &host.window,
        "import_stop",
        json!({
            "sessionId": host.ids.0.to_string(),
            "tabId": uuid::Uuid::new_v4().to_string(),
            "kind": "file",
        }),
    );
    assert!(elsewhere.is_err(), "{elsewhere:?}");
}

/// Import a large CSV from scripts/fixtures/big/import_file.py through the
/// desktop commands. DS_BIG_IMPORT_FILE names the file; DS_BIG_IMPORT_CANCEL
/// set to seconds cancels the job that long after it starts. The table holds
/// one row of its own before the import, which must be all it holds after a
/// failure or cancel. The report goes to standard output.
#[test]
#[ignore = "requires a large file from scripts/fixtures/big/import_file.py"]
fn measure_large_file_import() {
    let Ok(file) = std::env::var("DS_BIG_IMPORT_FILE") else {
        return;
    };
    let cancel_after = std::env::var("DS_BIG_IMPORT_CANCEL")
        .ok()
        .map(|s| Duration::from_secs(s.parse().unwrap()));
    let (mut s, _) = block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
    let schema = format!("ds_import_big_{}", Uuid::new_v4().simple());
    sql(&mut s, &format!("CREATE SCHEMA {schema}"));
    let result = catch_unwind(AssertUnwindSafe(|| {
        sql(
            &mut s,
            &format!(
                "CREATE TABLE {schema}.items(id bigint PRIMARY KEY, amount numeric(20,2), note text)"
            ),
        );
        sql(
            &mut s,
            &format!("INSERT INTO {schema}.items VALUES (0, 0, 'present before the import')"),
        );
        let tmp = tempfile::tempdir().unwrap();
        let host = Desktop::open(&tmp.path().join("state"), &schema);
        let started = Instant::now();
        let picked = host.pick(Path::new(&file));
        let scanned = started.elapsed();
        let review = host.review(&picked);
        let reviewed = started.elapsed() - scanned;
        assert!(review["problem"].is_null(), "{}", review["problem"]);
        let id = Uuid::new_v4();
        let load = Instant::now();
        host.start(&review, id).unwrap();
        let mut cancelled = false;
        let job = loop {
            let job = host
                .call("import_status", json!({"jobId":id.to_string()}))
                .unwrap();
            if !matches!(
                job["phase"].as_str().unwrap(),
                "queued" | "inserting" | "committing" | "cancelling"
            ) {
                break job;
            }
            if !cancelled && cancel_after.is_some_and(|after| load.elapsed() >= after) {
                cancelled = true;
                let at = host
                    .call("import_cancel", json!({"jobId":id.to_string()}))
                    .unwrap();
                println!(
                    "cancel requested after {:?} at {} rows sent",
                    load.elapsed(),
                    at["sent"]
                );
            }
            thread::sleep(Duration::from_millis(100));
        };
        let loaded = load.elapsed();
        let count = sql(
            &mut s,
            &format!(
                "SELECT count(*), count(*) FILTER (WHERE id = 0 AND note = 'present before the import') FROM {schema}.items"
            ),
        );
        println!(
            "rows={} select={scanned:?} review={reviewed:?} load={loaded:?} phase={} sent={} problem={} table_rows={:?}",
            review["rows"], job["phase"], job["sent"], job["problem"], count[0]
        );
    }));
    sql(&mut s, &format!("DROP SCHEMA {schema} CASCADE"));
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}
