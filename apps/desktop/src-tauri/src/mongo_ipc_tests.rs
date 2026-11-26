use super::{
    MongoBrowser, Workbench, desktop_context, editor_commands::test_invoke as invoke, mongo_browser,
};
use datastratum_application::connection::ConnectionMode;
use serde_json::{Value, json};
use tauri::{Manager, WebviewWindowBuilder, test::mock_builder};

#[test]
fn launcher_requires_an_explicit_connection_and_one_supported_engine() {
    let selected = |args: &[&str], connected| {
        super::mongo_launcher(
            &args
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>(),
            connected,
        )
    };
    assert_eq!(selected(&[], true), Ok(false));
    assert_eq!(
        selected(&["--connect-env", "--engine", "mongodb"], true),
        Ok(true)
    );
    assert_eq!(selected(&["--engine=postgresql"], true), Ok(false));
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
        .manage(MongoBrowser::new(Some((
            ConnectionMode::VerifiedTls,
            state.path().into(),
        ))))
        .manage(Workbench::new(None))
        .invoke_handler(tauri::generate_handler![
            super::workbench_context,
            mongo_browser::mongo_open,
            mongo_browser::mongo_next,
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
    tauri::async_runtime::block_on(app.state::<MongoBrowser>().shutdown());
}
