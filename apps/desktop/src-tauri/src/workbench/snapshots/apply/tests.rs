use super::*;
use crate::{editor_commands::test_invoke, native_entry::EntryChoice, profile_fixture};
use datastratum_core::ProfileStorage;
use datastratum_credentials::SecretValue;
use serde_json::{Value, json};
use std::{fs, path::Path};
use tauri::{
    Manager, WebviewWindow, WebviewWindowBuilder,
    async_runtime::block_on,
    test::{MockRuntime, mock_builder},
};
use tempfile::tempdir;

mod drift;

struct Desktop {
    app: tauri::App<MockRuntime>,
    window: WebviewWindow<MockRuntime>,
}
impl Desktop {
    fn open(dir: &Path, ca: Vec<u8>) -> Self {
        let app = mock_builder()
            .manage(crate::workspaces::Workspaces::single_with_mongo(
                crate::workbench::Workbench::new(None),
                crate::mongo_browser::MongoBrowser::new(None),
            ))
            .manage(Snapshots::open(dir))
            .manage(Profiles::with_fixture_ca(dir.into(), ca))
            .invoke_handler(tauri::generate_handler![
                comparison::migration::migration_plan_page,
                comparison::migration::migration_plan_sql,
                comparison::snapshot_compare_page,
                migration_apply_status,
                migration_apply_prepare,
                migration_apply_connect,
                migration_apply_check,
                migration_apply_start,
                migration_apply_cancel,
                migration_apply_verify,
                migration_apply_sql,
                migration_apply_evidence,
                migration_apply_close
            ])
            .build(crate::desktop_context())
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self { app, window }
    }
    fn call(&self, cmd: &str, k: &Pair, extra: Value) -> Value {
        let mut args = json!({"referenceId":k.0,"targetId":k.1});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        test_invoke(&self.window, cmd, args).unwrap_or_else(|e| panic!("{cmd}: {e}"))
    }
    fn status(&self, k: &Pair) -> Value {
        self.call("migration_apply_status", k, json!({}))
    }
    fn poll(&self, k: &Pair) -> Value {
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        loop {
            let s = self.status(k);
            if !matches!(
                s["phase"].as_str(),
                Some("running" | "committing" | "cancelling" | "validating")
            ) {
                return s;
            }
            assert!(std::time::Instant::now() < deadline, "{s}");
            std::thread::sleep(Duration::from_millis(60));
        }
    }
    fn profile(&self, db: &str, existing: Option<Uuid>) -> (Uuid, u32) {
        let profiles = self.app.state::<Profiles>();
        let db = db.to_owned();
        let secret = SecretValue::new(std::env::var("DS_APPLY_IPC_PASSWORD").unwrap().into_bytes());
        block_on(profiles.run(move |r| {
            let view = r.open(existing)?;
            let draft = uuid(&view.draft_id).unwrap();
            let fields = if existing.is_some() {
                view.fields
            } else {
                let mut fields = profile_fixture::fields(false);
                fields.name = db.clone();
                fields.database = db;
                fields.username = "ds_migrator".into();
                fields
            };
            let entered = r.accept_entry(
                draft,
                fields.clone(),
                Some(EntryChoice {
                    secret,
                    storage: ProfileStorage::Session,
                }),
            )?;
            let saved = if existing.is_some() {
                entered
            } else {
                r.save(draft, fields)?
            };
            Ok((
                uuid(saved.profile_id.as_ref().unwrap()).unwrap(),
                saved.revision,
            ))
        }))
        .unwrap()
    }
    fn save_label(&self, profile: Uuid, label: &str) -> u32 {
        let name = label.to_owned();
        block_on(self.app.state::<Profiles>().run(move |registry| {
            let draft = registry.open(Some(profile))?;
            let mut fields = draft.fields;
            fields.name = name;
            Ok(registry
                .save(uuid(&draft.draft_id).unwrap(), fields)?
                .revision)
        }))
        .unwrap()
    }
    fn capture(&self, db: &str, owner: (Uuid, u32)) -> String {
        let snaps = self.app.state::<Snapshots>();
        let profiles = self.app.state::<Profiles>();
        block_on(async {
            let mut live = profiles
                .run(move |r| r.saved_material(owner))
                .await
                .unwrap()
                .connect(profiles.fixture_ca())
                .await
                .unwrap();
            let capture = datastratum_postgres::snapshot::capture(&mut live.session, "dispatch")
                .await
                .unwrap();
            live.session.close().await.unwrap();
            let t = WorkbenchTarget {
                database: db.into(),
                connection_name: db.into(),
                connection_id: owner.0.to_string(),
                connection_revision: owner.1,
                environment_launched: false,
                host: "localhost".into(),
                port: std::env::var("DS_TLS_FIXTURE_PORT")
                    .unwrap()
                    .parse()
                    .unwrap(),
                schema: "dispatch".into(),
                ..super::super::tests::target()
            };
            snaps
                .local()
                .unwrap()
                .call(move |db| {
                    store::publish(db, Uuid::new_v4(), &t, &capture, &Switch::default(), || {
                        Ok(())
                    })
                })
                .await
                .unwrap()
                .id
        })
    }
    fn ready(&self, k: &Pair) -> Value {
        let plan = self.call(
            "migration_plan_page",
            k,
            json!({"section":"steps","offset":0}),
        );
        assert_eq!(plan["stepCount"], 3, "{plan}");
        let s = self.call(
            "migration_apply_prepare",
            k,
            json!({"planFingerprint":plan["planFingerprint"]}),
        );
        assert_eq!(s["phase"], "disconnected");
        assert_eq!(
            self.call("migration_apply_connect", k, json!({}))["phase"],
            "connected"
        );
        let ready = self.call("migration_apply_check", k, json!({}));
        assert_eq!(ready["phase"], "ready", "{ready}");
        ready
    }
}

