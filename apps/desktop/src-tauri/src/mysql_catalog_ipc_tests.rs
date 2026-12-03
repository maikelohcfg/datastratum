//! Command routing, lease binding and in-flight revision withdrawal through the Tauri IPC boundary.
use crate::{
    MongoBrowser, Workbench, desktop_context,
    editor_commands::test_invoke as invoke,
    mysql_profile_tests::draft,
    profile_commands,
    profiles::{Profiles, id},
    workbench::catalog,
};
use datastratum_core::ProfileEngine;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tauri::{WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};

fn wait(path: &Path) {
    let until = Instant::now() + Duration::from_secs(20);
    while !path.exists() {
        assert!(Instant::now() < until, "missing fixture checkpoint");
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn checkpoint(root: &Path, name: &str) {
    fs::write(root.join(name), []).unwrap();
    wait(&root.join(format!("{name}.ok")));
}

#[test]
#[ignore = "requires scripts/check-mysql-catalog-desktop.py"]
fn catalog_pages_and_late_results_are_bound_to_a_saved_session() {
    let root = PathBuf::from(std::env::var_os("DS_CATALOG_PROOF").unwrap());
    let family = fs::read_to_string(root.join("family")).unwrap();
    let engine = match family.as_str() {
        "mysql" => ProfileEngine::Mysql,
        "mariadb" => ProfileEngine::Mariadb,
        _ => panic!("fixture"),
    };
    let directory = tempfile::tempdir().unwrap();
    let profiles = Profiles::new(directory.path().into());
    let app = mock_builder()
        .manage(profiles.clone())
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .invoke_handler(tauri::generate_handler![
            crate::workbench_context,
            profile_commands::profile_save,
            profile_commands::profile_connect,
            catalog::mysql_catalog_objects,
            catalog::mysql_catalog_columns
        ])
        .build(desktop_context())
        .unwrap();
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "other", Default::default())
        .build()
        .unwrap();
    let prepared = block_on(draft(&app, &root, engine, false));
    let args = json!({"draftId":prepared.draft_id,"fields":prepared.fields});
    invoke(&view, "profile_save", args.clone()).unwrap();
    let target = invoke(&view, "profile_connect", args.clone()).unwrap()["target"].clone();
    let source_for = |t: &Value| json!({"connectionId":t["connectionId"],"connectionRevision":t["connectionRevision"],"sessionId":t["sessionId"],"database":t["database"]});
    let source = source_for(&target);
    let list = |s: &Value, after: Value| {
        invoke(
            &view,
            "mysql_catalog_objects",
            json!({"source":s,"after":after}),
        )
    };
    let columns = |s: &Value, p: &Value, object: &str, after: Value| {
        invoke(
            &view,
            "mysql_catalog_columns",
            json!({"source":s,"pageId":p["pageId"],"objectName":object,"after":after}),
        )
    };
    let request = json!({"source":source,"after":null});
    assert!(invoke(&other, "mysql_catalog_objects", request.clone()).is_err());
    assert!(
        invoke(
            &other,
            "mysql_catalog_columns",
            json!({"source":source,"pageId":"fake","objectName":"fake","after":null})
        )
        .is_err()
    );
    for (field, value) in [
        ("connectionId", json!(uuid::Uuid::new_v4().to_string())),
        ("connectionRevision", json!(7)),
        ("sessionId", json!(uuid::Uuid::new_v4().to_string())),
        ("database", json!("ds_restricted")),
    ] {
        let mut wrong = source.clone();
        wrong[field] = value;
        assert_eq!(list(&wrong, Value::Null).unwrap_err()["kind"], "closed");
    }
    checkpoint(&root, "opened");
    let first = list(&source, Value::Null).unwrap();
    assert_eq!(first["source"], source);
    assert_eq!(first["objects"].as_array().unwrap().len(), 25);
    let structure = columns(&source, &first, "fixture_type_samples", Value::Null).unwrap();
    assert_eq!(structure["pageId"], first["pageId"]);
    assert_eq!(structure["source"], source);
    assert_eq!(structure["columns"][0]["primaryKeyOrdinal"], 1);
    assert_eq!(structure["columns"][2]["nativeType"], "decimal(38,18)");
    assert_eq!(structure["columns"][3]["nullable"], true);
    assert_eq!(
        columns(&source, &first, "other_schema_only", Value::Null).unwrap_err()["kind"],
        "stale_page"
    );
    let tail = list(&source, first["nextAfter"].clone()).unwrap();
    assert_eq!(tail["after"], first["nextAfter"]);
    assert!(tail["nextAfter"].is_null());
    assert_eq!(
        columns(&source, &first, "fixture_type_samples", Value::Null).unwrap_err()["kind"],
        "stale_page"
    );
    let back = list(&source, Value::Null).unwrap();
    assert_ne!(first["pageId"], back["pageId"]);
    let wide = columns(&source, &back, "fixture_wide", Value::Null).unwrap();
    assert_eq!(wide["columns"].as_array().unwrap().len(), 50);
    let rest = columns(&source, &back, "fixture_wide", wide["nextAfter"].clone()).unwrap();
    assert_eq!(rest["columns"].as_array().unwrap().len(), 3);
    assert_eq!(
        columns(&source, &back, "fixture_large", Value::Null).unwrap_err()["kind"],
        "limit"
    );
    checkpoint(&root, "remove");
    assert_eq!(
        columns(&source, &back, "fixture_gone", Value::Null).unwrap_err()["kind"],
        "gone"
    );
    assert_eq!(
        columns(&source, &back, "fixture_gone", Value::Null).unwrap_err()["kind"],
        "stale_page"
    );
    checkpoint(&root, "kill");
    assert_eq!(list(&source, Value::Null).unwrap_err()["kind"], "closed");
    assert_eq!(
        invoke(&view, "workbench_context", json!({})).unwrap(),
        json!({"state":"profile_closed","changed":false})
    );
    let new_target = invoke(&view, "profile_connect", args).unwrap()["target"].clone();
    let new_source = source_for(&new_target);
    assert_ne!(source["sessionId"], new_source["sessionId"]);
    assert_eq!(list(&source, Value::Null).unwrap_err()["kind"], "closed");
    let peer = Profiles::new(directory.path().into());
    let profile = id(target["connectionId"].as_str().unwrap()).unwrap();
    checkpoint(&root, "race");
    std::thread::scope(|scope| {
        scope.spawn(|| {
            wait(&root.join("reply_held"));
            block_on(peer.run(move |r| {
                let d = r.open(Some(profile))?;
                let mut f = d.fields;
                f.name = "Revised during catalog read".into();
                r.save(id(&d.draft_id)?, f)
            }))
            .unwrap();
            fs::write(root.join("release"), []).unwrap();
        });
        let rejected = list(&new_source, Value::Null).unwrap_err();
        assert_eq!(rejected["kind"], "revised");
        assert!(rejected.get("objects").is_none());
    });
    assert_eq!(
        invoke(&view, "workbench_context", json!({})).unwrap(),
        json!({"state":"profile_closed","changed":true})
    );
    let db = rusqlite::Connection::open(directory.path().join("activity.sqlite")).unwrap();
    let recorded:i64=db.query_row("SELECT COUNT(*) FROM operation WHERE action='metadata' AND connection_id=?1 AND revision=1 AND session_id IN (?2,?3)",
        rusqlite::params![target["connectionId"].as_str(),target["sessionId"].as_str(),new_target["sessionId"].as_str()],|r|r.get(0)).unwrap();
    assert_eq!(recorded, 10);
}
