use crate::{
    MongoBrowser, Workbench, desktop_context, editor_commands::test_invoke as invoke, key_browser,
};
use datastratum_application::connection::ConnectionMode;
use datastratum_keyvalue::KeyEngine;
use rusqlite::Connection;
use serde_json::{Value, json};
use tauri::{Manager, WebviewWindowBuilder, test::mock_builder};

#[test]
#[ignore = "requires scripts/check-key-browser-desktop.py with a verified TLS fixture"]
fn live_page_ownership_and_reconnect() {
    let state = tempfile::tempdir().unwrap();
    let engine = match std::env::var("DS_KEY_TEST_ENGINE").unwrap().as_str() {
        "redis" => KeyEngine::Redis,
        "valkey" => KeyEngine::Valkey,
        _ => panic!("unexpected fixture engine"),
    };
    let mut workbench = Workbench::new(None);
    workbench.keys = Some(key_browser::KeyBrowser::new(
        engine,
        ConnectionMode::VerifiedTls,
        state.path().into(),
    ));
    let app = mock_builder()
        .manage(workbench)
        .manage(MongoBrowser::new(None))
        .invoke_handler(tauri::generate_handler![
            super::workbench_context,
            key_browser::key_scan_start,
            key_browser::key_scan_next,
            key_browser::key_inspect,
            key_browser::key_reopen
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let secondary = WebviewWindowBuilder::new(&app, "other", Default::default())
        .build()
        .unwrap();
    let target = &invoke(&main, "workbench_context", json!({})).unwrap()["target"];
    assert!(
        target["engine"]
            .as_str()
            .unwrap()
            .starts_with(engine.label())
    );
    assert_eq!(target["database"], "0");
    let id = &target["sessionId"];
    let first = json!({"sessionId":id,"generation":1});
    let inspect = |page: &Value, index: usize| json!({"sessionId":id,"generation":1,"pageId":page["pageId"],"index":index});
    let journal = Connection::open(state.path().join("activity.sqlite")).unwrap();
    let count = || {
        journal
            .query_row(
                "SELECT count(*) FROM operation WHERE action='key_scan'",
                [],
                |r| r.get::<_, u32>(0),
            )
            .unwrap()
    };
    assert_eq!(count(), 0);
    assert!(invoke(&secondary, "key_scan_start", first.clone()).is_err());
    assert!(
        invoke(
            &main,
            "key_scan_start",
            json!({"sessionId":"other","generation":1})
        )
        .is_err()
    );
    assert_eq!(count(), 0);
    let mut page = invoke(&main, "key_scan_start", first.clone()).unwrap();
    assert_eq!(
        invoke(&main, "key_scan_start", first.clone()).unwrap(),
        page
    );
    assert_eq!(count(), 1);
    let binary = json!(b"ds:fixture:bin:\0\xff".to_vec());
    let mut found = false;
    loop {
        let keys = page["keys"].as_array().unwrap();
        assert!(!keys.contains(&json!(b"db-one-only".to_vec())));
        if let Some(index) = keys.iter().position(|k| k == &binary) {
            let result = invoke(&main, "key_inspect", inspect(&page, index)).unwrap();
            assert_eq!(result["keyType"], json!({"kind":"value","value":"string"}));
            assert_eq!(result["ttl"], json!({"kind":"value","value":"-1"}));
            assert_eq!(
                result["value"],
                json!({"kind":"bytes","bytes":[0,255,65,13,10,128,0,127],"more":false})
            );
            found = true;
        }
        assert_eq!(
            invoke(&main, "key_inspect", inspect(&page, keys.len())).unwrap_err()["kind"],
            "stale"
        );
        if page["end"] == "complete" {
            break;
        }
        assert_eq!(page["end"], "more");
        assert!(page["batch"].as_u64().unwrap() < 20);
        let args = json!({"sessionId":id,"generation":1,"pageId":page["pageId"]});
        let next = invoke(&main, "key_scan_next", args.clone()).unwrap();
        assert_eq!(invoke(&main, "key_scan_next", args).unwrap(), next);
        assert_eq!(
            invoke(&main, "key_inspect", inspect(&page, 0)).unwrap_err()["kind"],
            "stale"
        );
        page = next;
    }
    assert!(found);
    assert_eq!(count(), page["batch"].as_u64().unwrap() as u32);
    assert!(count() > 1);
    assert!(invoke(&main, "key_scan_start", first.clone()).is_err());
    let refuse_completion =
        "CREATE TRIGGER stop_recording BEFORE INSERT ON event WHEN NEW.state='completed' AND
        (SELECT action FROM operation WHERE id=NEW.operation_id)='key_scan'
        BEGIN SELECT RAISE(ABORT,'fixture'); END";
    journal.execute_batch(refuse_completion).unwrap();
    let restart = json!({"sessionId":id,"generation":2});
    assert!(invoke(&main, "key_scan_start", restart.clone()).is_err());
    let before = count();
    journal
        .execute_batch("DROP TRIGGER stop_recording")
        .unwrap();
    assert_eq!(
        invoke(&main, "key_scan_start", restart).unwrap()["batch"],
        1
    );
    assert_eq!(count(), before);
    let fresh = invoke(&main, "key_reopen", json!({"sessionId":id})).unwrap();
    assert_ne!(fresh["sessionId"], *id);
    assert_eq!(fresh["connectionId"], target["connectionId"]);
    assert_eq!(
        invoke(&main, "key_reopen", json!({"sessionId":id})).unwrap(),
        fresh
    );
    assert_eq!(count(), before);
    assert_eq!(
        invoke(&main, "key_scan_start", first).unwrap_err()["kind"],
        "session_ended"
    );
    assert_eq!(
        invoke(
            &main,
            "key_scan_start",
            json!({"sessionId":fresh["sessionId"],"generation":1})
        )
        .unwrap()["batch"],
        1
    );
    let sessions:u32=journal.query_row("SELECT count(DISTINCT session_id) FROM operation WHERE action='key_scan' AND actor='desktop' AND revision=1 AND connection_id=?1",
        [target["connectionId"].as_str().unwrap()], |r|r.get(0)).unwrap();
    assert_eq!(sessions, 2);
    journal.execute_batch(refuse_completion).unwrap();
    let last = json!({"sessionId":fresh["sessionId"],"generation":2});
    assert!(invoke(&main, "key_scan_start", last).is_err());
    let workbench = app.state::<Workbench>();
    let keys = workbench.keys.as_ref().unwrap();
    assert!(tauri::async_runtime::block_on(keys.shutdown()).is_err());
    assert_eq!(
        invoke(&main, "key_reopen", json!({"sessionId":fresh["sessionId"]})).unwrap_err()["kind"],
        "session_ended"
    );
    journal
        .execute_batch("DROP TRIGGER stop_recording")
        .unwrap();
    tauri::async_runtime::block_on(keys.shutdown()).unwrap();
    let pending: u32 = journal
        .query_row(
            "SELECT count(*) FROM operation WHERE action='key_scan' AND state='running'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, 0);
    for marker in [
        b"ds:fixture:bin:".as_slice(),
        b"DS_KEY_PASSWORD_FILE",
        b"ds_reader",
        b"127.0.0.1",
    ] {
        let bytes = std::fs::read(state.path().join("activity.sqlite")).unwrap();
        assert!(!bytes.windows(marker.len()).any(|part| part == marker));
    }
}
