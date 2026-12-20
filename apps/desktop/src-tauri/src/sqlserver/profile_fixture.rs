use super::SqlServer;
use crate::{
    Workbench, database_discovery, desktop_context,
    native_entry::EntryChoice,
    profile_commands,
    profiles::{Profiles, id},
    workspaces::Workspaces,
};
use datastratum_core::{ProfileDraft, ProfileStorage, ProfileTransport};
use datastratum_credentials::SecretValue;
use datastratum_profiles::SelectedCa;
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf};
use tauri::{
    Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    ipc::{CallbackFn, InvokeBody},
    test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder},
    webview::InvokeRequest,
};
use uuid::Uuid;

pub(super) fn invoke(
    window: &WebviewWindow<MockRuntime>,
    workspace: Uuid,
    command: &str,
    args: Value,
) -> Result<Value, Value> {
    let mut headers = tauri::http::HeaderMap::new();
    headers.insert(
        crate::workspaces::HEADER,
        workspace.to_string().parse().unwrap(),
    );
    get_ipc_response(
        window,
        InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: if cfg!(windows) {
                "http://tauri.localhost"
            } else {
                "tauri://localhost"
            }
            .parse()
            .unwrap(),
            body: InvokeBody::Json(args),
            headers,
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .map(|response| response.deserialize().unwrap())
}

pub(super) fn enter_credential(
    profiles: &Profiles,
    opened: Value,
    transport: ProfileTransport,
) -> ProfileDraft {
    let draft: ProfileDraftInput = serde_json::from_value(opened).unwrap();
    assert_eq!(draft.fields.port, 1433);
    let draft_id = id(&draft.draft_id).unwrap();
    let mut fields = draft.fields;
    fields.name = format!("SQL Server fixture {transport:?}");
    fields.host = "localhost".into();
    fields.port = env::var("DS_SQLSERVER_FIXTURE_PORT")
        .unwrap()
        .parse()
        .unwrap();
    fields.username = env::var("DS_SQLSERVER_FIXTURE_USER").unwrap();
    fields.database = "datastratum_driver_fixture".into();
    fields.storage = ProfileStorage::Session;
    fields.transport = Some(transport);
    block_on(profiles.run(move |registry| {
        if transport == ProfileTransport::VerifiedTls {
            let path = PathBuf::from(env::var_os("DS_SQLSERVER_FIXTURE_CA_FILE").unwrap());
            fields = registry
                .select_ca(draft_id, fields, SelectedCa::read(&path).unwrap())?
                .fields;
        }
        let mut password =
            fs::read(env::var_os("DS_SQLSERVER_FIXTURE_PASSWORD_FILE").unwrap()).unwrap();
        while matches!(password.last(), Some(b'\r' | b'\n')) {
            password.pop();
        }
        registry.accept_entry(
            draft_id,
            fields,
            Some(EntryChoice {
                secret: SecretValue::new(password),
                storage: ProfileStorage::Session,
            }),
        )
    }))
    .unwrap()
}

#[test]
#[ignore = "requires the disposable project-owned SQL Server TLS fixture"]
fn sqlserver_saved_profile_reuses_login_for_databases_and_windows() {
    const OTHER_WINDOW: &str = "workbench-fixture-second";
    assert_eq!(env::var("DS_SQLSERVER_FIXTURE").as_deref(), Ok("1"));
    let dir = tempfile::tempdir().unwrap();
    let profiles = Profiles::new(dir.path().into());
    let registry = Workspaces::single(Workbench::new(None));
    let parent = registry.sole();
    let other = registry.register_window(OTHER_WINDOW).unwrap();
    let app = mock_builder()
        .manage(profiles.clone())
        .manage(registry)
        .manage(SqlServer::new(false))
        .invoke_handler(tauri::generate_handler![
            profile_commands::profile_open,
            profile_commands::profile_save,
            profile_commands::profile_test,
            profile_commands::profile_connect,
            profile_commands::profile_connect_saved,
            profile_commands::profile_disconnect,
            profile_commands::workspace_open_database,
            database_discovery::connection_databases,
            super::sqlserver_open,
            super::sqlserver_objects,
            super::sqlserver_execute,
            super::sqlserver_execution,
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let second = WebviewWindowBuilder::new(&app, OTHER_WINDOW, Default::default())
        .build()
        .unwrap();
    let call = |command, args| invoke(&main, parent.key(), command, args);
    let opened = call("profile_open", json!({ "engine": "sqlserver" })).unwrap();
    let database = "datastratum_driver_fixture";
    let child_database =
        env::var("DS_SQLSERVER_FIXTURE_SECOND_DATABASE").unwrap_or_else(|_| "master".into());
    let prepared = enter_credential(&profiles, opened, ProfileTransport::VerifiedTls);
    let args = json!({"draftId":prepared.draft_id,"fields":prepared.fields});
    let saved = call("profile_save", args.clone()).unwrap();
    let tested = call("profile_test", args.clone()).unwrap();
    assert_eq!(tested["status"], "ok", "{tested}");
    assert!(tested["message"].as_str().unwrap().contains("verified TLS"));

    let target = call("profile_connect", args.clone()).unwrap()["target"].clone();
    assert_eq!(target["database"], database);
    println!(
        "{} {} on {}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        target["engine"]
    );
    let catalog = &target["sessionId"];
    let names = call("connection_databases", json!({"sessionId":catalog})).unwrap();
    assert!(
        names["names"]
            .as_array()
            .unwrap()
            .contains(&json!(child_database))
    );
    let child = call(
        "workspace_open_database",
        json!({"sessionId":catalog,"database":child_database}),
    )
    .unwrap();
    assert_eq!(
        child["context"]["target"]["connectionId"],
        saved["profileId"]
    );
    let child_key = id(child["workspaceKey"].as_str().unwrap()).unwrap();
    let child_catalog = &child["context"]["target"]["sessionId"];
    let tab = invoke(
        &main,
        child_key,
        "sqlserver_open",
        json!({"workspaceKey":child_key,"catalogSession":child_catalog}),
    )
    .unwrap();
    assert_eq!(tab["identity"]["database"], child_database);
    let sql = json!({"sessionId":tab["sessionId"],"requestId":Uuid::new_v4(),"sequence":1,"sql":"SELECT DB_NAME()","scope":"all","start":0,"end":0});
    let session_id = id(tab["sessionId"].as_str().unwrap()).unwrap();
    let receipt = || {
        invoke(
            &main,
            child_key,
            "sqlserver_execution",
            json!({"sessionId":session_id,"sequence":1}),
        )
    };
    {
        let server = app.state::<SqlServer>();
        let _catalog_read = server.session(session_id, main.label()).unwrap();
        let busy = invoke(&main, child_key, "sqlserver_execute", sql.clone()).unwrap_err();
        assert_eq!(busy["kind"], "busy");
        assert_eq!(busy["mayHaveEffects"], false);
        assert_eq!(busy["connectionRetired"], false);
        assert_eq!(receipt().unwrap(), Value::Null);
    }
    let accepted = invoke(&main, child_key, "sqlserver_execute", sql.clone()).unwrap();
    let duplicate = invoke(&main, child_key, "sqlserver_execute", sql.clone()).unwrap_err();
    assert!(duplicate.as_str().unwrap().contains("already submitted"));
    assert_eq!(receipt().unwrap(), accepted);

    let other_call = |command, args| invoke(&second, other.key(), command, args);
    let denied = other_call(
        "sqlserver_open",
        json!({"workspaceKey":child_key,"catalogSession":child_catalog}),
    );
    assert!(denied.is_err());
    assert!(other_call("sqlserver_execute", sql.clone()).is_err());
    let reopened = other_call("profile_open", json!({"profileId":saved["profileId"]})).unwrap();
    assert_eq!(reopened["credentialAttached"], true);
    let separate = other_call(
        "profile_connect",
        json!({"draftId":reopened["draftId"],"fields":reopened["fields"]}),
    )
    .unwrap();
    assert_eq!(separate["target"]["database"], database);
    assert_ne!(separate["target"]["sessionId"], *catalog);

    call(
        "profile_disconnect",
        json!({"profileId":saved["profileId"],"sessionId":catalog}),
    )
    .unwrap();
    let mut stale = sql;
    stale["sequence"] = json!(2);
    stale["requestId"] = json!(Uuid::new_v4());
    assert!(invoke(&main, child_key, "sqlserver_execute", stale).is_err());
    let reconnect = json!({"profileId": saved["profileId"], "revision": saved["revision"]});
    let reconnected = call("profile_connect_saved", reconnect.clone()).unwrap();
    assert!(call("profile_connect_saved", reconnect).is_err());
    assert_eq!(
        reconnected["target"]["connectionRevision"],
        saved["revision"]
    );
    assert_eq!(reconnected["target"]["connectionId"], saved["profileId"]);
    assert_ne!(reconnected["target"]["sessionId"], *catalog);
    if env::var("DS_SQLSERVER_FIXTURE_EXPECT_PLAIN").as_deref() == Ok("1") {
        let context = reconnected["target"]["sessionId"].clone();
        call(
            "profile_disconnect",
            json!({"profileId":saved["profileId"],"sessionId":context}),
        )
        .unwrap();
        let plain = enter_credential(
            &profiles,
            call("profile_open", json!({"engine":"sqlserver"})).unwrap(),
            ProfileTransport::Plain,
        );
        let request = json!({"draftId":plain.draft_id,"fields":plain.fields});
        call("profile_save", request.clone()).unwrap();
        let check = call("profile_test", request.clone()).unwrap();
        assert_eq!(check["status"], "ok", "{check}");
        assert!(
            check["message"]
                .as_str()
                .unwrap()
                .contains("unencrypted TCP")
        );
        let connected = call("profile_connect", request).unwrap();
        assert!(
            connected["target"]["engine"]
                .as_str()
                .unwrap()
                .contains("unencrypted TCP")
        );
        let catalog = &connected["target"]["sessionId"];
        let page = call(
            "sqlserver_objects",
            json!({"workspaceKey":parent.key(),"sessionId":catalog,"afterId":0,"limit":50}),
        )
        .unwrap();
        assert!(page["items"].is_array());
        call(
            "sqlserver_open",
            json!({"workspaceKey":parent.key(),"catalogSession":catalog}),
        )
        .unwrap();
    }
    let registry = app.state::<Workspaces>();
    block_on(registry.close_for("main", parent.key())).unwrap();
    block_on(registry.close_for(OTHER_WINDOW, other.key())).unwrap();
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfileDraftInput {
    draft_id: String,
    fields: datastratum_core::ProfileFields,
}
