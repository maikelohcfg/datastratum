use super::{
    adapter::{BatchWrite, Column, DataType, Relational, Table},
    journal::{Boundary, Journal},
    mapping, review_relational,
};
use datastratum_core::{
    DiagramObjectRef, MovementEndpoint, MovementEndpointId, MovementEngine, MovementHistory,
    MovementMode, MovementObjects, MovementPhase, MovementReceipt, MovementRequest, MovementReview,
    Row,
};
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;

struct Catalog {
    endpoint: MovementEndpoint,
    table: Table,
    file_identity: Option<[u8; 24]>,
}

#[async_trait::async_trait]
impl Relational for Catalog {
    fn endpoint(&self) -> &MovementEndpoint {
        &self.endpoint
    }

    fn local_file_identity(&self) -> Option<[u8; 24]> {
        self.file_identity
    }

    async fn check_current(&self) -> Result<(), String> {
        Ok(())
    }

    async fn list(&self, _: Option<DiagramObjectRef>) -> Result<MovementObjects, String> {
        unreachable!("review inspects the exact names")
    }

    async fn inspect(&self, table: &DiagramObjectRef) -> Result<Option<Table>, String> {
        Ok((table == &self.table.object).then(|| self.table.clone()))
    }

    async fn stream(&self, _: &Table, _: mpsc::Sender<Vec<Row>>) -> Result<(), String> {
        unreachable!("review does not read rows")
    }

    async fn append(&self, _: &Table, _: &[String], _: &[Row]) -> Result<BatchWrite, String> {
        unreachable!("review does not write")
    }

    async fn verify(
        &self,
        _: &Table,
        _: &[String],
        _: &[Row],
        _: &serde_json::Value,
    ) -> Result<u64, String> {
        unreachable!("review does not write")
    }
}

fn catalog(database_identity: &str, revision: &str, primary: bool) -> Arc<Catalog> {
    Arc::new(Catalog {
        file_identity: None,
        endpoint: MovementEndpoint {
            id: MovementEndpointId {
                workspace_id: Uuid::new_v4().to_string(),
                session_id: Uuid::new_v4().to_string(),
            },
            engine: MovementEngine::Postgres,
            name: "Development".into(),
            database: "customers".into(),
            environment: "Development".into(),
            write_blocker: None,
        },
        table: Table {
            object: DiagramObjectRef::new("public", "contacts"),
            physical_identity: format!("{database_identity}.oid=32768"),
            revision: revision.into(),
            columns: vec![Column {
                name: "id".into(),
                native_type: "bigint".into(),
                data_type: DataType::Integer {
                    bits: 64,
                    signed: true,
                },
                nullable: false,
                writable: true,
                updatable: true,
                defaulted: false,
            }],
            primary_key: if primary { vec!["id".into()] } else { vec![] },
            unique_keys: vec![],
            write_blocker: None,
        },
    })
}

async fn preview(source: Arc<Catalog>, destination: Arc<Catalog>) -> MovementReview {
    let mut review = MovementReview {
        id: Uuid::new_v4().to_string(),
        request: MovementRequest {
            mode: MovementMode::Copy,
            source: source.endpoint.id.clone(),
            source_objects: vec![source.table.object.clone()],
            destination: destination.endpoint.id.clone(),
            destination_object: Some(destination.table.object.clone()),
            destination_namespace: None,
            mappings: None,
            tables: None,
            resume_from: None,
        },
        source: source.endpoint.clone(),
        destination: destination.endpoint.clone(),
        source_columns: vec![],
        destination_columns: vec![],
        mappings: vec![],
        steps: vec![],
        issues: vec![],
        tables: None,
    };
    review_relational(source, destination, &mut review)
        .await
        .unwrap();
    review
}

