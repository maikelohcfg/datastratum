use super::{
    MongoBrowser, Workbench, desktop_context, editor_commands::test_invoke as invoke, mongo_browser,
};
use datastratum_application::connection::ConnectionMode;
use serde_json::{Value, json};
use tauri::{Manager, WebviewWindowBuilder, test::mock_builder};

#[test]
#[ignore = "requires the authenticated MongoDB TLS fixture"]
fn live_saved_profile_revision() {
    use crate::{native_entry::EntryChoice, profile_commands as commands, profiles::Profiles};
    use datastratum_core::{ProfileFields, ProfileStorage};
    use datastratum_credentials::SecretValue;
    use datastratum_profiles::{ProfileStore, SelectedCa};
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
            commands::profile_open,
            commands::profile_test,
            commands::profile_save,
            commands::profile_connect,
            commands::profile_disconnect,
            mongo_browser::mongo_open,
            mongo_browser::mongo_next,
            mongo_browser::mongo_inspect
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let draft = invoke(
        &main,
        "profile_open",
        json!({"engine":"mongodb","profileId":null}),
    )
    .unwrap();
    let draft_id = super::profiles::id(draft["draftId"].as_str().unwrap()).unwrap();
    let mut fields: ProfileFields = serde_json::from_value(draft["fields"].clone()).unwrap();
    fields.name = "Session fixture".into();
    fields.host = env::var("DS_MONGO_HOST").unwrap();
    fields.port = env::var("DS_MONGO_PORT").unwrap().parse().unwrap();
    fields.database = env::var("DS_MONGO_DATABASE").unwrap();
    fields.username = env::var("DS_MONGO_USERNAME").unwrap();
    fields.mongo.as_mut().unwrap().auth_database =
        Some(env::var("DS_MONGO_AUTH_DATABASE").unwrap());
    fields.storage = ProfileStorage::Session;
    let selected = PathBuf::from(env::var_os("DS_MONGO_CA_FILE").unwrap());
    let password = fs::read_to_string(env::var_os("DS_MONGO_PASSWORD_FILE").unwrap()).unwrap();
    let stage = |fields: ProfileFields, ca: &std::path::Path, password: &str| {
        let cert = SelectedCa::read(ca).unwrap();
        let secret = SecretValue::new(password.trim_end_matches(['\r', '\n']).as_bytes().to_vec());
        block_on(profiles.run(move |r| {
            let fields = r.select_ca(draft_id, fields, cert)?.fields;
            Ok(r.accept_entry(
                draft_id,
                fields,
                Some(EntryChoice {
                    secret,
                    storage: ProfileStorage::Session,
                }),
            )?
            .fields)
        }))
        .unwrap()
    };
    let args = |fields: &ProfileFields| json!({"draftId": draft_id.to_string(), "fields": fields});
    fields = stage(fields, &selected.with_file_name("unrelated.crt"), &password);
    assert_eq!(
        invoke(&main, "profile_test", args(&fields)).unwrap()["status"],
        "tls_error"
    );
    fields = stage(fields, &selected, "intentionally-incorrect");
    let check = invoke(&main, "profile_test", args(&fields)).unwrap();
    assert_eq!(check["status"], "auth_error");
    assert_eq!(check["serverCode"], 18);
    fields = stage(fields, &selected, &password);
    assert_eq!(
        invoke(&main, "profile_test", args(&fields)).unwrap()["status"],
        "ok"
    );
    assert_eq!(
        invoke(&main, "workbench_context", json!({})).unwrap()["state"],
        "disconnected"
    );
    let first = invoke(&main, "profile_save", args(&fields)).unwrap();
    let owner = super::profiles::id(first["profileId"].as_str().unwrap()).unwrap();
    fields.name = "Renamed session fixture".into();
    let saved = invoke(&main, "profile_save", args(&fields)).unwrap();
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["credentialAttached"], true);
    let context = invoke(&main, "profile_connect", args(&fields)).unwrap();
    let target = &context["target"];
    assert_eq!(target["environmentLaunched"], false);
    assert_eq!(target["connectionRevision"], 2);
    assert_eq!(target["connectionId"], owner.to_string());
    assert_eq!(
        invoke(&main, "workbench_context", json!({})).unwrap(),
        context
    );
    assert!(invoke(&main, "profile_connect", args(&fields)).is_err());
    assert!(invoke(&main, "profile_save", args(&fields)).is_err());
    let session = &target["sessionId"];
    let open = json!({"sessionId":session,"slot":"collection","generation":1,"collection":"multi_batch","filter":null,"limit":1});
    let page = invoke(&main, "mongo_open", open.clone()).unwrap();
    let inspect = json!({"sessionId":session,"generation":1,"pageId":page["pageId"],"index":0,"fieldOffset":0});
    assert!(invoke(&main, "mongo_inspect", inspect.clone()).is_ok());
    let log = rusqlite::Connection::open(directory.path().join("activity.sqlite")).unwrap();
    let result: (String, u32) = log
        .query_row(
            "SELECT connection_id,revision FROM operation WHERE action='document_browse'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(result, (owner.to_string(), 2));
    let mut another = ProfileStore::open(&directory.path().join("profiles.sqlite")).unwrap();
    fields.name = "Saved from a second desktop".into();
    another
        .save(Some((owner, 2)), fields.clone(), None)
        .unwrap();
    // Cached results must expire even if the window has not polled its context.
    assert_eq!(
        invoke(&main, "mongo_inspect", inspect).unwrap_err()["kind"],
        "stale"
    );
    assert_eq!(
        invoke(&main, "mongo_open", open).unwrap_err()["kind"],
        "stale"
    );
    assert_eq!(
        invoke(&main, "workbench_context", json!({})).unwrap(),
        json!({"state":"profile_closed","changed":true})
    );
    assert!(invoke(&main, "profile_connect", args(&fields)).is_err());
}

