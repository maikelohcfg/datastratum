use super::*;
use datastratum_core::{SnapshotColumn, SnapshotContent, SnapshotCoverage, SnapshotTable};
use rusqlite::Connection;
use std::sync::Barrier;
use tempfile::tempdir;

#[cfg(feature = "fixtures")]
mod designer_saved_profile;

pub(super) fn target() -> WorkbenchTarget {
    WorkbenchTarget {
        connection_id: Uuid::new_v4().to_string(),
        connection_revision: 3,
        environment_launched: false,
        key_username: None,
        mysql_identity: None,
        mysql_username: None,
        session_id: Uuid::new_v4().to_string(),
        connection_name: "Fixture staging".into(),
        environment: "Staging".into(),
        database: "fixture".into(),
        schema: "dispatch".into(),
        host: "localhost".into(),
        port: 5432,
        engine: "PostgreSQL 16.16".into(),
        transaction: "Idle".into(),
    }
}
fn metadata(count: usize) -> CapturedSchema {
    let content = SnapshotContent {
        format_version: 1,
        schema: "dispatch".into(),
        coverage: SnapshotCoverage::CapturedScope,
        table_constraints: true,
        tables: vec![SnapshotTable {
            name: "Order Lines".into(),
            columns: (0..count)
                .map(|n| SnapshotColumn {
                    name: format!("column_{n}"),
                    native_type: "text".into(),
                    nullable: true,
                    default_expression: Some("x".repeat(60_000)),
                })
                .collect(),
            keys: vec![],
            indexes: vec![],
        }],
    };
    CapturedSchema {
        database: "fixture".into(),
        role: "fixture_reader".into(),
        server: "[127.0.0.1]:5432".into(),
        server_version: "16.16".into(),
        schema_oid: 42,
        database_oid: 43,
        content,
        fingerprint: "a".repeat(64),
    }
}
fn save(db: &mut Connection, target: &WorkbenchTarget, n: usize) -> Result<SnapshotReceipt> {
    store::publish(
        db,
        Uuid::new_v4(),
        target,
        &metadata(n),
        &Switch::default(),
        || Ok(()),
    )
}

