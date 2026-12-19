//! A replaced page's PostgreSQL open, reads and write are refused when they arrive after
//! the reload; the same requests from the current page are carried out.
//!
//! Commands go through the packaged IPC ACLs as the WebView sends them. The mock runtime
//! raises no page-load events, so the test calls the handler `main.rs` installs for them
//! (`page_loaded`) where Tauri would.
use super::*;
use crate::{
    desktop_context,
    profiles::Profiles,
    workbench_windows::page::tests::{invoke_as, refused},
};
use datastratum_application::connection::connect_from_environment;
use datastratum_core::{Row, TableQuery, Value as Cell};
use datastratum_postgres::{Event, PageLimits, Session};
use serde_json::{Value, json};
use std::{
    future::ready,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    thread,
};
use tauri::{WebviewWindowBuilder, test::mock_builder};

fn sql(session: &mut Session, query: &str) -> Vec<Row> {
    tauri::async_runtime::block_on(async {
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
    })
}

fn written(admin: &mut Session, schema: &str) -> String {
    match sql(
        admin,
        &format!("SELECT count(*)::text FROM {schema}.source WHERE id = 100"),
    )
    .as_slice()
    {
        [row] => match row.as_slice() {
            [Cell::Text(count)] => count.clone(),
            other => panic!("unexpected cell {other:?}"),
        },
        other => panic!("unexpected rows {other:?}"),
    }
}

#[test]
#[ignore = "requires the DataStratum development PostgreSQL fixture"]
fn a_replaced_pages_postgres_open_reads_and_write_are_refused() {
    let mut admin =
        tauri::async_runtime::block_on(connect_from_environment(ConnectionMode::LoopbackFixture))
            .unwrap()
            .0;
    let schema = format!("ds_page_gate_{}", Uuid::new_v4().simple());
    for statement in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.source (id integer PRIMARY KEY)"),
        format!("INSERT INTO {schema}.source SELECT pg_catalog.generate_series(1, 10)"),
    ] {
        sql(&mut admin, &statement);
    }
    let proof = catch_unwind(AssertUnwindSafe(|| proof(&mut admin, &schema)));
    sql(&mut admin, &format!("DROP SCHEMA {schema} CASCADE"));
    if let Err(panic) = proof {
        resume_unwind(panic);
    }
}

fn proof(admin: &mut Session, schema: &str) {
    let private = tempfile::tempdir().unwrap();
    let shared = Shared::default();
    let first = launch_pair(
        &shared,
        Some((ConnectionMode::LoopbackFixture, private.path().join("dev"))),
        None,
    );
    let app = mock_builder()
        .manage(Profiles::new(private.path().join("profiles")))
        .manage(Workspaces::new(shared, first))
        .manage(crate::workbench_windows::WorkbenchWindows::default())
        .manage(crate::LaunchMode {
            smoke_test: false,
            connected_smoke: false,
        })
        .invoke_handler(crate::workbench_windows::authorize(
            tauri::generate_handler![
                crate::workbench_windows::page::workbench_page,
                crate::workbench_context,
                crate::schema_objects,
                crate::table_commands::table_open,
                crate::table_commands::table_page,
                crate::editor_commands::editor_open,
                crate::editor_commands::editor_start,
                crate::editor_commands::editor_cancel,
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
    let call = |page: &str, command: &str, args: Value| invoke_as(&main, Some(page), command, args);
    let old = load();
    let context = call(&old, "workbench_context", json!({})).unwrap();
    let session = context["target"]["sessionId"].as_str().unwrap().to_owned();
    // Explorer reads the session's own schema.
    let explored = context["target"]["schema"].clone();
    let objects = json!({"sessionId": session, "schema": explored, "after": null, "limit": 100});
    let open = json!({"sessionId": session, "requestId": Uuid::new_v4().to_string(),
        "schema": schema, "name": "source"});
    let tab = call(&old, "table_open", open.clone()).unwrap()["tabId"].clone();
    let read = json!({"sessionId": session, "tabId": tab, "requestId": Uuid::new_v4().to_string(),
        "query": TableQuery { limit: 100, ..TableQuery::default() }, "count": false});
    let editor =
        call(&old, "editor_open", json!({"sessionId": session})).unwrap()["editorId"].clone();
    let write = |editor: &Value| {
        json!({"sessionId": session, "editorId": editor, "requestId": Uuid::new_v4().to_string(),
            "source": format!("INSERT INTO {schema}.source VALUES (100)"),
            "start": 0, "end": 0, "scope": "all", "timeLimitSeconds": 0})
    };

    // The window loads a new page. The old page's requests arrive after that.
    let new = load();
    for (command, args, what) in [
        ("editor_start", write(&editor), "write"),
        ("table_page", read.clone(), "Data tab read"),
        ("schema_objects", objects.clone(), "catalog read"),
        ("table_open", open.clone(), "Data tab open"),
        ("editor_open", json!({"sessionId": session}), "editor open"),
    ] {
        assert_eq!(
            call(&old, command, args),
            Err(refused(command, MAIN_WINDOW)),
            "{what}"
        );
    }
    thread::sleep(Duration::from_secs(1));
    assert_eq!(
        written(admin, schema),
        "0",
        "the refused write sent nothing"
    );
    // A stop from the old page is still carried out; the editor answers for itself.
    assert_ne!(
        call(
            &old,
            "editor_cancel",
            json!({"sessionId": session, "editorId": editor, "runId": Uuid::new_v4().to_string()})
        ),
        Err(refused("editor_cancel", MAIN_WINDOW))
    );

    // Negative control: the same requests from the current page are carried out.
    let objects = call(&new, "schema_objects", objects);
    let objects = objects.expect("schema_objects from the current page");
    assert_eq!(objects["schema"], explored, "{objects}");
    let mut open = open;
    open["requestId"] = json!(Uuid::new_v4().to_string());
    let tab = call(&new, "table_open", open).unwrap()["tabId"].clone();
    let mut read = read;
    read["tabId"] = tab;
    let page = call(&new, "table_page", read).unwrap();
    assert!(page.to_string().contains("\"10\""), "{page}");
    let editor =
        call(&new, "editor_open", json!({"sessionId": session})).unwrap()["editorId"].clone();
    call(&new, "editor_start", write(&editor)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while written(admin, schema) != "1" {
        assert!(
            Instant::now() < deadline,
            "the current page's write never committed"
        );
        thread::sleep(Duration::from_millis(100));
    }
    println!(
        "old page {old}: write, reads and opens refused, nothing written; page {new}: all carried out"
    );
}
