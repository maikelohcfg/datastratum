//! Native acceptance against the pinned fixtures in scripts/check-server-explorer.py.

mod ai;

use crate::{
    Workbench, database_discovery, desktop_context, draft_commands, editor_commands,
    history_commands, mcp_clients as mcp, mongo_browser,
    native_entry::EntryChoice,
    profile_commands as profiles_ipc,
    profiles::Profiles,
    workbench::{catalog, mysql_tables},
    workspaces::{self, Workspaces, tests::call},
};
use datastratum_core::{ProfileFields, ProfileStorage, QueryResultSource};
use datastratum_credentials::SecretValue;
use serde_json::{Value, json};
use std::{
    env, fs,
    time::{Duration, Instant},
};
use tauri::{
    App, Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use uuid::Uuid;

struct Explorer {
    window: WebviewWindow<MockRuntime>,
    app: App<MockRuntime>,
    profiles: Profiles,
    root: String,
    _state: tempfile::TempDir,
}

impl Explorer {
    fn new() -> Self {
        let state = tempfile::tempdir().unwrap();
        let profiles = Profiles::new(state.path().to_owned());
        let app = mock_builder()
            .manage(profiles.clone())
            .manage(mcp::McpClients::new(state.path().to_owned()))
            .manage(Workspaces::single(Workbench::new(None)))
            .manage(crate::sqlserver::SqlServer::new(false))
            .invoke_handler(tauri::generate_handler![
                crate::workbench_context,
                mcp::mcp_clients_state,
                mcp::mcp_clients_review,
                mcp::mcp_clients_confirm,
                mcp::mcp_clients_revoke,
                mcp::mcp_client_pause,
                mcp::mcp_inbox,
                mcp::preferences::mcp_preferences_save,
                mcp::preferences::mcp_preferences_list,
                mcp::preferences::mcp_preferences_remove,
                mcp::mcp_access_inspect,
                mcp::mcp_access_objects,
                mcp::mcp_access_review,
                mcp::mcp_access_grant,
                mcp::mcp_access_revoke,
                mcp::mcp_access_duration,
                mcp::mcp_access_forget,
                mcp::mcp_access_restore,
                mcp::mcp_access_set_inspect,
                mcp::mcp_access_set_review,
                mcp::mcp_access_set_grant,
                mcp::mcp_access_set_refresh,
                mcp::mcp_access_set_revoke,
                mcp::mcp_access_set_duration,
                mcp::mcp_request_review,
                mcp::mcp_request_decide,
                mcp::mcp_request_auto,
                mcp::mcp_request_handoff,
                mcp::mcp_sql_state,
                mcp::mcp_sql_release,
                mcp::mcp_sql_revoke,
                mcp::mcp_sql_duration,
                crate::data_movement::data_movement_endpoints,
                crate::data_movement::data_movement_objects,
                workspaces::workspaces_list,
                profiles_ipc::profile_open,
                profiles_ipc::profile_test,
                profiles_ipc::profile_save,
                profiles_ipc::profile_connect,
                profiles_ipc::profile_connect_saved,
                profiles_ipc::profile_rename,
                profiles_ipc::profile_remove,
                profiles_ipc::profile_disconnect,
                profiles_ipc::workspace_open_database,
                database_discovery::connection_databases,
                database_discovery::connection_collections,
                database_discovery::connection_schemas,
                crate::key_browser::key_scan_start,
                mongo_browser::mongo_open,
                mongo_browser::mongo_inspect,
                mongo_browser::editing::mongo_edit_field,
                catalog::mysql_catalog_objects,
                catalog::mysql_catalog_columns,
                catalog::mysql_catalog_complete,
                mysql_tables::mysql_table_open,
                crate::workbench::sqlite_files::sqlite_file_admit,
                editor_commands::editor_open,
                editor_commands::editor_draft_ticket,
                editor_commands::editor_start,
                editor_commands::editor_peek,
                editor_commands::editor_page,
                draft_commands::private_draft_list,
                draft_commands::private_draft_prepare,
                draft_commands::private_draft_create,
                draft_commands::private_draft_open,
                history_commands::query_history_policy,
                history_commands::query_history_set_policy,
                history_commands::query_history_list,
                history_commands::query_history_detail,
            ])
            .build(desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let root = call(&window, None, "workspaces_list", json!({})).unwrap()["keys"][0]
            .as_str()
            .unwrap()
            .to_owned();
        Self {
            window,
            app,
            profiles,
            root,
            _state: state,
        }
    }

    fn ipc(&self, key: &str, command: &str, args: Value) -> Result<Value, Value> {
        call(&self.window, Some(key), command, args)
    }

    fn transfer_target(&self, workspace: &str, target: &Value) -> Value {
        let list = self
            .ipc(&self.root, "data_movement_endpoints", json!({}))
            .unwrap();
        let id = json!({"workspaceId": workspace, "sessionId": target["sessionId"]});
        let endpoints = list.as_array().unwrap();
        assert!(endpoints.iter().all(|entry| entry["database"] != ""));
        let matches: Vec<_> = endpoints.iter().filter(|entry| entry["id"] == id).collect();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["database"], target["database"]);
        id
    }

    fn new_profile(&self, engine: &str) -> Value {
        self.ipc(&self.root, "profile_open", json!({"engine": engine}))
            .unwrap()
    }

    fn attach_password(&self, draft: &Value, fields: Value, password: Vec<u8>) -> Value {
        // Supply the choice normally returned by the native credential window.
        let id = Uuid::parse_str(draft["draftId"].as_str().unwrap()).unwrap();
        let fields: ProfileFields = serde_json::from_value(fields).unwrap();
        let staged = block_on(self.profiles.run(move |registry| {
            registry.accept_entry(
                id,
                fields,
                Some(EntryChoice {
                    secret: SecretValue::new(password),
                    storage: ProfileStorage::Session,
                }),
            )
        }))
        .unwrap();
        serde_json::to_value(staged.fields).unwrap()
    }

    fn save_and_connect(&self, draft: &Value, fields: Value, credential_attached: bool) -> Value {
        let args = json!({"draftId": draft["draftId"], "fields": fields});
        let checked = self.ipc(&self.root, "profile_test", args.clone()).unwrap();
        assert_eq!(checked["status"], "ok", "{checked}");
        let saved = self.ipc(&self.root, "profile_save", args).unwrap();
        assert_eq!(saved["credentialAttached"], credential_attached);
        let reopened = self
            .ipc(
                &self.root,
                "profile_open",
                json!({"profileId": saved["profileId"]}),
            )
            .unwrap();
        assert_eq!(reopened["fields"], saved["fields"]);
        let connected = self
            .ipc(
                &self.root,
                "profile_connect",
                json!({"draftId": reopened["draftId"], "fields": reopened["fields"]}),
            )
            .unwrap();
        assert_eq!(connected["state"], "connected");
        assert_eq!(connected["target"]["connectionId"], saved["profileId"]);
        assert_eq!(connected["target"]["connectionRevision"], saved["revision"]);
        self.disconnect(&self.root, &connected["target"]);
        let owner = json!({"profileId": saved["profileId"], "revision": saved["revision"]});
        let mut stale = owner.clone();
        stale["revision"] = json!(saved["revision"].as_u64().unwrap() + 1);
        assert!(
            self.ipc(&self.root, "profile_connect_saved", stale)
                .is_err()
        );
        let direct = self
            .ipc(&self.root, "profile_connect_saved", owner.clone())
            .unwrap();
        assert_eq!(direct["state"], "connected");
        let target = &direct["target"];
        assert_eq!(target["connectionId"], saved["profileId"]);
        assert_eq!(target["connectionRevision"], saved["revision"]);
        assert_ne!(target["sessionId"], connected["target"]["sessionId"]);
        for command in ["profile_connect_saved", "profile_remove", "profile_rename"] {
            let mut args = owner.clone();
            if command == "profile_rename" {
                args["name"] = json!("Active profile");
            }
            assert!(self.ipc(&self.root, command, args).is_err(), "{command}");
        }
        target.clone()
    }

    fn open_database(&self, target: &Value, database: &str) -> Result<Value, Value> {
        self.ipc(
            &self.root,
            "workspace_open_database",
            json!({"sessionId": target["sessionId"], "database": database}),
        )
    }

    fn names(&self, key: &str, command: &str, target: &Value) -> Vec<String> {
        let page = self
            .ipc(
                key,
                command,
                json!({"sessionId": target["sessionId"], "after": null}),
            )
            .unwrap();
        assert!(page["next"].is_null(), "fixture fits on one page: {page}");
        serde_json::from_value(page["names"].clone()).unwrap()
    }

    fn disconnect(&self, key: &str, target: &Value) {
        self.ipc(
            key,
            "profile_disconnect",
            json!({"profileId": target["connectionId"], "sessionId": target["sessionId"]}),
        )
        .unwrap();
    }

    fn inspect_activity(&self, key: &str, target: &Value, generation: u32) -> (Value, Value) {
        let session = &target["sessionId"];
        let page = self
            .ipc(
                key,
                "mongo_open",
                json!({"sessionId": session, "slot": "collection", "generation": generation,
                    "collection": "activity", "filter": null, "limit": 5}),
            )
            .unwrap();
        assert_eq!(&page["sessionId"], session);
        assert_eq!(page["data"]["documents"].as_array().unwrap().len(), 1);
        let receipt = self
            .ipc(
                key,
                "mongo_inspect",
                json!({"sessionId": session, "generation": generation,
                    "pageId": page["pageId"], "index": 0, "fieldOffset": 0}),
            )
            .unwrap();
        let document =
            serde_json::from_str(receipt["canonicalExtendedJson"].as_str().unwrap()).unwrap();
        (page["pageId"].clone(), document)
    }

    fn run_pg(
        &self,
        key: &str,
        session: &Value,
        editor: &Value,
        sql: &str,
        statement: u32,
    ) -> Value {
        let args = json!({"sessionId": session, "editorId": editor});
        let previous = self.ipc(key, "editor_peek", args.clone()).unwrap()["batch"]["id"].clone();
        let run = Uuid::new_v4().to_string();
        self.ipc(
            key,
            "editor_start",
            json!({"sessionId": session, "editorId": editor, "previousRunId": previous,
                "requestId": run, "source": sql, "start": 0, "end": 0, "scope": "all"}),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let peek = self.ipc(key, "editor_peek", args.clone()).unwrap();
            if peek["batch"]["active"] == false {
                break;
            }
            assert!(Instant::now() < deadline, "editor did not finish: {peek}");
            std::thread::sleep(Duration::from_millis(20));
        }
        let page = self
            .ipc(
                key,
                "editor_page",
                json!({"sessionId": session, "editorId": editor, "runId": run,
                    "statement": statement, "index": 0}),
            )
            .unwrap();
        page["page"]["rows"][0][0]["value"].clone()
    }
}

fn fixture_port(name: &str) -> u16 {
    env::var(name).unwrap().parse().unwrap()
}

fn key_family_sibling_database(engine: &str) {
    let explorer = Explorer::new();
    let draft = explorer.new_profile(engine);
    let mut fields = draft["fields"].clone();
    fields["name"] = json!(format!("{engine} Explorer fixture"));
    fields["host"] = json!("127.0.0.1");
    fields["port"] = json!(fixture_port("DS_EXPLORER_KEY_PORT"));
    fields["database"] = json!("0");
    fields["username"] = json!("default");
    fields["storage"] = json!("session");
    fields["transport"] = json!("plain");
    fields["credentialScope"] = json!("database");
    let password = fs::read(env::var_os("DS_EXPLORER_KEY_PASSWORD_FILE").unwrap()).unwrap();
    let server = explorer.save_and_connect(
        &draft,
        explorer.attach_password(&draft, fields, password),
        true,
    );
    let databases = explorer.names(&explorer.root, "connection_databases", &server);
    assert!(databases.iter().any(|name| name == "3"));
    assert!(explorer.open_database(&server, "16").is_err());
    let sibling = explorer.open_database(&server, "3").unwrap();
    let child = &sibling["context"]["target"];
    assert_eq!(child["database"], "3");
    explorer.transfer_target(sibling["workspaceKey"].as_str().unwrap(), child);
    for (key, target, marker) in [
        (sibling["workspaceKey"].as_str().unwrap(), child, "three"),
        (explorer.root.as_str(), &server, "zero"),
    ] {
        let page = explorer
            .ipc(
                key,
                "key_scan_start",
                json!({
                    "sessionId": target["sessionId"], "generation": 1,
                }),
            )
            .unwrap();
        assert_eq!(page["keys"], json!([marker.as_bytes()]));
    }
    explorer.disconnect(&explorer.root, &server);
}

#[test]
#[ignore = "requires scripts/check-server-explorer.py --engine redis"]
fn live_redis_sibling_database() {
    key_family_sibling_database("redis");
}

#[test]
#[ignore = "requires scripts/check-server-explorer.py --engine valkey"]
fn live_valkey_sibling_database() {
    key_family_sibling_database("valkey");
}

fn mysql_family_sibling_database(engine: &str, authenticated: bool) {
    let explorer = Explorer::new();
    let draft = explorer.new_profile(engine);
    let mut fields = draft["fields"].clone();
    fields["name"] = json!(format!("{engine} Explorer fixture"));
    fields["host"] = json!("127.0.0.1");
    fields["port"] = json!(fixture_port("DS_EXPLORER_MYSQL_PORT"));
    fields["database"] = json!("");
    fields["username"] = json!("explorer_reader");
    fields["storage"] = json!("session");
    fields["transport"] = json!("plain");
    fields["authentication"] = json!("none");
    fields["credentialScope"] = json!("database");
    if authenticated {
        fields["username"] = json!("explorer_password");
        fields["authentication"] = json!("password");
        let password = fs::read(env::var_os("DS_EXPLORER_MYSQL_PASSWORD_FILE").unwrap()).unwrap();
        fields = explorer.attach_password(&draft, fields, password);
    }
    let server = explorer.save_and_connect(&draft, fields, authenticated);
    assert_eq!(server["database"], "");
    assert_eq!(server["mysqlIdentity"]["family"], engine);
    assert!(server["mysqlIdentity"]["database"].is_null());
    assert_eq!(
        explorer
            .ipc(&explorer.root, "data_movement_endpoints", json!({}))
            .unwrap(),
        json!([])
    );
    let reject_source = |workspace: &str| {
        let id = json!({"workspaceId": workspace, "sessionId": server["sessionId"]});
        assert_eq!(
            explorer
                .ipc(
                    &explorer.root,
                    "data_movement_objects",
                    json!({"endpoint": id, "after": null})
                )
                .unwrap_err(),
            "This movement endpoint is no longer open in the current workbench window."
        );
    };
    reject_source(&explorer.root);
    let source = json!({"connectionId": server["connectionId"], "connectionRevision": server["connectionRevision"],
        "sessionId": server["sessionId"], "database": ""});
    for (command, args) in [
        (
            "mysql_catalog_objects",
            json!({"source": source, "after": null}),
        ),
        (
            "mysql_catalog_columns",
            json!({"source": source, "pageId": Uuid::new_v4(), "objectName": "activity", "after": null}),
        ),
    ] {
        let diagnostic = explorer.ipc(&explorer.root, command, args).unwrap_err();
        assert_eq!(diagnostic["kind"], "read");
        assert_eq!(
            diagnostic["message"],
            "Choose a database before browsing its objects."
        );
    }
    let mut forged = source;
    forged["database"] = json!("explorer_alpha");
    let diagnostic = explorer
        .ipc(
            &explorer.root,
            "mysql_catalog_objects",
            json!({"source": forged, "after": null}),
        )
        .unwrap_err();
    assert_eq!(diagnostic["kind"], "closed");
    let context = explorer
        .ipc(&explorer.root, "workbench_context", json!({}))
        .unwrap();
    assert_eq!(context["state"], "connected");
    assert_eq!(context["target"]["sessionId"], server["sessionId"]);
    let databases = explorer.names(&explorer.root, "connection_databases", &server);
    assert!(databases.iter().any(|name| name == "explorer_alpha"));
    assert!(databases.iter().any(|name| name == "explorer_beta"));
    assert!(!databases.iter().any(|name| name == "explorer_hidden"));
    assert!(explorer.open_database(&server, "explorer_hidden").is_err());
    for (database, marker) in [("explorer_alpha", "alpha"), ("explorer_beta", "beta")] {
        let opened = explorer.open_database(&server, database).unwrap();
        let key = opened["workspaceKey"].as_str().unwrap();
        let target = &opened["context"]["target"];
        assert_eq!(target["database"], database);
        assert_ne!(target["sessionId"], server["sessionId"]);
        assert_eq!(target["mysqlIdentity"]["database"], database);
        reject_source(key); // A database workspace cannot borrow the parent session.
        let endpoint = explorer.transfer_target(key, target);
        let tables = explorer
            .ipc(
                &explorer.root,
                "data_movement_objects",
                json!({"endpoint": endpoint, "after": null}),
            )
            .unwrap();
        assert!(
            tables["objects"]
                .as_array()
                .unwrap()
                .iter()
                .any(|object| object["name"] == "activity" && object["schema"] == database)
        );
        let source = json!({"connectionId": target["connectionId"], "connectionRevision": target["connectionRevision"],
            "sessionId": target["sessionId"], "database": database});
        let mut forged = source.clone();
        forged["database"] = json!("");
        let diagnostic = explorer
            .ipc(
                key,
                "mysql_catalog_objects",
                json!({"source": forged, "after": null}),
            )
            .unwrap_err();
        assert_eq!(diagnostic["kind"], "closed");
        let catalog = explorer
            .ipc(
                key,
                "mysql_catalog_objects",
                json!({"source": source, "after": null}),
            )
            .unwrap();
        assert_eq!(catalog["objects"].as_array().unwrap().len(), 1);
        assert_eq!(catalog["objects"][0]["name"], "activity");
        let discovery = explorer
            .ipc(
                key,
                "mysql_catalog_objects",
                json!({"source":source,"after":null,"search":"TIV","purpose":"discover"}),
            )
            .unwrap();
        assert_eq!(discovery["objects"], catalog["objects"]);
        assert!(explorer.ipc(key, "mysql_table_open", json!({"source":source,"pageId":discovery["pageId"],"objectName":"activity","requestId":Uuid::new_v4()})).is_err());
        let completion = explorer
            .ipc(
                key,
                "mysql_catalog_complete",
                json!({"source":source,"table":"activity","prefix":marker}),
            )
            .unwrap();
        assert_eq!(completion[0]["name"], format!("{marker}_only"));
        assert_eq!(completion.as_array().unwrap().len(), 1);
        assert!(
            explorer
                .ipc(
                    &explorer.root,
                    "mysql_catalog_complete",
                    json!({"source":source,"table":"activity","prefix":marker})
                )
                .is_err()
        );
        let selected = explorer
            .ipc(
                key,
                "mysql_catalog_objects",
                json!({"source":source,"after":null,"search":"VITY","purpose":"open"}),
            )
            .unwrap();
        let columns = explorer.ipc(key,"mysql_catalog_columns",json!({"source":source,"pageId":catalog["pageId"],"objectName":"activity","after":null})).unwrap();
        assert_eq!(columns["columns"].as_array().unwrap().len(), 3);
        let page = explorer
            .ipc(
                key,
                "mysql_table_open",
                json!({"source": source, "pageId": selected["pageId"],
                "objectName": "activity", "requestId": Uuid::new_v4()}),
            )
            .unwrap();
        assert!(page["readError"].is_null(), "{page}");
        assert_eq!(page["rows"][0][1]["value"], marker);
        explorer.disconnect(key, target);
    }
    explorer.disconnect(&explorer.root, &server);
}

#[test]
#[ignore = "requires scripts/check-server-explorer.py --engine mysql"]
fn live_mysql_sibling_database() {
    mysql_family_sibling_database("mysql", false);
    mysql_family_sibling_database("mysql", true);
}

#[test]
#[ignore = "requires scripts/check-server-explorer.py --engine mariadb"]
fn live_mariadb_sibling_database() {
    mysql_family_sibling_database("mariadb", false);
    mysql_family_sibling_database("mariadb", true);
}

#[test]
#[ignore = "requires scripts/check-server-explorer.py --engine mongodb"]
fn live_mongodb_sibling_database() {
    let explorer = Explorer::new();
    let draft = explorer.new_profile("mongodb");
    let mut fields = draft["fields"].clone();
    fields["name"] = json!("Local MongoDB Explorer fixture");
    fields["host"] = json!("localhost");
    fields["port"] = json!(fixture_port("DS_EXPLORER_MONGO_PORT"));
    fields["database"] = json!("");
    fields["username"] = json!("");
    fields["storage"] = json!("session");
    fields["transport"] = json!("plain");
    fields["authentication"] = json!("none");
    fields["credentialScope"] = json!("database");
    fields["mongo"]["authDatabase"] = Value::Null;
    let password = env::var_os("DS_EXPLORER_MONGO_PASSWORD_FILE");
    let authenticated = password.is_some();
    if let Some(path) = password {
        fields["username"] = json!("explorer_reader");
        fields["authentication"] = json!("password");
        fields = explorer.attach_password(&draft, fields, fs::read(path).unwrap());
    }
    let server = explorer.save_and_connect(&draft, fields, authenticated);
    assert_eq!(server["database"], "admin");
    let databases = explorer.names(&explorer.root, "connection_databases", &server);
    assert!(databases.iter().any(|name| name == "explorer_alpha"));
    assert!(databases.iter().any(|name| name == "explorer_beta"));
    assert_eq!(
        explorer.open_database(&server, "admin").unwrap()["workspaceKey"],
        explorer.root
    );

    let first = explorer.open_database(&server, "explorer_alpha").unwrap();
    let alpha_key = first["workspaceKey"].as_str().unwrap();
    let alpha = &first["context"]["target"];
    let opened = explorer.open_database(&server, "explorer_beta").unwrap();
    assert_eq!(
        explorer.open_database(&server, "explorer_beta").unwrap(),
        opened
    );
    let beta_key = opened["workspaceKey"].as_str().unwrap();
    let beta = &opened["context"]["target"];
    assert_ne!(beta_key, explorer.root);
    explorer.transfer_target(beta_key, beta);
    assert_ne!(beta["sessionId"], alpha["sessionId"]);
    assert_eq!(beta["connectionId"], alpha["connectionId"]);
    assert_eq!(beta["connectionRevision"], alpha["connectionRevision"]);
    assert_eq!(beta["database"], "explorer_beta");
    for (key, target, unique) in [
        (alpha_key, alpha, "alpha_only"),
        (beta_key, beta, "beta_only"),
    ] {
        let mut collections = explorer.names(key, "connection_collections", target);
        collections.sort_unstable();
        assert_eq!(collections, ["activity", unique]);
    }
    assert!(
        explorer
            .ipc(
                alpha_key,
                "connection_collections",
                json!({"sessionId": beta["sessionId"]})
            )
            .is_err()
    );
    let (_, alpha_document) = explorer.inspect_activity(alpha_key, alpha, 1);
    assert_eq!(alpha_document["marker"], "alpha");
    let (page, beta_document) = explorer.inspect_activity(beta_key, beta, 1);
    assert_eq!(beta_document["marker"], "beta");
    let edit = explorer
        .ipc(
            beta_key,
            "mongo_edit_field",
            json!({"sessionId": beta["sessionId"],
        "generation": 1, "pageId": page, "index": 0, "field": "counter"}),
        )
        .unwrap();
    assert_eq!(edit["readOnly"], false);
    assert_eq!(edit["original"], "9007199254740993");
    assert!(edit["captureId"].is_string());
    explorer.disconnect(beta_key, beta);
    assert!(
        explorer
            .ipc(
                beta_key,
                "connection_collections",
                json!({"sessionId": beta["sessionId"]})
            )
            .is_err()
    );
    assert_eq!(
        explorer.inspect_activity(alpha_key, alpha, 2).1["marker"],
        "alpha"
    );

    let replacement = explorer.open_database(&server, "explorer_beta").unwrap();
    assert_ne!(
        replacement["context"]["target"]["sessionId"],
        beta["sessionId"]
    );
    explorer.disconnect(&explorer.root, &server);
    let keys = call(&explorer.window, None, "workspaces_list", json!({})).unwrap();
    assert_eq!(keys["keys"], json!([explorer.root]));
}

#[test]
#[ignore = "requires scripts/check-server-explorer.py --engine postgresql"]
fn live_postgresql_sibling_database() {
    let explorer = Explorer::new();
    let draft = explorer.new_profile("postgresql");
    let mut fields = draft["fields"].clone();
    fields["name"] = json!("Legacy database scope");
    fields["host"] = json!("127.0.0.1");
    fields["port"] = json!(fixture_port("DS_EXPLORER_PG_PORT"));
    fields["database"] = json!("explorer_alpha");
    fields["username"] = json!("explorer_reader");
    fields["storage"] = json!("session");
    fields["transport"] = json!("plain");
    fields.as_object_mut().unwrap().remove("credentialScope");
    let password = fs::read(env::var_os("DS_EXPLORER_PG_PASSWORD_FILE").unwrap()).unwrap();
    let alpha = explorer.save_and_connect(
        &draft,
        explorer.attach_password(&draft, fields, password),
        true,
    );
    let profile = Uuid::parse_str(alpha["connectionId"].as_str().unwrap()).unwrap();
    block_on(explorer.profiles.run(move |registry| {
        registry.forget_session_password_for_test(profile);
        Ok(())
    }))
    .unwrap();
    let databases = explorer.names(&explorer.root, "connection_databases", &alpha);
    assert!(databases.iter().any(|name| name == "explorer_alpha"));
    assert!(databases.iter().any(|name| name == "explorer_beta"));
    assert!(!databases.iter().any(|name| name == "explorer_no_connect"));
    assert!(!databases.iter().any(|name| name == "explorer_disabled"));

    let denied = explorer
        .open_database(&alpha, "explorer_no_connect")
        .unwrap_err();
    assert!(denied.to_string().contains("42501"), "{denied}");

    let session = &alpha["sessionId"];
    let editor = explorer
        .ipc(&explorer.root, "editor_open", json!({"sessionId": session}))
        .unwrap()["editorId"]
        .clone();
    let generation = explorer
        .ipc(
            &explorer.root,
            "private_draft_prepare",
            json!({"sessionId": session, "editorId": editor}),
        )
        .unwrap();
    let private = explorer
        .ipc(
            &explorer.root,
            "private_draft_create",
            json!({"sessionId": session, "editorId": editor, "generation": generation,
                "requestId": Uuid::new_v4(), "title": "Alpha private.sql", "source": "SELECT marker FROM public.activity;"}),
        )
        .unwrap();
    assert_eq!(
        explorer
            .ipc(
                &explorer.root,
                "private_draft_list",
                json!({"sessionId": session, "earlier": false})
            )
            .unwrap()[0]["id"],
        private["id"]
    );
    // The value records the database, stored row, backend and transaction identity.
    let query = "SELECT concat_ws(':', current_database(), marker, pg_backend_pid(), txid_current()) FROM public.activity;";
    let held = explorer.run_pg(
        &explorer.root,
        session,
        &editor,
        &format!("BEGIN; {query}"),
        1,
    );
    assert!(
        held.as_str().unwrap().starts_with("explorer_alpha:alpha:"),
        "{held}"
    );

    let sibling = explorer.open_database(&alpha, "explorer_beta").unwrap();
    let sibling_key = sibling["workspaceKey"].as_str().unwrap();
    let beta = &sibling["context"]["target"];
    let beta_session = &beta["sessionId"];
    explorer.transfer_target(sibling_key, beta);
    assert_ne!(session, beta_session);
    let revision = alpha["connectionRevision"].as_u64().unwrap() as u32;
    let registry = explorer.app.state::<Workspaces>();
    // Metadata for a live document must use the same login as its editor.
    let current = workspaces::resolve(&registry, Some(sibling_key.as_bytes())).unwrap();
    block_on(async {
        let source = crate::ai_context::source::Source::capture(
            &current.workbench,
            &explorer.profiles,
            beta_session.as_str().unwrap(),
        )
        .await
        .unwrap();
        assert!(source.connect(&explorer.profiles).await.is_err());
        let live = source.connect_live(&current.workbench).await.unwrap();
        live.session.close().await.unwrap();
    });
    let held_profile = block_on(registry.holding_profile(profile, revision)).unwrap();
    assert_eq!(held_profile.key().to_string(), explorer.root);
    for earlier in [false, true] {
        assert_eq!(
            explorer
                .ipc(
                    sibling_key,
                    "private_draft_list",
                    json!({"sessionId": beta_session, "earlier": earlier})
                )
                .unwrap(),
            json!([])
        );
    }
    let draft_ticket = explorer
        .ipc(
            sibling_key,
            "editor_draft_ticket",
            json!({"sessionId": beta_session, "kind": "private"}),
        )
        .unwrap();
    assert!(explorer
        .ipc(sibling_key, "private_draft_open", json!({"sessionId": beta_session,
            "draftId": private["id"], "expectedVersion": private["version"], "requestId": draft_ticket}))
        .is_err());
    let schemas = explorer.names(sibling_key, "connection_schemas", beta);
    assert!(schemas.iter().any(|name| name == "beta_only"));
    assert!(!schemas.iter().any(|name| name == "alpha_only"));
    assert!(!schemas.iter().any(|name| name == "explorer_hidden_schema"));
    assert!(
        explorer
            .ipc(
                sibling_key,
                "editor_peek",
                json!({"sessionId": session, "editorId": editor})
            )
            .is_err()
    );
    let beta_editor = explorer
        .ipc(
            sibling_key,
            "editor_open",
            json!({"sessionId": beta_session}),
        )
        .unwrap()["editorId"]
        .clone();
    assert_eq!(
        explorer
            .ipc(
                sibling_key,
                "query_history_set_policy",
                json!({"sessionId": beta_session,
            "policy": {"enabled": true, "retentionDays": 7}})
            )
            .unwrap()["enabled"],
        true
    );
    assert_eq!(
        explorer
            .ipc(
                &explorer.root,
                "query_history_policy",
                json!({"sessionId": session})
            )
            .unwrap()["enabled"],
        false
    );
    let value = explorer.run_pg(sibling_key, beta_session, &beta_editor, query, 0);
    assert!(
        value.as_str().unwrap().starts_with("explorer_beta:beta:"),
        "{value}"
    );
    let history = explorer
        .ipc(
            sibling_key,
            "query_history_list",
            json!({"sessionId": beta_session, "limit": 10}),
        )
        .unwrap();
    assert_eq!(history["entries"].as_array().unwrap().len(), 1);
    assert!(
        explorer
            .ipc(
                &explorer.root,
                "query_history_detail",
                json!({"sessionId": session,
        "entryId": history["entries"][0]["id"]})
            )
            .unwrap()
            .is_null()
    );
    explorer.disconnect(sibling_key, beta);
    let run = explorer
        .ipc(
            &explorer.root,
            "editor_peek",
            json!({"sessionId":session,"editorId":editor}),
        )
        .unwrap()["batch"]["id"]
        .clone();
    let source: QueryResultSource = serde_json::from_value(json!({
        "engine":"postgres", "sessionId":session, "editorId":editor, "runId":run,
        "statement":1, "result":0, "page":{"index":0,"size":50}
    }))
    .unwrap();
    let primary = workspaces::resolve(&registry, Some(explorer.root.as_bytes())).unwrap();
    let captured = block_on(primary.workbench.capture_pg_result(&source)).unwrap();
    let page = block_on((captured.read)(source.page)).unwrap();
    assert_eq!(
        page.page.rows[0][0],
        datastratum_core::Value::Text(held.as_str().unwrap().into())
    );
    block_on((captured.guard)()).unwrap();
    assert_eq!(
        explorer.run_pg(&explorer.root, session, &editor, query, 0),
        held
    );
    let error = block_on((captured.guard)()).unwrap_err();
    assert!(error.contains("stale"), "{error}");
    explorer.disconnect(&explorer.root, &alpha);
}
