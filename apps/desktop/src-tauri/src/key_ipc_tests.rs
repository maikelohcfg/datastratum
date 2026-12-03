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
    workbench.keys =
        key_browser::KeyBrowser::new(engine, ConnectionMode::VerifiedTls, state.path().into());
    let app = mock_builder()
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            workbench,
            MongoBrowser::new(None),
        ))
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
    let workbench = app.state::<crate::workspaces::Workspaces>().sole();
    let keys = &workbench.keys;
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

#[test]
#[ignore = "requires scripts/check-key-profile-desktop.py with a private TLS fixture"]
fn live_saved_profile_route() {
    use crate::native_entry::EntryChoice;
    use crate::profile_commands;
    use crate::profiles::{Profiles, id};
    use datastratum_core::{ProfileFields, ProfileStorage};
    use datastratum_credentials::SecretValue;
    use datastratum_profiles::SelectedCa;
    use std::{env, fs, path::PathBuf};
    use tauri::async_runtime::block_on;
    let directory = tempfile::tempdir().unwrap();
    let profiles = Profiles::new(directory.path().into());
    let app = mock_builder()
        .manage(profiles.clone())
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .invoke_handler(tauri::generate_handler![
            super::workbench_context,
            profile_commands::profile_open,
            profile_commands::profile_test,
            profile_commands::profile_save,
            profile_commands::profile_connect,
            profile_commands::profile_disconnect,
            key_browser::key_scan_start,
            key_browser::key_inspect,
            key_browser::key_reopen
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let family = env::var("DS_KEY_TEST_ENGINE").unwrap();
    let open = invoke(&main, "profile_open", json!({"engine":family})).unwrap();
    let draft = id(open["draftId"].as_str().unwrap()).unwrap();
    let args = |f: &ProfileFields| json!({"draftId":draft.to_string(),"fields":f});
    let mut fields: ProfileFields = serde_json::from_value(open["fields"].clone()).unwrap();
    assert_eq!((fields.port, fields.database.as_str()), (6379, "0"));
    fields.port = env::var("DS_KEY_PORT").unwrap().parse().unwrap();
    fields.host = "127.0.0.1".into();
    fields.username = env::var("DS_KEY_USERNAME").unwrap();
    fields.name = "Saved ACL reader".into();
    fields.database = "1".into();
    fields.storage = ProfileStorage::Session;
    let cert = SelectedCa::read(&PathBuf::from(env::var_os("DS_KEY_CA_FILE").unwrap())).unwrap();
    let file = fs::read(env::var_os("DS_KEY_PASSWORD_FILE").unwrap()).unwrap();
    let secret = SecretValue::new(file.strip_suffix(b"\n").unwrap().to_vec());
    fields = block_on(profiles.run(move |r| {
        let selected = r.select_ca(draft, fields, cert)?.fields;
        Ok(r.accept_entry(
            draft,
            selected,
            Some(EntryChoice {
                secret,
                storage: ProfileStorage::Session,
            }),
        )?
        .fields)
    }))
    .unwrap();
    let test = invoke(&main, "profile_test", args(&fields)).unwrap();
    assert_eq!(test["status"], "ok");
    assert_eq!(test["keyIdentity"]["engine"], family);
    if fields.username == "ds_noinfo" {
        assert!(test["keyIdentity"]["version"].is_null());
    } else {
        assert!(test["keyIdentity"]["version"].is_string());
    }
    let saved = invoke(&main, "profile_save", args(&fields)).unwrap();
    let owner = saved["profileId"].as_str().unwrap();
    assert_eq!(
        invoke(&main, "workbench_context", json!({})).unwrap()["state"],
        "disconnected"
    );
    let ctx = invoke(&main, "profile_connect", args(&fields)).unwrap();
    let target = &ctx["target"];
    assert_eq!(target["environmentLaunched"], false);
    assert_eq!(target["database"], "1");
    assert_eq!(target["keyUsername"], fields.username);
    assert_eq!(target["connectionId"], owner);
    assert_eq!(target["connectionRevision"], 1);
    assert!(invoke(&main, "profile_save", args(&fields)).is_err());
    assert!(invoke(&main, "profile_connect", args(&fields)).is_err());
    let journal = Connection::open(directory.path().join("activity.sqlite")).unwrap();
    let scans = || {
        journal
            .query_row(
                "SELECT count(*) FROM operation WHERE action='key_scan'",
                [],
                |r| r.get::<_, u32>(0),
            )
            .unwrap()
    };
    assert_eq!(scans(), 0);
    let first = |session: &Value| json!({"sessionId":session,"generation":1});
    let before = &target["sessionId"];
    let page = invoke(&main, "key_scan_start", first(before)).unwrap();
    assert_eq!(page["keys"], json!([b"db-one-only".to_vec()]));
    let key = |session: &Value, page: &Value| json!({"sessionId":session,"generation":1,"pageId":page["pageId"],"index":0});
    let value = invoke(&main, "key_inspect", key(before, &page)).unwrap();
    assert_eq!(value["value"]["bytes"], json!(b"hidden".to_vec()));
    assert!(
        invoke(
            &main,
            "profile_disconnect",
            json!({"profileId":owner,"sessionId":uuid::Uuid::new_v4().to_string()})
        )
        .is_err()
    );
    // Reopen resolves saved credentials and selects the saved DB on a new socket.
    // If the ACL changed, preserve its exact command code and leave the original scan retired.
    let bridge = PathBuf::from(env::var_os("DS_PROFILE_TEST_CONTROL").unwrap());
    let checkpoint = |name: &str| {
        fs::write(bridge.join(format!("{name}.request")), []).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !bridge.join(format!("{name}.ok")).is_file() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    checkpoint("deny-select");
    let failed = invoke(&main, "key_reopen", json!({"sessionId":before})).unwrap_err();
    assert_eq!(failed["kind"], "denied");
    assert_eq!(failed["code"], "NOPERM");
    assert_eq!(scans(), 1);
    checkpoint("grant-select");
    let fresh = invoke(&main, "key_reopen", json!({"sessionId":before})).unwrap();
    assert_eq!(fresh["connectionId"], owner);
    assert_ne!(fresh["sessionId"], *before);
    assert_eq!(scans(), 1);
    assert!(invoke(&main, "key_inspect", key(before, &page)).is_err());
    invoke(
        &main,
        "profile_disconnect",
        json!({"profileId":owner,"sessionId":fresh["sessionId"]}),
    )
    .unwrap();
    assert_eq!(
        invoke(&main, "workbench_context", json!({})).unwrap()["state"],
        "disconnected"
    );
    let pinned = invoke(&main, "profile_connect", args(&fields)).unwrap();
    let session = &pinned["target"]["sessionId"];
    let page = invoke(&main, "key_scan_start", first(session)).unwrap();
    assert_eq!(page["keys"], json!([b"db-one-only".to_vec()]));
    let other = Profiles::new(directory.path().into());
    let profile = id(owner).unwrap();
    block_on(other.run(move |r| {
        let edit = r.open(Some(profile))?;
        let mut f = edit.fields;
        f.name = "Renamed elsewhere".into();
        r.save(id(&edit.draft_id)?, f)
    }))
    .unwrap();
    assert!(invoke(&main, "key_inspect", key(session, &page)).is_err());
    assert!(invoke(&main, "key_reopen", json!({"sessionId":session})).is_err());
    assert_eq!(
        invoke(&main, "workbench_context", json!({})).unwrap(),
        json!({"state":"profile_closed","changed":true})
    );
    assert!(invoke(&main, "profile_connect", args(&fields)).is_err());
}
