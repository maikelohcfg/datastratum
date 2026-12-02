use super::*;
use datastratum_mcp_bridge::Replacement;

const PRIVATE_VALUE: &str = "private replacement marker 55168";
fn recovery() -> Value {
    let native = json!({"database_oid":81,"database":"test","login_oid":7,"login":"test","role_oid":7,"role":"test","server_start":"start"});
    let profile = new_id();
    json!({"source":{"source":{"target":{"connectionId":profile,"connectionRevision":2,"sessionId":new_id(),"connectionName":"Staging","environment":"Staging","database":"test","schema":"public","host":"localhost","port":1111,"engine":"PostgreSQL","transaction":"Idle"},"owner":profile,"native":native,"authority":"profile-fingerprint"},
       "guard":{"cell":{"schema":"public","table":"fixture","key_column":"id","column":"label","key":23},"expected":"original marker 678","table_oid":123,"xmin":34,"next_xmin_cycle":4294967330_u64,"key_attnum":1,"field_attnum":2,"origin":native,"binding":{"namespace":5,"relation":123,"owner":8,"writer":12,"index":8,"key":1,"field":2,"collation":40,"membership_grantor":3}}},
       "original":"original marker 678","replacement":PRIVATE_VALUE,"writer_key":12345})
}
fn scope(source: &ChangeSource) -> McpChangeScope {
    let guard = &source.guard;
    McpChangeScope {
        id: new_id(),
        connection_id: source.owner.to_string(),
        connection_name: "Staging".into(),
        connection_revision: 2,
        database: "test".into(),
        schema: "public".into(),
        table: "fixture".into(),
        key_column: "id".into(),
        key_value: "23".into(),
        column: "label".into(),
        expected: guard.expected.clone(),
        writer: "ds_mcp_row_writer".into(),
        relation_oid: "123".into(),
        xmin: "34".into(),
        wrap_boundary: guard.next_xmin_cycle.to_string(),
        sql: guard.sql(),
    }
}
fn add(r: &mut Registry, c: &Clock, session: &str, owner: &str) -> String {
    let source: ChangeSource = serde_json::from_value(recovery()["source"].clone()).unwrap();
    let view = scope(&source);
    let id = new_id();
    let deadline = c.deadline(c.now().unwrap(), LIFE);
    r.sessions.insert(session.into(), owner.into());
    r.changes.slots.insert(
        session.into(),
        Slot {
            latest: Some(id.clone()),
            ..Default::default()
        },
    );
    r.changes.grants.insert(
        id.clone(),
        Change {
            owner: owner.into(),
            session: session.into(),
            source: Arc::new(source),
            view: McpChangeGrant {
                id: id.clone(),
                scope: view,
                phase: "granted".into(),
                can_revoke: true,
                expires_at: deadline.expires().unwrap(),
                proposal_id: None,
                approval_id: None,
                job_id: None,
                digest: None,
                decision_expires_at: None,
                replacement: None,
                observed: None,
                observation: None,
            },
            deadline,
            decision: None,
            enabled: true,
        },
    );
    id
}
fn proposal(grant: &str, value: &str) -> ChangeTool {
    ChangeTool::Propose {
        grant: grant.into(),
        replacement: Replacement {
            kind: "text".into(),
            value: value.into(),
        },
    }
}

#[test]
fn original_cell_never_leaves_native_memory_and_one_guess_consumes_scope() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    let owner = new_id();
    let id = add(&mut r, &c, "first", &owner);
    r.sessions.insert("second".into(), owner.clone());
    assert!(
        r.change_response(&c, now, "second", &proposal(&id, "wrong"))
            .is_err()
    );
    assert!(
        r.change_response(&c, now, "first", &proposal(&id, "original marker 678"))
            .is_err()
    );
    assert!(
        r.change_response(&c, now, "first", &proposal(&id, "again"))
            .is_err()
    );
    let id = add(&mut r, &c, "first", &owner);
    let (reply, _) = r
        .change_response(&c, now, "first", &proposal(&id, ""))
        .unwrap();
    let queued = ChangeTool::Request {
        proposal: reply["proposal"].as_str().unwrap().into(),
    };
    let (request, notify) = r.change_response(&c, now, "first", &queued).unwrap();
    assert_eq!(notify, Some(owner));
    assert_eq!(
        r.change_response(&c, now, "first", &queued).unwrap().0,
        request
    );
    assert_eq!(request.as_object().unwrap().len(), 2);
    assert!(r.change_response(&c, now, "second", &queued).is_err());
    let approval = ChangeTool::Approval {
        approval: request["approval"].as_str().unwrap().into(),
    };
    assert_eq!(
        r.change_response(&c, now, "first", &approval).unwrap().0,
        json!({"status":"pending"})
    );
    let after = Now {
        wall: now.wall + 300_010,
        ticks: now.ticks + 300_010,
    };
    r.prune_changes(&c, after).unwrap();
    assert_eq!(
        r.change_response(&c, after, "first", &approval).unwrap().0,
        json!({"status":"denied"})
    );
    r.close_change("first");
    assert!(r.change_response(&c, after, "second", &approval).is_err());
}

