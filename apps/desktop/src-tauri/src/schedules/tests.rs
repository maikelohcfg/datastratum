use super::*;
use std::fs;

#[cfg(feature = "fixtures")]
#[test]
#[ignore = "Run schedules/acceptance.py against the disposable PostgreSQL fixture."]
fn live_schedule() {
    use crate::{
        editor_commands::test_invoke, mongo_browser::MongoBrowser, profile_fixture,
        workbench::Workbench,
    };
    use datastratum_core::ProfileEnvironment;
    use serde_json::json;
    use std::{env, process::Command};
    use tauri::{WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};

    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let dir = temp.path().join("state");
    let output = temp.path().join("output");
    crate::private_state::private_dir(&output).unwrap();
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../examples/workspaces/ecommerce-jobs")
        .canonicalize()
        .unwrap();
    let example = datastratum_workspace::Folder::open(&example)
        .unwrap()
        .inspect()
        .unwrap();
    for source in example.files {
        let file = workspace.join(source.path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, source.content).unwrap();
    }
    let app = mock_builder()
        .manage(Profiles::with_fixture_ca(
            dir.clone(),
            fs::read(env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
        ))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            MongoBrowser::new(None),
        ))
        .manage(crate::workbench::snapshots::Snapshots::open(&dir))
        .manage(portable_workspace::PortableWorkspace::new(dir.clone()))
        .manage(Schedules::new(dir))
        .manage(crate::workbench_windows::WorkbenchWindows::default())
        .invoke_handler(tauri::generate_handler![
            crate::workbench::snapshots::snapshot_start,
            crate::workbench::snapshots::snapshot_status,
            portable_workspace::portable_trust,
            portable_workspace::portable_map,
            portable_workspace::portable_forget,
            commands::schedule_view,
            commands::schedule_history_jobs,
            commands::schedule_run_review,
            commands::schedule_cancel,
            commands::schedule_enable,
            commands::schedule_verify,
            commands::schedule_disable,
            commands::schedule_shutdown
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let call = |name, args| test_invoke(&window, name, args);
    // The close question the page answers: asked, and shown by the page, by its ticket.
    let asked = || {
        use crate::workbench_windows::schedule_exit;
        schedule_exit::ask(app.handle(), "main");
        let ticket = schedule_exit::pending(app.handle(), "main")
            .expect("a close question")
            .ticket;
        assert!(schedule_exit::acknowledge(app.handle(), "main", &ticket).is_some());
        ticket
    };
    let w = app.state::<crate::workspaces::Workspaces>().sole();
    let profiles = app.state::<Profiles>();
    let mut fields = profile_fixture::fields(false);
    fields.environment = ProfileEnvironment::Development;
    let (owner, existing) = block_on(profile_fixture::connect_fixture_fields(
        &w, &profiles, None, fields,
    ));
    block_on(w.disconnect(owner, Uuid::parse_str(&existing).unwrap())).unwrap();
    let ws = block_on(portable_workspace::open_folder(
        app.handle(),
        workspace.clone(),
    ))
    .unwrap();
    let job = &ws.jobs[0].id;
    let args = json!({"workspaceId":ws.id,"jobId":job});
    let trust = json!({"workspaceId":ws.id,"fingerprint":ws.fingerprint,"consent":true});
    let map = json!({"workspaceId":ws.id,"fingerprint":ws.fingerprint,"reference":ws.jobs[0].reference,"profileId":owner,"revision":ws.profiles[0].revision});
    let show = || call("schedule_view", args.clone()).unwrap();
    let selected = || {
        let (r, path) = block_on(portable_workspace::schedule_review(
            app.handle(),
            &ws.id,
            job,
        ))
        .unwrap();
        block_on(commands::selected(app.handle(), r, path, output.clone()))
    };
    assert_eq!(show()["phase"], "inactive");
    assert!(selected().is_err());
    call("portable_trust", trust.clone()).unwrap();
    call("portable_map", map.clone()).unwrap();
    let preview = selected().unwrap();
    let enable = json!({"workspaceId":ws.id,"jobId":job,"fingerprint":ws.fingerprint,"reviewId":preview.review_id,"consent":true});
    let mut denied = enable.clone();
    denied["consent"] = false.into();
    assert!(call("schedule_enable", denied).is_err());
    assert_eq!(
        call("schedule_enable", enable.clone()).unwrap()["phase"],
        "active"
    );
    assert!(call("schedule_enable", enable).is_err());
    let sched = app.state::<Schedules>();
    let fire = |pause: bool| {
        let at = show()["nextAt"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        sched
            .access(|s| {
                s.last_tick = at - 1_000;
                s.pause_verify = pause;
                Ok(())
            })
            .unwrap();
        tick(app.handle(), at).unwrap();
        tick(app.handle(), at).unwrap();
    };
    let wait = |predicate: &dyn Fn(&serde_json::Value) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let view = show();
            if predicate(&view) {
                break view;
            }
            assert!(
                Instant::now() < deadline,
                "schedule did not reach expected status: {:?}",
                view["runs"]
            );
            std::thread::sleep(Duration::from_millis(75))
        }
    };
    fire(false);
    let done = wait(&|v| v["runs"][0]["phase"] != "running");
    let receipt = &done["runs"][0];
    assert_eq!(receipt["phase"], "completed", "{receipt}");
    assert_eq!(done["runs"].as_array().unwrap().len(), 1);
    assert!(
        receipt["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["phase"] == "completed")
    );
    let dump = Path::new(receipt["archive"].as_str().unwrap());
    let capture: datastratum_postgres::snapshot::PortableCapture =
        serde_json::from_slice(&fs::read(dump.with_extension("schema.json")).unwrap()).unwrap();
    capture.verify().unwrap();
    assert!(
        capture
            .content
            .tables
            .iter()
            .any(|t| t.name == "schedule_items")
    );
    let toc = Command::new(pg::discover(16).unwrap().restore)
        .arg("--list")
        .arg(dump)
        .output()
        .unwrap();
    assert!(toc.status.success());
    assert!(
        String::from_utf8(toc.stdout)
            .unwrap()
            .contains("TABLE DATA public schedule_items")
    );
    fire(true);
    let cancellable = wait(&|v| v["runs"][0]["steps"][2]["phase"] == "running");
    let catalog = block_on(crate::portable_profile::connect(
        app.handle(),
        &app.state::<crate::workspaces::Workspaces>().sole(),
        &ws.profiles[0],
        |publish| {
            publish();
            Ok(())
        },
    ))
    .unwrap();
    super::capacity_tests::manual_capture_during_scheduled_backup(
        &w.jobs,
        &catalog.session_id,
        &call,
    );
    call(
        "schedule_cancel",
        json!({"workspaceId":ws.id,"jobId":job,"runId":cancellable["runs"][0]["id"]}),
    )
    .unwrap();
    call(
        "schedule_shutdown",
        json!({"ticket":asked(),"mode":"cancel_wait"}),
    )
    .unwrap();
    let cancelled = show();
    assert_eq!(cancelled["runs"][0]["phase"], "cancelled");
    assert_eq!(cancelled["runs"][0]["steps"][1]["phase"], "completed");
    call(
        "schedule_shutdown",
        json!({"ticket":asked(),"mode":"keep_open"}),
    )
    .unwrap();
    fire(true);
    let in_progress = wait(&|v| v["runs"][0]["steps"][2]["phase"] == "running");
    assert!(sched.closing_request());
    call(
        "schedule_shutdown",
        json!({"ticket":asked(),"mode":"keep_open"}),
    )
    .unwrap();
    assert!(sched.closing_request());
    call(
        "schedule_shutdown",
        json!({"ticket":asked(),"mode":"leave_uncertain"}),
    )
    .unwrap();
    assert!(!sched.closing_request());
    let uncertain = in_progress["runs"][0]["id"].as_str().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while sched
        .access(|s| Ok(s.workers.contains_key(uncertain)))
        .unwrap()
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(30))
    }
    let verified = call(
        "schedule_verify",
        json!({"workspaceId":ws.id,"jobId":job,"runId":uncertain}),
    )
    .unwrap();
    assert_eq!(verified["runs"][0]["phase"], "uncertain");
    assert!(
        verified["runs"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("were verified")
    );
    call("portable_forget", json!({"workspaceId":ws.id})).unwrap();
    call("portable_trust", trust).unwrap();
    call("portable_map", map).unwrap();
    assert_eq!(show()["phase"], "suspended");
    let disabled = call(
        "schedule_disable",
        json!({"workspaceId":ws.id,"jobId":job,"activationId":done["activationId"]}),
    )
    .unwrap();
    assert_eq!(disabled["phase"], "disabled");
    assert_eq!(disabled["runs"].as_array().unwrap().len(), 3);
    let original = call(
        "schedule_run_review",
        json!({"workspaceId":ws.id,"jobId":job,"runId":uncertain}),
    )
    .unwrap();
    assert_ne!(original["authorityId"], disabled["review"]["authorityId"]);
    // Exercise local receipt authority after the shared definition is removed.
    // Use the same observed run & archive from the live verification above.
    let source = workspace.join("datastratum.yaml");
    fs::write(
        &source,
        "version: 1\nname: Ecommerce\nconnections: []\nqueries: []\n",
    )
    .unwrap();
    let page = call(
        "schedule_history_jobs",
        json!({"workspaceId":ws.id,"after":null}),
    )
    .unwrap();
    assert_eq!(page[0]["id"], job.as_str());
    assert_eq!(show()["phase"], "historical");
    assert_eq!(show()["review"]["trusted"], false);
    assert_eq!(
        call(
            "schedule_run_review",
            json!({"workspaceId":ws.id,"jobId":job,"runId":uncertain})
        )
        .unwrap(),
        original
    );
    assert!(call("schedule_enable",json!({"workspaceId":ws.id,"jobId":job,"fingerprint":ws.fingerprint,"reviewId":"old","consent":true})).is_err());
    assert_eq!(
        call(
            "schedule_verify",
            json!({"workspaceId":ws.id,"jobId":job,"runId":uncertain})
        )
        .unwrap()["phase"],
        "historical"
    );
    // A retained in-flight claim has a worker cancellation token. The earlier
    // occurrence exercised the real pg_restore waker and terminal transition.
    let stop = Arc::new(AtomicBool::new(false));
    let pending = sched
        .access(|s| {
            let ledger = s.db()?;
            let (old, receipt, _) = ledger.run(uncertain)?;
            let next = receipt
                .occurrence
                .parse::<jiff::Timestamp>()
                .unwrap()
                .as_millisecond()
                + 86_400_000;
            ledger.enable(&old, next - 1000)?;
            let (_, rid, _permit) = ledger
                .due(
                    next,
                    next - 1000,
                    true,
                    &crate::background_jobs::Jobs::default(),
                )?
                .pop()
                .ok_or(STALE)?;
            s.workers.insert(rid.clone(), stop.clone());
            Ok(rid)
        })
        .unwrap();
    assert!(
        call(
            "schedule_cancel",
            json!({"workspaceId":ws.id,"jobId":"different","runId":pending})
        )
        .is_err()
    );
    assert!(!stop.load(Ordering::Acquire));
    assert_eq!(
        call(
            "schedule_cancel",
            json!({"workspaceId":ws.id,"jobId":job,"runId":pending})
        )
        .unwrap()["runs"][0]["phase"],
        "cancelling"
    );
    assert!(stop.load(Ordering::Acquire));
    let other = temp.path().join("different-workspace");
    fs::create_dir(&other).unwrap();
    fs::copy(&source, other.join("datastratum.yaml")).unwrap();
    let other = block_on(portable_workspace::open_folder(app.handle(), other)).unwrap();
    assert_eq!(
        call("schedule_history_jobs", json!({"workspaceId":other.id})).unwrap(),
        json!([])
    );
    assert!(
        call(
            "schedule_run_review",
            json!({"workspaceId":other.id,"jobId":job,"runId":uncertain})
        )
        .is_err()
    );
}

