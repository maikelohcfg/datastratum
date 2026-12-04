use super::*;
use crate::{
    editor_commands::test_invoke, profile_fixture, profiles::Profiles, workbench::Workbench,
};
use datastratum_core::EditorScope;
use serde_json::json;
use std::{
    env, fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};

#[test]
#[ignore = "Run examples/markdown-export/verify.py against a new disposable PostgreSQL TLS fixture"]
fn installed_formatter_exports_a_real_reviewed_query_page() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("private");
    let app = mock_builder()
        .manage(Plugins::new(dir.clone()))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .manage(Profiles::with_fixture_ca(
            dir,
            fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
        ))
        .invoke_handler(tauri::generate_handler![
            plugin_install,
            plugin_list,
            plugin_enable,
            plugin_remove,
            plugin_start,
            plugin_cancel,
            plugin_status
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let call = |cmd, args| test_invoke(&window, cmd, args);
    let host = app.state::<crate::workspaces::Workspaces>().sole();
    let profiles = app.state::<Profiles>();
    let plugins = app.state::<Plugins>();
    let artifact = PathBuf::from(env::var_os("DS_LOCAL_FORMATTER").unwrap());
    let package = Package::read(&artifact).unwrap();
    let summary = package.summary().clone();
    let view = review_package(&plugins, package).unwrap();
    let install = |yes| json!({"reviewId":view.review_id,"fingerprint":summary.fingerprint,"trustNative":yes});
    assert!(call("plugin_install", install(false)).is_err());
    assert_eq!(call("plugin_list", json!({})).unwrap(), json!([]));
    call("plugin_install", install(true)).unwrap();
    let (_, session) = block_on(profile_fixture::connect_fixture_fields(
        &host,
        &profiles,
        None,
        profile_fixture::fields(false),
    ));
    let sid = Uuid::parse_str(&session).unwrap();
    let open = block_on(host.open_editor(sid)).unwrap();
    let eid = Uuid::parse_str(&open.editor_id).unwrap();
    let editor = block_on(host.editor(sid, eid)).unwrap();
    let batch = Uuid::new_v4();
    let query = "SELECT amount, label, payload FROM public.plugin_example ORDER BY id";
    block_on(editor.start(None, batch, query.into(), 0, 0, EditorScope::All)).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while editor.peek().batch.as_ref().is_none_or(|b| b.active) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
    let source = export::Source::new(
        &session,
        &open.editor_id,
        &batch.to_string(),
        0,
        0,
        Some(50),
    )
    .unwrap();
    let path = temp.path().join("orders.md");
    let first = block_on(export::review(
        &plugins,
        &host,
        source,
        summary.clone(),
        &path,
    ))
    .unwrap();
    assert_eq!(first.rows, 2);
    assert_eq!(first.columns.len(), 3);
    assert!(!path.exists());
    let toggle =
        |enabled| json!({"id":summary.id,"fingerprint":summary.fingerprint,"enabled":enabled});
    call("plugin_enable", toggle(false)).unwrap();
    let start = |id: &str| json!({"reviewId":id,"fingerprint":summary.fingerprint});
    assert!(call("plugin_start", start(&first.review_id)).is_err());
    call("plugin_enable", toggle(true)).unwrap();
    let review = block_on(export::review(
        &plugins,
        &host,
        source,
        summary.clone(),
        &path,
    ))
    .unwrap();
    let job = call("plugin_start", start(&review.review_id)).unwrap();
    let key = json!({"runId":job["id"]});
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let job = call("plugin_status", key.clone()).unwrap();
        let phase = job["phase"].as_str().unwrap();
        if phase == "published" {
            assert_eq!(job["rows"], 2);
            break;
        }
        assert!(matches!(phase, "queued" | "running"), "{job}");
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(15));
    }
    let expected = "| amount | label | payload |\n| --- | --- | --- |\n| 9007199254740993.0100 | a\\|b | 0x00ff |\n| *NULL* |  | 0x |\n";
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    assert_eq!(
        call("plugin_start", start(&review.review_id)).unwrap()["id"],
        job["id"]
    );
    call(
        "plugin_remove",
        json!({"id":summary.id,"fingerprint":summary.fingerprint}),
    )
    .unwrap();
    assert_eq!(call("plugin_list", json!({})).unwrap(), json!([]));
    assert_eq!(editor.peek().batch.unwrap().id, batch.to_string());
}