#[test]
fn restart_withdraws_undispatched_job_and_retains_authenticated_unknown_for_local_verification() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let audit = Audit {
        client: new_id(),
        grant: new_id(),
        profile: new_id(),
        revision: 2,
        operation: None,
        tool: Some("request_execution"),
    };
    let data = serde_json::to_vec(&recovery()).unwrap();
    let denied = new_id();
    let uncertain = new_id();
    let approval = new_id();
    r.store
        .claim_job(&denied, &new_id(), b"A", &data, &audit)
        .unwrap();
    r.store
        .claim_job(&uncertain, &approval, b"B", &data, &audit)
        .unwrap();
    r.store
        .advance_job(
            &uncertain,
            "checking",
            "dispatching",
            &audit,
            "Fixture commit dispatch",
            None,
        )
        .unwrap();
    drop(r);
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    let receipts = r.store.change_receipts().unwrap();
    assert!(
        receipts
            .iter()
            .any(|j| j.job_id == denied && j.status == "denied" && !j.can_verify)
    );
    assert!(
        receipts
            .iter()
            .any(|j| j.job_id == uncertain && j.status == "unknown" && j.can_verify)
    );
    assert!(r.store.recover_job(&denied).is_err());
    let (phase, recovered) = r.store.recover_job(&uncertain).unwrap();
    assert_eq!(phase, "unknown");
    assert_eq!(recovered.replacement, PRIVATE_VALUE);
    assert_eq!(recovered.original, recovered.source.guard.expected);
    assert!(
        !serde_json::to_string(&receipts)
            .unwrap()
            .contains(PRIVATE_VALUE)
    );
    let file = std::fs::read(dir.path().join("external-mcp/grants.sqlite")).unwrap();
    for marker in [PRIVATE_VALUE.as_bytes(), recovered.original.as_bytes()] {
        assert!(!file.windows(marker.len()).any(|w| w == marker))
    }
    r.sessions.insert("new-pair".into(), audit.client.clone());
    assert_eq!(
        r.change_response(&c, now, "new-pair", &ChangeTool::Discover)
            .unwrap()
            .0,
        json!({"grants":[]})
    );
    assert!(
        r.change_response(
            &c,
            now,
            "new-pair",
            &ChangeTool::Job {
                job: uncertain.clone()
            }
        )
        .is_err()
    );
    assert!(
        r.change_response(&c, now, "new-pair", &ChangeTool::Approval { approval })
            .is_err()
    );
    assert!(
        r.store
            .claim_job(&new_id(), &new_id(), b"B", &data, &audit)
            .is_err()
    );
    r.store.observe_job(&uncertain, "unknown", "busy").unwrap();
    assert!(r.store.recover_job(&uncertain).is_ok());
    r.store
        .observe_job(&uncertain, "unknown", "intended")
        .unwrap();
    assert_eq!(r.store.job_phase(&uncertain).unwrap(), "unknown");
    assert!(r.store.recover_job(&uncertain).is_err());
    assert!(
        r.store
            .claim_job(&new_id(), &new_id(), b"B", &data, &audit)
            .is_ok()
    );
}

#[test]
fn known_outcome_survives_temporarily_unavailable_receipt_journal() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let audit = Audit {
        client: new_id(),
        grant: new_id(),
        profile: new_id(),
        revision: 2,
        operation: None,
        tool: Some("request_execution"),
    };
    let job = new_id();
    let data = serde_json::to_vec(&recovery()).unwrap();
    r.store
        .claim_job(&job, &new_id(), b"fixture cell", &data, &audit)
        .unwrap();
    r.store
        .advance_job(
            &job,
            "checking",
            "dispatching",
            &audit,
            "Fixture commit dispatch",
            None,
        )
        .unwrap();
    r.store.block_fixture_job_receipts(true);
    r.changes.finishing.insert(
        job.clone(),
        job::Finish {
            audit,
            native: Some("failed"),
            code: Some("55P03".into()),
        },
    );
    let clock = Clock::new();
    r.prune(&clock, clock.now().unwrap()).unwrap();
    assert!(r.changes.finishing.contains_key(&job));
    assert_eq!(r.store.job_phase(&job).unwrap(), "dispatching");
    r.store.block_fixture_job_receipts(false);
    r.prune(&clock, clock.now().unwrap()).unwrap();
    assert!(r.changes.finishing.is_empty());
    let receipts = r.store.change_receipts().unwrap();
    assert_eq!(receipts[0].status, "failed");
    assert_eq!(receipts[0].sqlstate.as_deref(), Some("55P03"));
}