#[tokio::test]
async fn physical_scope_distinguishes_identical_table_names_and_native_object_ids() {
    let left = catalog("cluster1.database42", "reader", true);
    let other_database = catalog("cluster1.database43", "writer", true);
    let other_cluster = catalog("cluster2.database42", "writer", true);
    assert!(
        preview(left.clone(), other_database)
            .await
            .issues
            .is_empty()
    );
    assert!(preview(left.clone(), other_cluster).await.issues.is_empty());
    let alias = catalog("cluster1.database42", "writer", true);
    let rejected = preview(left, alias).await;
    assert!(
        rejected
            .issues
            .iter()
            .any(|issue| issue.contains("same native table"))
    );
}

#[tokio::test]
async fn keyless_destination_is_blocked_before_dispatch() {
    let left = catalog("cluster1.database42", "reader", true);
    let keyless = catalog("cluster1.database43", "writer", false);
    let review = preview(left, keyless).await;
    assert!(
        review
            .issues
            .iter()
            .any(|issue| issue.contains("stable primary key"))
    );
}

#[tokio::test]
async fn local_file_alias_is_detected_independently_of_labels_and_table_names() {
    let mut source = catalog("cluster1.database42", "reader", true);
    let mut destination = catalog("cluster1.database43", "writer", true);
    let first = Arc::get_mut(&mut source).unwrap();
    first.endpoint.name = "original.sqlite3".into();
    first.endpoint.engine = MovementEngine::Sqlite;
    first.file_identity = Some([48; 24]);
    let second = Arc::get_mut(&mut destination).unwrap();
    second.endpoint.name = "renamed.sqlite3".into();
    second.endpoint.engine = MovementEngine::Sqlite;
    second.table.object.name = "separate".into();
    second.file_identity = Some([48; 24]);
    assert!(
        preview(source.clone(), destination.clone())
            .await
            .issues
            .iter()
            .any(|issue| issue.contains("different destination file"))
    );
    Arc::get_mut(&mut destination).unwrap().file_identity = Some([49; 24]);
    assert!(preview(source, destination).await.issues.is_empty());
}

#[test]
fn bounded_unicode_and_temporal_types_have_distinct_meaning() {
    assert!(!mapping::lossless(
        &DataType::Text { limit: Some(10) },
        &DataType::Utf16Text { limit: 10 }
    ));
    assert!(mapping::lossless(
        &DataType::Text { limit: Some(10) },
        &DataType::Utf16Text { limit: 20 }
    ));
    assert!(!mapping::lossless(
        &DataType::Timestamp {
            fraction: 3,
            zoned: true
        },
        &DataType::TimestampOffset { fraction: 7 }
    ));
}

