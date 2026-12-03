use crate::{
    MongoBrowser, Workbench, desktop_context,
    editor_commands::test_invoke as invoke,
    key_browser::{self, editing},
    native_entry::EntryChoice,
    profile_commands,
    profiles::{Profiles, id},
};
use datastratum_core::{ProfileFields, ProfileStorage};
use datastratum_credentials::SecretValue;
use datastratum_profiles::SelectedCa;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf};
use tauri::{
    App, WebviewWindow, WebviewWindowBuilder,
    test::{MockRuntime, mock_builder},
};

pub(super) struct SavedWindow {
    pub(super) app: App<MockRuntime>,
    pub(super) view: WebviewWindow<MockRuntime>,
    pub(super) state: tempfile::TempDir,
    pub(super) target: Value,
}

impl SavedWindow {
    pub(super) fn new(name: &str) -> Self {
        assert_eq!(env::var("DS_KEY_HOST").unwrap(), "127.0.0.1");
        let state = tempfile::tempdir().unwrap();
        let profiles = Profiles::new(state.path().into());
        let app = mock_builder()
            .manage(profiles.clone())
            .manage(crate::workspaces::Workspaces::single_with_mongo(
                Workbench::new(None),
                MongoBrowser::new(None),
            ))
            .invoke_handler(tauri::generate_handler![
                crate::workbench_context,
                profile_commands::profile_open,
                profile_commands::profile_save,
                profile_commands::profile_connect,
                key_browser::key_scan_start,
                key_browser::key_scan_next,
                key_browser::hash::key_hash_open,
                key_browser::hash::key_hash_resume,
                key_browser::hash::key_hash_start,
                key_browser::hash::key_hash_next,
                key_browser::hash::key_hash_read,
                key_browser::key_inspect,
                key_browser::key_reopen,
                editing::key_edit_stage,
                editing::key_edit_apply,
                editing::key_edit_discard,
                editing::key_edit_status,
                editing::key_edit_verify,
                editing::key_edit_refresh
            ])
            .build(desktop_context())
            .unwrap();
        let view = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let engine = env::var("DS_KEY_TEST_ENGINE").unwrap();
        let draft = invoke(&view, "profile_open", json!({"engine":engine})).unwrap();
        let handle = id(draft["draftId"].as_str().unwrap()).unwrap();
        let mut fields: ProfileFields = serde_json::from_value(draft["fields"].clone()).unwrap();
        fields.name = name.into();
        fields.host = "127.0.0.1".into();
        fields.port = env::var("DS_KEY_PORT").unwrap().parse().unwrap();
        fields.username = env::var("DS_KEY_USERNAME").unwrap();
        fields.database = "1".into();
        fields.storage = ProfileStorage::Session;
        let ca = SelectedCa::read(&PathBuf::from(env::var_os("DS_KEY_CA_FILE").unwrap())).unwrap();
        let file = fs::read(env::var_os("DS_KEY_PASSWORD_FILE").unwrap()).unwrap();
        let secret = SecretValue::new(file.strip_suffix(b"\n").unwrap().to_vec());
        let ready = tauri::async_runtime::block_on(profiles.run(move |registry| {
            let selected = registry.select_ca(handle, fields, ca)?.fields;
            registry.accept_entry(
                handle,
                selected,
                Some(EntryChoice {
                    secret,
                    storage: ProfileStorage::Session,
                }),
            )
        }))
        .unwrap();
        let request = json!({"draftId":ready.draft_id,"fields":ready.fields});
        let saved = invoke(&view, "profile_save", request.clone()).unwrap();
        let target = invoke(&view, "profile_connect", request).unwrap()["target"].clone();
        assert_eq!(target["connectionId"], saved["profileId"]);
        assert_eq!(target["connectionRevision"], 1);
        assert_eq!(target["environmentLaunched"], false);
        assert_eq!(target["database"], "1");
        Self {
            app,
            view,
            state,
            target,
        }
    }

    pub(super) fn call(&self, command: &str, mut args: Value) -> Result<Value, Value> {
        args["sessionId"] = self.target["sessionId"].clone();
        invoke(&self.view, command, args)
    }

    pub(super) fn change_revision(&self) {
        let other = Profiles::new(self.state.path().into());
        let owner = id(self.target["connectionId"].as_str().unwrap()).unwrap();
        tauri::async_runtime::block_on(other.run(move |r| {
            let profile = r.open(Some(owner))?;
            let mut fields = profile.fields;
            fields.name = "Edited in the other window".into();
            r.save(id(&profile.draft_id)?, fields)
        }))
        .unwrap();
    }

    pub(super) fn journal(&self) -> Connection {
        Connection::open(self.state.path().join("activity.sqlite")).unwrap()
    }
}
