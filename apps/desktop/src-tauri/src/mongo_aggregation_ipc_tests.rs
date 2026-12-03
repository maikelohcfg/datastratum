use crate::{
    MongoBrowser, Workbench, desktop_context, editor_commands::test_invoke as invoke,
    mongo_browser, mongo_browser::aggregation,
};
use datastratum_application::connection::ConnectionMode;
use rusqlite::Connection;
use serde_json::{Value, json};
use tauri::{Manager, WebviewWindowBuilder, test::mock_builder};
use uuid::Uuid;

#[test]
#[ignore = "requires the authenticated check-mongo-browse TLS fixture"]
fn live_aggregation_ownership_and_audit() {
    let state = tempfile::tempdir().unwrap();
    let app = mock_builder()
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(Some((ConnectionMode::VerifiedTls, state.path().into()))),
        ))
        .invoke_handler(tauri::generate_handler![
            super::workbench_context,
            mongo_browser::mongo_open,
            aggregation::mongo_aggregate_preview,
            aggregation::mongo_aggregate_run,
            aggregation::mongo_aggregate_cancel,
        ])
        .build(desktop_context())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "secondary", Default::default())
        .build()
        .unwrap();
    let target = &invoke(&main, "workbench_context", json!({})).unwrap()["target"];
    let session = &target["sessionId"];
    let audit = Connection::open(state.path().join("activity.sqlite")).unwrap();
    let registered = || {
        audit
            .query_row(
                "SELECT COUNT(*) FROM operation WHERE action='document_aggregate'",
                [],
                |r| r.get::<_, u32>(0),
            )
            .unwrap()
    };
    let state_of = |id: &Value| {
        audit
            .query_row(
                "SELECT state FROM operation WHERE id=?1",
                [id.as_str().unwrap()],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
    };
    let spec = json!({"filter":null,"groupField":"tag","descending":true,"limit":25});
    let request = |collection, spec: &Value| json!({"sessionId":session,"runId":Uuid::new_v4().to_string(),"collection":collection,"spec":spec});
    let preview = invoke(&main, "mongo_aggregate_preview", json!({"spec":spec})).unwrap();
    let stages: Value = serde_json::from_str(preview.as_str().unwrap()).unwrap();
    assert_eq!(stages[0]["$group"]["count"]["$sum"]["$numberLong"], "1");
    assert_eq!(
        stages[1]["$sort"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["count", "_id"]
    );
    let mut invalid = spec.clone();
    invalid["groupField"] = json!("");
    assert_eq!(
        invoke(&main, "mongo_aggregate_preview", json!({"spec":invalid})).unwrap_err()["kind"],
        "invalid_filter"
    );
    assert!(invoke(&main, "mongo_aggregate_run", request("activity", &spec)).is_err());
    invoke(&main, "mongo_open", json!({"sessionId":session,"slot":"catalog","generation":1,"collection":null,"filter":null,"limit":100})).unwrap();
    let first = request("activity", &spec);
    assert!(invoke(&other, "mongo_aggregate_run", first.clone()).is_err());
    let mut wrong_session = first.clone();
    wrong_session["sessionId"] = json!(Uuid::new_v4().to_string());
    assert_eq!(
        invoke(&main, "mongo_aggregate_run", wrong_session).unwrap_err()["kind"],
        "stale"
    );
    assert!(invoke(&main, "mongo_aggregate_run", request("undiscovered", &spec)).is_err());
    assert_eq!(registered(), 0);

    let done = invoke(&main, "mongo_aggregate_run", first.clone()).unwrap();
    assert_eq!(done["status"], "completed");
    assert_eq!(done["runId"], first["runId"]);
    assert_eq!(done["pipeline"], preview);
    assert_ne!(done["sessionId"], *session);
    assert_eq!(done["result"]["end"], "complete");
    let rows = done["result"]["rows"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (row["key"].as_str().unwrap(), row["count"].as_str().unwrap()))
            .collect::<Vec<_>>(),
        [("null", "4"), ("\"ABC\"", "1"), ("\"abc\"", "1")]
    );
    let cancel = |id: &Value| {
        invoke(
            &main,
            "mongo_aggregate_cancel",
            json!({"sessionId":session,"runId":id}),
        )
        .unwrap()
    };
    cancel(&first["runId"]);
    assert!(invoke(&main, "mongo_aggregate_run", first.clone()).is_err());
    assert_eq!(state_of(&first["runId"]), "completed");
    assert_eq!(registered(), 1);

    let skipped = request("activity", &spec);
    cancel(&skipped["runId"]);
    let receipt = invoke(&main, "mongo_aggregate_run", skipped.clone()).unwrap();
    assert_eq!(receipt["status"], "cancelled");
    assert_eq!(receipt["result"], Value::Null);
    assert_eq!(state_of(&skipped["runId"]), "cancelled");
    let denied = request("counts_only", &spec);
    assert_eq!(
        invoke(&main, "mongo_aggregate_run", denied.clone()).unwrap_err()["code"],
        13
    );
    assert_eq!(state_of(&denied["runId"]), "failed");

    audit
        .execute_batch(
            "CREATE TRIGGER reject_terminal BEFORE INSERT ON event WHEN NEW.state='completed' AND
        (SELECT action FROM operation WHERE id=NEW.operation_id)='document_aggregate'
        BEGIN SELECT RAISE(ABORT,'fixture'); END",
        )
        .unwrap();
    let interrupted = request("activity", &spec);
    assert!(invoke(&main, "mongo_aggregate_run", interrupted.clone()).is_err());
    assert_eq!(state_of(&interrupted["runId"]), "running");
    assert!(invoke(&main, "mongo_aggregate_run", request("activity", &spec)).is_err());
    assert_eq!(registered(), 4);
    audit.execute_batch("DROP TRIGGER reject_terminal").unwrap();
    let _ = tauri::async_runtime::block_on(
        app.state::<crate::workspaces::Workspaces>()
            .sole()
            .mongo
            .shutdown(),
    );
    assert_eq!(state_of(&interrupted["runId"]), "completed");
    let matches: u32 = audit
        .query_row(
            "SELECT count(DISTINCT session_id) FROM operation WHERE
        action='document_aggregate' AND actor='desktop' AND connection_id=?1 AND revision=?2",
            (
                target["connectionId"].as_str().unwrap(),
                target["connectionRevision"].as_i64().unwrap(),
            ),
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(matches, 4);
}
