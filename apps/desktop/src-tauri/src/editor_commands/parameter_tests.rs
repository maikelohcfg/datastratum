use crate::workbench::Workbench;
use serde_json::{Value, json};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::{App, WebviewWindow, WebviewWindowBuilder, webview::InvokeRequest};

pub(super) fn host(workbench: Workbench) -> App<MockRuntime> {
    mock_builder()
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            workbench,
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .invoke_handler(tauri::generate_handler![
            crate::workbench_context,
            crate::schema_columns,
            super::editor_draft_ticket,
            super::editor_describe_parameters,
            super::editor_describe_estimate,
            super::editor_estimate,
            super::editor_estimate_status,
            super::editor_estimate_json,
            super::editor_cancel_estimate,
            super::editor_preview,
            super::editor_open,
            super::editor_start,
            super::editor_peek,
            super::editor_attached,
            super::editor_cancel,
            super::editor_page,
            super::editor_close,
            crate::history_commands::query_history_policy,
            crate::history_commands::query_history_set_policy,
            crate::history_commands::query_history_list,
            crate::history_commands::query_history_detail,
            crate::history_commands::query_history_delete,
            crate::history_commands::query_history_clear,
            crate::history_commands::query_history_open_draft,
            crate::history_commands::query_history_adopt_draft,
            crate::history_commands::query_history_release_draft,
        ])
        .build(crate::desktop_context())
        .unwrap()
}

