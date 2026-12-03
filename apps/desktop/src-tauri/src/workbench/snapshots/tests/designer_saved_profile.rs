use super::super::{Snapshots, designer};
use crate::{
    Workbench,
    editor_commands::test_invoke,
    native_entry::EntryChoice,
    profile_commands, profile_fixture,
    profiles::{Profiles, id},
};
use datastratum_core::{ProfileStorage, WorkbenchContext, WorkbenchTarget};
use datastratum_credentials::SecretValue;
use serde_json::{Value, json};
use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};
use uuid::Uuid;

#[test]
#[ignore = "Run scripts/postgres_table_designer_profile.py for an isolated saved-profile TLS fixture."]
fn independent_reviews_duplicate_dispatch_and_reconnect() {
    let directory = tempfile::tempdir().unwrap();
    let ca = std::fs::read(std::env::var_os("DS_TLS_FIXTURE_CA").unwrap()).unwrap();
    let profiles = Profiles::with_fixture_ca(directory.path().into(), ca);
    let saved = block_on(profiles.run(|repo| {
        let mut fields = profile_fixture::fields(false);
        fields.username = "ds_designer".into();
        let draft = id(&repo.open(None)?.draft_id)?;
        repo.accept_entry(
            draft,
            fields.clone(),
            Some(EntryChoice {
                secret: SecretValue::new(
                    std::env::var("DS_PROFILE_READER_PASSWORD")
                        .unwrap()
                        .into_bytes(),
                ),
                storage: ProfileStorage::Session,
            }),
        )?;
        repo.save(draft, fields)
    }))
    .unwrap();
    let profile = id(saved.profile_id.as_ref().unwrap()).unwrap();
    let owner = (profile, saved.revision);
    let app = mock_builder()
        .manage(profiles.clone())
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::MongoBrowser::new(None),
        ))
        .manage(Snapshots::open(directory.path()))
        .invoke_handler(tauri::generate_handler![
            designer::pg_designer_open,
            designer::pg_designer_preview,
            designer::pg_designer_review,
            designer::execution::pg_designer_apply,
            designer::execution::pg_designer_status,
            designer::execution::pg_designer_verify,
            profile_commands::profile_disconnect
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let invoke = |cmd: &str, args: Value| test_invoke(&window, cmd, args);
    let connect = || {
        block_on(async {
            let fields = profiles
                .run(move |repo| Ok(repo.open(Some(profile))?.fields))
                .await
                .unwrap();
            let material = profiles
                .run(move |repo| repo.saved_material(owner))
                .await
                .unwrap();
            let live = material.connect(profiles.fixture_ca()).await.unwrap();
            let WorkbenchContext::Connected { target } = app
                .state::<crate::workspaces::Workspaces>()
                .sole()
                .connect_saved(live, owner, fields, &profiles)
                .await
                .unwrap()
            else {
                panic!("expected saved profile to connect");
            };
            target
        })
    };
    let source = |target: &WorkbenchTarget, table: &str| {
        json!({
            "connectionId":target.connection_id, "connectionRevision":target.connection_revision,
            "sessionId":target.session_id, "database":target.database, "schema":"dispatch", "table":table
        })
    };
    let review = |s: &Value, name: &str| {
        let base = invoke("pg_designer_open", json!({"source":s, "fresh":false})).unwrap();
        assert_eq!(base["phase"], "draft");
        assert_eq!(base["baseline"]["login"], "ds_designer");
        let args = json!({"source":s, "baselineId":base["baselineId"],
            "draft":{"column":name, "dataType":"integer", "uniqueName":null}});
        let sql = invoke("pg_designer_preview", args.clone()).unwrap();
        let decision = invoke("pg_designer_review", args).unwrap();
        assert_eq!(decision["sql"], sql);
        assert_eq!(decision["source"], *s);
        assert_eq!(decision["phase"], "reviewed");
        decision
    };
    let action = |cmd: &str, s: &Value, review: &Value| {
        invoke(cmd, json!({"source":s, "reviewId":review["reviewId"]}))
    };

    let first_session = connect();
    let a = source(&first_session, "table_a");
    let b = source(&first_session, "table_b");
    let ra = review(&a, "first addition");
    let rb = review(&b, "second addition");
    assert_ne!(ra["reviewId"], rb["reviewId"]);
    assert_eq!(action("pg_designer_status", &a, &ra).unwrap(), ra);
    assert_eq!(action("pg_designer_status", &b, &rb).unwrap(), rb);
    for (field, value) in [
        ("sessionId", json!(Uuid::new_v4())),
        ("connectionId", json!(Uuid::new_v4())),
        ("connectionRevision", json!(saved.revision + 1)),
        ("database", json!("another_database")),
    ] {
        let mut forged = a.clone();
        forged[field] = value;
        assert_eq!(
            action("pg_designer_apply", &forged, &ra).unwrap_err()["kind"],
            "stale"
        );
    }
    assert!(action("pg_designer_apply", &b, &ra).is_err());

    // A table that does not exist yet is reviewed and created through the same commands.
    let c = source(&first_session, "table_c");
    let open_new = |s: &Value, fresh: bool| {
        invoke(
            "pg_designer_open",
            json!({"source":s, "fresh":fresh, "create":true}),
        )
    };
    assert_eq!(open_new(&a, true).unwrap_err()["sqlstate"], "42P07");
    let vacant = open_new(&c, true).unwrap();
    assert_eq!(vacant["phase"], "draft");
    assert_eq!(vacant["baseline"]["fingerprint"], "absent");
    assert_eq!(vacant["baseline"]["canAlter"], true);
    let column = |name: &str, kind: &str, more: Value| {
        let mut column = json!({"name":name, "dataType":kind, "length":null, "precision":null,
            "scale":null, "nullable":true, "default":null, "identity":null});
        column
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        column
    };
    let creation = json!({"source":c, "baselineId":vacant["baselineId"], "draft":{
        "column":"", "dataType":"text", "uniqueName":null, "create":{
            "columns":[
                column("id", "bigint", json!({"nullable":false, "identity":"always"})),
                column("note", "varchar", json!({"length":40, "default":{"kind":"literal","value":"new"}})),
            ],
            "primaryKey":{"name":null, "columns":["id"]}, "uniques":[],
            "comment":"Created by the desktop designer test"}}});
    let created_sql = invoke("pg_designer_preview", creation.clone()).unwrap();
    assert_eq!(created_sql.as_array().unwrap().len(), 2);
    let rc = invoke("pg_designer_review", creation).unwrap();
    assert_eq!(rc["sql"], created_sql);
    // A creation review cannot be redirected at an existing table.
    assert!(action("pg_designer_apply", &a, &rc).is_err());
    let created = action("pg_designer_apply", &c, &rc).unwrap();
    assert_eq!(created["phase"], "committed");
    assert_eq!(action("pg_designer_apply", &c, &rc).unwrap(), created);

    let committed = action("pg_designer_apply", &a, &ra).unwrap();
    assert_eq!(committed["phase"], "committed");
    assert_eq!(action("pg_designer_apply", &a, &ra).unwrap(), committed);
    assert_eq!(
        action("pg_designer_apply", &b, &rb).unwrap()["phase"],
        "committed"
    );
    invoke(
        "profile_disconnect",
        json!({"profileId":profile,"sessionId":first_session.session_id}),
    )
    .unwrap();

    let next_session = connect();
    assert_eq!(next_session.connection_id, first_session.connection_id);
    assert_ne!(next_session.session_id, first_session.session_id);
    assert_eq!(
        action("pg_designer_verify", &a, &ra).unwrap_err()["kind"],
        "stale"
    );
    for (table, decision) in [("table_a", &ra), ("table_b", &rb)] {
        let current = source(&next_session, table);
        let receipt = invoke("pg_designer_open", json!({"source":current,"fresh":false})).unwrap();
        assert_eq!(receipt["phase"], "committed");
        assert_eq!(receipt["reviewId"], decision["reviewId"]);
        assert_eq!(receipt["source"], current);
        let proof = action("pg_designer_verify", &current, decision).unwrap();
        assert_eq!(proof["verification"], "expected");
        assert_eq!(proof["reviewId"], decision["reviewId"]);
        let observed = proof["observed"]["columns"].as_array().unwrap();
        assert_eq!(observed.len(), 2);
        assert_eq!(observed[1]["name"], decision["draft"]["column"]);
        assert_eq!(observed[1]["nativeType"], "integer");
        assert_eq!(observed[1]["nullable"], true);
    }
    // The creation receipt is recovered by name in the new session and verified there.
    let current = source(&next_session, "table_c");
    let receipt = invoke(
        "pg_designer_open",
        json!({"source":current, "fresh":true, "create":true}),
    )
    .unwrap();
    assert_eq!(receipt["phase"], "committed");
    assert_eq!(receipt["reviewId"], rc["reviewId"]);
    let proof = action("pg_designer_verify", &current, &rc).unwrap();
    assert_eq!(proof["verification"], "expected");
    let observed = proof["observed"]["columns"].as_array().unwrap();
    assert_eq!(observed.len(), 2);
    assert_eq!(observed[0]["nullable"], false);
    assert_eq!(observed[1]["nativeType"], "character varying(40)");
    // The table that now exists opens in the ordinary designer with no inherited receipt.
    let table = invoke("pg_designer_open", json!({"source":current, "fresh":false})).unwrap();
    assert_eq!(table["phase"], "draft");
    assert_eq!(table["reviewId"], Value::Null);
    assert_eq!(table["baseline"]["columns"].as_array().unwrap().len(), 2);
    invoke(
        "profile_disconnect",
        json!({"profileId":profile,"sessionId":next_session.session_id}),
    )
    .unwrap();
}