#[test]
fn launcher_requires_an_explicit_connection_and_one_supported_engine() {
    let selected = |args: &[&str], connected| {
        super::launcher_engine(
            &args
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>(),
            connected,
        )
    };
    assert_eq!(selected(&[], true), Ok(super::LauncherEngine::Postgres));
    assert_eq!(
        selected(&["--connect-env", "--engine", "mongodb"], true),
        Ok(super::LauncherEngine::Mongo)
    );
    assert_eq!(
        selected(&["--engine=postgresql"], true),
        Ok(super::LauncherEngine::Postgres)
    );
    for (arg, engine) in [
        ("--engine=redis", datastratum_keyvalue::KeyEngine::Redis),
        ("--engine=valkey", datastratum_keyvalue::KeyEngine::Valkey),
    ] {
        assert_eq!(
            selected(&[arg], true),
            Ok(super::LauncherEngine::Keys(engine))
        );
    }
    for args in [
        &["--engine"][..],
        &["--engine=unknown"],
        &["--engine=mongodb", "--engine=postgresql"],
    ] {
        assert!(selected(args, true).is_err());
    }
    assert!(selected(&["--engine=mongodb"], false).is_err());
}

#[test]
#[ignore = "requires the authenticated check-mongo-browse TLS fixture"]
fn live_cursor_ownership() {
    let state = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(Some((ConnectionMode::VerifiedTls, state.path().into()))),
        ))
        .invoke_handler(tauri::generate_handler![
            super::workbench_context,
            mongo_browser::mongo_open,
            mongo_browser::mongo_next,
            mongo_browser::mongo_turn,
            mongo_browser::mongo_cancel,
            mongo_browser::mongo_close,
            mongo_browser::mongo_inspect
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "secondary", Default::default())
        .build()
        .unwrap();
    let context = invoke(&main, "workbench_context", json!({})).unwrap();
    let owner = &context["target"]["sessionId"];
    assert_eq!(context["target"]["engine"], "MongoDB");
    let open = |generation, name| {
        json!({"sessionId":owner,"slot":"collection","generation":generation,
        "collection":name,"filter":null,"limit":1})
    };
    let next = |generation, page: &Value| json!({"sessionId":owner,"slot":"collection","generation":generation,"pageId":page["pageId"]});
    let inspect = |generation, page: &Value| json!({"sessionId":owner,"generation":generation,"pageId":page["pageId"],"index":0,"fieldOffset":0});
    let stale = |result: Result<Value, Value>| assert_eq!(result.unwrap_err()["kind"], "stale");

    // A second window, an obsolete target and a guessed page cannot read the native result.
    assert!(invoke(&other, "mongo_open", open(1, "activity")).is_err());
    let mut wrong = open(1, "activity");
    wrong["sessionId"] = json!(uuid::Uuid::new_v4().to_string());
    stale(invoke(&main, "mongo_open", wrong));
    let first = invoke(&main, "mongo_open", open(1, "activity")).unwrap();
    assert_eq!(
        first,
        invoke(&main, "mongo_open", open(1, "activity")).unwrap()
    );
    assert_eq!(first["sessionId"], *owner);
    assert_eq!(
        first["data"]["documents"][0]["id"],
        "000000000000000000000001"
    );
    let detail = invoke(&main, "mongo_inspect", inspect(1, &first)).unwrap();
    let kind = |name| {
        detail["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|field| field["name"] == name)
            .unwrap()["nativeType"]
            .clone()
    };
    assert_eq!(kind("literal"), "Document");
    assert_eq!(kind("numeric"), "Int64");
    assert_eq!(kind("opaque"), "Binary");
    let second = invoke(&main, "mongo_next", next(1, &first)).unwrap();
    assert_eq!(
        second["data"]["documents"][0]["id"],
        "000000000000000000000002"
    );
    assert_eq!(
        second,
        invoke(&main, "mongo_next", next(1, &first)).unwrap()
    );
    stale(invoke(&main, "mongo_inspect", inspect(1, &first)));

    // Keyed turns: back to the start, the end without a count, an exact count and a key.
    let turn = |page: &Value, turn: Value| {
        invoke(
            &main,
            "mongo_turn",
            json!({"sessionId":owner,"generation":1,"pageId":page["pageId"],"turn":turn,
                "token":uuid::Uuid::new_v4().to_string()}),
        )
    };
    let id = |page: &Value| page["data"]["documents"][0]["id"].clone();
    let back = turn(&second, json!("previous")).unwrap();
    assert_eq!(id(&back), "000000000000000000000001");
    assert_eq!(back["data"]["hasPrevious"], false);
    assert_eq!(back["data"]["rowStart"], 0);
    stale(turn(&second, json!("next")));
    // A small collection is counted on opening, so Last is placed at once.
    let total: u64 = back["data"]["rowCount"].as_str().unwrap().parse().unwrap();
    assert!(total >= 2);
    let last = turn(&back, json!("last")).unwrap();
    assert_eq!(last["data"]["fromEnd"], false);
    assert_eq!(last["data"]["end"], "exhausted");
    assert_eq!(last["data"]["hasPrevious"], true);
    assert_eq!(last["data"]["rowStart"], total - 1);
    let counted = turn(&last, json!("count")).unwrap();
    assert_eq!(counted["pageId"], last["pageId"]);
    assert_eq!(counted["data"]["rowCount"], back["data"]["rowCount"]);
    let key = turn(
        &counted,
        json!({"key": "{\"$oid\":\"000000000000000000000002\"}"}),
    )
    .unwrap();
    assert_eq!(id(&key), "000000000000000000000002");
    assert_eq!(key["data"]["hasPrevious"], true);
    assert!(invoke(&main, "mongo_inspect", inspect(1, &key)).is_ok());
    let missing = turn(
        &key,
        json!({"key": "{\"$oid\":\"ffffffffffffffffffffffff\"}"}),
    )
    .unwrap_err();
    assert_eq!(missing["kind"], "read");
    // A failed key keeps the page and the read.
    assert!(invoke(&main, "mongo_inspect", inspect(1, &key)).is_ok());
    invoke(
        &main,
        "mongo_cancel",
        json!({"sessionId":owner,"token":uuid::Uuid::new_v4().to_string()}),
    )
    .unwrap();

    let fresh = invoke(&main, "mongo_open", open(2, "activity")).unwrap();
    assert_ne!(first["pageId"], fresh["pageId"]);
    stale(invoke(&main, "mongo_open", open(1, "activity")));
    let _ = invoke(
        &main,
        "mongo_close",
        json!({"sessionId":owner,"generation":1,"slot":"collection"}),
    );
    assert!(invoke(&main, "mongo_inspect", inspect(2, &fresh)).is_ok());
    invoke(
        &main,
        "mongo_close",
        json!({"sessionId":owner,"generation":2,"slot":"collection"}),
    )
    .unwrap();
    stale(invoke(&main, "mongo_inspect", inspect(2, &fresh)));
    stale(invoke(&main, "mongo_open", open(2, "activity")));
    let _ = tauri::async_runtime::block_on(
        app.state::<crate::workspaces::Workspaces>()
            .sole()
            .mongo
            .shutdown(),
    );
}

/// Opening a collection has no time limit when the window sends a token: on the fixture's
/// `slow_reads` collection, held by the test hook, it runs past the old 8 s server and
/// 10 s client limits until Cancel, and the collection can be opened again. An open
/// without a token keeps those limits. Cancel then Close, as the window sends them, and
/// disconnect do not wait behind a read. Two overlapping reads stay reachable, and a
/// Cancel that arrives before its open registers still stops it. Views are refused.
#[test]
#[ignore = "requires the authenticated check-mongo-browse TLS fixture"]
fn live_collection_open_runs_until_cancelled_and_keeps_its_bound() {
    use std::time::{Duration, Instant};
    datastratum_mongodb::keyset::install_slow_read(|collection| collection == "slow_reads");
    let state = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(Some((ConnectionMode::VerifiedTls, state.path().into()))),
        ))
        .invoke_handler(tauri::generate_handler![
            super::workbench_context,
            mongo_browser::mongo_open,
            mongo_browser::mongo_next,
            mongo_browser::mongo_cancel,
            mongo_browser::mongo_close
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let context = invoke(&main, "workbench_context", json!({})).unwrap();
    let owner = context["target"]["sessionId"].clone();
    let open_named = |collection: &str, generation: u32, token: Option<&str>| {
        let mut args = json!({"sessionId":owner,"slot":"collection","generation":generation,
            "collection":collection,"filter":null,"limit":1});
        if let Some(token) = token {
            args["token"] = json!(token);
        }
        invoke(&main, "mongo_open", args)
    };
    let open = |generation: u32, token: Option<&str>| open_named("slow_reads", generation, token);
    let cancel = |token: &str| {
        invoke(
            &main,
            "mongo_cancel",
            json!({"sessionId":owner,"token":token}),
        )
    };
    // Runs the open and, `after` it started, `then` from another thread.
    let race = |generation: u32,
                token: Option<&str>,
                after: Duration,
                then: &(dyn Fn() -> Result<Value, Value> + Sync)| {
        std::thread::scope(|threads| {
            let started = Instant::now();
            let other = threads.spawn(move || {
                std::thread::sleep(after);
                let sent = Instant::now();
                (then(), sent.elapsed())
            });
            let opened = open(generation, token);
            let elapsed = started.elapsed();
            let (other, took) = other.join().unwrap();
            (opened, elapsed, other, took)
        })
    };

    // With a token: still running past the old limits, then cancelled, and retried.
    let past = Duration::from_secs(11);
    let token = uuid::Uuid::new_v4().to_string();
    let (opened, elapsed, cancelled, _) = race(1, Some(&token), past, &|| cancel(&token));
    let error = opened.unwrap_err();
    cancelled.unwrap();
    assert!(elapsed >= past, "{elapsed:?}");
    assert!(elapsed < past + Duration::from_secs(8), "{elapsed:?}");
    assert!(
        error["message"].as_str().unwrap().contains("cancelled"),
        "{error}"
    );

    // Without a token: the old limits, 8 s on the server and 10 s in the client.
    let started = Instant::now();
    let error = open(2, None).unwrap_err();
    let elapsed = started.elapsed();
    assert_eq!(error["kind"], "timeout", "{error}");
    assert!(
        elapsed >= Duration::from_secs(7) && elapsed < Duration::from_secs(12),
        "{elapsed:?}"
    );

    // Cancel then Close, as the window sends them when a tab closes during a read.
    let token = uuid::Uuid::new_v4().to_string();
    let (opened, elapsed, closed, took) = race(3, Some(&token), Duration::from_secs(1), &|| {
        cancel(&token)?;
        invoke(
            &main,
            "mongo_close",
            json!({"sessionId":owner,"generation":3,"slot":"collection"}),
        )
    });
    assert!(opened.is_err());
    closed.unwrap();
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(elapsed < Duration::from_secs(6), "{elapsed:?}");

    // Two overlapping opens, as a reopen sends them: the second registers while the first
    // holds the slot, and Cancel still reaches the first, then the second.
    let (first, second) = (
        uuid::Uuid::new_v4().to_string(),
        uuid::Uuid::new_v4().to_string(),
    );
    let started = Instant::now();
    std::thread::scope(|threads| {
        let a = threads.spawn(|| (open(5, Some(&first)), started.elapsed()));
        std::thread::sleep(Duration::from_secs(1));
        let b = threads.spawn(|| (open(6, Some(&second)), started.elapsed()));
        std::thread::sleep(Duration::from_secs(1));
        cancel(&first).unwrap();
        let (a, a_took) = a.join().unwrap();
        assert!(
            a.unwrap_err()["message"]
                .as_str()
                .unwrap()
                .contains("cancelled")
        );
        assert!(
            a_took < Duration::from_secs(5),
            "the first read ended at {a_took:?}"
        );
        std::thread::sleep(Duration::from_secs(1));
        assert!(
            !b.is_finished(),
            "the second read runs once the first ended"
        );
        cancel(&second).unwrap();
        let (b, b_took) = b.join().unwrap();
        assert!(
            b.unwrap_err()["message"]
                .as_str()
                .unwrap()
                .contains("cancelled")
        );
        assert!(
            b_took < Duration::from_secs(8),
            "the second read ended at {b_took:?}"
        );
    });

    // A Cancel that arrives before its open registers is kept: the open ends at once.
    let early = uuid::Uuid::new_v4().to_string();
    cancel(&early).unwrap();
    let started = Instant::now();
    let error = open(7, Some(&early)).unwrap_err();
    assert!(
        error["message"].as_str().unwrap().contains("cancelled"),
        "{error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );

    // A view is refused before any read: its _id need not be unique.
    let error = open_named("view_should_stay_hidden", 8, None).unwrap_err();
    assert_eq!(error["kind"], "unavailable", "{error}");
    assert!(
        error["message"].as_str().unwrap().contains("view"),
        "{error}"
    );

    // A replaced page cannot name its reads. `page_loaded` stops them at once, one
    // running and one waiting for the slot, and closes the catalog page the old page
    // left open. What the new page opens afterwards is kept.
    let catalog = |generation: u32| {
        invoke(
            &main,
            "mongo_open",
            json!({"sessionId":owner,"slot":"catalog","generation":generation,
                "collection":null,"filter":null,"limit":1}),
        )
    };
    let next = |generation: u32, page: &Value| {
        invoke(
            &main,
            "mongo_next",
            json!({"sessionId":owner,"slot":"catalog","generation":generation,
                "pageId":page["pageId"]}),
        )
    };
    let old_catalog = catalog(1).unwrap();
    let old_catalog = next(1, &old_catalog).unwrap();
    let started = Instant::now();
    std::thread::scope(|threads| {
        let a = threads.spawn(|| {
            (
                open(20, Some(&uuid::Uuid::new_v4().to_string())),
                started.elapsed(),
            )
        });
        std::thread::sleep(Duration::from_secs(1));
        let b = threads.spawn(|| {
            (
                open(21, Some(&uuid::Uuid::new_v4().to_string())),
                started.elapsed(),
            )
        });
        std::thread::sleep(Duration::from_secs(1));
        let reloaded = Instant::now();
        crate::workbench_windows::page_loaded(app.handle(), "main");
        let took = reloaded.elapsed();
        let (a, a_took) = a.join().unwrap();
        let (b, b_took) = b.join().unwrap();
        eprintln!(
            "reload: page_loaded returned in {took:?}; reads ended at {a_took:?} and {b_took:?}"
        );
        assert!(took < Duration::from_millis(100), "{took:?}");
        for read in [a, b] {
            let error = read.unwrap_err();
            assert!(
                error["message"].as_str().unwrap().contains("cancelled"),
                "{error}"
            );
        }
        assert!(a_took < Duration::from_secs(6), "{a_took:?}");
        assert!(b_took < Duration::from_secs(6), "{b_took:?}");
    });
    let new_catalog = catalog(2).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while next(1, &old_catalog).is_ok() {
        assert!(
            Instant::now() < deadline,
            "the old catalog page stayed open"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(next(1, &old_catalog).unwrap_err()["kind"], "stale");
    next(2, &new_catalog).unwrap();

    // Disconnect stops every running read rather than waiting for them: one running and
    // one waiting for the slot.
    let profile =
        uuid::Uuid::parse_str(context["target"]["connectionId"].as_str().unwrap()).unwrap();
    let session = uuid::Uuid::parse_str(owner.as_str().unwrap()).unwrap();
    let host = app.state::<crate::workspaces::Workspaces>().sole();
    let browser = &host.mongo;
    let started = Instant::now();
    std::thread::scope(|threads| {
        let a = threads.spawn(|| {
            (
                open(30, Some(&uuid::Uuid::new_v4().to_string())),
                started.elapsed(),
            )
        });
        std::thread::sleep(Duration::from_secs(1));
        let b = threads.spawn(|| {
            (
                open(31, Some(&uuid::Uuid::new_v4().to_string())),
                started.elapsed(),
            )
        });
        std::thread::sleep(Duration::from_secs(1));
        let sent = Instant::now();
        tauri::async_runtime::block_on(browser.disconnect(profile, session)).unwrap();
        assert!(
            sent.elapsed() < Duration::from_secs(5),
            "{:?}",
            sent.elapsed()
        );
        for read in [a, b] {
            let (opened, took) = read.join().unwrap();
            assert!(opened.is_err());
            assert!(took < Duration::from_secs(7), "{took:?}");
        }
    });
}

/// Quitting stops a running collection read on the server even when the workspace's own
/// close cannot reach its MongoDB connection within the exit's wait: here the browser's
/// state lock is held, so the close waits behind it while the read keeps running.
#[test]
#[ignore = "requires the authenticated check-mongo-browse TLS fixture"]
fn live_exit_stops_a_collection_read_on_the_server() {
    use std::time::{Duration, Instant};
    datastratum_mongodb::keyset::install_slow_read(|collection| collection == "slow_reads");
    let state = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(Some((ConnectionMode::VerifiedTls, state.path().into()))),
        ))
        .invoke_handler(tauri::generate_handler![
            super::workbench_context,
            mongo_browser::mongo_open
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let context = invoke(&main, "workbench_context", json!({})).unwrap();
    let owner = context["target"]["sessionId"].clone();
    let host = app.state::<crate::workspaces::Workspaces>().sole();
    let token = uuid::Uuid::new_v4();
    let started = Instant::now();
    std::thread::scope(|threads| {
        let read = threads.spawn(|| {
            let opened = invoke(
                &main,
                "mongo_open",
                json!({"sessionId":owner,"slot":"collection","generation":1,
                    "collection":"slow_reads","filter":null,"limit":1,
                    "token":token.to_string()}),
            );
            (opened, started.elapsed())
        });
        std::thread::sleep(Duration::from_secs(1));
        let held = tauri::async_runtime::block_on(host.mongo.hold_state());
        let quitting = Instant::now();
        crate::workbench_windows::exiting(app.handle());
        let quit = quitting.elapsed();
        let left = tauri::async_runtime::block_on(host.mongo.running_on_server(token));
        eprintln!("exit: returned in {quit:?}; read operations still on the server: {left}");
        drop(held);
        let (opened, ended) = read.join().unwrap();
        eprintln!("exit: the read ended at {ended:?}");
        assert!(quit < Duration::from_secs(4), "{quit:?}");
        assert_eq!(
            left, 0,
            "the read was still running on the server after the exit"
        );
        opened.unwrap_err();
    });
}