#[test]
fn reopened_private_receipt_preserves_unconfirmed_dispatch() {
    let directory = tempfile::tempdir().unwrap();
    let record = MovementHistory {
        mode: MovementMode::Copy,
        source: "Source customers".into(),
        destination: "Target archive".into(),
        receipt: MovementReceipt {
            id: Uuid::new_v4().to_string(),
            phase: MovementPhase::Running,
            rows_committed: "100".into(),
            rows_verified: "100".into(),
            steps_committed: 0,
            steps_verified: 0,
            message: "Native diagnostic might contain a private value.".into(),
            tables: None,
            resumable: None,
        },
        request: None,
    };
    let journal = Journal::open(directory.path()).unwrap();
    journal.begin("main", &record).unwrap();
    journal.save(&record, Boundary::Dispatch).unwrap();
    let persisted = journal.read("main", &record.receipt.id).unwrap().unwrap();
    assert!(!persisted.receipt.message.contains("private value"));
    drop(journal);
    let reopened = Journal::open(directory.path()).unwrap();
    let saved = reopened.read("main", &record.receipt.id).unwrap().unwrap();
    assert_eq!(saved.receipt.phase, MovementPhase::OutcomeUnknown);
    assert_eq!(saved.source, record.source);
    assert_eq!(saved.destination, record.destination);
    assert_eq!(saved.receipt.rows_verified, "100");
    assert!(
        reopened
            .read("other", &record.receipt.id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn sqlite_copy_and_dependency_migration_use_window_scoped_native_commands() {
    use crate::{
        data_movement, desktop_context,
        profiles::Profiles,
        sqlserver::SqlServer,
        workbench_windows::{WorkbenchWindows, authorize},
        workspaces::{Shared, Workspaces, launch_pair, tests::call},
    };
    use datastratum_core::SqliteFileIntent;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::{
        path::Path,
        thread,
        time::{Duration, Instant},
    };
    use tauri::{Manager, WebviewWindowBuilder, test::mock_builder};

    let private = tempfile::tempdir().unwrap();
    let fixtures = tempfile::tempdir().unwrap();
    let from = fixtures.path().join("dev.sqlite3");
    let to = fixtures.path().join("archive.sqlite3");
    Connection::open(&from).unwrap().execute_batch(
        "CREATE TABLE contacts(id INTEGER NOT NULL PRIMARY KEY, name TEXT NOT NULL, picture BLOB);
         INSERT INTO contacts VALUES (9007199254740993,'Jun',x'00ff'),(2,'Taylor',NULL);
         CREATE TABLE teams(id INTEGER NOT NULL PRIMARY KEY, label TEXT NOT NULL);
         CREATE TABLE members(id INTEGER NOT NULL PRIMARY KEY, team INTEGER NOT NULL REFERENCES teams(id), note TEXT);
         CREATE INDEX members_team ON members(team);
         INSERT INTO teams VALUES (17,'Planning');
         INSERT INTO members VALUES (33,17,'Analyst');
         CREATE TABLE staging(id INTEGER NOT NULL PRIMARY KEY, label TEXT NOT NULL);
         CREATE TABLE incoming(id INTEGER NOT NULL PRIMARY KEY, token TEXT NOT NULL);
         INSERT INTO staging VALUES (1,'Approved');
         INSERT INTO incoming VALUES (9,'unique-token');
         CREATE TABLE imported_labels(id INTEGER NOT NULL PRIMARY KEY, region INTEGER NOT NULL, code INTEGER NOT NULL, label TEXT NOT NULL);
         INSERT INTO imported_labels VALUES (90,4,5,'Updated'),(92,4,6,'Absent');"
    ).unwrap();
    Connection::open(&to).unwrap().execute_batch(
        "CREATE TABLE contacts(id INTEGER NOT NULL PRIMARY KEY, name TEXT NOT NULL, picture BLOB);
         INSERT INTO contacts VALUES (500,'Existing',NULL);
         CREATE TABLE archive(id INTEGER NOT NULL PRIMARY KEY, label TEXT NOT NULL);
         CREATE TABLE token_store(id INTEGER NOT NULL PRIMARY KEY, token TEXT NOT NULL UNIQUE);
         INSERT INTO token_store VALUES (8,'unique-token');
         CREATE TABLE known_labels(id INTEGER NOT NULL PRIMARY KEY, region INTEGER NOT NULL, code INTEGER NOT NULL,
           label TEXT NOT NULL, notes TEXT NOT NULL, UNIQUE(region,code));
         INSERT INTO known_labels VALUES (91,4,5,'Old','Preserved');"
    ).unwrap();

    let shared = Shared::default();
    let first = launch_pair(&shared, None, None);
    let app = mock_builder()
        .manage(Profiles::new(private.path().to_owned()))
        .manage(Workspaces::new(shared, first))
        .manage(WorkbenchWindows::default())
        .manage(SqlServer::new(false))
        .manage(data_movement::DataMovement::open(private.path()))
        .invoke_handler(authorize(tauri::generate_handler![
            crate::workspaces::workspaces_list,
            crate::workspaces::workspace_open,
            crate::workbench::sqlite_files::sqlite_file_admit,
            data_movement::data_movement_endpoints,
            data_movement::data_movement_objects,
            data_movement::data_movement_review,
            data_movement::data_movement_start,
            data_movement::data_movement_status,
            data_movement::data_movement_history,
        ]))
        .build(desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let invoke = |command, args| call(&window, None, command, args).unwrap();
    let list = invoke("workspaces_list", json!({}));
    let origin_scope = list["keys"][0].as_str().unwrap();
    let archive_scope = invoke("workspace_open", json!({}));
    let archive_scope = archive_scope.as_str().unwrap();
    let admit = |scope: &str, path: &Path, access: &str| {
        let workspace = app
            .state::<Workspaces>()
            .get_for("main", Uuid::parse_str(scope).unwrap())
            .unwrap();
        let selected = tauri::async_runtime::block_on(workspace.workbench.capture_sqlite_file(
            path.to_owned(),
            private.path().to_owned(),
            SqliteFileIntent::Open,
        ))
        .unwrap();
        let result = call(&window, Some(scope), "sqlite_file_admit", json!({
            "selectionId": selected.selection_id, "requestId": Uuid::new_v4().to_string(), "access": access,
        })).unwrap();
        json!({"workspaceId":scope,"sessionId":result["receipt"]["sessionId"]})
    };
    let source = admit(origin_scope, &from, "read_only");
    let destination = admit(archive_scope, &to, "read_write");
    let endpoints = invoke("data_movement_endpoints", json!({}));
    assert_eq!(endpoints.as_array().unwrap().len(), 2);
    assert!(endpoints[0]["writeBlocker"].is_string());
    assert!(endpoints[1]["writeBlocker"].is_null());
    let tables = invoke(
        "data_movement_objects",
        json!({"endpoint":source,"after":null}),
    );
    assert!(
        tables["objects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|table| table["name"] == "contacts")
    );
    let begin = |review: &Value| {
        assert_eq!(review["issues"], json!([]), "{review:?}");
        let args = json!({"reviewId":review["id"]});
        invoke("data_movement_start", args.clone());
        // Re-delivering the same decision must address the same running receipt.
        assert_eq!(
            invoke("data_movement_start", args.clone())["id"],
            review["id"]
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status = invoke("data_movement_status", args.clone());
            if status["phase"] != "running" {
                break status;
            }
            assert!(Instant::now() < deadline, "movement did not finish");
            thread::sleep(Duration::from_millis(10));
        }
    };
    let copied = begin(&invoke(
        "data_movement_review",
        json!({"request":{
            "mode":"copy","source":source,"sourceObjects":[{"schema":"main","name":"contacts"}],
            "destination":destination,"destinationObject":{"schema":"main","name":"contacts"},
            "destinationNamespace":null,"mappings":null,
        }}),
    ));
    assert_eq!(copied["phase"], "verified", "{copied:?}");
    assert_eq!(copied["rowsVerified"], "2");
    let fresh =
        Connection::open_with_flags(&to, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let actual: (i64, String, Vec<u8>) = fresh
        .query_row(
            "SELECT id,name,picture FROM contacts WHERE name='Jun'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(actual, (9_007_199_254_740_993, "Jun".into(), vec![0, 255]));
    let existing: u32 = fresh
        .query_row("SELECT count(*) FROM contacts WHERE id=500", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(existing, 1);

    let batch_review = |tables: Value, resume: Option<&Value>| {
        invoke(
            "data_movement_review",
            json!({"request":{
                "mode":"copy","source":source,"sourceObjects":[],
                "destination":destination,"destinationObject":null,"destinationNamespace":null,"mappings":null,
                "tables":tables,"resumeFrom":resume,
            }}),
        )
    };
    let batch = json!([
        {"source":{"schema":"main","name":"contacts"},"destination":{"schema":"main","name":"contacts"},
         "action":"copy","mappings":null,"writeMode":"insert_missing"},
        {"source":{"schema":"main","name":"teams"},"destination":{"schema":"main","name":"business_teams"},
         "action":"create","mappings":null,"writeMode":"append"},
        {"source":{"schema":"main","name":"members"},"destination":null,"action":"skip","mappings":null,
         "writeMode":"append"}
    ]);
    let reviewed = batch_review(batch, None);
    assert_eq!(reviewed["tables"][0]["matchColumns"], json!(["id"]));
    assert!(reviewed["tables"][1]["steps"][0]["statement"].is_string());
    let copied_batch = begin(&reviewed);
    assert_eq!(copied_batch["phase"], "verified", "{copied_batch:?}");
    assert_eq!(copied_batch["tables"][0]["rowsInserted"], "0");
    assert_eq!(copied_batch["tables"][0]["rowsSkipped"], "2");
    assert_eq!(copied_batch["tables"][1]["rowsInserted"], "1");
    assert_eq!(copied_batch["tables"][2]["phase"], "skipped");

    let secondary = batch_review(
        json!([
            {"source":{"schema":"main","name":"imported_labels"},"destination":{"schema":"main","name":"known_labels"},
             "action":"copy","mappings":null,"writeMode":"update_only","matchColumns":["region","code"]}
        ]),
        None,
    );
    assert_eq!(
        secondary["tables"][0]["matchColumns"],
        json!(["region", "code"])
    );
    let updated = begin(&secondary);
    assert_eq!(updated["phase"], "verified", "{updated:?}");
    assert_eq!(updated["tables"][0]["rowsUpdated"], "1");
    assert_eq!(updated["tables"][0]["rowsSkipped"], "1");
    let retained: (u32, String, String) = fresh
        .query_row(
            "SELECT id,label,notes FROM known_labels WHERE region=4 AND code=5",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(retained, (91, "Updated".into(), "Preserved".into()));

    let pending = json!([
        {"source":{"schema":"main","name":"staging"},"destination":{"schema":"main","name":"archive"},
         "action":"copy","mappings":null,"writeMode":"append"},
        {"source":{"schema":"main","name":"incoming"},"destination":{"schema":"main","name":"token_store"},
         "action":"copy","mappings":null,"writeMode":"insert_missing"}
    ]);
    let partial = begin(&batch_review(pending.clone(), None));
    assert_eq!(partial["phase"], "partial", "{partial:?}");
    assert_eq!(partial["resumable"], true);
    assert_eq!(partial["tables"][0]["phase"], "verified");
    assert_eq!(partial["tables"][1]["phase"], "failed");
    let writer = Connection::open(&to).unwrap();
    writer
        .execute_batch(
            "UPDATE archive SET label='Intervening edit' WHERE id=1;
         DELETE FROM token_store WHERE id=8;",
        )
        .unwrap();
    let blocked = begin(&batch_review(pending.clone(), Some(&partial["id"])));
    assert_eq!(blocked["phase"], "partial", "{blocked:?}");
    assert!(
        blocked["message"]
            .as_str()
            .unwrap()
            .contains("previously verified destination row")
    );
    let unsent: u32 = fresh
        .query_row("SELECT count(*) FROM token_store", [], |row| row.get(0))
        .unwrap();
    assert_eq!(unsent, 0);
    writer
        .execute("UPDATE archive SET label='Approved' WHERE id=1", [])
        .unwrap();
    let resumed = begin(&batch_review(pending, Some(&blocked["id"])));
    assert_eq!(resumed["phase"], "verified", "{resumed:?}");
    assert_eq!(resumed["rowsCommitted"], "2");
    assert_eq!(resumed["tables"][0]["rowsInserted"], "1");
    assert_eq!(resumed["tables"][1]["rowsInserted"], "1");

    let review = invoke(
        "data_movement_review",
        json!({"request":{
            "mode":"migrate","source":source,"sourceObjects":[{"schema":"main","name":"members"}],
            "destination":destination,"destinationObject":null,"destinationNamespace":"main","mappings":null,
        }}),
    );
    let descriptions: Vec<_> = review["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["description"].as_str().unwrap())
        .collect();
    assert_eq!(descriptions[0], "Create table main.teams");
    assert_eq!(descriptions[1], "Create table main.members");
    let migrated = begin(&review);
    assert_eq!(migrated["phase"], "verified", "{migrated:?}");
    assert_eq!(migrated["rowsVerified"], "2");
    assert_eq!(migrated["stepsVerified"], 3);
    let joined: (String, String) = fresh
        .query_row(
            "SELECT teams.label,members.note FROM members JOIN teams ON team=teams.id",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(joined, ("Planning".into(), "Analyst".into()));
    let invalid = fresh
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .exists([])
        .unwrap();
    assert!(!invalid);
    let receipts = invoke("data_movement_history", json!({"mode":"migrate"}));
    assert_eq!(receipts[0]["receipt"], migrated);
}
