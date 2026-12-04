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
            window_owner: crate::workspaces::MAIN_WINDOW.into(),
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
fn proposal_review_keeps_the_same_client_contract_for_every_valid_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let owner = new_id();
    r.sessions.insert("second".into(), owner.clone());
    for value in ["original marker 678", ""] {
        let id = add(&mut r, &c, "first", &owner);
        let now = c.now().unwrap();
        assert!(
            r.change_response(&c, now, "second", &proposal(&id, value))
                .is_err()
        );
        let (reply, notify) = r
            .change_response(&c, now, "first", &proposal(&id, value))
            .unwrap();
        assert!(notify.is_none());
        let proposal_id = reply["proposal"].as_str().unwrap();
        assert!(Uuid::parse_str(proposal_id).is_ok());
        assert_eq!(reply, json!({"proposal":proposal_id,"status":"proposed"}));
        assert!(
            r.change_response(&c, now, "first", &proposal(&id, "again"))
                .is_err()
        );
        let queued = ChangeTool::Request {
            proposal: proposal_id.into(),
        };
        let (request, notify) = r.change_response(&c, now, "first", &queued).unwrap();
        assert_eq!(notify.as_ref(), Some(&owner));
        let approval_id = request["approval"].as_str().unwrap();
        assert!(Uuid::parse_str(approval_id).is_ok());
        assert_eq!(request, json!({"approval":approval_id,"status":"pending"}));
        assert_eq!(
            r.change_response(&c, now, "first", &queued).unwrap().0,
            request
        );
        assert!(r.change_response(&c, now, "second", &queued).is_err());
        let approval = ChangeTool::Approval {
            approval: approval_id.into(),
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
}

#[tokio::test]
async fn desktop_refuses_an_unchanged_write_and_can_decline_the_pending_proposal() {
    let dir = tempfile::tempdir().unwrap();
    let app = tauri::test::mock_app();
    app.manage(McpClients::new(dir.path().into()));
    let clients = app.state::<McpClients>();
    let owner = new_id();
    let (approval, digest) = clients
        .access(|r, _| {
            let id = add(r, &clients.clock, "desktop-test", &owner);
            let now = clients.clock.now()?;
            let (reply, _) = r.change_response(
                &clients.clock,
                now,
                "desktop-test",
                &proposal(&id, "original marker 678"),
            )?;
            let queued = ChangeTool::Request {
                proposal: reply["proposal"].as_str().unwrap().into(),
            };
            r.change_response(&clients.clock, now, "desktop-test", &queued)?;
            let g = r.change("desktop-test", &id)?;
            Ok((
                g.view.approval_id.clone().unwrap(),
                g.view.digest.clone().unwrap(),
            ))
        })
        .unwrap();
    let decide = |approve| {
        commands::mcp_change_decide(
            app.handle().clone(),
            crate::workbench_windows::WindowOwner::primary(),
            owner.clone(),
            approval.clone(),
            digest.clone(),
            approve,
        )
    };
    let error = decide(true)
        .await
        .expect_err("unchanged proposal cannot be applied");
    assert!(error.contains("matches the current value"), "{error}");
    let status = || {
        clients
            .access(|r, now| {
                r.change_response(
                    &clients.clock,
                    now,
                    "desktop-test",
                    &ChangeTool::Approval {
                        approval: approval.clone(),
                    },
                )
                .map(|(value, _)| value)
            })
            .unwrap()
    };
    assert_eq!(status(), json!({"status":"pending"}));
    assert!(decide(false).await.unwrap().change_receipts.is_empty());
    assert_eq!(status(), json!({"status":"declined"}));
    assert!(decide(false).await.is_err());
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

fn pending(r: &mut Registry, c: &Clock, session: &str, owner: &str) -> Result<(String, String)> {
    let id = add(r, c, session, owner);
    let now = c.now()?;
    let (reply, _) = r.change_response(c, now, session, &proposal(&id, "replacement 4410"))?;
    let queued = ChangeTool::Request {
        proposal: reply["proposal"].as_str().unwrap().into(),
    };
    r.change_response(c, now, session, &queued)?;
    let g = r.change(session, &id)?;
    Ok((
        g.view.approval_id.clone().unwrap(),
        g.view.digest.clone().unwrap(),
    ))
}

#[tokio::test]
async fn desktop_decisions_are_bound_to_the_client_approval_digest_and_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let app = tauri::test::mock_app();
    app.manage(McpClients::new(dir.path().into()));
    let clients = app.state::<McpClients>();
    let (first, second) = (new_id(), new_id());
    let ((approval, digest), (other_approval, other_digest)) = clients
        .access(|r, _| {
            Ok((
                pending(r, &clients.clock, "first-session", &first)?,
                pending(r, &clients.clock, "second-session", &second)?,
            ))
        })
        .unwrap();
    let decide = |client: &str, approval: &str, digest: &str, approve| {
        commands::mcp_change_decide(
            app.handle().clone(),
            crate::workbench_windows::WindowOwner::primary(),
            client.into(),
            approval.into(),
            digest.into(),
            approve,
        )
    };
    for approve in [true, false] {
        // Another client presents a valid approval.
        assert_eq!(
            decide(&second, &approval, &digest, approve)
                .await
                .unwrap_err(),
            CHANGED
        );
        // The approval is valid but the digest belongs to another target.
        assert_eq!(
            decide(&first, &approval, &other_digest, approve)
                .await
                .unwrap_err(),
            CHANGED
        );
        // The digest is valid but the approval belongs to another client's grant.
        assert_eq!(
            decide(&first, &other_approval, &digest, approve)
                .await
                .unwrap_err(),
            CHANGED
        );
        assert_eq!(
            decide(&first, &new_id(), &digest, approve)
                .await
                .unwrap_err(),
            CHANGED
        );
    }
    let status = |session: &str, approval: &str| {
        clients
            .access(|r, now| {
                r.change_response(
                    &clients.clock,
                    now,
                    session,
                    &ChangeTool::Approval {
                        approval: approval.into(),
                    },
                )
                .map(|(value, _)| value)
            })
            .unwrap()
    };
    assert_eq!(
        status("first-session", &approval),
        json!({"status":"pending"})
    );
    assert_eq!(
        status("second-session", &other_approval),
        json!({"status":"pending"})
    );

    // The operator's decision window lapses: the approval is denied and cannot be decided.
    clients
        .access(|r, now| {
            let after = Now {
                wall: now.wall + DECISION.as_millis() as u64 + 10,
                ticks: now.ticks + DECISION.as_millis() as u64 + 10,
            };
            r.prune_changes(&clients.clock, after)
        })
        .unwrap();
    assert_eq!(
        status("first-session", &approval),
        json!({"status":"denied"})
    );
    for approve in [true, false] {
        assert_eq!(
            decide(&first, &approval, &digest, approve)
                .await
                .unwrap_err(),
            CHANGED
        );
    }
    // The other client's approval expired alike; its valid presentation is refused too.
    assert_eq!(
        decide(&second, &other_approval, &other_digest, false)
            .await
            .unwrap_err(),
        CHANGED
    );
}

#[test]
fn writes_are_limited_to_saved_staging_connections() {
    let staging: ChangeSource = serde_json::from_value(recovery()["source"].clone()).unwrap();
    assert!(crate::mcp_change_source::writable_environment(&staging));
    for (environment, launched) in [
        ("Production", false),
        ("Development", false),
        ("Test", false),
        ("Staging", true),
    ] {
        let mut value = recovery()["source"].clone();
        value["source"]["target"]["environment"] = json!(environment);
        value["source"]["target"]["environmentLaunched"] = json!(launched);
        let source: ChangeSource = serde_json::from_value(value).unwrap();
        assert!(
            !crate::mcp_change_source::writable_environment(&source),
            "{environment} launched={launched}"
        );
    }
}
