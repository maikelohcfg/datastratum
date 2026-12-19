//! Quitting stops a MySQL or MariaDB Data tab read on the server before the process ends.
//! `scripts/check-mysql-table-exit.py` holds the named lock the read waits for and looks at
//! the server after this process has ended, as the app's own exit ends it.
use crate::{
    MongoBrowser, Workbench, desktop_context,
    editor_commands::test_invoke as invoke,
    mysql_profile_tests::draft_as,
    profile_commands,
    profiles::Profiles,
    workbench::{catalog, mysql_tables as t},
};
use datastratum_core::ProfileEngine;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use tauri::{WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};
use uuid::Uuid;

fn checkpoint(dir: &Path, name: &str) {
    fs::write(dir.join(name), []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    while !dir.join(format!("{name}.ok")).exists() {
        assert!(Instant::now() < deadline, "checkpoint {name}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "requires scripts/check-mysql-table-exit.py"]
fn quitting_stops_a_data_tab_read() {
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
            catalog::mysql_catalog_objects,
            t::mysql_table_open,
            t::mysql_table_page,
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
    let source = json!({"connectionId":target["connectionId"],"connectionRevision":target["connectionRevision"],"sessionId":target["sessionId"],"database":target["database"]});
    let mut after = Value::Null;
    let page_id = loop {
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
            .any(|object| object["name"] == "fixture_gated")
        {
            break listing["pageId"].clone();
        }
        after = listing["nextAfter"].clone();
        assert!(!after.is_null(), "fixture_gated is listed");
    };
    let gated = invoke(
        &main,
        "mysql_table_open",
        json!({"source":source,"objectName":"fixture_gated","pageId":page_id,"requestId":Uuid::new_v4().to_string()}),
    )
    .unwrap();
    checkpoint(&dir, "exit_hold");
    // The tab's first read waits for the named lock the script holds.
    let view = main.clone();
    let read_args = json!({"source":source,"dataId":gated["dataId"],"version":gated["version"],"direction":"refresh","readToken":Uuid::new_v4().to_string()});
    std::thread::spawn(move || {
        let _ = invoke(&view, "mysql_table_page", read_args);
    });
    checkpoint(&dir, "exit_waiting");
    let started = Instant::now();
    crate::workbench_windows::exiting(app.handle());
    let took = started.elapsed();
    println!("{family} exit: exiting() returned after {took:?}");
    fs::write(dir.join("exited"), format!("{took:?}")).unwrap();
    // As the app ends at quit on macOS: no destructors run.
    std::process::exit(0);
}