pub(crate) fn invoke(
    window: &WebviewWindow<MockRuntime>,
    command: &str,
    args: Value,
) -> Result<Value, Value> {
    let url = if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    get_ipc_response(
        window,
        InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: url.parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: crate::workspaces::test_headers(window),
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .map(|response| response.deserialize().unwrap())
}

#[test]
fn workbench_can_describe_parameters_offline_in_original_editor_coordinates() {
    let app = host(Workbench::new(None));
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let source = "SELECT '📦' AS label;\nSELECT :status::text, $9::int8, :status::text;";
    let args = json!({"source":source,"start":source.encode_utf16().count(),"end":source.encode_utf16().count(),"scope":"statement"});
    let description = invoke(&window, "editor_describe_parameters", args.clone()).unwrap();
    assert_eq!(description.as_array().unwrap().len(), 1);
    assert_eq!(description[0]["keys"], json!([":status", "$9"]));
    let sites = description[0]["occurrences"].as_array().unwrap();
    assert_eq!(sites.len(), 3);
    let utf16: Vec<_> = source.encode_utf16().collect();
    for (site, (key_index, key, cast)) in sites.iter().zip([
        (0, ":status", "text"),
        (1, "$9", "int8"),
        (0, ":status", "text"),
    ]) {
        assert_eq!(site["keyIndex"], key_index);
        assert_eq!(site["cast"], cast);
        let from = site["from"].as_u64().unwrap() as usize;
        let to = site["to"].as_u64().unwrap() as usize;
        assert_eq!(String::from_utf16(&utf16[from..to]).unwrap(), key);
    }
    let range = &description[0]["range"];
    assert_eq!(range["startLine"], 2);
    assert_eq!(range["endLine"], 2);
    assert_eq!(range["to"], source.encode_utf16().count());
    assert_eq!(
        invoke(&window, "editor_preview", args.clone()).unwrap(),
        json!([range])
    );

    // The app's shipping capability grants this command to the main workbench.
    let secondary = WebviewWindowBuilder::new(&app, "secondary", Default::default())
        .build()
        .unwrap();
    assert!(invoke(&secondary, "editor_describe_parameters", args).is_err());
}

#[cfg(feature = "fixtures")]
#[test]
#[ignore = "uses the local disposable PostgreSQL reader"]
fn normal_editor_commands_bind_the_scoped_values_and_return_exact_results() {
    scoped_values(datastratum_application::connection::ConnectionMode::LoopbackFixture);
}

#[cfg(feature = "fixtures")]
#[test]
#[ignore = "Runs against the four disposable TLS servers in scripts/postgres-versions.py."]
fn postgres_versions_verified_tls() {
    scoped_values(datastratum_application::connection::ConnectionMode::VerifiedTls);
}

#[cfg(feature = "fixtures")]
fn scoped_values(mode: datastratum_application::connection::ConnectionMode) {
    use std::time::{Duration, Instant};
    use tauri::Manager;
    use uuid::Uuid;

    let directory = tempfile::tempdir().unwrap();
    let app = host(Workbench::new(Some((mode, directory.path().into()))));
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let ctx = invoke(&window, "workbench_context", json!({})).unwrap();
    let session = ctx["target"]["sessionId"].as_str().unwrap();
    if matches!(
        mode,
        datastratum_application::connection::ConnectionMode::VerifiedTls
    ) {
        let columns = |table| {
            invoke(
                &window,
                "schema_columns",
                json!({"sessionId":session,"schema":"public","table":table}),
            )
            .unwrap()
        };
        assert_eq!(
            columns("mixed.Name")["columns"],
            json!([{"name":"Readable Name","nativeType":"int8"}])
        );
        let wide = columns("wide_columns");
        assert_eq!(wide["columns"].as_array().unwrap().len(), 256);
        assert_eq!(wide["truncated"], true);
        assert!(
            columns("not_present")["columns"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            invoke(
                &window,
                "schema_columns",
                json!({"sessionId":Uuid::new_v4(),"schema":"public","table":"wide_columns"})
            )
            .is_err()
        );
    }
    let editor = invoke(&window, "editor_open", json!({"sessionId":session})).unwrap();
    let key = json!({"sessionId":session, "editorId":editor["editorId"]});
    let source =
        "SELECT :amount::numeric(20,4), $3::text IS NULL, :empty::text, :observed_at::timestamptz;";
    let run = Uuid::new_v4().to_string();
    let args = json!({
        "sessionId":session, "editorId":editor["editorId"],
        "source":source, "scope":"all", "start":0, "end":0, "requestId":run,
        "bindings":[
            {"key":":amount","value":"9007199254740993.0700"}, {"key":"$3","value":null},
            {"key":":empty","value":""}, {"key":":observed_at","value":"2024-11-03T01:30:00.123456-05:00"}
        ]
    });
    let mut malformed = args.clone();
    malformed["bindings"][1]
        .as_object_mut()
        .unwrap()
        .remove("value");
    assert!(invoke(&window, "editor_start", malformed).is_err());
    assert!(invoke(&window, "editor_peek", key.clone()).unwrap()["batch"].is_null());

    let finished = || {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let snapshot = invoke(&window, "editor_peek", key.clone()).unwrap();
            if snapshot["batch"]["active"] == false {
                break snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "bound fixture statement did not finish"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    invoke(&window, "editor_start", args).unwrap();
    assert_eq!(finished()["batch"]["statements"][0]["state"], "completed");
    let page = invoke(&window, "editor_page", json!({
        "sessionId":session, "editorId":editor["editorId"], "runId":run, "statement":0, "index":0
    })).unwrap();
    assert_eq!(
        page["page"]["rows"],
        json!([[
            {"kind":"decimal","value":"9007199254740993.0700"},
            {"kind":"bool","value":true},
            {"kind":"text","value":""},
            {"kind":"temporal","value":"2024-11-03T06:30:00.123456Z"}
        ]])
    );
    invoke(
        &window,
        "editor_start",
        json!({
            "sessionId":session, "editorId":editor["editorId"], "previousRunId":run,
            "requestId":Uuid::new_v4().to_string(), "source":"SELECT :term IS NULL;", "scope":"all",
            "start":0, "end":0, "bindings":[{"key":":term","value":null}]
        }),
    )
    .unwrap();
    assert_eq!(finished()["batch"]["statements"][0]["sqlstate"], "42P18");
    invoke(&window, "editor_close", key).unwrap();
    let _ =
        tauri::async_runtime::block_on(app.state::<crate::workspaces::Workspaces>().sole().close());
}
