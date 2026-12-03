use super::*;

pub(in crate::transfer_commands) async fn pinned(run: &str) {
    let Ok(directory) = env::var("DS_COMPARE_TEST_DIR") else {
        return;
    };
    let root = Path::new(&directory);
    let Ok(stage) = fs::read_to_string(root.join(format!("arm-{run}"))) else {
        return;
    };
    fs::write(root.join(format!("{stage}-pinned")), "").unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        while !root.join(format!("{stage}-release")).exists() {
            tokio::time::sleep(Duration::from_millis(25)).await
        }
    })
    .await
    .expect("comparison fixture failed to release the held snapshots");
}
fn wait_for(d: &Desktop, query: &Value) -> Value {
    let deadline = Instant::now() + Duration::from_secs(140);
    loop {
        let s = d.call("customer_compare_status", query.clone());
        if s["phase"] != "running" {
            return s;
        }
        assert!(Instant::now() < deadline, "native comparison timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
}
#[test]
#[ignore = "Run apps/desktop/src-tauri/tests/customer_comparison.py with two disposable TLS fixtures"]
fn saved_customer_comparison_pins_both_reads() {
    let state = tempfile::tempdir().unwrap();
    let root = std::path::PathBuf::from(envs("DS_COMPARE_TEST_DIR"));
    let d = Desktop::new(state.path());
    let pg = d.profile(ProfileEngine::Postgresql, None);
    let my = d.profile_as(ProfileEngine::Mysql, None, "ds_compare");
    let partial = d.profile_as(ProfileEngine::Mysql, None, "ds_partial");
    let (session, tab) = d.table(pg);
    let address = json!({"sessionId":session,"tabId":tab});
    let entry = d.call("customer_compare_open", address.clone());
    assert_eq!(entry["source"]["table"], "customers");
    assert_eq!(entry["targets"].as_array().unwrap().len(), 2);
    let start = |target: (Uuid, u32), stage: Option<&str>| {
        let run = Uuid::new_v4().to_string();
        let mut q = address.clone();
        q["runId"] = json!(run);
        let mut args = q.clone();
        args["targetId"] = json!(target.0.to_string());
        args["targetRevision"] = json!(target.1);
        args["interpretUtc"] = json!(false);
        assert!(test_invoke(&d.window, "customer_compare_start", args.clone()).is_err());
        args["interpretUtc"] = json!(true);
        if let Some(stage) = stage {
            fs::write(root.join(format!("arm-{run}")), stage).unwrap();
        }
        let admitted = d.call("customer_compare_start", args.clone());
        assert_eq!(admitted["runId"], run);
        (q, args)
    };
    let (q, req) = start(my, Some("mutate"));
    let v = wait_for(&d, &q);
    assert_eq!(v["phase"], "completed", "{}", v["error"]);
    assert_eq!(v["sourceRows"], "100000");
    assert_eq!(v["targetRows"], "100000");
    let r = &v["result"];
    assert_eq!(r["equal"], "99994");
    assert_eq!(r["sourceOnly"], "2");
    assert_eq!(r["targetOnly"], "2");
    assert_eq!(r["changed"], "4");
    let examples = r["examples"].as_array().unwrap();
    assert_eq!(examples.len(), 8);
    let ids: Vec<_> = examples
        .iter()
        .map(|e| e["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "-1",
            "17",
            "42",
            "81",
            "913",
            "7111",
            "9007199254740993",
            "9007199254740995"
        ]
    );
    assert!(examples[0]["source"].is_null());
    assert!(examples[1]["source"]["notes"].is_null());
    assert_eq!(examples[1]["target"]["notes"], "");
    assert_eq!(examples[1]["source"]["creditLimit"], "1000.17000001");
    assert_eq!(examples[1]["target"]["creditLimit"], "1000.17000002");
    assert_ne!(
        examples[5]["source"]["joinedAt"],
        examples[5]["target"]["joinedAt"]
    );
    assert_eq!(d.call("customer_compare_start", req), v);
    let mut forged = q.clone();
    forged["tabId"] = json!(Uuid::new_v4().to_string());
    assert!(test_invoke(&d.window, "customer_compare_status", forged).is_err());
    let (new, _) = start(my, None);
    assert_eq!(wait_for(&d, &new)["result"]["changed"], "5");
    let (partial_query, _) = start(partial, None);
    let denied = wait_for(&d, &partial_query);
    assert_eq!(denied["phase"], "incomplete");
    assert_eq!(denied["error"]["nativeCode"], 1143, "{}", denied["error"]);
    assert_eq!(denied["error"]["sqlstate"], "42000");
    assert!(denied["result"].is_null());
    let (q, _) = start(my, Some("kill"));
    let lost = wait_for(&d, &q);
    assert_eq!(lost["phase"], "incomplete");
    assert!(lost["result"].is_null());
    let (q, _) = start(my, Some("cancel"));
    let deadline = Instant::now() + Duration::from_secs(45);
    while !root.join("cancel-pinned").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(30));
    }
    let stopped = d.call("customer_compare_cancel", q.clone());
    assert_eq!(stopped["phase"], "cancelled");
    assert!(stopped["result"].is_null());
    d.call("customer_compare_close", q.clone());
    assert!(test_invoke(&d.window, "customer_compare_status", q).is_err());
    let changed_revision = block_on(d.app.state::<Profiles>().run(move |r| {
        let draft = r.open(Some(my.0))?;
        let mut fields = draft.fields;
        fields.name = "Revised comparison target".into();
        Ok(r.save(uuid(&draft.draft_id)?, fields)?.revision)
    }))
    .unwrap();
    assert_ne!(changed_revision, my.1);
    assert!(test_invoke(&d.window, "customer_compare_status", new).is_err());
    assert_eq!(
        d.call("customer_compare_status", partial_query.clone()),
        denied
    );
    let _ = block_on(
        d.app
            .state::<crate::workspaces::Workspaces>()
            .sole()
            .close(),
    );
    assert!(test_invoke(&d.window, "customer_compare_status", partial_query).is_err());
}
