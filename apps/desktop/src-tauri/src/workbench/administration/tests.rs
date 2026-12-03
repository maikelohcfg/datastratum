//! The isolated TLS fixture creates ds_shell_reader with CONNECTION LIMIT 2.
//! The Explorer holds one slot. Opening a second reader forces a real 53300
//! on the separate observation connection while leaving Explorer verifiable.
use crate::{
    Workbench,
    editor_commands::test_invoke,
    native_entry::EntryChoice,
    profile_commands, profile_fixture,
    profile_network::LiveDatabase,
    profiles::{Profiles, id},
};
use datastratum_core::{ProfileStorage, WorkbenchContext};
use datastratum_credentials::SecretValue;
use serde_json::{Value, json};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};
use uuid::Uuid;

async fn reader(profiles: &Profiles, owner: (Uuid, u32)) -> LiveDatabase {
    profiles
        .run(move |r| r.saved_material(owner))
        .await
        .unwrap()
        .connect(profiles.fixture_ca())
        .await
        .unwrap()
}

#[test]
#[ignore = "requires the private TLS fixture with two ds_shell_reader connection slots"]
fn saved_profile_binds_refresh_receipts_to_session_and_revision() {
    let root = tempfile::tempdir().unwrap();
    let ca = std::fs::read(std::env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap();
    let profiles = Profiles::with_fixture_ca(root.path().into(), ca);
    let app = mock_builder()
        .manage(profiles.clone())
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::MongoBrowser::new(None),
        ))
        .invoke_handler(tauri::generate_handler![
            super::pg_admin_observe,
            profile_commands::profile_disconnect
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let saved = block_on(profiles.run(move |r| {
        let fields = profile_fixture::fields(false);
        let draft = id(&r.open(None)?.draft_id)?;
        let secret = SecretValue::new(
            std::env::var("DS_PROFILE_READER_PASSWORD")
                .unwrap()
                .into_bytes(),
        );
        r.accept_entry(
            draft,
            fields.clone(),
            Some(EntryChoice {
                secret,
                storage: ProfileStorage::Session,
            }),
        )?;
        r.save(draft, fields)
    }))
    .unwrap();
    let profile = id(saved.profile_id.as_ref().unwrap()).unwrap();
    let owner = (profile, saved.revision);
    let connect = |revision| {
        block_on(async {
            let fields = profiles
                .run(move |r| Ok(r.open(Some(profile))?.fields))
                .await
                .unwrap();
            let owner = (profile, revision);
            let live = reader(&profiles, owner).await;
            let WorkbenchContext::Connected { target } = app
                .state::<crate::workspaces::Workspaces>()
                .sole()
                .connect_saved(live, owner, fields, &profiles)
                .await
                .unwrap()
            else {
                panic!("expected a saved connection")
            };
            json!({"connectionId":target.connection_id,"connectionRevision":target.connection_revision,"sessionId":target.session_id,"database":target.database})
        })
    };
    let observe = |source: &Value, previous: &Value| {
        test_invoke(
            &window,
            "pg_admin_observe",
            json!({"source":source,"previousObservationId":previous}),
        )
    };
    let disconnect = |source: &Value| {
        test_invoke(
            &window,
            "profile_disconnect",
            json!({"profileId":profile,"sessionId":source["sessionId"]}),
        )
        .unwrap()
    };
    let stale = |source: &Value, previous: &Value| {
        let e = observe(source, previous).unwrap_err();
        assert_eq!(e["kind"], "stale");
        assert!(e["retainForObservation"].is_null());
    };
    let capacity = |source: &Value, previous: &Value, expected: &Value| {
        let e = observe(source, previous).unwrap_err();
        assert_eq!(e["kind"], "unavailable");
        assert_eq!(e["sqlstate"], "53300");
        assert_eq!(&e["retainForObservation"], expected);
    };

    let source = connect(saved.revision);
    let first = observe(&source, &Value::Null).unwrap();
    let last = observe(&source, &first["observationId"]).unwrap();
    assert_eq!(first["source"], source);
    assert_eq!(last["data"]["server"]["role"], "ds_shell_reader");
    assert_ne!(first["observationId"], last["observationId"]);
    for (k, v) in [
        ("connectionId", json!(Uuid::new_v4())),
        ("sessionId", json!(Uuid::new_v4())),
        ("connectionRevision", json!(saved.revision + 1)),
        ("database", json!("other_database")),
    ] {
        let mut wrong = source.clone();
        wrong[k] = v;
        stale(&wrong, &last["observationId"]);
    }
    let blocker = block_on(reader(&profiles, owner));
    capacity(&source, &last["observationId"], &last["observationId"]);
    capacity(&source, &first["observationId"], &Value::Null);
    capacity(&source, &last["observationId"], &Value::Null);
    block_on(blocker.session.close()).unwrap();
    disconnect(&source);
    stale(&source, &last["observationId"]);

    let next = connect(saved.revision);
    assert_eq!(next["connectionId"], source["connectionId"]);
    assert_ne!(next["sessionId"], source["sessionId"]);
    let new_receipt = observe(&next, &Value::Null).unwrap();
    let blocker = block_on(reader(&profiles, owner));
    capacity(&next, &last["observationId"], &Value::Null);
    block_on(blocker.session.close()).unwrap();
    stale(&source, &new_receipt["observationId"]);

    let revision = block_on(profiles.run(move |r| {
        let draft = r.open(Some(profile))?;
        let mut edited = draft.fields;
        edited.name = "Renamed administration fixture".into();
        Ok(r.save(id(&draft.draft_id)?, edited)?.revision)
    }))
    .unwrap();
    assert!(revision > saved.revision);
    stale(&next, &new_receipt["observationId"]);
    let revised = connect(revision);
    let current = observe(&revised, &Value::Null).unwrap();
    assert_eq!(current["source"], revised);
    assert_eq!(current["source"]["connectionRevision"], revision);
    stale(&next, &current["observationId"]);
    disconnect(&revised);
}