#[test]
fn bound_output_rejects_replacement_existing_file_and_modified_archive() {
    use sha2::{Digest, Sha256};
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("out");
    crate::private_state::private_dir(&out).unwrap();
    fs::create_dir(root.path().join("workspace")).unwrap();
    let dest = output::Destination::select(&out, &root.path().join("workspace")).unwrap();
    let spool = root.path().join("sample");
    let bytes = b"sample archive";
    fs::write(&spool, bytes).unwrap();
    let run = id();
    let e = ledger::Evidence {
        bytes: bytes.len() as u64,
        sha256: format!("{:x}", Sha256::digest(bytes)),
    };
    let stop = AtomicBool::new(false);
    let input = dest.open().unwrap().stage(&spool, &run, &e, &stop).unwrap();
    fs::write(dest.archive(&run).unwrap(), b"keep me").unwrap();
    let mut uncertain = false;
    assert!(input.publish(&mut uncertain).is_err());
    assert!(!uncertain);
    assert_eq!(fs::read(dest.archive(&run).unwrap()).unwrap(), b"keep me");
    assert!(
        dest.open()
            .unwrap()
            .read(&run, Some(&e), &stop, root.path())
            .is_err()
    );
    fs::rename(&out, root.path().join("moved")).unwrap();
    crate::private_state::private_dir(&out).unwrap();
    assert!(dest.open().is_err());
    let mut uncertain = false;
    assert!(input.publish(&mut uncertain).is_err());
    assert!(!uncertain);
}