#[tokio::test]
async fn concurrent_stores_keep_immutable_ordinals_page_by_bytes_and_rollback_on_cancel() {
    let tmp = tempdir().unwrap();
    let target = target();
    let id = uuid(&target.session_id).unwrap();
    let first = store::Store::open(tmp.path()).unwrap();
    let second = store::Store::open(tmp.path()).unwrap();
    let gate = Arc::new(Barrier::new(2));
    let t1 = target.clone();
    let t2 = target.clone();
    let gate2 = gate.clone();
    let (a, b) = tokio::join!(
        first.call(move |db| {
            gate.wait();
            save(db, &t1, 36)
        }),
        second.call(move |db| {
            gate2.wait();
            save(db, &t2, 36)
        })
    );
    let mut saved = [a.unwrap(), b.unwrap()];
    saved.sort_by_key(|s| s.sequence);
    assert_eq!(
        (saved[0].sequence, saved[1].previous_sequence),
        (1, Some(1))
    );
    assert_eq!(
        saved[1].previous_fingerprint.as_ref(),
        Some(&saved[0].fingerprint)
    );
    let snapshot = uuid(&saved[0].id).unwrap();
    first
        .call(move |db| {
            let mut current = 0;
            let mut names = vec![];
            let mut page_count = 0;
            loop {
                let page = store::definitions(
                    db,
                    snapshot,
                    "Order Lines".into(),
                    SnapshotSection::Columns,
                    current,
                )?;
                assert!(serde_json::to_vec(&page).unwrap().len() <= 1024 * 1024);
                assert_eq!(page.offset, current);
                names.extend(page.columns.into_iter().map(|v| v.name));
                page_count += 1;
                let Some(next) = page.next_offset else {
                    break;
                };
                current = next;
            }
            assert_eq!(
                names,
                (0..36).map(|n| format!("column_{n}")).collect::<Vec<_>>()
            );
            assert!(page_count >= 3);
            assert_eq!(store::tables(db, snapshot, 0)?.items[0].column_count, 36);
            assert_eq!(
                store::job(db, id, snapshot)?.unwrap().phase,
                Phase::Completed
            );
            assert_eq!(
                store::job(db, Uuid::new_v4(), snapshot).unwrap_err().kind,
                Kind::Stale
            );
            Ok(())
        })
        .await
        .unwrap();
    let reopened = store::Store::open(tmp.path()).unwrap();
    reopened
        .call(move |db| {
            let switch = Switch::default();
            switch.cancel();
            let fail = store::publish(
                db,
                Uuid::new_v4(),
                &target,
                &metadata(0),
                &switch,
                || Ok(()),
            );
            assert!(fail.is_err());
            let stale = store::publish(
                db,
                Uuid::new_v4(),
                &target,
                &metadata(1),
                &Switch::default(),
                || Err(stale()),
            );
            assert_eq!(stale.unwrap_err().kind, Kind::Stale);
            let mut corrupt = metadata(1);
            corrupt
                .content
                .tables
                .push(corrupt.content.tables[0].clone());
            assert!(
                store::publish(
                    db,
                    Uuid::new_v4(),
                    &target,
                    &corrupt,
                    &Switch::default(),
                    || Ok(())
                )
                .is_err()
            );
            assert_eq!(store::list(db, None, None, 0)?.items.len(), 2);
            for position in 0..35 {
                let mut changed = target.clone();
                changed.connection_revision += 1;
                let mut c = metadata(0);
                c.content.coverage = SnapshotCoverage::Limited;
                let r =
                    store::publish(db, Uuid::new_v4(), &changed, &c, &Switch::default(), || {
                        Ok(())
                    })?;
                assert_eq!(r.sequence, position + 1);
            }
            let one = store::list(db, None, None, 0)?;
            let cursor = one.next_offset.unwrap();
            let later = save(db, &target, 0)?;
            let two = store::list(db, None, None, cursor)?;
            assert!(two.next_offset.is_none() && two.items.len() == 5);
            assert!(
                !two.items
                    .iter()
                    .any(|s| one.items.contains(s) || s == &later)
            );
            assert_eq!(two.items.last(), Some(&saved[0]));
            Ok(())
        })
        .await
        .unwrap();
    #[cfg(unix)]
    {
        use std::{fs, os::unix::fs::PermissionsExt};
        let file = tmp.path().join("snapshots.sqlite");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(store::Store::open(tmp.path()).is_err());
    }
}

#[cfg(feature = "fixtures")]
mod fixture {
    use super::*;
    use crate::editor_commands::test_invoke;
    use datastratum_application::connection::{ConnectionMode, connect_from_environment};
    use datastratum_core::{Row, Value as Cell, WorkbenchContext};
    use datastratum_postgres::{Event, PageLimits, Session};
    use serde_json::{Value, json};
    use std::{future::ready, thread, time::Instant};
    use tauri::{
        Manager, WebviewWindow, WebviewWindowBuilder,
        async_runtime::block_on,
        test::{MockRuntime, mock_builder},
    };

