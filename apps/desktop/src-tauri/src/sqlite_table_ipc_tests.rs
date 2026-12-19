use crate::{
    editor_commands::test_invoke as invoke,
    sqlite_file_ipc_tests::{Desktop, request},
};
use datastratum_core::SqliteFileIntent;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::PathBuf;
use tauri::{Manager, WebviewWindowBuilder};
use uuid::Uuid;

struct Fixture {
    desktop: Desktop,
    _dir: tempfile::TempDir,
    path: PathBuf,
    session: Value,
}
impl Fixture {
    fn new(access: &str) -> Self {
        Self::with_rows(access, 58)
    }
    fn with_rows(access: &str, count: u32) -> Self {
        let desktop = Desktop::new();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("table-data.sqlite3");
        Connection::open(&path).unwrap().execute_batch(&format!(
            "CREATE TABLE events(id INTEGER PRIMARY KEY, n, payload, notes);
             WITH RECURSIVE c(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM c WHERE x<{count})
             INSERT INTO events SELECT x,CASE x WHEN 1 THEN 9007199254740993 ELSE x END,X'00FF',NULL FROM c;
             CREATE VIEW observed AS SELECT * FROM events;"
        )).unwrap();
        let selection = desktop.capture(&path, SqliteFileIntent::Open);
        let session = invoke(
            &desktop.main,
            "sqlite_file_admit",
            request(&selection, access),
        )
        .unwrap()["receipt"]["sessionId"]
            .clone();
        Self {
            desktop,
            _dir: dir,
            path,
            session,
        }
    }
    fn opening(&self, name: &str) -> Value {
        let page = invoke(
            &self.desktop.main,
            "sqlite_catalog_objects",
            json!({"sessionId":self.session,"direction":"first"}),
        )
        .unwrap();
        let object = page["objects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["name"] == name)
            .unwrap();
        json!({"sessionId":self.session,"pageId":page["pageId"],"objectId":object["objectId"],"requestId":Uuid::new_v4().to_string()})
    }
    /// Opens a tab and reads its first page, as the window does: the open reads no
    /// rows, and the window reads them with a read token.
    fn open(&self, name: &str) -> Value {
        let opened = invoke(&self.desktop.main, "sqlite_table_open", self.opening(name)).unwrap();
        assert_eq!(opened["needsRead"], true);
        assert_eq!(opened["rows"], json!([]));
        self.read(&opened)
    }
    /// Reads the rows of a tab that holds none, with a read token, as the window does.
    fn read(&self, snap: &Value) -> Value {
        assert_eq!(snap["needsRead"], true);
        let read = self
            .call(
                snap,
                "page",
                json!({"direction":"refresh","readToken":Uuid::new_v4().to_string()}),
            )
            .unwrap();
        assert_eq!(read["needsRead"], false);
        read
    }
    fn args(&self, snap: &Value, mut args: Value) -> Value {
        args["sessionId"] = self.session.clone();
        args["dataId"] = snap["dataId"].clone();
        args["version"] = snap["version"].clone();
        args
    }
    fn call(&self, snap: &Value, cmd: &str, args: Value) -> Result<Value, Value> {
        invoke(
            &self.desktop.main,
            &format!("sqlite_table_{cmd}"),
            self.args(snap, args),
        )
    }
    fn stage(&self, snap: &Value) -> Value {
        self.call(
            snap,
            "stage",
            json!({"rowId":snap["rows"][0]["rowId"],"column":1,"integer":"9007199254740994"}),
        )
        .unwrap()
    }
    fn review(&self, snap: &Value) -> Value {
        self.call(snap, "review", json!({})).unwrap()
    }
    fn apply(&self, snap: &Value) -> Value {
        self.call(snap, "apply", json!({"reviewId":snap["draft"]["reviewId"]}))
            .unwrap()
    }
    fn lose_acknowledgement(&self, reviewed: &Value) -> Value {
        tauri::async_runtime::block_on(
            self.desktop
                .app
                .state::<crate::workspaces::Workspaces>()
                .sole()
                .lose_table_commit_reply(
                    self.session.as_str().unwrap(),
                    reviewed["dataId"].as_str().unwrap(),
                ),
        );
        self.apply(reviewed)
    }
    fn readonly_value(&self) -> i64 {
        Connection::open_with_flags(&self.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row("SELECT n FROM main.events WHERE id=1", [], |r| r.get(0))
            .unwrap()
    }
}
#[test]
fn open_row_and_page_grants_are_bound_to_the_file_session() {
    let f = Fixture::with_rows("read_write", 158);
    let args = f.opening("events");
    let other = WebviewWindowBuilder::new(&f.desktop.app, "other", Default::default())
        .build()
        .unwrap();
    assert!(invoke(&other, "sqlite_table_open", args.clone()).is_err());
    let mut named = args.clone();
    named["objectId"] = json!("events");
    assert!(invoke(&f.desktop.main, "sqlite_table_open", named).is_err());
    let opened = invoke(&f.desktop.main, "sqlite_table_open", args.clone()).unwrap();
    assert_eq!(
        invoke(&f.desktop.main, "sqlite_table_open", args.clone()).unwrap(),
        opened
    );
    let first = f.read(&opened);
    assert_eq!(first["query"]["limit"], 100);
    assert_eq!(first["rows"].as_array().unwrap().len(), 100);
    assert_eq!(
        first["rows"][0]["values"][1],
        json!({"kind":"int64","value":"9007199254740993"})
    );
    assert_eq!(
        first["rows"][0]["values"][2],
        json!({"kind":"bytes","value":[0,255]})
    );
    assert_eq!(first["rows"][0]["values"][3], json!({"kind":"null"}));
    assert_eq!(first["keyColumns"], json!([0]));
    let another = f.open("events");
    assert!(
        f.call(
            &another,
            "stage",
            json!({"rowId":first["rows"][0]["rowId"],"column":1,"integer":"13"})
        )
        .is_err()
    );
    assert!(
        f.call(
            &first,
            "stage",
            json!({"rowId":first["rows"][0]["rowId"],"column":0,"integer":"13"})
        )
        .is_err()
    );
    assert!(
        f.call(
            &first,
            "stage",
            json!({"rowId":first["rows"][0]["rowId"],"column":1,"integer":"9223372036854775808"})
        )
        .is_err()
    );
    let staged = f.stage(&first);
    assert!(f.call(&first, "review", json!({})).is_err());
    let count = f
        .call(
            &staged,
            "page",
            json!({"direction":{"count":Uuid::new_v4().to_string()}}),
        )
        .unwrap();
    assert_eq!(count["version"], staged["version"]);
    assert_eq!(count["draft"], staged["draft"]);
    assert_eq!(count["rows"], staged["rows"]);
    assert!(count["rowCount"].as_str().unwrap().parse::<u64>().unwrap() > 100);
    let jump = f
        .call(&count, "page", json!({"direction":{"seek":100}}))
        .unwrap();
    assert_eq!(jump["rowStart"], 100);
    assert_eq!(jump["page"], 2);
    assert_eq!(jump["rows"][0]["values"][0]["value"], "101");
    let staged = f.call(&jump, "page", json!({"direction":"first"})).unwrap();
    assert_eq!(staged["rowStart"], 0);
    let next = f
        .call(&staged, "page", json!({"direction":"next"}))
        .unwrap();
    assert_eq!(next["draft"], staged["draft"]);
    assert_eq!(next["rows"][0]["values"][0]["value"], "101");
    let back = f
        .call(&next, "page", json!({"direction":"previous"}))
        .unwrap();
    assert_ne!(back["rows"][0]["rowId"], first["rows"][0]["rowId"]);
    assert_eq!(back["rows"][0]["values"], first["rows"][0]["values"]);
    let resized = f
        .call(
            &back,
            "grid",
            json!({"command":{"kind":"query","query":{"limit":50,"filters":[],"order":[]}}}),
        )
        .unwrap();
    assert_eq!(resized["page"], 1);
    assert_eq!(resized["query"]["limit"], 50);
    assert_eq!(resized["rows"].as_array().unwrap().len(), 50);
    assert_eq!(resized["draft"], staged["draft"]);
    let next = f
        .call(&resized, "page", json!({"direction":"next"}))
        .unwrap();
    assert_eq!(next["rows"][0]["values"][0]["value"], "51");
    f.call(&next, "close", json!({})).unwrap();
    f.call(&next, "close", json!({})).unwrap();
    assert!(invoke(&f.desktop.main, "sqlite_table_open", args).is_err());
    f.desktop.close(&f.session).unwrap();
    assert!(f.call(&another, "status", json!({})).is_err());
}

#[test]
fn concurrent_replies_commit_one_review_once_and_keep_journal_private() {
    let f = Fixture::new("read_write");
    let tab = f.open("events");
    let staged = f.stage(&tab);
    assert_eq!(f.readonly_value(), 9007199254740993);
    let reviewed = f.review(&staged);
    assert_eq!(
        reviewed["draft"]["bindings"][0],
        json!({"kind":"int64","value":"9007199254740994"})
    );
    let barrier = std::sync::Barrier::new(2);
    let main = &f.desktop.main;
    let args = f.args(&reviewed, json!({"reviewId":reviewed["draft"]["reviewId"]}));
    let submit = || {
        barrier.wait();
        invoke(main, "sqlite_table_apply", args.clone()).unwrap()
    };
    let (a, b) = std::thread::scope(|s| {
        let other = s.spawn(submit);
        (submit(), other.join().unwrap())
    });
    assert_eq!(a, b);
    assert_eq!(a["receipt"]["state"], "committed");
    assert!(a["draft"].is_null());
    // The commit drops the rows; the window reads them again with a read token.
    assert_eq!(a["rows"], json!([]));
    let reread = f.read(&a);
    assert_eq!(reread["rows"][0]["values"][1]["value"], "9007199254740994");
    assert_eq!(f.readonly_value(), 9007199254740994);
    // A repeated reply commits nothing and returns the tab as it is now.
    assert_eq!(f.apply(&reviewed), reread);
    let journal = Connection::open(f.desktop.private.path().join("activity.sqlite")).unwrap();
    let count: i64 = journal.query_row(
        "SELECT count(*) FROM operation WHERE action='table_apply' AND state='completed' AND id=?1",
        [reviewed["draft"]["reviewId"].as_str().unwrap()],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(count, 1);
    drop(journal);
    f.desktop.close(&f.session).unwrap();
    for entry in std::fs::read_dir(f.desktop.private.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(path).unwrap();
            assert!(!bytes.windows(16).any(|w| w == b"9007199254740994"));
        }
    }
}

#[test]
fn whole_row_conflict_rebase_and_busy_commit_confirmed_rollback() {
    let f = Fixture::new("read_write");
    let reviewed = f.review(&f.stage(&f.open("events")));
    let writer = Connection::open(&f.path).unwrap();
    writer
        .execute("UPDATE events SET notes='' WHERE id=1", [])
        .unwrap();
    let conflict = f.apply(&reviewed);
    assert_eq!(conflict["receipt"]["state"], "conflict");
    assert_eq!(
        conflict["receipt"]["current"][3],
        json!({"kind":"text","value":""})
    );
    assert_eq!(f.readonly_value(), 9007199254740993);
    let rebase = f
        .call(&conflict, "resolve", json!({"resolution":"rebase"}))
        .unwrap();
    assert!(rebase["draft"]["reviewId"].is_null());
    assert!(
        f.call(
            &rebase,
            "apply",
            json!({"reviewId":reviewed["draft"]["reviewId"]})
        )
        .is_err()
    );
    let second = f.review(&rebase);
    assert_ne!(second["draft"]["reviewId"], reviewed["draft"]["reviewId"]);
    writer
        .execute_batch("BEGIN; SELECT * FROM events;")
        .unwrap();
    let busy = f.apply(&second);
    assert_eq!(busy["receipt"]["state"], "rolled_back");
    assert_eq!(busy["receipt"]["code"], 5);
    assert_eq!(busy["draft"]["integer"], "9007199254740994");
    assert!(busy["draft"]["reviewId"].is_null());
    writer.execute_batch("ROLLBACK").unwrap();
    assert_eq!(f.readonly_value(), 9007199254740993);
    assert_eq!(f.apply(&second), busy);
    let third = f.review(&busy);
    assert_eq!(f.apply(&third)["receipt"]["state"], "committed");
    assert_eq!(f.readonly_value(), 9007199254740994);
    f.desktop.close(&f.session).unwrap();
}

#[test]
fn lost_commit_verifies_the_full_row_on_a_separate_session_and_keeps_unknown_outcome() {
    let f = Fixture::new("read_write");
    let original = f.open("events");
    let review = f.review(&f.stage(&original));
    let lost = f.lose_acknowledgement(&review);
    assert_eq!(lost["receipt"]["state"], "outcome_unknown");
    assert_eq!(f.readonly_value(), 9007199254740994);
    assert!(lost["rows"].as_array().unwrap().is_empty());
    assert_eq!(f.apply(&review), lost);
    let read = json!({"reviewId":review["draft"]["reviewId"]});
    assert!(
        f.call(&lost, "page", json!({"direction":"refresh"}))
            .is_err()
    );
    assert!(
        f.call(&lost, "resolve", json!({"resolution":"discard"}))
            .is_err()
    );
    assert!(
        f.call(
            &lost,
            "verify",
            json!({"reviewId":Uuid::new_v4().to_string()})
        )
        .is_err()
    );
    let locker = Connection::open(&f.path).unwrap();
    locker.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let busy = f.call(&lost, "verify", read.clone()).unwrap();
    assert_eq!(busy["receipt"]["verification"], "unavailable");
    locker.execute_batch("ROLLBACK").unwrap();
    let observed = f.call(&busy, "verify", read.clone()).unwrap();
    assert_eq!(observed["receipt"]["state"], "outcome_unknown");
    assert_eq!(observed["receipt"]["verification"], "proposed");
    assert_ne!(
        observed["receipt"]["verificationSession"],
        original["dataId"]
    );
    let journal = Connection::open(f.desktop.private.path().join("activity.sqlite")).unwrap();
    let unknown: i64 = journal
        .query_row(
            "SELECT count(*) FROM operation WHERE action='table_apply' AND state='outcome_unknown'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unknown, 1);
    locker.execute("DELETE FROM events WHERE id=1", []).unwrap();
    assert_eq!(f.call(&observed, "verify", read).unwrap(), observed);
    f.desktop.close(&f.session).unwrap();
}

#[test]
fn fresh_read_identifies_original_different_missing_and_changed_schema() {
    for (external, expected) in [
        (
            "UPDATE events SET n=9007199254740993 WHERE id=1",
            "original",
        ),
        ("UPDATE events SET notes='' WHERE id=1", "different"),
        ("DELETE FROM events WHERE id=1", "missing"),
        ("CREATE INDEX ix ON events(n)", "unavailable"),
    ] {
        let f = Fixture::new("read_write");
        let review = f.review(&f.stage(&f.open("events")));
        let lost = f.lose_acknowledgement(&review);
        Connection::open(&f.path)
            .unwrap()
            .execute_batch(external)
            .unwrap();
        let read = json!({"reviewId":review["draft"]["reviewId"]});
        let observed = f.call(&lost, "verify", read.clone()).unwrap();
        assert_eq!(observed["receipt"]["verification"], expected);
        assert_eq!(observed["receipt"]["state"], "outcome_unknown");
        assert_eq!(f.call(&observed, "verify", read).unwrap(), observed);
        if expected == "unavailable" {
            assert_eq!(observed["readError"]["kind"], "changed");
        }
        f.desktop.close(&f.session).unwrap();
    }
}

#[test]
fn editing_requires_writable_file_and_current_schema() {
    let read = Fixture::new("read_only");
    let first = read.open("events");
    assert!(first["readOnlyReason"].is_string());
    assert!(
        read.call(
            &first,
            "stage",
            json!({"rowId":first["rows"][0]["rowId"],"column":1,"integer":"0"})
        )
        .is_err()
    );
    let view = read.open("observed");
    assert!(view["readOnlyReason"].is_string());
    assert!(view["keyColumns"].as_array().unwrap().is_empty());
    read.desktop.close(&read.session).unwrap();

    let f = Fixture::new("read_write");
    let tab = f.open("events");
    let reviewed = f.review(&f.stage(&tab));
    Connection::open(&f.path)
        .unwrap()
        .execute_batch("ALTER TABLE events ADD COLUMN extra")
        .unwrap();
    let seen = f.call(&reviewed, "status", json!({})).unwrap();
    assert_eq!(seen["readError"]["kind"], "changed");
    assert_eq!(seen["rows"], json!([]));
    assert!(seen["draft"]["reviewId"].is_null());
    assert!(
        f.call(
            &seen,
            "apply",
            json!({"reviewId":reviewed["draft"]["reviewId"]})
        )
        .is_err()
    );
    assert_eq!(f.readonly_value(), 9007199254740993);
    f.desktop.close(&f.session).unwrap();
}

#[cfg(unix)]
#[test]
fn replacing_the_main_file_retires_every_child_without_writing_the_replacement() {
    let f = Fixture::new("read_write");
    let reviewed = f.review(&f.stage(&f.open("events")));
    let another = f.open("events");
    let lost = f.lose_acknowledgement(&f.review(&f.stage(&another)));
    std::fs::rename(&f.path, f.path.with_extension("old")).unwrap();
    Connection::open(&f.path)
        .unwrap()
        .execute_batch("CREATE TABLE evidence(n);INSERT INTO evidence VALUES(72)")
        .unwrap();
    let stopped = f
        .call(
            &lost,
            "verify",
            json!({"reviewId":lost["draft"]["reviewId"]}),
        )
        .unwrap();
    assert_eq!(stopped["readError"]["kind"], "closed");
    assert_eq!(stopped["receipt"]["state"], "outcome_unknown");
    assert_eq!(stopped["receipt"]["verification"], "unavailable");
    assert!(
        f.call(
            &reviewed,
            "apply",
            json!({"reviewId":reviewed["draft"]["reviewId"]})
        )
        .is_err()
    );
    assert_eq!(f.desktop.context()["state"], "sqlite_closed");
    assert_eq!(
        Connection::open(&f.path)
            .unwrap()
            .query_row("SELECT n FROM evidence", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        72
    );
    f.desktop.close(&f.session).unwrap();
}

#[test]
fn typed_grid_query_batch_and_concurrent_change_use_native_table() {
    let f = Fixture::new("read_write");
    let grid = |s: &Value, command| f.call(s, "grid", json!({"command":command})).unwrap();
    let initial = f.open("events");
    let query = grid(
        &initial,
        json!({"kind":"query","query":{
            "filters":[{"column":0,"operator":"gt","value":{"kind":"int64","value":"0"}}],
            "order":[{"column":2,"descending":true,"nullsFirst":false}],"limit":2
        }}),
    );
    assert_eq!(query["rows"][0]["values"][0]["value"], "1");
    assert_eq!(query["rows"][1]["values"][0]["value"], "2");
    let next = f.call(&query, "page", json!({"direction":"next"})).unwrap();
    assert_eq!(next["rows"][0]["values"][0]["value"], "3");
    let page = f
        .call(&next, "page", json!({"direction":"previous"}))
        .unwrap();
    let changes = |s: &Value| {
        json!({"kind":"stage","changes":[
            {"kind":"update","rowId":s["rows"][0]["rowId"],"fields":[{"column":1,"value":"9007199254740994"}]},
            {"kind":"delete","rowId":s["rows"][1]["rowId"]},
            {"kind":"insert","changeId":Uuid::new_v4().to_string(),"fields":[{"column":0,"value":"60"},{"column":3,"value":""}],"defaultValues":false}
        ]})
    };
    let staged = grid(&page, changes(&page));
    let reviewed = grid(&staged, json!({"kind":"review"}));
    let review_id = reviewed["batchReview"]["id"].clone();
    let statements = reviewed["batchReview"]["statements"].as_array().unwrap();
    assert_eq!(statements.len(), 3);
    assert!(
        statements[0]["sql"]
            .as_str()
            .unwrap()
            .contains("UPDATE OR ABORT")
    );
    assert_eq!(statements[0]["parameters"][0]["value"], "9007199254740994");
    Connection::open(&f.path)
        .unwrap()
        .execute("UPDATE events SET notes='new' WHERE id=2", [])
        .unwrap();
    let conflict = grid(&reviewed, json!({"kind":"apply","reviewId":review_id}));
    assert_eq!(conflict["batchReceipt"]["state"], "conflict", "{conflict}");
    assert_eq!(conflict["batchReceipt"]["currentRow"][3]["value"], "new");
    assert_eq!(f.readonly_value(), 9007199254740993);
    let refreshed = f.read(&grid(&conflict, json!({"kind":"discard","changeId":null})));
    let staged = grid(&refreshed, changes(&refreshed));
    let reviewed = grid(&staged, json!({"kind":"review"}));
    let review_id = reviewed["batchReview"]["id"].clone();
    let committed = grid(&reviewed, json!({"kind":"apply","reviewId":review_id}));
    assert_eq!(
        committed["batchReceipt"]["state"], "committed",
        "{committed}"
    );
    assert_eq!(
        committed["batchReceipt"]["affectedRows"],
        json!(["1", "1", "1"])
    );
    assert_eq!(f.readonly_value(), 9007199254740994);
    let db = Connection::open(&f.path).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM events WHERE id=2", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT notes FROM events WHERE id=60", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        ""
    );
    let duplicate = grid(&reviewed, json!({"kind":"apply","reviewId":review_id}));
    assert_eq!(duplicate["batchReceipt"]["state"], "committed");
    assert!(
        db.query_row("SELECT count(*) FROM events WHERE id=60", [], |r| r
            .get::<_, i64>(0))
            .unwrap()
            == 1
    );
}

/// Send one `sqlite_table_page` call on its own thread, as the WebView's pending invoke.
fn in_flight(
    f: &Fixture,
    snap: &Value,
    args: Value,
) -> std::sync::mpsc::Receiver<Result<Value, Value>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let (main, args) = (f.desktop.main.clone(), f.args(snap, args));
    std::thread::spawn(move || {
        let _ = sender.send(invoke(&main, "sqlite_table_page", args));
    });
    receiver
}

/// A replaced page stops the SQLite Data tab reads and counts it started. A read with a
/// read token, such as a tab's first read, and a count have no deadline, and the new page
/// cannot address the tab, so before the page-load release nothing could stop them.
#[test]
fn a_replaced_page_stops_its_data_tab_reads() {
    use std::time::{Duration, Instant};
    let desktop = Desktop::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slow.sqlite3");
    // Four million rows. The first page of `v` orders a billion rows in full; `w` lists
    // sixteen billion in key order, so its first page is quick and its count takes minutes.
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE n (x INTEGER PRIMARY KEY, m INTEGER NOT NULL);
             INSERT INTO n
               WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 4000000)
               SELECT x, (x * 7919) % 1000003 FROM c;
             CREATE VIEW v AS SELECT a.m AS m, b.x AS y FROM n AS a CROSS JOIN n AS b WHERE b.x <= 256;
             CREATE VIEW w AS SELECT b.x AS y, a.x AS z FROM n AS b CROSS JOIN n AS a WHERE b.x <= 4096;",
        )
        .unwrap();
    let selection = desktop.capture(&path, SqliteFileIntent::Open);
    let session = invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&selection, "read_only"),
    )
    .unwrap()["receipt"]["sessionId"]
        .clone();
    let f = Fixture {
        desktop,
        _dir: dir,
        path,
        session,
    };
    let replaced = || {
        crate::workbench_windows::page_loaded(
            f.desktop.app.handle(),
            crate::workspaces::MAIN_WINDOW,
        );
        Instant::now()
    };
    // The first read of a tab, with its read token.
    let view = invoke(&f.desktop.main, "sqlite_table_open", f.opening("v")).unwrap();
    let read = in_flight(
        &f,
        &view,
        json!({"direction":"refresh","readToken":Uuid::new_v4().to_string()}),
    );
    std::thread::sleep(Duration::from_secs(5));
    assert!(read.try_recv().is_err(), "the read is still running");
    let stopped = replaced();
    let result = read.recv_timeout(Duration::from_secs(15)).unwrap();
    let took = stopped.elapsed();
    println!("sqlite read: still running at 5 s; page_loaded ended it after {took:?}: {result:?}");
    assert!(result.is_err(), "{result:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(f.call(&view, "status", json!({})).is_err());

    // A count on a tab the new page opened.
    let view = f.open("w");
    let count = in_flight(
        &f,
        &view,
        json!({"direction":{"count":Uuid::new_v4().to_string()}}),
    );
    std::thread::sleep(Duration::from_secs(5));
    let early = count.try_recv();
    assert!(early.is_err(), "the count is still running: {early:?}");
    let stopped = replaced();
    let result = count.recv_timeout(Duration::from_secs(15)).unwrap();
    let took = stopped.elapsed();
    let row_count = result.as_ref().map(|s| &s["rowCount"]);
    println!(
        "sqlite count: still running at 5 s; page_loaded ended it after {took:?}: {row_count:?}"
    );
    assert!(
        result.is_err() || result.as_ref().is_ok_and(|s| s["rowCount"].is_null()),
        "{result:?}"
    );
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(f.call(&view, "status", json!({})).is_err());

    // A tab the new page opens afterwards reads, and the file session stays.
    let table = f.open("n");
    assert_eq!(table["rows"].as_array().unwrap().len(), 100);
    assert!(f.call(&table, "status", json!({})).is_ok());

    // Ending the file session, as closing the window does, stops a read first.
    let view = invoke(&f.desktop.main, "sqlite_table_open", f.opening("v")).unwrap();
    let read = in_flight(
        &f,
        &view,
        json!({"direction":"refresh","readToken":Uuid::new_v4().to_string()}),
    );
    std::thread::sleep(Duration::from_secs(2));
    assert!(read.try_recv().is_err(), "the read is still running");
    let closing = Instant::now();
    f.desktop.close(&f.session).unwrap();
    let result = read.recv_timeout(Duration::from_secs(15)).unwrap();
    let took = closing.elapsed();
    println!("sqlite session close: the read ended after {took:?}: {result:?}");
    assert!(result.is_err(), "{result:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

/// Closing a Data tab, ending the file session or closing the workspace stops the tab's
/// running read at once: none of them waits for a read nobody can cancel any more. A
/// Cancel sent while its read still waits for the tab is kept, and Cancel reaches one
/// tab's read while another tab is closing.
#[test]
fn closing_stops_a_data_tab_read() {
    use std::time::{Duration, Instant};
    let desktop = Desktop::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slow.sqlite3");
    // `v` orders a hundred million rows in full before its first page.
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE n (x INTEGER PRIMARY KEY, m INTEGER NOT NULL);
             INSERT INTO n
               WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000)
               SELECT x, (x * 7919) % 1000003 FROM c;
             CREATE VIEW v AS SELECT a.m AS m, b.x AS y FROM n AS a CROSS JOIN n AS b WHERE b.x <= 100;",
        )
        .unwrap();
    let admit = |desktop: &Desktop| {
        let selection = desktop.capture(&path, SqliteFileIntent::Open);
        invoke(
            &desktop.main,
            "sqlite_file_admit",
            request(&selection, "read_only"),
        )
        .unwrap()["receipt"]["sessionId"]
            .clone()
    };
    let session = admit(&desktop);
    let mut f = Fixture {
        desktop,
        _dir: dir,
        path: path.clone(),
        session,
    };
    let token = || Uuid::new_v4().to_string();
    let slow = |f: &Fixture, read: &str| {
        let view = invoke(&f.desktop.main, "sqlite_table_open", f.opening("v")).unwrap();
        let running = in_flight(f, &view, json!({"direction":"refresh","readToken":read}));
        std::thread::sleep(Duration::from_millis(500));
        assert!(running.try_recv().is_err(), "the read is still running");
        (view, running)
    };
    let send = |f: &Fixture, command: &'static str, args: Value| {
        let (sender, receiver) = std::sync::mpsc::channel();
        let main = f.desktop.main.clone();
        std::thread::spawn(move || {
            let _ = sender.send(invoke(&main, command, args));
        });
        receiver
    };
    let cancel = |f: &Fixture, view: &Value, read: &str| {
        in_flight(f, view, json!({"direction":{"cancel_count":read}}))
    };
    let journal = |f: &Fixture| {
        Connection::open(f.desktop.private.path().join("activity.sqlite"))
            .unwrap()
            .prepare("SELECT state FROM operation WHERE action='table_browse' ORDER BY rowid")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
    };
    let wait = Duration::from_secs(120);

    // (a) The tab's close.
    let (view, read) = slow(&f, &token());
    let closing = Instant::now();
    let closed = f.call(&view, "close", json!({}));
    let took = closing.elapsed();
    let result = read.recv_timeout(wait).unwrap();
    println!("sqlite tab close: returned after {took:?} ({closed:?}); the read: {result:?}");
    assert!(closed.is_ok(), "{closed:?}");
    assert!(result.is_err(), "{result:?}");
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert_eq!(journal(&f), ["cancelled"]);
    // A repeated close reports the same outcome.
    assert_eq!(f.call(&view, "close", json!({})), closed);

    // A Cancel sent while its read waits for the tab behind another read.
    let (first, second) = (token(), token());
    let (view, running) = slow(&f, &first);
    let waiting = in_flight(&f, &view, json!({"direction":"refresh","readToken":second}));
    std::thread::sleep(Duration::from_millis(300));
    let early = cancel(&f, &view, &second);
    std::thread::sleep(Duration::from_millis(300));
    let stopping = Instant::now();
    let stopped = cancel(&f, &view, &first);
    let results =
        [&running, &waiting, &early, &stopped].map(|pending| pending.recv_timeout(wait).unwrap());
    let took = stopping.elapsed();
    println!(
        "sqlite early Cancel: both reads ended after {took:?}: {:?}",
        results.each_ref().map(Result::is_ok)
    );
    assert!(results[0].is_err() && results[1].is_err(), "{results:?}");
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert_eq!(journal(&f), ["cancelled", "cancelled", "cancelled"]);
    f.call(&view, "close", json!({})).unwrap();

    // Cancel reaches one tab's read while another tab's close is under way.
    let (closing_tab, closing_read) = slow(&f, &token());
    let other = token();
    let (view, read) = slow(&f, &other);
    let started = Instant::now();
    let close = send(&f, "sqlite_table_close", f.args(&closing_tab, json!({})));
    let cancelled = cancel(&f, &view, &other).recv_timeout(wait).unwrap();
    let took = started.elapsed();
    let result = read.recv_timeout(wait).unwrap();
    let closed = close.recv_timeout(wait).unwrap();
    println!("sqlite Cancel during a close: returned after {took:?}; the close: {closed:?}");
    assert!(result.is_err() && closed.is_ok(), "{result:?} {closed:?}");
    assert!(closing_read.recv_timeout(wait).unwrap().is_err());
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert!(cancelled.is_ok(), "{cancelled:?}");
    f.call(&view, "close", json!({})).unwrap();

    // (b) Ending the file session.
    let (_, read) = slow(&f, &token());
    let closing = Instant::now();
    f.desktop.close(&f.session).unwrap();
    let took = closing.elapsed();
    let result = read.recv_timeout(wait).unwrap();
    println!("sqlite session close: returned after {took:?}; the read: {result:?}");
    assert!(result.is_err(), "{result:?}");
    assert!(took < Duration::from_secs(2), "{took:?}");

    // (c) Closing the workspace.
    f.session = admit(&f.desktop);
    let (_, read) = slow(&f, &token());
    let closing = Instant::now();
    let closed = invoke(&f.desktop.main, "workspace_close", json!({}));
    let took = closing.elapsed();
    let result = read.recv_timeout(wait).unwrap();
    println!("sqlite workspace close: returned after {took:?} ({closed:?}); the read: {result:?}");
    assert!(closed.is_ok(), "{closed:?}");
    assert!(result.is_err(), "{result:?}");
    assert!(took < Duration::from_secs(2), "{took:?}");
    let states = journal(&f);
    println!("sqlite journal: {states:?}");
    // The tab close, both reads of the early Cancel, both tabs of the Cancel during a
    // close, the session close and the workspace close.
    assert_eq!(states, ["cancelled"; 7]);
}

