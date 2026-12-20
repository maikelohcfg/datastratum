//! Commands run through the same ACLs, profile checks and physical TLS connections as the desktop.
use crate::{
    MongoBrowser, Workbench, desktop_context,
    editor_commands::test_invoke as invoke,
    mysql_profile_tests::draft_as,
    profile_commands,
    profiles::{Profiles, id},
    workbench::{
        catalog,
        mysql_tables::{self as t, edit, grid_edit},
    },
};
use datastratum_core::ProfileEngine;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use tauri::{
    WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use uuid::Uuid;

fn checkpoint(dir: &Path, name: &str) {
    fs::write(dir.join(name), []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    while !dir.join(format!("{name}.ok")).exists() {
        assert!(Instant::now() < deadline, "checkpoint {name}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Tab<'a> {
    view: &'a WebviewWindow<MockRuntime>,
    source: Value,
    snapshot: Value,
}
impl Tab<'_> {
    fn args(&self, extra: Value) -> Value {
        let mut args = json!({"source":self.source,"dataId":self.snapshot["dataId"],"version":self.snapshot["version"]});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        args
    }
    fn call(&mut self, name: &str, extra: Value) {
        self.snapshot = invoke(self.view, name, self.args(extra)).unwrap();
    }
    fn stage(&mut self, decimal: &str) {
        self.call(
            "mysql_table_stage",
            json!({"rowIndex":0,"columnIndex":2,"proposed":{"kind":"decimal","value":decimal}}),
        );
    }
    fn review(&mut self) -> Value {
        self.call("mysql_table_review", json!({}));
        self.snapshot["draft"]["reviewId"].clone()
    }
}

#[test]
#[ignore = "requires scripts/check-mysql-table-desktop.py"]
fn guarded_apply_and_fresh_observation_through_the_saved_profile() {
    let dir = std::path::PathBuf::from(std::env::var_os("DS_MYSQL_TABLE_IPC").unwrap());
    let family = fs::read_to_string(dir.join("family")).unwrap();
    let engine = if family == "mysql" {
        ProfileEngine::Mysql
    } else {
        ProfileEngine::Mariadb
    };
    let private = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(Profiles::new(private.path().into()))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .invoke_handler(tauri::generate_handler![
            profile_commands::profile_save,
            profile_commands::profile_connect,
            catalog::mysql_catalog_objects,
            t::mysql_table_open,
            t::mysql_table_status,
            t::mysql_table_page,
            t::mysql_table_fresh,
            t::mysql_table_close,
            edit::mysql_table_stage,
            grid_edit::mysql_table_grid_stage,
            edit::mysql_table_review,
            edit::mysql_table_apply,
            edit::mysql_table_verify,
            edit::mysql_table_resolve
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "aux", Default::default())
        .build()
        .unwrap();
    let d = block_on(draft_as(&app, &dir, engine, false, "ds_table_writer"));
    let args = json!({"draftId":d.draft_id,"fields":d.fields});
    invoke(&main, "profile_save", args.clone()).unwrap();
    let target = invoke(&main, "profile_connect", args).unwrap()["target"].clone();
    let source = json!({"connectionId":target["connectionId"],"connectionRevision":target["connectionRevision"],"sessionId":target["sessionId"],"database":target["database"]});
    let mut after = Value::Null;
    let page = loop {
        let listing = invoke(
            &main,
            "mysql_catalog_objects",
            json!({"source":source,"after":after}),
        )
        .unwrap();
        if listing["objects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["name"] == "fixture_type_samples")
        {
            break listing["pageId"].clone();
        }
        after = listing["nextAfter"].clone();
        assert!(!after.is_null());
    };
    let open = json!({"source":source,"objectName":"fixture_type_samples","pageId":page,"requestId":Uuid::new_v4().to_string()});
    assert!(invoke(&other, "mysql_table_open", open.clone()).is_err());
    let mut wrong = open.clone();
    wrong["pageId"] = json!("other");
    assert!(invoke(&main, "mysql_table_open", wrong).is_err());
    let mut tab = Tab {
        view: &main,
        source: source.clone(),
        snapshot: invoke(&main, "mysql_table_open", open.clone()).unwrap(),
    };
    assert_eq!(
        tab.snapshot,
        invoke(&main, "mysql_table_open", open.clone()).unwrap()
    );
    assert_ne!(tab.snapshot["dataId"], target["sessionId"]);
    assert!(
        tab.snapshot["readError"].is_null(),
        "{}",
        tab.snapshot["readError"]
    );
    // The open reads no rows; the window reads them with a read token.
    assert_eq!(tab.snapshot["needsRead"], true);
    assert_eq!(tab.snapshot["rows"], json!([]));
    tab.call(
        "mysql_table_page",
        json!({"direction":"refresh","readToken":Uuid::new_v4().to_string()}),
    );
    assert_eq!(tab.snapshot["needsRead"], false);
    let rows = &tab.snapshot["rows"];
    assert_eq!(rows[0][1]["value"], "18446744073709551615");
    assert_eq!(rows[0][3]["value"], json!([0, 255, 171]));
    assert_eq!(rows[0][5]["kind"], "null");
    assert_eq!(rows[1][5]["value"], "");
    assert_eq!(tab.snapshot["query"]["limit"], 100);
    tab.call(
        "mysql_table_page",
        json!({"direction":"refresh","query":{"limit":500,"filters":[],"order":[]}}),
    );
    assert_eq!(tab.snapshot["query"]["limit"], 500);
    assert_eq!(tab.snapshot["page"], 1);
    let before_count = tab.snapshot.clone();
    tab.call(
        "mysql_table_page",
        json!({"direction":{"count":Uuid::new_v4().to_string()}}),
    );
    assert_eq!(tab.snapshot["version"], before_count["version"]);
    assert_eq!(tab.snapshot["rows"], before_count["rows"]);
    assert_eq!(
        tab.snapshot["rowCount"],
        before_count["rows"].as_array().unwrap().len().to_string()
    );
    assert!(
        tab.snapshot["columns"][2]["editable"] == true,
        "{}",
        tab.snapshot["readOnlyReason"]
    );
    let proposed = "12345678901234567890.123456789012345679";
    let changed = "12345678901234567890.123456789012345680";
    for (row, value) in [(0, proposed), (1, changed)] {
        tab.call(
            "mysql_table_grid_stage",
            json!({"edit":{"kind":"update","row":row,"field":{
                "column":2,"value":{"kind":"decimal","value":value}
            }}}),
        );
    }
    assert!(tab.snapshot["draft"].is_null());
    assert_eq!(
        tab.snapshot["batch"]["changes"].as_array().unwrap().len(),
        2
    );
    tab.call("mysql_table_review", json!({}));
    assert!(tab.snapshot["batch"]["reviewId"].is_string());
    assert!(
        tab.snapshot["batch"]["changes"][0]["sql"]
            .as_str()
            .unwrap()
            .contains("WHERE")
    );
    tab.call("mysql_table_resolve", json!({"action":"discard"}));
    assert!(tab.snapshot["batch"].is_null());
    let stale = tab
        .args(json!({"columnIndex":2,"rowIndex":0,"proposed":{"kind":"decimal","value":proposed}}));
    tab.stage(proposed);
    assert!(invoke(&main, "mysql_table_stage", stale).is_err());
    let review = tab.review();
    assert_eq!(
        tab.snapshot["draft"]["bindings"].as_array().unwrap().len(),
        3
    );
    assert_eq!(tab.snapshot["draft"]["bindings"][0]["value"], proposed);
    assert_eq!(tab.snapshot["draft"]["bindings"][1]["value"], "1");
    assert!(
        tab.snapshot["draft"]["sql"]
            .as_str()
            .unwrap()
            .contains("UPDATE")
    );
    checkpoint(&dir, "conflict");
    tab.call("mysql_table_page", json!({"direction":"refresh"}));
    assert_eq!(tab.snapshot["draft"]["row"][5]["kind"], "null");
    assert_eq!(tab.snapshot["rows"][0][5]["value"], "");
    tab.call("mysql_table_apply", json!({"reviewId":review}));
    assert_eq!(tab.snapshot["receipt"]["state"], "conflict");
    assert_eq!(tab.snapshot["receipt"]["current"][5]["value"], "");
    tab.call("mysql_table_resolve", json!({"action":"rebase"}));
    assert!(
        invoke(
            &main,
            "mysql_table_apply",
            tab.args(json!({"reviewId":review}))
        )
        .is_err()
    );
    let rebased = tab.review();
    assert_ne!(rebased, review);
    tab.call("mysql_table_apply", json!({"reviewId":rebased}));
    assert_eq!(tab.snapshot["receipt"]["state"], "committed");
    // The commit drops the rows; the window reads them again with a read token.
    assert_eq!(tab.snapshot["needsRead"], true);
    tab.call(
        "mysql_table_page",
        json!({"direction":"refresh","readToken":Uuid::new_v4().to_string()}),
    );
    assert_eq!(tab.snapshot["rows"][0][2]["value"], proposed);
    tab.call("mysql_table_apply", json!({"reviewId":rebased}));
    assert_eq!(tab.snapshot["receipt"]["observed"], true);
    assert_eq!(tab.snapshot["receipt"]["current"][2]["value"], proposed);
    checkpoint(&dir, "committed");
    tab.stage(changed);
    let before_columns = tab.snapshot["columns"].clone();
    let before_draft = tab.snapshot["draft"]["row"].clone();
    let obsolete = tab.review();
    checkpoint(&dir, "schema_changed");
    tab.call("mysql_table_page", json!({"direction":"refresh"}));
    assert_eq!(tab.snapshot["readError"]["kind"], "gone");
    assert_eq!(tab.snapshot["columns"], before_columns);
    assert_eq!(tab.snapshot["draft"]["row"], before_draft);
    tab.call("mysql_table_apply", json!({"reviewId":obsolete}));
    assert_eq!(tab.snapshot["receipt"]["state"], "failed");
    tab.call("mysql_table_resolve", json!({"action":"discard"}));
    checkpoint(&dir, "schema_restored");
    tab.call("mysql_table_page", json!({"direction":"refresh"}));
    tab.stage(changed);
    let lost = tab.review();
    checkpoint(&dir, "cut");
    tab.call("mysql_table_apply", json!({"reviewId":lost}));
    assert_eq!(tab.snapshot["receipt"]["state"], "outcome_unknown");
    tab.call("mysql_table_apply", json!({"reviewId":lost}));
    assert!(
        invoke(
            &main,
            "mysql_table_resolve",
            tab.args(json!({"action":"discard"}))
        )
        .is_err()
    );
    let verify = json!({"reviewId":lost});
    tab.call("mysql_table_verify", verify.clone());
    assert_eq!(tab.snapshot["receipt"]["verification"], "proposed");
    let session = tab.snapshot["receipt"]["verificationSession"].clone();
    assert_ne!(session, tab.snapshot["dataId"]);
    checkpoint(&dir, "original");
    tab.call("mysql_table_verify", verify.clone());
    assert_ne!(session, tab.snapshot["receipt"]["verificationSession"]);
    assert_eq!(tab.snapshot["receipt"]["verification"], "original");
    checkpoint(&dir, "different");
    tab.call("mysql_table_verify", verify.clone());
    assert_eq!(tab.snapshot["receipt"]["verification"], "different");
    checkpoint(&dir, "missing");
    tab.call("mysql_table_verify", verify);
    assert_eq!(tab.snapshot["receipt"]["verification"], "missing");
    tab.call("mysql_table_resolve", json!({"action":"archive"}));
    assert_eq!(tab.snapshot["receipt"]["state"], "archived");
    let fresh = invoke(
        &main,
        "mysql_table_fresh",
        tab.args(json!({"requestId":Uuid::new_v4().to_string()})),
    )
    .unwrap();
    assert_ne!(fresh["dataId"], tab.snapshot["dataId"]);
    assert!(fresh["draft"].is_null());
    let close = tab.args(json!({}));
    invoke(&main, "mysql_table_close", close.clone()).unwrap();
    invoke(&main, "mysql_table_close", close).unwrap();
    assert!(invoke(&main, "mysql_table_open", open).is_err());
    tab.snapshot = fresh;
    // The fresh tab reads its rows with a read token, as the window does.
    assert_eq!(tab.snapshot["needsRead"], true);
    tab.call(
        "mysql_table_page",
        json!({"direction":"refresh","readToken":Uuid::new_v4().to_string()}),
    );
    assert_eq!(tab.snapshot["needsRead"], false);
    let failed = invoke(
        &main,
        "mysql_table_page",
        tab.args(
            json!({"direction":"refresh","query":{"limit":100,"filters":[],"order":[
                {"column":999,"descending":true,"nullsFirst":false}
            ]}}),
        ),
    );
    assert!(failed.is_err());
    assert_eq!(
        invoke(&main, "mysql_table_status", tab.args(json!({}))).unwrap(),
        tab.snapshot
    );
    checkpoint(&dir, "read_socket_lost");
    tab.call("mysql_table_page", json!({"direction":"refresh"}));
    assert_eq!(tab.snapshot["readError"]["kind"], "closed");
    assert_eq!(tab.snapshot["rows"], json!([]));
    assert_eq!(tab.snapshot["hasNext"], false);
    assert_eq!(tab.snapshot["hasPrevious"], false);
    assert!(tab.snapshot["rowStart"].is_null());
    assert!(tab.snapshot["rowCount"].is_null());
    let fresh = invoke(
        &main,
        "mysql_table_fresh",
        tab.args(json!({"requestId":Uuid::new_v4().to_string()})),
    )
    .unwrap();
    assert_ne!(fresh["dataId"], tab.snapshot["dataId"]);
    assert!(fresh["readError"].is_null());
    assert_eq!(fresh["needsRead"], true);
    let fresh = invoke(
        &main,
        "mysql_table_page",
        json!({"source":source,"dataId":fresh["dataId"],"version":fresh["version"],
            "direction":"refresh","readToken":Uuid::new_v4().to_string()}),
    )
    .unwrap();
    assert_eq!(fresh["rows"][0][0]["value"], "2");
    invoke(&main, "mysql_table_close", tab.args(json!({}))).unwrap();
    let peer = Profiles::new(private.path().into());
    let profile = id(target["connectionId"].as_str().unwrap()).unwrap();
    block_on(peer.run(move |r| {
        let d = r.open(Some(profile))?;
        let mut f = d.fields;
        f.name = "Revised Table Data fixture".into();
        r.save(id(&d.draft_id)?, f)
    }))
    .unwrap();
    assert!(
        invoke(
            &main,
            "mysql_table_status",
            json!({"source":source,"dataId":fresh["dataId"]})
        )
        .is_err()
    );
    let journal = rusqlite::Connection::open(private.path().join("activity.sqlite")).unwrap();
    let outcomes = journal
        .prepare("SELECT state FROM operation WHERE action='table_apply' ORDER BY rowid")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        outcomes,
        ["failed", "completed", "failed", "outcome_unknown"]
    );
    checkpoint(&dir, "closed");
}

/// Send one command on its own thread, as the WebView's pending invoke.
fn in_flight(
    view: &WebviewWindow<MockRuntime>,
    command: &'static str,
    args: Value,
) -> std::sync::mpsc::Receiver<Result<Value, Value>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let view = view.clone();
    std::thread::spawn(move || {
        let _ = sender.send(invoke(&view, command, args));
    });
    receiver
}

/// A replaced page stops the Table Data reads and counts it started, and a save in flight
/// ends as when the person closes the tab during it. A read with a read token, such as a
/// tab's first read, and a count have no deadline, and the new page cannot address the
/// tab. Closing the window stops them too. `fixture_gated` waits for a named lock the
/// script holds.
#[test]
#[ignore = "requires scripts/check-mysql-table-desktop.py"]
fn a_replaced_page_stops_its_data_tab_reads() {
    let dir = std::path::PathBuf::from(std::env::var_os("DS_MYSQL_TABLE_IPC").unwrap());
    let family = fs::read_to_string(dir.join("family")).unwrap();
    let engine = if family == "mysql" {
        ProfileEngine::Mysql
    } else {
        ProfileEngine::Mariadb
    };
    let private = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(Profiles::new(private.path().into()))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .manage(crate::workbench_windows::WorkbenchWindows::default())
        .invoke_handler(crate::workbench_windows::authorize(
            tauri::generate_handler![
                profile_commands::profile_save,
                profile_commands::profile_connect,
                catalog::mysql_catalog_objects,
                t::mysql_table_open,
                t::mysql_table_status,
                t::mysql_table_page,
                edit::mysql_table_stage,
                edit::mysql_table_review,
                edit::mysql_table_apply,
            ],
        ))
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, crate::workspaces::MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    // The window's first page; `invoke` sends its current number.
    crate::workbench_windows::page_loaded(app.handle(), crate::workspaces::MAIN_WINDOW);
    let d = block_on(draft_as(&app, &dir, engine, false, "ds_table_writer"));
    let args = json!({"draftId":d.draft_id,"fields":d.fields});
    invoke(&main, "profile_save", args.clone()).unwrap();
    let target = invoke(&main, "profile_connect", args).unwrap()["target"].clone();
    let source = json!({"connectionId":target["connectionId"],"connectionRevision":target["connectionRevision"],"sessionId":target["sessionId"],"database":target["database"]});
    let mut pages = std::collections::HashMap::new();
    let mut after = Value::Null;
    while !(pages.contains_key("fixture_gated") && pages.contains_key("fixture_type_samples")) {
        let listing = invoke(
            &main,
            "mysql_catalog_objects",
            json!({"source":source,"after":after}),
        )
        .unwrap();
        for object in listing["objects"].as_array().unwrap() {
            pages.insert(
                object["name"].as_str().unwrap().to_owned(),
                listing["pageId"].clone(),
            );
        }
        after = listing["nextAfter"].clone();
        assert!(!after.is_null() || pages.contains_key("fixture_gated"));
    }
    let open = |name: &str| {
        invoke(
            &main,
            "mysql_table_open",
            json!({"source":source,"objectName":name,"pageId":pages[name],"requestId":Uuid::new_v4().to_string()}),
        )
        .unwrap()
    };
    let page = |tab: &Value, extra: Value| {
        let mut args = json!({"source":source,"dataId":tab["dataId"],"version":tab["version"]});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        in_flight(&main, "mysql_table_page", args)
    };
    let status = |tab: &Value| {
        invoke(
            &main,
            "mysql_table_status",
            json!({"source":source,"dataId":tab["dataId"]}),
        )
    };
    let replaced = || {
        crate::workbench_windows::page_loaded(app.handle(), crate::workspaces::MAIN_WINDOW);
        Instant::now()
    };

    // A count behind the lock. Counting needs rows, so the tab reads its first page
    // before the script takes the lock.
    let gated = open("fixture_gated");
    let gated = page(
        &gated,
        json!({"direction":"refresh","readToken":Uuid::new_v4().to_string()}),
    )
    .recv_timeout(Duration::from_secs(20))
    .unwrap()
    .unwrap();
    assert_eq!(gated["needsRead"], false);
    checkpoint(&dir, "hold");
    let count = page(
        &gated,
        json!({"direction":{"count":Uuid::new_v4().to_string()}}),
    );
    checkpoint(&dir, "count_waiting");
    // Past the 10 s every read had before reads took a read token.
    std::thread::sleep(Duration::from_secs(15));
    assert!(count.try_recv().is_err(), "the count is still waiting");
    checkpoint(&dir, "count_still");
    let stopped = replaced();
    let result = count.recv_timeout(Duration::from_secs(15)).unwrap();
    let took = stopped.elapsed();
    let row_count = result.as_ref().map(|s| &s["rowCount"]);
    println!(
        "{family} count: still waiting at 15 s; page_loaded ended it after {took:?}: {row_count:?}"
    );
    assert!(
        result.is_err() || result.as_ref().is_ok_and(|s| s["rowCount"].is_null()),
        "{result:?}"
    );
    assert!(took < Duration::from_secs(10), "{took:?}");
    checkpoint(&dir, "count_stopped");
    assert!(status(&gated).is_err());

    // The first read of a tab the new page opened, behind the lock.
    let gated = open("fixture_gated");
    let token = Uuid::new_v4().to_string();
    let read = page(&gated, json!({"direction":"refresh","readToken":token}));
    checkpoint(&dir, "read_waiting");
    std::thread::sleep(Duration::from_secs(15));
    assert!(read.try_recv().is_err(), "the read is still waiting");
    let old = crate::workbench_windows::page::tests::current(&main);
    let stopped = replaced();
    // The old page's Cancel of that read arrives after the reload. It travels in
    // `mysql_table_page`, not a stop command, so the gate refuses it; the reload's release
    // ends the read instead (below).
    assert_eq!(
        crate::workbench_windows::page::tests::invoke_as(
            &main,
            Some(&old),
            "mysql_table_page",
            json!({"source":source,"dataId":gated["dataId"],"version":gated["version"],"direction":{"cancel_count":token}}),
        ),
        Err(crate::workbench_windows::page::tests::refused(
            "mysql_table_page",
            crate::workspaces::MAIN_WINDOW
        ))
    );
    let result = read.recv_timeout(Duration::from_secs(15)).unwrap();
    let took = stopped.elapsed();
    println!(
        "{family} first read: still waiting at 15 s; page_loaded ended it after {took:?}: {result:?}"
    );
    assert!(result.is_err(), "{result:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    checkpoint(&dir, "read_stopped");
    assert!(status(&gated).is_err());

    // A tab the new page opens afterwards reads. A save in flight behind a row lock finds
    // the tab retired after its UPDATE and rolls back before COMMIT, as on a tab close.
    let mut tab = Tab {
        view: &main,
        source: source.clone(),
        snapshot: open("fixture_type_samples"),
    };
    tab.call(
        "mysql_table_page",
        json!({"direction":"refresh","readToken":Uuid::new_v4().to_string()}),
    );
    assert!(!tab.snapshot["rows"].as_array().unwrap().is_empty());
    tab.stage("12345678901234567890.123456789012345681");
    let review = tab.review();
    checkpoint(&dir, "save_hold");
    let apply = in_flight(
        &main,
        "mysql_table_apply",
        json!({"source":source,"dataId":tab.snapshot["dataId"],"reviewId":review}),
    );
    checkpoint(&dir, "save_waiting");
    let stopped = replaced();
    checkpoint(&dir, "save_release");
    let result = apply.recv_timeout(Duration::from_secs(20)).unwrap();
    let took = stopped.elapsed();
    println!("{family} save: page_loaded during its UPDATE; it ended after {took:?}: {result:?}");
    assert!(
        result
            .as_ref()
            .map_or(true, |s| s["receipt"]["state"] != "committed"),
        "{result:?}"
    );
    assert!(status(&tab.snapshot).is_err());
    let journal = rusqlite::Connection::open(private.path().join("activity.sqlite")).unwrap();
    let outcomes = journal
        .prepare("SELECT state FROM operation WHERE action='table_apply' ORDER BY rowid")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(outcomes, ["failed"]);
    checkpoint(&dir, "save_rolled_back");

    // Closing the window ends its connection, and stops a read behind the lock first.
    checkpoint(&dir, "close_hold");
    let gated = open("fixture_gated");
    let read = page(
        &gated,
        json!({"direction":"refresh","readToken":Uuid::new_v4().to_string()}),
    );
    checkpoint(&dir, "close_waiting");
    let closed = Instant::now();
    crate::workbench_windows::destroyed(app.handle(), crate::workspaces::MAIN_WINDOW);
    let result = read.recv_timeout(Duration::from_secs(15)).unwrap();
    let took = closed.elapsed();
    println!("{family} window close: the read ended after {took:?}: {result:?}");
    assert!(result.is_err(), "{result:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    checkpoint(&dir, "close_stopped");
}

/// The objects of the catalog session `source` names, with the catalog page each is on.
fn listed(
    main: &WebviewWindow<MockRuntime>,
    source: &Value,
) -> std::collections::HashMap<String, Value> {
    let mut pages = std::collections::HashMap::new();
    let mut after = Value::Null;
    while !(pages.contains_key("fixture_gated") && pages.contains_key("fixture_type_samples")) {
        let listing = invoke(
            main,
            "mysql_catalog_objects",
            json!({"source":source,"after":after}),
        )
        .unwrap();
        for object in listing["objects"].as_array().unwrap() {
            pages.insert(
                object["name"].as_str().unwrap().to_owned(),
                listing["pageId"].clone(),
            );
        }
        after = listing["nextAfter"].clone();
        assert!(!after.is_null() || pages.contains_key("fixture_gated"));
    }
    pages
}

/// Closing a Data tab, disconnecting and closing the workspace stop the tab's running read
/// at once, rather than wait for a read nobody can cancel any more. A Cancel sent while its
/// read waits for the tab is kept, and Cancel reaches a read while another tab's close waits
/// for that tab's save. `fixture_gated` waits for a named lock the script holds.
#[test]
#[ignore = "requires scripts/check-mysql-table-desktop.py"]
fn closing_stops_a_data_tab_read() {
    let dir = std::path::PathBuf::from(std::env::var_os("DS_MYSQL_TABLE_IPC").unwrap());
    let family = fs::read_to_string(dir.join("family")).unwrap();
    let engine = if family == "mysql" {
        ProfileEngine::Mysql
    } else {
        ProfileEngine::Mariadb
    };
    let private = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(Profiles::new(private.path().into()))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .manage(crate::workbench_windows::WorkbenchWindows::default())
        .invoke_handler(tauri::generate_handler![
            profile_commands::profile_save,
            profile_commands::profile_connect,
            profile_commands::profile_connect_saved,
            profile_commands::profile_disconnect,
            crate::workspaces::workspace_close,
            catalog::mysql_catalog_objects,
            t::mysql_table_open,
            t::mysql_table_status,
            t::mysql_table_page,
            t::mysql_table_close,
            edit::mysql_table_stage,
            edit::mysql_table_review,
            edit::mysql_table_apply,
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, crate::workspaces::MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let d = block_on(draft_as(&app, &dir, engine, false, "ds_table_writer"));
    let args = json!({"draftId":d.draft_id,"fields":d.fields});
    invoke(&main, "profile_save", args.clone()).unwrap();
    let target = invoke(&main, "profile_connect", args).unwrap()["target"].clone();
    let at = |target: &Value| json!({"connectionId":target["connectionId"],"connectionRevision":target["connectionRevision"],"sessionId":target["sessionId"],"database":target["database"]});
    let mut source = at(&target);
    let mut pages = listed(&main, &source);
    let token = || Uuid::new_v4().to_string();
    let open = |source: &Value, pages: &std::collections::HashMap<String, Value>, name: &str| {
        invoke(
            &main,
            "mysql_table_open",
            json!({"source":source,"objectName":name,"pageId":pages[name],"requestId":token()}),
        )
        .unwrap()
    };
    let send = |command: &'static str, source: &Value, tab: &Value, extra: Value| {
        let mut args = json!({"source":source,"dataId":tab["dataId"],"version":tab["version"]});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        in_flight(&main, command, args)
    };
    let journal = || {
        rusqlite::Connection::open(private.path().join("activity.sqlite"))
            .unwrap()
            .prepare("SELECT action, state FROM operation WHERE action IN ('table_browse','table_apply') ORDER BY rowid")
            .unwrap()
            .query_map([], |r| Ok(format!("{} {}", r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
    };
    // A cancelled read returns the tab with its read error; a closed tab refuses.
    let cancelled = |result: &Result<Value, Value>| {
        result
            .as_ref()
            .is_ok_and(|s| s["readError"]["message"] == "The read was cancelled.")
    };
    // A gated read is still running a moment after it was sent.
    let still = |read: &std::sync::mpsc::Receiver<Result<Value, Value>>| {
        std::thread::sleep(Duration::from_millis(300));
        if let Ok(ended) = read.try_recv() {
            panic!("the read ended: {ended:?}");
        }
    };
    let wait = Duration::from_secs(120);
    let quick = Duration::from_secs(2);
    checkpoint(&dir, "gate");

    // (a) The tab's close.
    let tab = open(&source, &pages, "fixture_gated");
    let read = send(
        "mysql_table_page",
        &source,
        &tab,
        json!({"direction":"refresh","readToken":token()}),
    );
    still(&read);
    checkpoint(&dir, "tab_waiting");
    let closing = Instant::now();
    let closed = invoke(
        &main,
        "mysql_table_close",
        json!({"source":source,"dataId":tab["dataId"]}),
    );
    let took = closing.elapsed();
    let result = read.recv_timeout(wait).unwrap();
    println!("{family} tab close: returned after {took:?} ({closed:?}); the read: {result:?}");
    assert!(closed.is_ok(), "{closed:?}");
    assert!(result.is_err(), "{result:?}");
    assert!(took < quick, "{took:?}");
    checkpoint(&dir, "tab_stopped");
    let repeated = invoke(
        &main,
        "mysql_table_close",
        json!({"source":source,"dataId":tab["dataId"]}),
    );
    assert_eq!(repeated, closed);

    // A Cancel sent while its read waits for the tab behind another read.
    let tab = open(&source, &pages, "fixture_gated");
    let (first, second) = (token(), token());
    let running = send(
        "mysql_table_page",
        &source,
        &tab,
        json!({"direction":"refresh","readToken":first}),
    );
    still(&running);
    checkpoint(&dir, "early_waiting");
    // The read after it is at the version the first read's end gives the tab, as the
    // window's next read would be.
    let next = json!({"dataId":tab["dataId"],"version":tab["version"].as_u64().unwrap() + 1});
    let waiting = send(
        "mysql_table_page",
        &source,
        &next,
        json!({"direction":"refresh","readToken":second}),
    );
    std::thread::sleep(Duration::from_millis(300));
    let early = send(
        "mysql_table_page",
        &source,
        &next,
        json!({"direction":{"cancel_count":second}}),
    );
    std::thread::sleep(Duration::from_millis(300));
    let stopping = Instant::now();
    let stopped = send(
        "mysql_table_page",
        &source,
        &tab,
        json!({"direction":{"cancel_count":first}}),
    );
    let results =
        [&running, &waiting, &early, &stopped].map(|pending| pending.recv_timeout(wait).unwrap());
    let took = stopping.elapsed();
    println!(
        "{family} early Cancel: both reads ended after {took:?}: {:?}",
        results.each_ref().map(Result::is_ok)
    );
    assert!(
        cancelled(&results[0]) && cancelled(&results[1]),
        "{results:?}"
    );
    assert!(took < quick, "{took:?}");
    checkpoint(&dir, "early_stopped");
    invoke(
        &main,
        "mysql_table_close",
        json!({"source":source,"dataId":tab["dataId"]}),
    )
    .unwrap();

    // Cancel reaches a read while another tab's close waits for that tab's save, which
    // waits for a row lock. The save then rolls back, as on any close during a save.
    let mut saving = Tab {
        view: &main,
        source: source.clone(),
        snapshot: open(&source, &pages, "fixture_type_samples"),
    };
    saving.call(
        "mysql_table_page",
        json!({"direction":"refresh","readToken":token()}),
    );
    saving.stage("12345678901234567890.123456789012345682");
    let review = saving.review();
    let reader = open(&source, &pages, "fixture_gated");
    let read_token = token();
    let read = send(
        "mysql_table_page",
        &source,
        &reader,
        json!({"direction":"refresh","readToken":read_token}),
    );
    still(&read);
    checkpoint(&dir, "pend_read");
    checkpoint(&dir, "pend_hold");
    let apply = in_flight(
        &main,
        "mysql_table_apply",
        json!({"source":source,"dataId":saving.snapshot["dataId"],"reviewId":review}),
    );
    checkpoint(&dir, "pend_save");
    let close = in_flight(
        &main,
        "mysql_table_close",
        json!({"source":source,"dataId":saving.snapshot["dataId"]}),
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(close.try_recv().is_err(), "the close waits for the save");
    let cancelling = Instant::now();
    // The Cancel command itself is then refused as stale: the read's end moved the tab on.
    send(
        "mysql_table_page",
        &source,
        &reader,
        json!({"direction":{"cancel_count":read_token}}),
    )
    .recv_timeout(wait)
    .unwrap()
    .unwrap_err();
    let took = cancelling.elapsed();
    let result = read.recv_timeout(wait).unwrap();
    println!(
        "{family} Cancel during a pending close: returned after {took:?}; the read cancelled: {}",
        cancelled(&result)
    );
    assert!(cancelled(&result), "{result:?}");
    assert!(took < quick, "{took:?}");
    assert!(
        close.try_recv().is_err(),
        "the close still waits for the save"
    );
    checkpoint(&dir, "pend_cancelled");
    checkpoint(&dir, "pend_release");
    let closed = close.recv_timeout(wait).unwrap();
    let applied = apply.recv_timeout(wait).unwrap();
    println!("{family} pending close: {closed:?}; the save: {applied:?}");
    assert!(
        applied
            .as_ref()
            .map_or(true, |s| s["receipt"]["state"] != "committed"),
        "{applied:?}"
    );
    checkpoint(&dir, "pend_closed");
    invoke(
        &main,
        "mysql_table_close",
        json!({"source":source,"dataId":reader["dataId"]}),
    )
    .unwrap();

    // (b) Disconnecting.
    let tab = open(&source, &pages, "fixture_gated");
    let read = send(
        "mysql_table_page",
        &source,
        &tab,
        json!({"direction":"refresh","readToken":token()}),
    );
    still(&read);
    checkpoint(&dir, "disc_waiting");
    let closing = Instant::now();
    let disconnected = invoke(
        &main,
        "profile_disconnect",
        json!({"profileId":target["connectionId"],"sessionId":target["sessionId"]}),
    );
    let took = closing.elapsed();
    let result = read.recv_timeout(wait).unwrap();
    println!(
        "{family} disconnect: returned after {took:?} ({disconnected:?}); the read: {result:?}"
    );
    assert!(disconnected.is_ok(), "{disconnected:?}");
    assert!(result.is_err(), "{result:?}");
    assert!(took < quick, "{took:?}");
    checkpoint(&dir, "disc_stopped");

    // (c) Closing the workspace.
    let target = invoke(
        &main,
        "profile_connect_saved",
        json!({"profileId":target["connectionId"],"revision":target["connectionRevision"]}),
    )
    .unwrap()["target"]
        .clone();
    source = at(&target);
    pages = listed(&main, &source);
    let tab = open(&source, &pages, "fixture_gated");
    let read = send(
        "mysql_table_page",
        &source,
        &tab,
        json!({"direction":"refresh","readToken":token()}),
    );
    still(&read);
    checkpoint(&dir, "ws_waiting");
    let closing = Instant::now();
    let closed = invoke(&main, "workspace_close", json!({}));
    let took = closing.elapsed();
    let result = read.recv_timeout(wait).unwrap();
    println!(
        "{family} workspace close: returned after {took:?} ({closed:?}); the read: {result:?}"
    );
    assert!(closed.is_ok(), "{closed:?}");
    assert!(result.is_err(), "{result:?}");
    assert!(took < quick, "{took:?}");
    checkpoint(&dir, "ws_stopped");
    let states = journal();
    println!("{family} journal: {states:?}");
    // The tab close, the early Cancel's two reads, the read before the save, the read
    // cancelled during the close, the save, the disconnect and the workspace close.
    assert_eq!(
        states,
        [
            "table_browse cancelled",
            "table_browse cancelled",
            "table_browse cancelled",
            "table_browse completed",
            "table_browse cancelled",
            "table_apply failed",
            "table_browse cancelled",
            "table_browse cancelled",
        ]
    );
}

/// A replaced page's Table Data open, page read, catalog read and Apply are refused when
/// they arrive after the reload; the same requests from the current page are carried out.
/// The script counts rows holding the staged value on the server at each checkpoint.
#[test]
#[ignore = "requires scripts/check-mysql-table-desktop.py"]
fn a_replaced_pages_open_read_and_write_are_refused() {
    use crate::workbench_windows::page::tests::{invoke_as, refused};
    use crate::workspaces::MAIN_WINDOW;
    const STAGED: &str = "12345678901234567890.123456789012345677";
    let dir = std::path::PathBuf::from(std::env::var_os("DS_MYSQL_TABLE_IPC").unwrap());
    let engine = if fs::read_to_string(dir.join("family")).unwrap() == "mysql" {
        ProfileEngine::Mysql
    } else {
        ProfileEngine::Mariadb
    };
    let private = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(Profiles::new(private.path().into()))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .manage(crate::workbench_windows::WorkbenchWindows::default())
        .invoke_handler(crate::workbench_windows::authorize(
            tauri::generate_handler![
                crate::workbench_windows::page::workbench_page,
                profile_commands::profile_save,
                profile_commands::profile_connect,
                catalog::mysql_catalog_objects,
                t::mysql_table_open,
                t::mysql_table_page,
                edit::mysql_table_stage,
                edit::mysql_table_review,
                edit::mysql_table_apply,
            ],
        ))
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let load = || {
        crate::workbench_windows::page_loaded(app.handle(), MAIN_WINDOW);
        invoke_as(&main, None, "workbench_page", json!({}))
            .unwrap()
            .to_string()
    };
    let old = load();
    // `invoke` sends the window's current page number, as the current page does.
    let d = block_on(draft_as(&app, &dir, engine, false, "ds_table_writer"));
    let args = json!({"draftId":d.draft_id,"fields":d.fields});
    invoke(&main, "profile_save", args.clone()).unwrap();
    let target = invoke(&main, "profile_connect", args).unwrap()["target"].clone();
    let source = json!({"connectionId":target["connectionId"],"connectionRevision":target["connectionRevision"],"sessionId":target["sessionId"],"database":target["database"]});
    let listing = |page: Option<&str>| {
        let mut after = Value::Null;
        loop {
            let listing = invoke_as(
                &main,
                page,
                "mysql_catalog_objects",
                json!({"source":source,"after":after}),
            )?;
            if let Some(object) = listing["objects"]
                .as_array()
                .unwrap()
                .iter()
                .find(|object| object["name"] == "fixture_type_samples")
            {
                return Ok::<_, Value>((object["name"].clone(), listing["pageId"].clone()));
            }
            after = listing["nextAfter"].clone();
            assert!(!after.is_null());
        }
    };
    let open_args = |(name, page): &(Value, Value)| json!({"source":source,"objectName":name,"pageId":page,"requestId":Uuid::new_v4().to_string()});
    let object = listing(Some(&old)).unwrap();
    let mut tab = Tab {
        view: &main,
        source: source.clone(),
        snapshot: invoke_as(&main, Some(&old), "mysql_table_open", open_args(&object)).unwrap(),
    };
    // `Tab::call` sends the window's current number, which is still the old page's.
    tab.call("mysql_table_page", json!({"direction":"refresh"}));
    tab.stage(STAGED);
    let review = tab.review();
    let read = tab.args(json!({"direction":"refresh"}));

    // The window loads a new page. The old page's Apply, page read, catalog read and open
    // arrive after that.
    let new = load();
    assert_ne!(old, new);
    assert_eq!(
        invoke_as(
            &main,
            Some(&old),
            "mysql_table_apply",
            tab.args(json!({"reviewId":review}))
        ),
        Err(refused("mysql_table_apply", MAIN_WINDOW)),
        "write"
    );
    assert_eq!(
        invoke_as(&main, Some(&old), "mysql_table_page", read),
        Err(refused("mysql_table_page", MAIN_WINDOW)),
        "read"
    );
    assert_eq!(
        listing(Some(&old)),
        Err(refused("mysql_catalog_objects", MAIN_WINDOW)),
        "catalog read"
    );
    assert_eq!(
        invoke_as(&main, Some(&old), "mysql_table_open", open_args(&object)),
        Err(refused("mysql_table_open", MAIN_WINDOW)),
        "open"
    );
    // The script finds no row with the staged value.
    checkpoint(&dir, "gate_refused");

    // Negative control: the same open, read and write from the current page.
    let object = listing(Some(&new)).unwrap();
    let mut tab = Tab {
        view: &main,
        source: source.clone(),
        snapshot: invoke_as(&main, Some(&new), "mysql_table_open", open_args(&object)).unwrap(),
    };
    tab.call("mysql_table_page", json!({"direction":"refresh"}));
    tab.stage(STAGED);
    let review = tab.review();
    tab.call("mysql_table_apply", json!({"reviewId":review}));
    assert_eq!(
        tab.snapshot["receipt"]["state"], "committed",
        "{}",
        tab.snapshot
    );
    // The script finds the row with the staged value.
    checkpoint(&dir, "gate_applied");
}
