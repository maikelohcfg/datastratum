use super::*;
mod remembered;

fn peer(n: u8, independent: Option<u8>) -> Peer {
    Peer {
        session: format!("{n:032x}"),
        label: "Same test label".into(),
        bridge_key: format!("{n:064x}"),
        client_key: independent.map(|k| format!("{k:064x}")),
    }
}
fn pair(r: &mut Registry, c: &Clock, now: Now, p: &Peer) -> (String, String) {
    let Pairing::Code(code) = r.opened(c, now, p).unwrap() else {
        panic!("fresh request required")
    };
    let id = r
        .pairs
        .values()
        .find(|s| s.session == p.session)
        .unwrap()
        .view
        .id
        .clone();
    (id, code)
}
#[test]
fn one_time_codes_are_session_bound_and_expire() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    let (id, correct) = pair(&mut r, &c, now, &peer(1, None));
    assert!(r.admitted(&peer(1, None).session).is_err());
    for _ in 0..3 {
        assert!(r.confirm(&id, "invalid").is_err());
    }
    assert!(r.confirm(&id, &correct).is_err());
    let (id, correct) = pair(&mut r, &c, now, &peer(2, None));
    r.prune(
        &c,
        Now {
            wall: now.wall,
            ticks: now.ticks + 90_000,
        },
    )
    .unwrap();
    assert!(r.confirm(&id, &correct).is_err());
    let session = peer(3, Some(10));
    let (id, correct) = pair(&mut r, &c, now, &session);
    r.confirm(&id, &correct).unwrap();
    assert!(r.confirm(&id, &correct).is_err());
    assert!(r.admitted(&session.session).is_err());
    r.close(&session.session).unwrap();
    assert!(r.paired(&id).is_err());
    assert!(
        r.store
            .activity()
            .unwrap()
            .iter()
            .all(|s| !s.contains(&correct) && !s.contains("Same test label"))
    );
}
fn grant(clock: &Clock, now: Now) -> Grant {
    let deadline = clock.deadline(now, Duration::from_secs(900));
    Grant {
        id: new_id(),
        bridge_session: None,
        owner: new_id(),
        revision: 3,
        environment: "development".into(),
        authority: "test profile".into(),
        native: Identity {
            database_oid: 80,
            database: "other".into(),
            login_oid: 23,
            login: "test".into(),
            role_oid: 23,
            role: "test".into(),
            server_start: "2026".into(),
        },
        shape: [7; 32],
        view: McpGrant {
            connection_name: "test profile".into(),
            connection_revision: "3".into(),
            database: "other".into(),
            schema: "a.b".into(),
            table: "quote\"db".into(),
            role: "ds_ai_meta".into(),
            columns: vec!["id".into()],
            expires_at: deadline.expires().unwrap(),
            reconnect: true,
        },
        deadline,
    }
}
#[test]
fn matches_exact_components_in_quoted_and_plain_grant_names() {
    let c = Clock::new();
    let mut view = grant(&c, c.now().unwrap()).view;
    view.schema = "public".into();
    view.table = "order".into();
    for allowed in [
        "public.order",
        r#"public."order""#,
        r#""public".order"#,
        r#""public"."order""#,
    ] {
        assert!(matches_object(&view, allowed))
    }
    for denied in [
        r#""public.order""#,
        r#"Public.order"#,
        "public.orders",
        "public.order.extra",
        r#""Public".order"#,
    ] {
        assert!(!matches_object(&view, denied))
    }
    view.schema = "a.b".into();
    view.table = "c\"d".into();
    assert!(matches_object(&view, r#""a.b"."c""d""#));
    for denied in [r#"a.b."c""d""#, r#""a"."b.c""d""#, r#""a.b"."c"d""#] {
        assert!(!matches_object(&view, denied))
    }
    view.table = "line\nbreak".into();
    assert!(matches_object(&view, "\"a.b\".\"line\nbreak\""));
    assert!(!matches_object(&view, r#""a.b"."line\nbreak""#));
}

#[test]
fn public_registration_resumes_only_verified_key_with_original_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let p = peer(1, Some(42));
    let (id, code) = pair(&mut r, &c, now, &p);
    r.confirm(&id, &code).unwrap();
    let g = grant(&c, now);
    assert!(matches_object(&g.view, "\"a.b\".\"quote\"\"db\""));
    r.store.issue(&id, p.client_key.as_deref(), &g).unwrap();
    assert!(
        Registry::open(dir.path()).is_err(),
        "a second desktop must not own the same authority"
    );
    drop(r);
    let mut r = Registry::open(dir.path()).unwrap();
    let matched = peer(2, Some(42));
    assert!(matches!(
        r.opened(&c, now, &matched).unwrap(),
        Pairing::Resumed
    ));
    assert_eq!(
        r.admitted(&matched.session).unwrap().2.view.expires_at,
        g.view.expires_at
    );
    for other in [peer(3, None), peer(4, Some(43))] {
        assert!(matches!(
            r.opened(&c, now, &other).unwrap(),
            Pairing::Code(_)
        ));
        assert!(r.admitted(&other.session).is_err());
    }
    r.held.insert(
        matched.session.clone(),
        Held {
            audit: Audit::describe(&id, &g),
            ready: true,
            names: vec!["id".into()],
            started: Instant::now(),
        },
    );
    r.finish(&id, "revoked", "Client access revoked").unwrap();
    assert!(r.admitted(&matched.session).is_err());
    assert!(r.held.is_empty());
    drop(r);
    let mut r = Registry::open(dir.path()).unwrap();
    assert!(r.store.load().unwrap().is_empty());
    assert!(matches!(
        r.opened(&c, now, &peer(5, Some(42))).unwrap(),
        Pairing::Code(_)
    ));
}
#[test]
fn expiry_is_bounded_by_both_clocks_and_survives_wall_clock_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = Now {
        wall: 1_000_000,
        ticks: 500_000,
    };
    let g = grant(&c, now);
    for crossed in [
        Now {
            wall: now.wall - 1,
            ticks: now.ticks + 1,
        },
        Now {
            wall: now.wall + 1,
            ticks: now.ticks + 900_000,
        },
        Now {
            wall: now.wall + 900_000,
            ticks: now.ticks + 1,
        },
    ] {
        assert_eq!(c.remaining(&g.deadline, crossed), 0);
    }
    r.store
        .issue(&new_id(), Some(&format!("{:064x}", 42)), &g)
        .unwrap();
    drop(r);
    let mut r = Registry::open(dir.path()).unwrap();
    r.prune(
        &c,
        Now {
            wall: now.wall + 1,
            ticks: now.ticks + 900_000,
        },
    )
    .unwrap();
    assert!(r.store.load().unwrap().is_empty());
    assert_eq!(r.clients.values().next().unwrap().view.status, "expired");
}

#[test]
fn activity_migrates_earlier_rows_and_keeps_target_correlation_after_revoke() {
    let dir = tempfile::tempdir().unwrap();
    let private = dir.path().join("external-mcp");
    crate::private_state::private_dir(&private).unwrap();
    let path = private.join("grants.sqlite");
    crate::private_state::private_file(&path).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE events(seq INTEGER PRIMARY KEY,client TEXT NOT NULL,outcome TEXT NOT NULL,columns_count INTEGER NOT NULL);
                      INSERT INTO events VALUES(1,'legacy','Pairing confirmed',0);").unwrap();
    drop(db);
    let c = Clock::new();
    let g = grant(&c, c.now().unwrap());
    let id = new_id();
    let mut store = Store::open(dir.path()).unwrap();
    store.issue(&id, Some(&format!("{:064x}", 10)), &g).unwrap();
    let call = Audit::describe(&id, &g);
    store
        .scoped(&call, "describe_object authorized for dispatch", 1)
        .unwrap();
    store.scoped(&call, "describe_object delivered", 1).unwrap();
    store
        .end(&id, "Client access revoked", Some(&Audit::grant(&id, &g)))
        .unwrap();
    assert!(
        store
            .activity()
            .unwrap()
            .iter()
            .any(|s| s.contains("Earlier event"))
    );
    assert!(store.load().unwrap().is_empty());
    let review_id = new_id();
    let row = store::RowAudit {
        scope: Audit {
            tool: Some("execute_read_query"),
            ..call.clone()
        },
        review_id: review_id.clone(),
        columns: 2,
        rows: 5,
        bytes: 266,
    };
    store
        .row(&row, "Row handoff unconfirmed; grant consumed")
        .unwrap();
    let line = store.activity().unwrap().pop().unwrap();
    assert!(line.contains("5 row(s)") && line.contains("266 bytes"));
    drop(store);
    let db = rusqlite::Connection::open(path).unwrap();
    let recorded:i64 = db.query_row(
        "SELECT count(*) FROM events WHERE row_review_id=? AND grant_id=? AND rows_count=5 AND bytes_count=266 AND columns_count=2 AND tool='execute_read_query'",
        rusqlite::params![review_id,g.id], |r|r.get(0)
    ).unwrap();
    assert_eq!(recorded, 1);
    let matched:i64=db.query_row("SELECT count(*) FROM events WHERE client=? AND grant_id=? AND profile_id=? AND revision=?
       AND operation_id=? AND tool='describe_object' AND utc GLOB '????-??-??T??:??:??.???Z'",
       rusqlite::params![id,g.id,g.owner,g.revision,call.operation],|r|r.get(0)).unwrap();
    assert_eq!(matched, 2);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE utc IS NULL AND client='legacy'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[test]
fn late_stdout_receipt_survives_a_new_row_scope_and_is_session_bound() {
    use datastratum_core::{McpRowGrant, McpRowReview, McpRowScope};

    let dir = tempfile::tempdir().unwrap();
    let mut registry = Registry::open(dir.path()).unwrap();
    let clock = Clock::new();
    let now = clock.now().unwrap();
    let first = peer(1, None);
    let (id, code) = pair(&mut registry, &clock, now, &first);
    registry.confirm(&id, &code).unwrap();
    let old = new_id();
    let audit = store::RowAudit {
        scope: Audit {
            client: id,
            grant: old.clone(),
            profile: new_id(),
            revision: 1,
            operation: Some(new_id()),
            tool: Some("execute_read_query"),
        },
        review_id: new_id(),
        columns: 2,
        rows: 5,
        bytes: 266,
    };
    registry
        .store
        .row(&audit, "Row handoff unconfirmed; grant consumed")
        .unwrap();
    registry
        .row_stdout
        .entry(first.session.clone())
        .or_default()
        .insert(old.clone(), audit);
    let next = new_id();
    let replacement = McpRowGrant {
        id: next.clone(),
        expires_at: "fixture".into(),
        status: "revoked".into(),
        review: McpRowReview {
            id: new_id(),
            scope: McpRowScope {
                id: new_id(),
                connection_name: String::new(),
                connection_revision: "1".into(),
                database: "fixture".into(),
                schema: "public".into(),
                table: "orders".into(),
                role: "ds_mcp_reader".into(),
                primary_key: "id".into(),
                columns: vec![],
            },
            columns: vec!["id".into()],
            after_key: None,
            limit: 1,
            result_json: String::new(),
            row_count: 1,
        },
    };
    let slot = registry.rows.entry(first.session.clone()).or_default();
    slot.receipt = Some(replacement);
    assert!(registry.row_flushed(&peer(2, None).session, &old).is_err());
    registry.row_flushed(&first.session, &old).unwrap();
    assert!(registry.row_flushed(&first.session, &old).is_err());
    assert!(
        registry
            .store
            .activity()
            .unwrap()
            .last()
            .unwrap()
            .contains("Reviewed row page delivered to STDIO")
    );
    assert_eq!(
        registry
            .row_view(registry.sessions.get(&first.session).unwrap())
            .unwrap()
            .id,
        next
    );
}
#[cfg(feature = "fixtures")]
#[test]
#[ignore = "Run scripts/mcp_held_privilege.py with disposable TLS PostgreSQL"]
fn native_authority_changes_before_delivery() {
    use crate::{editor_commands::test_invoke, profile_fixture::connect_saved_fixture};
    use serde_json::json;
    use tauri::{Manager, WebviewWindowBuilder, async_runtime::block_on, test::mock_builder};
    let root = PathBuf::from(std::env::var_os("DS_MCP_HELD_ROOT").unwrap());
    let directory = root.join("state");
    let app = mock_builder()
        .manage(Profiles::with_fixture_ca(
            directory.clone(),
            std::fs::read(std::env::var("DS_TLS_FIXTURE_CA").unwrap()).unwrap(),
        ))
        .manage(crate::workspaces::Workspaces::single_with_mongo(
            Workbench::new(None),
            crate::mongo_browser::MongoBrowser::new(None),
        ))
        .manage(McpClients::new(directory))
        .manage(crate::LaunchMode {
            smoke_test: false,
            connected_smoke: false,
        })
        .invoke_handler(tauri::generate_handler![
            mcp_clients_confirm,
            mcp_clients_scope,
            mcp_clients_grant
        ])
        .build(crate::desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let (_, session) = block_on(connect_saved_fixture(
        &app.state::<crate::workspaces::Workspaces>().sole(),
        &app.state::<Profiles>(),
        None,
    ));
    for (num, schema, table, field, change) in [
        (1, "public", "orders", "placed_at", "revoke"),
        (2, "reports", "orders", "archived_key", "replace"),
    ] {
        let state = app.state::<McpClients>();
        let (id, code) = state
            .access(|r, now| Ok(pair(r, &state.clock, now, &peer(num, None))))
            .unwrap();
        test_invoke(
            &window,
            "mcp_clients_confirm",
            json!({"requestId":id,"code":code}),
        )
        .unwrap();
        let scope = test_invoke(
            &window,
            "mcp_clients_scope",
            json!({"clientId":id,"sessionId":session,"schema":schema,"table":table}),
        )
        .unwrap();
        test_invoke(&window,"mcp_clients_grant",json!({"clientId":id,"scopeId":scope["id"],"columns":[field],"minutes":15,"reconnect":false,"consent":true})).unwrap();
        if change == "revoke" {
            // Simulate a full or damaged receipt store after the final handoff.
            let db =
                rusqlite::Connection::open(root.join("state/external-mcp/grants.sqlite")).unwrap();
            db.execute_batch("CREATE TRIGGER refuse_delivery_receipt BEFORE INSERT ON events WHEN NEW.outcome='describe_object delivered' BEGIN SELECT RAISE(FAIL,'fixture'); END;").unwrap();
            let delivery = block_on(hold_metadata(
                app.handle(),
                &id,
                &format!("{schema}.{table}"),
                &[field],
            ));
            assert!(
                block_on(delivery),
                "a completed handoff must remain successful"
            );
            assert!(state.view().unwrap().message.contains("final MCP activity"));
            db.execute_batch("DROP TRIGGER refuse_delivery_receipt")
                .unwrap();
        }
        let held = block_on(hold_metadata(
            app.handle(),
            &id,
            &format!("{schema}.{table}"),
            &[field],
        ));
        let started = Instant::now();
        std::fs::write(root.join(format!("{change}-requested")), []).unwrap();
        while !root.join(format!("{change}-observed")).is_file() {
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "fixture did not change the catalog in time"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!block_on(held), "metadata escaped its original scope");
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "delivery should be denied by native authority within the five-second budget"
        );
    }
}

#[test]
fn comparison_review_is_bound_to_one_paired_stdio_session() {
    let directory = tempfile::tempdir().unwrap();
    let mut registry = Registry::open(directory.path()).unwrap();
    let clock = Clock::new();
    let now = clock.now().unwrap();
    let first = peer(1, Some(22));
    let (owner, code) = pair(&mut registry, &clock, now, &first);
    assert!(registry.comparison_session(&owner).is_err());
    registry.confirm(&owner, &code).unwrap();
    let original = registry.comparison_session(&owner).unwrap();
    assert_eq!(original, first.session);

    // Coexisting metadata access does not give a second proof of the same client key
    // the first STDIO session's comparison review or pending local handoff.
    let metadata = grant(&clock, now);
    let client = registry.clients.get_mut(&owner).unwrap();
    client.grant = Some(metadata);
    client.view.status = "active".into();
    registry
        .comparisons
        .insert(original.clone(), comparison::Slot::default());
    let second = peer(2, Some(22));
    assert!(matches!(
        registry.opened(&clock, now, &second).unwrap(),
        Pairing::Resumed
    ));
    assert!(registry.comparison_session(&owner).is_err());
    assert!(!registry.comparisons.contains_key(&second.session));
    registry.close(&original).unwrap();
    assert!(!registry.comparisons.contains_key(&original));
    assert_eq!(registry.comparison_session(&owner).unwrap(), second.session);
    assert!(registry.admitted(&second.session).is_ok());
}

#[test]
fn context_verification_belongs_to_one_identifiable_bridge() {
    let directory = tempfile::tempdir().unwrap();
    let mut registry = Registry::open(directory.path()).unwrap();
    let clock = Clock::new();
    let now = clock.now().unwrap();
    let first = peer(1, Some(22));
    let (owner, code) = pair(&mut registry, &clock, now, &first);
    registry.confirm(&owner, &code).unwrap();
    registry.record_context(&first.session);
    let first_only = registry.inbox("main").clients.remove(0);
    assert_eq!(
        first_only.verification_key,
        Some(fingerprint(&first.bridge_key))
    );
    assert_eq!(first_only.context_requests, 1);
    let client = registry.clients.get_mut(&owner).unwrap();
    client.grant = Some(grant(&clock, now));
    client.view.status = "active".into();
    let second = peer(2, Some(22));
    assert!(matches!(
        registry.opened(&clock, now, &second).unwrap(),
        Pairing::Resumed
    ));
    let ambiguous = registry.inbox("main").clients.remove(0);
    assert_eq!(ambiguous.verification_key, None);
    assert_eq!(ambiguous.context_requests, 0);
    registry.close(&first.session).unwrap();
    let second_only = registry.inbox("main").clients.remove(0);
    assert_eq!(
        second_only.verification_key,
        Some(fingerprint(&second.bridge_key))
    );
    assert_eq!(second_only.context_requests, 0);
}

#[test]
fn metadata_renewal_keeps_only_independently_authorized_bridge_sessions() {
    let directory = tempfile::tempdir().unwrap();
    let mut registry = Registry::open(directory.path()).unwrap();
    let clock = Clock::new();
    let now = clock.now().unwrap();
    let first = peer(1, Some(22));
    let (owner, code) = pair(&mut registry, &clock, now, &first);
    registry.confirm(&owner, &code).unwrap();
    let metadata = grant(&clock, now);
    let pending = new_id();
    let mut audit = Audit::grant(&owner, &metadata);
    audit.grant = pending.clone();
    audit.tool = Some("explain_query");
    registry
        .query_stdout
        .entry(first.session.clone())
        .or_default()
        .insert((pending, false), audit);
    let client = registry.clients.get_mut(&owner).unwrap();
    client.grant = Some(metadata);
    client.view.status = "active".into();
    let second = peer(2, Some(22));
    assert!(matches!(
        registry.opened(&clock, now, &second).unwrap(),
        Pairing::Resumed
    ));
    assert!(registry.admitted(&second.session).is_ok());
    assert!(registry.comparison_session(&owner).is_err());

    // Failed or expired reviews can leave empty slots without any remaining authority.
    registry.rows.entry(second.session.clone()).or_default();
    registry.queries.entry(second.session.clone()).or_default();
    registry
        .changes
        .slots
        .entry(second.session.clone())
        .or_default();
    registry.finish(&owner, "expired", "Grant expired").unwrap();
    assert_eq!(registry.comparison_session(&owner).unwrap(), first.session);
    assert!(!registry.sessions.contains_key(&second.session));
    assert!(!registry.peers.contains_key(&second.session));
    assert!(registry.query_stdout.contains_key(&first.session));

    let mut renewed = grant(&clock, now);
    renewed.view.reconnect = false;
    renewed.bridge_session = Some(first.session.clone());
    let client = registry.clients.get_mut(&owner).unwrap();
    client.grant = Some(renewed);
    client.view.status = "active".into();
    assert!(registry.admitted(&first.session).is_ok());
    assert!(registry.admitted(&second.session).is_err());
    // Even another live mapping for this registration cannot consume a socket-bound grant.
    registry.sessions.insert(second.session.clone(), owner);
    assert!(registry.admitted(&second.session).is_err());
    registry.close(&first.session).unwrap();
    assert!(registry.admitted(&second.session).is_err());
}

#[test]
fn routine_mcp_activity_has_separate_retention_across_upgrades_and_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let private = directory.path().join("external-mcp");
    crate::private_state::private_dir(&private).unwrap();
    let path = private.join("grants.sqlite");
    crate::private_state::private_file(&path).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE events(seq INTEGER PRIMARY KEY,client TEXT NOT NULL,outcome TEXT NOT NULL,columns_count INTEGER NOT NULL);
        INSERT INTO events VALUES(1,'legacy','Client access revoked',0);
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<48)
        INSERT INTO events(client,outcome,columns_count) SELECT 'pending','Tool request denied',0 FROM n;").unwrap();
    drop(db);

    let store = Store::open(directory.path()).unwrap();
    let clock = Clock::new();
    let audit = Audit::describe("registered", &grant(&clock, clock.now().unwrap()));
    store
        .scoped(&audit, "describe_object delivered", 1)
        .unwrap();
    for _ in 0..52 {
        store.event("pending", "Tool request denied", 0).unwrap();
        store
            .event("pending", "Ungranted metadata request denied", 0)
            .unwrap();
        store.event("pending", "Pairing expired", 0).unwrap();
        store
            .event("registered", "Verified client reconnected", 0)
            .unwrap();
        store.scoped(&audit, "describe_object denied", 0).unwrap();
    }
    drop(store);

    let store = Store::open(directory.path()).unwrap();
    let activity = store.activity().unwrap();
    assert_eq!(activity.len(), 18);
    assert!(activity[0].contains("Client access revoked"));
    assert!(activity[1].contains("describe_object delivered"));
    let db = rusqlite::Connection::open(path).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        18
    );
}