#[test]
fn ledger_claims_once_logs_sleep_and_recovers_unknown_without_replay() {
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("out");
    crate::private_state::private_dir(&out).unwrap();
    fs::create_dir(temp.path().join("workspace")).unwrap();
    let c = Config {
        activation: id(),
        folder: temp.path().into(),
        review: ScheduleReview {
            workspace_id: id(),
            folder_identity: "scope".into(),
            job_id: "daily".into(),
            name: "Daily".into(),
            path: "jobs/daily.yaml".into(),
            definition: "version: 1".into(),
            workspace_fingerprint: "folder".into(),
            job_fingerprint: "job".into(),
            reference: "dev".into(),
            schema: "public".into(),
            cron: "0 18 * * *".into(),
            timezone: "UTC".into(),
            profile: None,
            trusted: true,
            authority_id: Some(id()),
        },
        output: output::Destination::select(&out, &temp.path().join("workspace")).unwrap(),
        auth: "fixture".into(),
        endpoint: datastratum_core::BackupEndpoint {
            profile_id: id(),
            revision: 1,
            name: "Fixture".into(),
            host: "localhost".into(),
            port: 5432,
            database: "test".into(),
            role: "reader".into(),
            version: None,
        },
        origin: pg::Database {
            cluster: "test".into(),
            oid: 1,
            name: "test".into(),
            role: "reader".into(),
            major: 16,
            tables: 1,
            estimated_bytes: 42,
            scale: Default::default(),
        },
        tools: pg::Utilities {
            dump: "/tools/pg_dump".into(),
            restore: "/tools/pg_restore".into(),
            major: 16,
            version: "16.16".into(),
        },
    };
    let at = "2025-02-01T18:00:00Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond();
    let day = 86_400_000;
    let root = temp.path().join("state");
    let db = ledger::Ledger::open(&root).unwrap();
    assert!(ledger::Ledger::open(&root).is_err());
    db.enable(&c, at - 1000).unwrap();
    let jobs = crate::background_jobs::Jobs::default();
    let one = db.due(at, at - 1000, true, &jobs).unwrap();
    assert_eq!(one.len(), 1);
    let id = &one[0].1;
    assert!(db.due(at, at - 1000, true, &jobs).unwrap().is_empty());
    assert!(db.due(at + day, at - 1000, true, &jobs).unwrap().is_empty());
    assert_eq!(db.runs("scope", "daily").unwrap()[0].phase, "overlap");
    db.edit(id, |r| {
        r.steps[0].phase = "completed".into();
        r.steps[1].phase = "running".into();
        Ok(())
    })
    .unwrap();
    db.publishing(
        id,
        &ledger::Evidence {
            bytes: 16,
            sha256: "abc".into(),
        },
    )
    .unwrap();
    drop(db);
    let db = ledger::Ledger::open(&root).unwrap();
    let (_, r, e) = db.run(id).unwrap();
    assert_eq!(r.phase, "uncertain");
    assert_eq!(r.steps[1].phase, "uncertain");
    assert_eq!(r.steps[2].phase, "skipped");
    assert_eq!(e.unwrap().bytes, 16);
    let next = at + 2 * day;
    assert!(db.due(next, next - 10_000, true, &jobs).unwrap().is_empty());
    assert_eq!(db.runs("scope", "daily").unwrap()[0].phase, "overlap");
    db.observe(
        id,
        "Original worker ended; no final archive was present.".into(),
    )
    .unwrap();
    assert!(db.due(at + 3 * day, next, false, &jobs).unwrap().is_empty());
    assert_eq!(db.runs("scope", "daily").unwrap()[0].phase, "missed");
    assert!(
        db.due(at + 4 * day, at + 4 * day + 500, true, &jobs)
            .unwrap()
            .is_empty()
    );
    assert_eq!(db.runs("scope", "daily").unwrap()[0].phase, "missed");
    drop(one);
    let occupied: Vec<_> = (0..3).map(|_| jobs.admit().unwrap()).collect();
    let full_day = at + 5 * day;
    assert!(db.due(full_day, next, true, &jobs).unwrap().is_empty());
    let skipped = &db.runs("scope", "daily").unwrap()[0];
    assert_eq!(skipped.phase, "overlap");
    assert!(
        skipped
            .reason
            .as_deref()
            .unwrap()
            .contains("three desktop background jobs")
    );
    drop(occupied);
    assert!(db.due(full_day, next, true, &jobs).unwrap().is_empty());
    assert_eq!(db.due(full_day + day, next, true, &jobs).unwrap().len(), 1);
}