    fn sql(s: &mut Session, q: &str) -> Vec<Row> {
        let mut rows = vec![];
        block_on(
            s.operation()
                .unwrap()
                .run(q, &[], PageLimits::default(), |e| {
                    if let Event::Page(p) = e {
                        rows.extend(p.rows);
                    }
                    ready(Ok(()))
                }),
        )
        .unwrap();
        rows
    }
    struct Desktop {
        app: tauri::App<MockRuntime>,
        window: WebviewWindow<MockRuntime>,
        target: WorkbenchTarget,
    }
    impl Desktop {
        fn open(path: &Path) -> Self {
            let app = mock_builder()
                .manage(crate::workspaces::Workspaces::single_with_mongo(
                    Workbench::new(Some((ConnectionMode::LoopbackFixture, path.into()))),
                    crate::mongo_browser::MongoBrowser::new(None),
                ))
                .manage(Snapshots::open(path))
                .invoke_handler(tauri::generate_handler![
                    snapshot_schemas,
                    snapshot_start,
                    snapshot_status,
                    snapshot_cancel,
                    snapshot_list,
                    snapshot_tables,
                    snapshot_definitions,
                    comparison::snapshot_compare_page,
                    comparison::snapshot_compare_detail
                ])
                .build(crate::desktop_context())
                .unwrap();
            let window = WebviewWindowBuilder::new(&app, "main", Default::default())
                .build()
                .unwrap();
            let WorkbenchContext::Connected { target } = block_on(
                app.state::<crate::workspaces::Workspaces>()
                    .sole()
                    .context(false),
            )
            .unwrap() else {
                panic!()
            };
            Self {
                app,
                window,
                target: *target,
            }
        }
        fn invoke(&self, cmd: &str, mut body: Value) -> std::result::Result<Value, Value> {
            if cmd != "snapshot_list" && cmd != "snapshot_tables" && cmd != "snapshot_definitions" {
                body.as_object_mut()
                    .unwrap()
                    .entry("sessionId")
                    .or_insert_with(|| json!(self.target.session_id));
            }
            test_invoke(&self.window, cmd, body)
        }
        fn wait(&self, id: Uuid) -> Value {
            let start = Instant::now();
            loop {
                let observed = self
                    .invoke("snapshot_status", json!({"requestId":id.to_string()}))
                    .unwrap();
                if observed["phase"] != "capturing" {
                    return observed;
                }
                assert!(start.elapsed() < Duration::from_secs(15));
                thread::sleep(Duration::from_millis(5));
            }
        }
        fn read(&self, schema: &str) -> Value {
            let id = Uuid::new_v4();
            let request = json!({"requestId":id.to_string(),"schema":schema});
            self.invoke("snapshot_start", request.clone()).unwrap();
            let done = self.wait(id);
            assert_eq!(done["phase"], "completed", "{done}");
            assert_eq!(self.invoke("snapshot_start", request).unwrap(), done);
            done["receipt"].clone()
        }
    }
    #[test]
    #[ignore = "requires the project-owned loopback PostgreSQL development fixture"]
    fn snapshot_commands_capture_nondefault_schema_preserve_drift_cancel_and_reopen() {
        let (mut admin, _) =
            block_on(connect_from_environment(ConnectionMode::LoopbackFixture)).unwrap();
        assert_eq!(
            sql(&mut admin, "SELECT target FROM ds_fixture_control.identity"),
            [vec![Cell::Text("development".into())]]
        );
        let schema = format!("ds_snap_{}", Uuid::new_v4().simple());
        sql(&mut admin, &format!("CREATE SCHEMA {schema}"));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            exercise(&mut admin, &schema)
        }));
        if admin.transaction_status() != TransactionStatus::Idle {
            sql(&mut admin, "ROLLBACK");
        }
        sql(&mut admin, &format!("DROP SCHEMA {schema} CASCADE"));
        if let Err(cause) = result {
            std::panic::resume_unwind(cause);
        }
    }
    fn exercise(admin: &mut Session, schema: &str) {
        let tmp = tempdir().unwrap();
        sql(
            admin,
            &format!(
                "CREATE TABLE {schema}.\"Order Lines\"(\"Line No\" bigint PRIMARY KEY, quantity int DEFAULT 1)"
            ),
        );
        let desktop = Desktop::open(tmp.path());
        assert_ne!(desktop.target.schema, schema);
        let cursor = desktop
            .invoke("snapshot_schemas", json!({"after":null}))
            .unwrap();
        assert!(cursor["names"].as_array().unwrap().contains(&json!(schema)));
        assert!(
            desktop
                .invoke(
                    "snapshot_schemas",
                    json!({"after":null,"sessionId":Uuid::new_v4().to_string()})
                )
                .is_err()
        );
        let first = desktop.read(schema);
        let second = desktop.read(schema);
        assert_eq!(first["sequence"], 1);
        assert_eq!(second["previousFingerprint"], first["fingerprint"]);
        assert_ne!(second["id"], first["id"]);
        let id = Uuid::new_v4();
        let early = json!({"requestId":id.to_string()});
        assert_eq!(
            desktop.invoke("snapshot_cancel", early).unwrap()["phase"],
            "cancelled"
        );
        assert_eq!(
            desktop
                .invoke(
                    "snapshot_start",
                    json!({"requestId":id.to_string(),"schema":schema})
                )
                .unwrap()["phase"],
            "cancelled"
        );
        sql(admin, "BEGIN");
        sql(
            admin,
            &format!("LOCK TABLE {schema}.\"Order Lines\" IN ACCESS EXCLUSIVE MODE"),
        );
        let id = Uuid::new_v4();
        desktop
            .invoke(
                "snapshot_start",
                json!({"requestId":id.to_string(),"schema":schema}),
            )
            .unwrap();
        let held = desktop.wait(id);
        assert_eq!(held["phase"], "failed", "{held}");
        assert_eq!(held["error"]["sqlstate"], "55P03");
        sql(admin, "ROLLBACK");

        // Hold the local publication transaction so the actual read can finish while Cancel races
        // its first possible durable write. The prior captures remain readable throughout.
        let local_writer = Connection::open(tmp.path().join("snapshots.sqlite")).unwrap();
        local_writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let id = Uuid::new_v4();
        desktop
            .invoke(
                "snapshot_start",
                json!({"requestId":id.to_string(),"schema":schema}),
            )
            .unwrap();
        thread::sleep(Duration::from_millis(100));
        let cancelled = desktop
            .invoke("snapshot_cancel", json!({"requestId":id.to_string()}))
            .unwrap();
        assert_eq!(cancelled["phase"], "cancelled", "{cancelled}");
        local_writer.execute_batch("ROLLBACK").unwrap();
        sql(
            admin,
            &format!("ALTER TABLE {schema}.\"Order Lines\" ALTER COLUMN quantity SET DEFAULT 2"),
        );
        let changed = desktop.read(schema);
        assert_ne!(changed["fingerprint"], first["fingerprint"]);
        assert_eq!(changed["sequence"], 3);
        let original_session = desktop.target.session_id.clone();
        let _ = block_on(
            desktop
                .app
                .state::<crate::workspaces::Workspaces>()
                .sole()
                .close(),
        );
        drop(desktop);
        let reopened = Desktop::open(tmp.path());
        let receipts = reopened
            .invoke(
                "snapshot_list",
                json!({"connectionId":null,"schema":null,"offset":0}),
            )
            .unwrap();
        assert_eq!(receipts["items"].as_array().unwrap().len(), 3);
        assert_eq!(receipts["items"][0], changed);
        let prior = reopened
            .invoke(
                "snapshot_status",
                json!({"sessionId":original_session,"requestId":first["id"]}),
            )
            .unwrap();
        assert_eq!(prior["receipt"], first);
        for (receipt, expected) in [(&first, "1"), (&changed, "2")] {
            let page = reopened
                .invoke(
                    "snapshot_tables",
                    json!({"snapshotId":receipt["id"],"offset":0}),
                )
                .unwrap();
            assert_eq!(page["items"][0]["name"], "Order Lines");
            let cols=reopened.invoke("snapshot_definitions",json!({"snapshotId":receipt["id"],"table":"Order Lines","section":"columns","offset":0})).unwrap();
            assert_eq!(cols["columns"][1]["defaultExpression"], expected);
        }
        let pair = json!({"referenceId":first["id"], "targetId":changed["id"], "filter": null, "offset":0});
        let differences = reopened.invoke("snapshot_compare_page", pair).unwrap();
        assert_eq!(
            differences["counts"],
            json!({"changed":1, "referenceOnly":0, "targetOnly":0, "uncertain":0})
        );
        let object = &differences["items"][0]["object"];
        assert_eq!(object["table"], "Order Lines");
        let detail = reopened
            .invoke(
                "snapshot_compare_detail",
                json!({"referenceId":first["id"],"targetId":changed["id"],"object":object}),
            )
            .unwrap();
        assert_eq!(detail["reference"]["column"]["defaultExpression"], "1");
        assert_eq!(detail["target"]["column"]["defaultExpression"], "2");
        let _ = block_on(
            reopened
                .app
                .state::<crate::workspaces::Workspaces>()
                .sole()
                .close(),
        );
    }
}