#[test]
#[ignore = "Requires the disposable TLS PostgreSQL migration fixture and saved writer credentials."]
fn live_saved_writer_commits_and_reopened_unknown_receipt_verifies_without_replay() {
    assert_eq!(
        std::env::var("DS_APPLY_IPC_FIXTURE").as_deref(),
        Ok("disposable")
    );
    let dir = tempdir().unwrap();
    let ca = fs::read(std::env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap();
    let d = Desktop::open(dir.path(), ca.clone());
    let reference = "ds_apply_reference";
    let l = d.capture(reference, d.profile(reference, None));
    let target = "ds_apply_live";
    let right = d.profile(target, None);
    let k = (l.clone(), d.capture(target, right));
    let ready = d.ready(&k);
    let start = json!({"planFingerprint":ready["planFingerprint"],"sqlHash":ready["sqlHash"],"approvalId":ready["approvalId"],"destructiveSteps":[]});
    let mut bad = start.clone();
    bad["sqlHash"] = json!("0".repeat(64));
    let mut args = json!({"referenceId":k.0,"targetId":k.1});
    args.as_object_mut()
        .unwrap()
        .extend(bad.as_object().unwrap().clone());
    assert!(test_invoke(&d.window, "migration_apply_start", args).is_err());
    let started = d.call("migration_apply_start", &k, start.clone());
    assert_eq!(
        d.call("migration_apply_start", &k, start)["runId"],
        started["runId"]
    );
    assert_eq!(d.poll(&k)["phase"], "committed");
    // Saving identical settings advances the stored revision. The acknowledged
    // run can still be observed and must identify the actual verification revision.
    let unchanged_save = d.save_label(right.0, target);
    assert!(unchanged_save > right.1);

    let s = d.call(
        "migration_apply_verify",
        &k,
        json!({"runId":started["runId"]}),
    );
    assert_eq!(s["verification"], "expected", "{s}");
    assert_eq!(s["phase"], "committed");
    assert_eq!(s["freshTarget"]["connectionRevision"], unchanged_save);
    assert_eq!(s["freshTarget"]["connectionName"], target);

    let checked = d.call(
        "migration_apply_evidence",
        &k,
        json!({"section":"steps","offset":0}),
    );
    assert!(
        checked["items"]
            .as_array()
            .is_some_and(|items| items.len() == 3 && items.iter().all(|r| r["matches"] == true))
    );

    // Another actor can later produce the expected schema following a real
    // acknowledged rollback. Preserve what the original writer actually did.
    let rolled_db = "ds_apply_rolled";
    let rolled_owner = d.profile(rolled_db, None);
    let rolled_pair = (l.clone(), d.capture(rolled_db, rolled_owner));
    let prepared = d.ready(&rolled_pair);
    let planned = d.call(
        "migration_plan_page",
        &rolled_pair,
        json!({"section":"steps","offset":0}),
    );
    let profiles = d.app.state::<Profiles>();
    let mut other = block_on(async {
        profiles
            .run(move |r| r.saved_material(rolled_owner))
            .await
            .unwrap()
            .connect(profiles.fixture_ca())
            .await
            .unwrap()
    });
    fn command(session: &mut datastratum_postgres::Session, sql: &str) {
        block_on(session.operation().unwrap().run(
            sql,
            &[],
            datastratum_postgres::PageLimits::default(),
            |_| std::future::ready(Ok(())),
        ))
        .unwrap();
    }
    command(&mut other.session, "BEGIN");
    command(
        &mut other.session,
        r#"LOCK TABLE ONLY dispatch."Order Lines" IN ACCESS EXCLUSIVE MODE"#,
    );
    let run=d.call("migration_apply_start",&rolled_pair,json!({"planFingerprint":prepared["planFingerprint"],"sqlHash":prepared["sqlHash"],"approvalId":prepared["approvalId"],"destructiveSteps":[]}))["runId"].clone();
    std::thread::sleep(Duration::from_millis(180));
    d.call("migration_apply_cancel", &rolled_pair, json!({"runId":run}));
    assert_eq!(d.poll(&rolled_pair)["phase"], "rolled_back");
    for step in planned["steps"].as_array().unwrap() {
        command(&mut other.session, step["sql"].as_str().unwrap())
    }
    command(&mut other.session, "COMMIT");
    block_on(other.session.close()).unwrap();
    let result = d.call("migration_apply_verify", &rolled_pair, json!({"runId":run}));
    assert_eq!(result["phase"], "rolled_back");
    assert_eq!(result["verification"], "expected");
    let message = result["message"].as_str().unwrap();
    assert!(
        message.contains("acknowledged ROLLBACK")
            && message.contains("observed the planned effects"),
        "{result}"
    );
    assert!(!message.contains("unknown"), "{result}");

    // Force a real guard veto after approval. The writer starts its locked
    // preflight, then a second process revises the saved profile before DDL.
    let guard_database = "ds_apply_guard";
    let guard_owner = d.profile(guard_database, None);
    let guard_pair = (l.clone(), d.capture(guard_database, guard_owner));
    let approved = d.ready(&guard_pair);
    let mut blocker = block_on(async {
        profiles
            .run(move |r| r.saved_material(guard_owner))
            .await
            .unwrap()
            .connect(profiles.fixture_ca())
            .await
            .unwrap()
    });
    command(&mut blocker.session, "BEGIN");
    command(
        &mut blocker.session,
        r#"LOCK TABLE ONLY dispatch."Order Lines" IN ACCESS EXCLUSIVE MODE"#,
    );
    let launched = d.call("migration_apply_start", &guard_pair, json!({
        "planFingerprint": approved["planFingerprint"], "approvalId": approved["approvalId"], "sqlHash": approved["sqlHash"],
        "destructiveSteps": []
    }));
    assert_eq!(launched["phase"], "running");
    block_on(profiles.run(move |r| {
        let view = r.open(Some(guard_owner.0))?;
        let mut fields = view.fields;
        fields.name = "Externally revised writer".into();
        r.save(uuid(&view.draft_id).unwrap(), fields)
    }))
    .unwrap();
    command(&mut blocker.session, "ROLLBACK");
    block_on(blocker.session.close()).unwrap();
    let veto = d.poll(&guard_pair);
    assert_eq!(veto["phase"], "stale", "{veto}");
    let why = veto["message"].as_str().unwrap();
    assert!(
        why.contains("revision")
            && why.contains("acknowledged ROLLBACK")
            && !why.contains("cancel"),
        "{veto}"
    );

    // Simulate a desktop dying after fsyncing intent and receiving no durable terminal
    // record. The native writer actually executes and COMMITs, and its response is
    // deliberately discarded by this fixture instead of being written to SQLite.
    let lost = "ds_apply_lost";
    let owner = d.profile(lost, None);
    let pair = (l, d.capture(lost, owner));
    let ready = d.ready(&pair);
    let (id, writer, mut live, plan, lock) = block_on(async {
        let snapshots = d.app.state::<Snapshots>();
        let entry = snapshots.apply.get(&pair).await.unwrap();
        let mut prep = entry.lock().await;
        let plan = prep.plan.clone();
        let writer = prep.writer.take().unwrap();
        let live = prep.live.take().unwrap();
        let id = Uuid::new_v4();
        let lock = journal::WorkerLock::create(dir.path(), "migration", id).unwrap();
        let mut state = prep.status.clone();
        state.phase = Phase::Running;
        state.run_id = Some(id.to_string());
        state.approval_id = None;
        assert!(
            journal::claim(&snapshots, plan.clone(), writer.clone(), state)
                .await
                .unwrap()
                .1
        );
        (id, writer, live, plan, lock)
    });
    let snapshots = d.app.state::<Snapshots>();
    let (_keep, rx) = watch::channel(false);
    let observed = block_on(migration::apply(
        &mut live.session,
        &plan.native,
        &plan.steps,
        &writer,
        rx,
        |stage| {
            let snaps = snapshots.inner().clone();
            let k = pair.clone();
            async move {
                if matches!(stage, migration::Phase::Committing) {
                    journal::update(&snaps, k, id.to_string(), |_, s| {
                        s.phase = Phase::Committing;
                        Ok(())
                    })
                    .await
                    .unwrap();
                }
                true
            }
        },
    ));
    assert!(matches!(observed, migration::Outcome::Committed));
    drop(live);
    drop(lock);
    drop(d);
    let recovered = Desktop::open(dir.path(), ca);
    let state = recovered.status(&pair);
    assert_eq!(state["phase"], "unknown");
    let unverified = recovered.call(
        "migration_apply_verify",
        &pair,
        json!({"runId":id.to_string()}),
    );
    assert_eq!(unverified["verification"], "unavailable", "{unverified}");
    let profiles = recovered.app.state::<Profiles>();
    let rename = recovered.save_label(owner.0, "Renamed staging writer");
    assert!(rename > owner.1);
    let at_rename = block_on(plan.verification_profile(&profiles)).unwrap();
    assert_eq!(at_rename.target.connection_name, "Renamed staging writer");
    let restored_label = recovered.save_label(owner.0, lost);
    assert!(restored_label > rename);
    assert!(block_on(plan.policy(&profiles, true)).is_err());
    assert_eq!(
        recovered.profile(lost, Some(owner.0)),
        (owner.0, restored_label)
    );
    let verified = recovered.call(
        "migration_apply_verify",
        &pair,
        json!({"runId":id.to_string()}),
    );
    assert_eq!(verified["phase"], "unknown", "{verified}");
    assert_eq!(verified["verification"], "expected", "{verified}");
    assert_eq!(
        verified["freshTarget"]["connectionRevision"],
        restored_label
    );
    assert_eq!(verified["freshTarget"]["connectionName"], lost);
    // A changed login or route cannot authorize a subsequent read of this receipt.
    for route in [false, true] {
        block_on(profiles.run(move |r| {
            let view = r.open(Some(owner.0))?;
            let mut fields = view.fields;
            fields.name = "Independently edited target".into();
            fields.username = if route { "ds_migrator" } else { "ds_reader" }.into();
            if route {
                fields.host = "elsewhere.example".into();
            }
            r.save(uuid(&view.draft_id).unwrap(), fields)?;
            Ok(())
        }))
        .unwrap();
        assert!(block_on(plan.verification_profile(&profiles)).is_err());
    }
    let repeated=recovered.call("migration_apply_start",&pair,json!({"planFingerprint":ready["planFingerprint"],"approvalId":ready["approvalId"],"sqlHash":ready["sqlHash"],"destructiveSteps":[]}));
    assert_eq!(repeated["runId"], id.to_string());
    assert_eq!(repeated["phase"], "unknown");
    assert_eq!(
        recovered.call(
            "migration_apply_sql",
            &pair,
            json!({"planFingerprint":ready["planFingerprint"],"offset":0})
        )["text"],
        plan.sql
    );
}

async fn synthetic_capture(
    snaps: &Snapshots,
    target: WorkbenchTarget,
    default: &str,
) -> SnapshotReceipt {
    use datastratum_core::{SnapshotColumn, SnapshotContent, SnapshotCoverage, SnapshotTable};
    let content = SnapshotContent {
        format_version: 1,
        schema: target.schema.clone(),
        coverage: SnapshotCoverage::CapturedScope,
        table_constraints: true,
        tables: vec![SnapshotTable {
            name: "orders".into(),
            columns: vec![SnapshotColumn {
                name: "quantity".into(),
                native_type: "integer".into(),
                nullable: true,
                default_expression: Some(default.into()),
            }],
            keys: vec![],
            indexes: vec![],
        }],
    };
    let capture = CapturedSchema {
        database: target.database.clone(),
        role: "writer".into(),
        database_oid: 123,
        schema_oid: 125,
        server: "[127.0.0.1]:5432".into(),
        server_version: "16.16".into(),
        fingerprint: datastratum_postgres::snapshot::fingerprint(&content).unwrap(),
        content,
    };
    snaps
        .local()
        .unwrap()
        .call(move |db| {
            store::publish(
                db,
                Uuid::new_v4(),
                &target,
                &capture,
                &Switch::default(),
                || Ok(()),
            )
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn two_hosts_share_one_claim_and_an_unresolved_scope_blocks_a_new_pair() {
    let dir = tempdir().unwrap();
    let a = Snapshots::open(dir.path());
    let b = Snapshots::open(dir.path());
    let left = super::super::tests::target();
    let mut right = super::super::tests::target();
    right.connection_id = Uuid::new_v4().to_string();
    let reference = synthetic_capture(&a, left.clone(), "1").await;
    let target = synthetic_capture(&a, right.clone(), "2").await;
    let key = (reference.id.clone(), target.id.clone());
    async fn reviewed(s: &Snapshots, k: &Pair) -> Arc<Reviewed> {
        let p = s
            .with_saved_pair(k.0.clone(), k.1.clone(), |pair, db| {
                comparison::migration::test_plan(pair, db)
            })
            .await
            .unwrap();
        Arc::new(p)
    }
    let plan = reviewed(&a, &key).await;
    let writer = Writer {
        pid: 111,
        backend_start: "2026-12-01T00:00:00Z".into(),
        schema_oid: 125,
        object_fingerprint: "1".repeat(64),
    };
    let admission = |p: &Reviewed| {
        let id = Uuid::new_v4();
        let mut state = p.initial();
        state.run_id = Some(id.to_string());
        state.phase = Phase::Running;
        (
            state,
            journal::WorkerLock::create(dir.path(), "migration", id).unwrap(),
        )
    };
    let (first, lock1) = admission(&plan);
    let (second, lock2) = admission(&plan);
    let (a_result, b_result) = tokio::join!(
        journal::claim(&a, plan.clone(), writer.clone(), first),
        journal::claim(&b, plan.clone(), writer.clone(), second)
    );
    let (s, ac) = a_result.unwrap();
    let (t, bc) = b_result.unwrap();
    assert_ne!(ac, bc);
    assert_eq!(s.run_id, t.run_id);
    let id = s.run_id.unwrap();
    assert_eq!(
        journal::recover(&b, key.clone())
            .await
            .unwrap()
            .unwrap()
            .phase,
        Phase::Running
    );
    journal::update(&a, key.clone(), id.clone(), |_, s| {
        s.phase = Phase::Committing;
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(
        worker::cancel(&b, key.clone(), id.clone())
            .await
            .unwrap()
            .phase,
        Phase::Committing
    );

    let another = synthetic_capture(&a, right.clone(), "2").await;
    let alternate = (reference.id.clone(), another.id);
    let alt_plan = reviewed(&b, &alternate).await;
    let (alt, hold) = admission(&alt_plan);
    assert_eq!(
        journal::claim(&b, alt_plan.clone(), writer.clone(), alt.clone())
            .await
            .unwrap_err()
            .kind,
        Kind::Denied
    );
    // Only the worker can pass the cancel/commit boundary. A missed response or
    // closed process cannot release the physical scope for a new captured pair.
    drop((lock1, lock2));
    assert_eq!(
        journal::recover(&b, key.clone())
            .await
            .unwrap()
            .unwrap()
            .phase,
        Phase::Unknown
    );
    assert_eq!(
        journal::claim(&b, alt_plan.clone(), writer.clone(), alt.clone())
            .await
            .unwrap_err()
            .kind,
        Kind::Denied
    );
    journal::update(&a, key.clone(), id.clone(), |_, s| {
        s.verification = Verification::Baseline;
        Ok(())
    })
    .await
    .unwrap();
    let another_id = alt.run_id.clone().unwrap();
    assert!(
        journal::claim(&b, alt_plan, writer.clone(), alt)
            .await
            .unwrap()
            .1
    );
    journal::update(&a, alternate, another_id, |_, s| {
        s.phase = Phase::Committed;
        s.message = "PostgreSQL acknowledged COMMIT.".into();
        Ok(())
    })
    .await
    .unwrap();
    right.connection_name = "Renamed profile".into();
    right.connection_revision += 1;
    let renamed = synthetic_capture(&b, right, "2").await;
    let newest = (reference.id.clone(), renamed.id);
    let new_plan = reviewed(&a, &newest).await;
    let (new_state, new_lock) = admission(&new_plan);
    assert!(
        journal::claim(&a, new_plan, writer, new_state)
            .await
            .unwrap()
            .1
    );
    drop(new_lock);
    assert_eq!(
        journal::recover(&b, newest).await.unwrap().unwrap().phase,
        Phase::Failed
    );
    assert_eq!(
        journal::recover(&a, key).await.unwrap().unwrap().run_id,
        Some(id)
    );
    drop(hold);
}

#[test]
fn an_existing_format_one_capture_store_is_upgraded_without_rewriting_its_origin() {
    let dir = tempdir().unwrap();
    let fixture = Snapshots::open(dir.path());
    let a = block_on(synthetic_capture(
        &fixture,
        super::super::tests::target(),
        "2",
    ));
    drop(fixture);
    let db = rusqlite::Connection::open(dir.path().join("snapshots.sqlite")).unwrap();
    db.execute_batch("DROP TABLE migration_observations; DROP TABLE migration_runs; ALTER TABLE captures DROP COLUMN schema_oid; PRAGMA user_version=1;").unwrap();
    drop(db);
    let upgraded = Snapshots::open(dir.path());
    block_on(upgraded.local().unwrap().call(move |db| {
        let (oid, body): (Option<u32>, String) = db
            .query_row(
                "SELECT schema_oid,receipt FROM captures WHERE id=?1",
                [&a.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(oid.is_none());
        assert_eq!(serde_json::from_str::<SnapshotReceipt>(&body).unwrap(), a);
        Ok(())
    }))
    .unwrap();
}

#[test]
fn physical_routes_and_mixed_locks_are_explicit() {
    use datastratum_core::{ComparisonKind, ComparisonObject, ProfileFields, SshSettings};
    let mut fields = ProfileFields {
        name: "Stage".into(),
        environment: ProfileEnvironment::Staging,
        host: "postgres.internal".into(),
        port: 5432,
        database: "orders".into(),
        username: "writer".into(),
        storage: ProfileStorage::Session,
        ssh: Some(SshSettings {
            host: "one.example".into(),
            port: 22,
            username: "tunnel".into(),
        }),
        mongo: None,
        key: None,
        mysql: None,
    };
    let one = route_identity(&fields, Some("server-key-one"));
    fields.name = "Renamed profile".into();
    assert_eq!(one, route_identity(&fields, Some("server-key-one")));
    fields.ssh.as_mut().unwrap().host = "two.example".into();
    assert_ne!(one, route_identity(&fields, Some("server-key-one")));
    fields.ssh.as_mut().unwrap().host = "one.example".into();
    assert_ne!(one, route_identity(&fields, Some("different-server-key")));
    use datastratum_core::{MigrationBlocking as B, MigrationDataAccess, MigrationRisk};
    let step = |kind, table: &str, blocking, transaction| MigrationStep {
        number: 1,
        kind,
        object: ComparisonObject {
            table: table.into(),
            kind: ComparisonKind::Column,
            name: "qty".into(),
        },
        depends_on: vec![],
        sql: String::new(),
        effect: String::new(),
        lock: String::new(),
        preconditions: vec![],
        risk: MigrationRisk {
            blocking,
            data: MigrationDataAccess::None,
            destructive: false,
        },
        transaction,
    };
    let notice = lock_summary(&[
        step(
            MigrationStepKind::AddColumn,
            "Order Lines",
            B::ReadsAndWrites,
            1,
        ),
        step(
            MigrationStepKind::CreateIndex,
            "Order Lines",
            B::ReadsAndWrites,
            1,
        ),
        step(MigrationStepKind::CreateIndex, "shipments", B::Writes, 1),
    ]);
    assert!(
        notice.contains("ACCESS EXCLUSIVE on \"Order Lines\"")
            && notice.contains("SHARE on \"shipments\"")
            && notice.contains("ACCESS SHARE")
            && notice.contains("visible foreign-key targets")
            && !notice.contains("second transaction")
    );
    let notice = lock_summary(&[
        step(MigrationStepKind::AddCheck, "orders", B::ReadsAndWrites, 1),
        step(
            MigrationStepKind::ValidateCheck,
            "orders",
            B::SchemaChanges,
            2,
        ),
    ]);
    assert!(
        notice.starts_with("ACCESS EXCLUSIVE on \"orders\" blocks reads and writes.")
            && notice.contains("a second transaction validates the added CHECK constraints: SHARE UPDATE EXCLUSIVE on \"orders\"")
    );
}
