//! Exercise portable SQL delivery through the desktop's actual command handlers.
use crate::{
    editor_commands::test_invoke, mongo_browser::MongoBrowser, portable_profile,
    portable_workspace, profile_fixture, profiles::Profiles, workbench::Workbench,
};
use datastratum_core::{ProfileEnvironment, WorkbenchContext};
use serde_json::json;
use std::{env, fs, path::PathBuf};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};
use uuid::Uuid;

#[test]
#[ignore = "Run scripts/portable_workspace_acceptance.py with the disposable PostgreSQL fixture"]
fn inspect_map_connect_and_open_unsent_sql() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("shop");
    let directory = temp.path().join("private");
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../docs/design/portable-workspace-v1/example/ecommerce-database");
    let query = "queries/monthly-revenue.sql";
    let reference = "ecommerce-development";
    for path in ["datastratum.yaml", "connections/development.yaml", query] {
        let dest = workspace.join(path);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(example.join(path), dest).unwrap();
    }
    let sql = fs::read_to_string(workspace.join(query)).unwrap();
    let app = mock_builder()
        .manage(Profiles::with_fixture_ca(
            directory.clone(),
            fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
        ))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .manage(portable_workspace::PortableWorkspace::new(directory))
        .invoke_handler(tauri::generate_handler![
            portable_profile::portable_profiles,
            portable_workspace::portable_trust,
            portable_workspace::portable_state,
            portable_workspace::portable_map,
            portable_workspace::portable_forget,
            portable_workspace::portable_connect,
            portable_workspace::draft::portable_draft,
            portable_workspace::draft::portable_opened,
            portable_workspace::draft::portable_release
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let call = |name, args| test_invoke(&window, name, args);
    let host = app.state::<crate::workspaces::Workspaces>().sole();
    let profiles = app.state::<Profiles>();
    let mut fields = profile_fixture::fields(false);
    fields.environment = ProfileEnvironment::Development;
    fields.name = "Shop development".into();
    let (owner, existing) = block_on(profile_fixture::connect_fixture_fields(
        &host, &profiles, None, fields,
    ));
    block_on(host.disconnect(owner, Uuid::parse_str(&existing).unwrap())).unwrap();
    let view = block_on(portable_workspace::open_folder(
        app.handle(),
        workspace.clone(),
    ))
    .unwrap();
    assert_eq!(view.files.len(), 3);
    assert_eq!(
        view.fingerprint,
        "b914c8754f6cf6f234268e9dad03d84ff20f442c3a965e05ac35be526a652178"
    );
    assert!(!view.trusted);
    assert_eq!(view.profiles[0].id, owner.to_string());
    let connect =
        json!({"workspaceId":view.id,"fingerprint":view.fingerprint,"reference":reference});
    let mut consent = json!({"workspaceId":view.id,"fingerprint":view.fingerprint,"consent":false});
    assert!(call("portable_trust", consent.clone()).is_err());
    assert!(call("portable_connect", connect.clone()).is_err());
    consent["consent"] = json!(true);
    assert_eq!(
        call("portable_trust", consent.clone()).unwrap()["trusted"],
        true
    );
    let mut mapping = connect.clone();
    mapping["profileId"] = json!(owner);
    mapping["revision"] = json!(view.profiles[0].revision + 1);
    assert!(call("portable_map", mapping.clone()).is_err());
    mapping["revision"] = json!(view.profiles[0].revision);
    assert_eq!(
        call("portable_map", mapping).unwrap()["references"][0]["stale"],
        false
    );
    assert_eq!(
        block_on(host.context(false)).unwrap(),
        WorkbenchContext::Disconnected
    );
    let target = call("portable_connect", connect.clone()).unwrap();
    assert_eq!(call("portable_connect", connect).unwrap(), target);
    let catalog = Uuid::parse_str(target["sessionId"].as_str().unwrap()).unwrap();
    let (_, mut different_server) = block_on(host.saved_postgres_origin(catalog)).unwrap();
    different_server.server_start.push_str(" other instance");
    assert!(block_on(host.open_external_draft(catalog, &different_server)).is_err());
    let prior = block_on(host.open_editor(catalog)).unwrap();
    let draft = json!({"workspaceId":view.id,"fingerprint":view.fingerprint,"path":query,"sessionId":catalog});
    let open = || call("portable_draft", draft.clone()).unwrap();
    let ack = |d: &serde_json::Value| json!({"requestId":d["requestId"],"sqlFingerprint":d["open"]["sqlFingerprint"],"editorId":d["open"]["editor"]["editorId"]});
    let bad = open();
    let mut mismatched = ack(&bad);
    mismatched["sqlFingerprint"] = json!("0".repeat(64));
    assert!(call("portable_opened", mismatched).is_err());
    let first = open();
    let id = Uuid::parse_str(first["open"]["editor"]["editorId"].as_str().unwrap()).unwrap();
    assert_ne!(id.to_string(), prior.editor_id);
    assert_eq!(first["open"]["sql"], sql);
    assert!(block_on(host.editor(catalog, id)).is_err());
    call("portable_opened", ack(&first)).unwrap();
    assert!(
        block_on(host.editor(catalog, id))
            .unwrap()
            .peek()
            .batch
            .is_none()
    );
    let pending = open();
    fs::write(workspace.join(query), sql.replace("LIMIT 12", "LIMIT 24")).unwrap();
    assert!(call("portable_opened", ack(&pending)).is_err());
    let refreshed = call("portable_state", json!({"workspaceId":view.id})).unwrap();
    assert_eq!(refreshed["trusted"], false);
    assert_eq!(refreshed["changed"], true);
    assert_eq!(
        refreshed["fingerprint"],
        "1cf4ec3ceac716b96e74b1ea88987656d2920fd00d270df3467025809b5889cd"
    );
    assert!(call("portable_draft", draft.clone()).is_err());
    consent["fingerprint"] = refreshed["fingerprint"].clone();
    call("portable_trust", consent).unwrap();
    block_on(profiles.run(move |r| {
        let draft = r.open(Some(owner))?;
        let mut f = draft.fields;
        f.name = "Shop renamed".into();
        r.save(crate::profiles::id(&draft.draft_id)?, f)
    }))
    .unwrap();
    let rebuilt = call("portable_state", json!({"workspaceId":view.id})).unwrap();
    assert_eq!(rebuilt["references"][0]["stale"], true);
    let forgotten = call("portable_forget", json!({"workspaceId":view.id})).unwrap();
    assert_eq!(forgotten["trusted"], false);
    assert_eq!(
        fs::read_to_string(workspace.join(query)).unwrap(),
        sql.replace("LIMIT 12", "LIMIT 24")
    );
}