/// The app's exit stops a SQLite Data tab read before it closes the workspaces, and the
/// exit does not wait for the read.
#[test]
fn exiting_stops_a_data_tab_read() {
    use std::time::{Duration, Instant};
    let desktop = Desktop::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slow.sqlite3");
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE n (x INTEGER PRIMARY KEY, m INTEGER NOT NULL);
             INSERT INTO n
               WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000)
               SELECT x, (x * 7919) % 1000003 FROM c;
             CREATE VIEW v AS SELECT a.m AS m, b.x AS y FROM n AS a CROSS JOIN n AS b WHERE b.x <= 100;",
        )
        .unwrap();
    let selection = desktop.capture(&path, SqliteFileIntent::Open);
    let session = invoke(
        &desktop.main,
        "sqlite_file_admit",
        request(&selection, "read_only"),
    )
    .unwrap()["receipt"]["sessionId"]
        .clone();
    let f = Fixture {
        desktop,
        _dir: dir,
        path,
        session,
    };
    let view = invoke(&f.desktop.main, "sqlite_table_open", f.opening("v")).unwrap();
    let read = in_flight(
        &f,
        &view,
        json!({"direction":"refresh","readToken":Uuid::new_v4().to_string()}),
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(read.try_recv().is_err(), "the read is still running");
    let started = Instant::now();
    crate::workbench_windows::exiting(f.desktop.app.handle());
    let exited = started.elapsed();
    let result = read.recv_timeout(Duration::from_secs(120)).unwrap();
    println!("sqlite exit: returned after {exited:?}; the read: {result:?}");
    assert!(result.is_err(), "{result:?}");
    assert!(exited < Duration::from_secs(2), "{exited:?}");
    let journal = Connection::open(f.desktop.private.path().join("activity.sqlite")).unwrap();
    let state: String = journal
        .query_row(
            "SELECT state FROM operation WHERE action='table_browse'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "cancelled");
}
