use super::*;
mod remembered;
mod trusted;

fn peer(n: u8, independent: Option<u8>) -> Peer {
    Peer {
        session: format!("{n:032x}"),
        label: "Same test label".into(),
        bridge_key: format!("{n:064x}"),
        client_key: independent.map(|k| format!("{k:064x}")),
    }
}
fn pair(r: &mut Registry, c: &Clock, now: Now, p: &Peer) -> (String, String) {
    assert!(matches!(r.opened(c, now, p).unwrap(), Pairing::Unpaired));
    r.test_code(c, now, &p.session)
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
fn labelled(n: u8, label: &str) -> Peer {
    Peer {
        label: label.into(),
        ..peer(n, None)
    }
}
fn later(now: Now, seconds: u64) -> Now {
    Now {
        wall: now.wall + seconds * 1000,
        ticks: now.ticks + seconds * 1000,
    }
}
fn notices(r: &mut Registry, session: &str) -> Vec<String> {
    std::iter::from_fn(|| r.pairing_notice(session))
        .map(|n| match n {
            Notice::Show(code) => {
                assert_eq!(code.len(), 6);
                "show".into()
            }
            Notice::Hide => "hide".into(),
            Notice::Approved => "approved".into(),
            Notice::Ended(reason) => reason,
        })
        .collect()
}
#[test]
fn opening_a_session_never_creates_a_request_or_a_code() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    for n in 1..=10 {
        assert!(matches!(
            r.opened(&c, now, &peer(n, None)).unwrap(),
            Pairing::Unpaired
        ));
    }
    assert!(r.pairs.is_empty());
    assert!(r.pending_views(&c, now).is_empty());
    assert!(notices(&mut r, &peer(1, None).session).is_empty());
    // Requests are idempotent per session and carry no code until review.
    let session = peer(1, None).session;
    for _ in 0..5 {
        r.request_pairing(&c, now, &session).unwrap().unwrap();
    }
    assert_eq!(r.pairs.len(), 1);
    assert!(notices(&mut r, &session).is_empty());
    let view = &r.pending_views(&c, now)[0];
    assert_eq!(view.phase, "waiting");
    assert_eq!(view.code_remaining_seconds, None);
    assert_eq!(view.attempts_left, 3);
    assert_eq!(view.remaining_seconds, 600);
    let id = view.id.clone();
    assert!(r.confirm(&id, "000000").is_err(), "no code before review");
    r.dismiss_pair(&id).unwrap();
    assert!(r.pending_views(&c, now)[0].dismissed);
    r.review_pair(&c, now, &id).unwrap();
    let code = r.pairs[&id].shown.as_ref().unwrap().code.clone();
    assert_eq!(notices(&mut r, &session), ["show"]);
    assert!(notices(&mut r, &session).is_empty(), "shown once");
    // The renderer payload and activity never contain the code.
    let views = serde_json::to_string(&r.pending_views(&c, now)).unwrap();
    assert!(!views.contains(&code));
    assert!(
        r.store
            .activity()
            .unwrap()
            .iter()
            .all(|a| !a.contains(&code))
    );
    // The shown code expires after 90 seconds; the request stays.
    r.prune(&c, later(now, 90)).unwrap();
    assert_eq!(notices(&mut r, &session), ["hide"]);
    assert!(r.confirm(&id, &code).is_err());
    assert_eq!(r.pending_views(&c, later(now, 90))[0].phase, "waiting");
    // A fresh review keeps the request's attempts; exhaustion ends it.
    r.review_pair(&c, later(now, 91), &id).unwrap();
    assert_eq!(notices(&mut r, &session), ["show"]);
    for _ in 0..3 {
        assert!(r.confirm(&id, "invalid").is_err());
    }
    assert!(r.pairs.is_empty());
    assert_eq!(notices(&mut r, &session), ["attempts_exhausted"]);
    // An unreviewed request ends after ten minutes.
    r.request_pairing(&c, now, &session).unwrap().unwrap();
    r.prune(&c, later(now, 600)).unwrap();
    assert!(r.pairs.is_empty());
    assert_eq!(notices(&mut r, &session), ["expired"]);
    // Each process may start three requests in its lifetime.
    r.request_pairing(&c, now, &session).unwrap().unwrap();
    r.prune(&c, later(now, 600)).unwrap();
    assert_eq!(notices(&mut r, &session), ["expired"]);
    assert_eq!(
        r.request_pairing(&c, now, &session).unwrap(),
        Err(PAIRING_REFUSED)
    );
    // Approval reaches only its own session.
    let other = peer(2, None).session;
    let (id, code) = r.test_code(&c, now, &other);
    assert_eq!(notices(&mut r, &other), ["show"]);
    r.confirm(&id, &code).unwrap();
    assert_eq!(notices(&mut r, &other), ["approved"]);
    assert!(notices(&mut r, &session).is_empty());
    assert!(r.paired(&id).is_ok());
}
#[test]
fn reviewing_again_never_buys_more_guesses() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    let session = peer(1, None).session;
    r.opened(&c, now, &peer(1, None)).unwrap();
    r.request_pairing(&c, now, &session).unwrap().unwrap();
    let id = r.pending_views(&c, now)[0].id.clone();
    // Guess, let the code expire, review for a new code, guess again: three
    // wrong codes in total end the request, whatever codes were shown.
    let mut wrong = 0;
    while r.pairs.contains_key(&id) {
        let now = later(now, u64::from(wrong) * 91);
        r.prune(&c, now).unwrap();
        r.review_pair(&c, now, &id).unwrap();
        let code = r.pairs[&id].shown.as_ref().unwrap().code.clone();
        // A second window reviewing the same request neither resets the
        // count nor replaces or uses up the code.
        r.review_pair(&c, now, &id).unwrap();
        assert_eq!(r.pairs[&id].shown.as_ref().unwrap().code, code);
        assert_eq!(r.pairs[&id].codes, wrong + 1);
        let left = r.pending_views(&c, now)[0].attempts_left;
        assert_eq!(left, 3 - wrong);
        let guess = if code == "000000" { "000001" } else { "000000" };
        let result = r.confirm(&id, guess);
        wrong += 1;
        if wrong < 3 {
            assert_eq!(
                result.unwrap_err(),
                format!("The code did not match. {} attempts remain.", 3 - wrong)
            );
        }
        assert!(wrong <= 3, "a request allows three wrong codes in total");
    }
    assert_eq!(wrong, 3);
    assert_eq!(
        notices(&mut r, &session).last().map(String::as_str),
        Some("attempts_exhausted")
    );
    assert_eq!(
        r.ended_pairs()[0].outcome,
        "attemptsExhausted",
        "the request ends as exhausted"
    );
    // A request shows at most five codes, even when none was guessed.
    let other = peer(2, None).session;
    r.opened(&c, now, &peer(2, None)).unwrap();
    r.request_pairing(&c, now, &other).unwrap().unwrap();
    let id = r.pending_views(&c, now)[0].id.clone();
    for n in 0..5 {
        r.review_pair(&c, later(now, n * 91), &id).unwrap();
        r.prune(&c, later(now, n * 91 + 90)).unwrap();
    }
    assert!(r.review_pair(&c, later(now, 460), &id).is_err());
    assert!(!r.pairs.contains_key(&id));
    assert_eq!(r.ended_pairs()[0].outcome, "attemptsExhausted");
}
#[test]
fn reviewing_a_valid_code_shows_the_same_code_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    let session = peer(1, None).session;
    r.opened(&c, now, &peer(1, None)).unwrap();
    r.request_pairing(&c, now, &session).unwrap().unwrap();
    let id = r.pending_views(&c, now)[0].id.clone();
    r.review_pair(&c, now, &id).unwrap();
    let shown = |r: &mut Registry| {
        std::iter::from_fn(|| r.pairing_notice(&session))
            .filter_map(|n| match n {
                Notice::Show(code) => Some(code),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let first = shown(&mut r);
    assert_eq!(first.len(), 1);
    assert!(
        r.confirm(
            &id,
            if first[0] == "000000" {
                "000001"
            } else {
                "000000"
            }
        )
        .is_err()
    );
    // The operator closed the window; Review request shows the same code
    // again, with the same deadline, attempts and code count.
    let before = r.pending_views(&c, later(now, 30))[0].clone();
    r.review_pair(&c, later(now, 30), &id).unwrap();
    // Two quick reviews send the code once.
    r.review_pair(&c, later(now, 31), &id).unwrap();
    assert_eq!(shown(&mut r), first);
    let after = r.pending_views(&c, later(now, 30))[0].clone();
    assert_eq!(after.attempts_left, 2);
    assert_eq!(after.attempts_left, before.attempts_left);
    assert_eq!(after.code_remaining_seconds, before.code_remaining_seconds);
    assert_eq!(r.pairs[&id].codes, 1);
    assert!(shown(&mut r).is_empty(), "nothing more until asked again");
}
#[test]
fn ten_wrong_codes_across_requests_pause_pairing() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    let wrong = |code: &str| if code == "000000" { "000001" } else { "000000" };
    let request = |r: &mut Registry, n: u8| {
        let p = labelled(n, &format!("Cycle {n}"));
        r.opened(&c, now, &p).unwrap();
        r.request_pairing(&c, now, &p.session).unwrap().unwrap();
        let id = r
            .pairs
            .values()
            .find(|pair| pair.session == p.session)
            .unwrap()
            .view
            .id
            .clone();
        r.review_pair(&c, now, &id).unwrap();
        id
    };
    // Three requests use up their three wrong codes each: nine in all.
    for n in 1..=3 {
        let id = request(&mut r, n);
        let code = r.pairs[&id].shown.as_ref().unwrap().code.clone();
        for _ in 0..3 {
            assert!(r.confirm(&id, wrong(&code)).is_err());
        }
        assert!(!r.pairs.contains_key(&id));
    }
    // A fresh request may guess once more; the tenth wrong code pauses all
    // pairing, even with the right code, and review shows nothing new.
    let id = request(&mut r, 4);
    let code = r.pairs[&id].shown.as_ref().unwrap().code.clone();
    assert!(r.confirm(&id, wrong(&code)).is_err());
    assert_eq!(r.confirm(&id, &code).unwrap_err(), PAIRING_PAUSED);
    assert_eq!(r.review_pair(&c, now, &id).unwrap_err(), PAIRING_PAUSED);
    assert_eq!(r.pending_views(&c, now)[0].attempts_left, 2);
    assert!(
        r.store
            .activity()
            .unwrap()
            .iter()
            .any(|a| a.contains("Pairing paused after 10 incorrect codes"))
    );
    // Once the wrong codes are ten minutes old, pairing resumes.
    r.prune(&c, now).unwrap();
    r.prune(&c, later(now, 599)).unwrap();
    assert_eq!(
        r.review_pair(&c, later(now, 599), &id).unwrap_err(),
        PAIRING_PAUSED
    );
    let resumed = later(now, 600);
    r.prune(&c, resumed).unwrap();
    let p = labelled(5, "Cycle 5");
    r.opened(&c, resumed, &p).unwrap();
    r.request_pairing(&c, resumed, &p.session).unwrap().unwrap();
    let id = r
        .pairs
        .values()
        .find(|pair| pair.session == p.session)
        .unwrap()
        .view
        .id
        .clone();
    r.review_pair(&c, resumed, &id).unwrap();
    let code = r.pairs[&id].shown.as_ref().unwrap().code.clone();
    r.confirm(&id, &code).unwrap();
}
#[test]
fn rejection_and_flooding_are_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    for n in 1..=20 {
        r.opened(&c, now, &labelled(n, &format!("Loop {n}")))
            .unwrap();
    }
    for n in 1..=16 {
        r.request_pairing(&c, now, &peer(n, None).session)
            .unwrap()
            .unwrap();
    }
    assert_eq!(
        r.request_pairing(&c, now, &peer(17, None).session).unwrap(),
        Err(PAIRING_REFUSED)
    );
    // The process learns nothing about others; the operator sees why.
    let logged =
        |r: &Registry, text: &str| r.store.activity().unwrap().iter().any(|a| a.contains(text));
    assert!(logged(&r, "16 requests are waiting"));
    // Rejecting one leaves the others pending and independent.
    let first = peer(1, None).session;
    let id = r
        .pairs
        .values()
        .find(|p| p.session == first)
        .unwrap()
        .view
        .id
        .clone();
    r.reject_pair(&c, now, &id, "Pairing rejected").unwrap();
    assert_eq!(notices(&mut r, &first), ["rejected"]);
    assert_eq!(r.pairs.len(), 15);
    assert_eq!(
        r.request_pairing(&c, now, &first).unwrap(),
        Err(PAIRING_REFUSED)
    );
    // Closing another session ends only its own request.
    r.close(&peer(2, None).session).unwrap();
    assert_eq!(r.pairs.len(), 14);
    // Same label in a new process waits one minute after a rejection.
    r.opened(&c, now, &labelled(30, "Loop 1")).unwrap();
    let copy = peer(30, None).session;
    assert_eq!(
        r.request_pairing(&c, now, &copy).unwrap(),
        Err(PAIRING_REFUSED)
    );
    assert!(logged(&r, "this label was rejected in the last minute"));
    r.prune(&c, later(now, 59)).unwrap();
    assert_eq!(
        r.request_pairing(&c, later(now, 59), &copy).unwrap(),
        Err(PAIRING_REFUSED)
    );
    r.prune(&c, later(now, 60)).unwrap();
    r.request_pairing(&c, later(now, 60), &copy)
        .unwrap()
        .unwrap();
    // Requests sharing a label share a group but each has its own decision.
    r.opened(&c, now, &labelled(31, "Loop 1")).unwrap();
    r.request_pairing(&c, later(now, 60), &peer(31, None).session)
        .unwrap()
        .unwrap();
    let views = r.pending_views(&c, later(now, 60));
    let same: Vec<_> = views.iter().filter(|v| v.label == "Loop 1").collect();
    assert_eq!(same.len(), 2);
    assert_eq!(same[0].group, same[1].group);
    assert_ne!(same[0].id, same[1].id);
    assert!(same[0].sequence < same[1].sequence);
    assert_ne!(
        views.iter().find(|v| v.label == "Loop 3").unwrap().group,
        same[0].group
    );
}
#[test]
fn every_window_learns_how_a_request_ended() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = Registry::open(dir.path()).unwrap();
    let c = Clock::new();
    let now = c.now().unwrap();
    let outcome = |r: &Registry, id: &str| {
        r.ended_pairs()
            .into_iter()
            .find(|o| o.request_id == id)
            .map(|o| (o.outcome, o.client_id))
    };
    let (confirmed, code) = pair(&mut r, &c, now, &labelled(1, &format!("Ended {}", 1)));
    r.confirm(&confirmed, &code).unwrap();
    let (rejected, _) = pair(&mut r, &c, now, &labelled(2, &format!("Ended {}", 2)));
    r.reject_pair(&c, now, &rejected, "Pairing rejected")
        .unwrap();
    let (exhausted, _) = pair(&mut r, &c, now, &labelled(3, &format!("Ended {}", 3)));
    for _ in 0..3 {
        assert!(r.confirm(&exhausted, "invalid").is_err());
    }
    let (disconnected, _) = pair(&mut r, &c, now, &labelled(4, &format!("Ended {}", 4)));
    r.close(&peer(4, None).session).unwrap();
    let (expired, code) = pair(&mut r, &c, now, &labelled(5, &format!("Ended {}", 5)));
    r.prune(&c, later(now, 600)).unwrap();
    assert_eq!(
        outcome(&r, &confirmed),
        Some(("confirmed".into(), Some(confirmed.clone())))
    );
    assert_eq!(outcome(&r, &rejected), Some(("rejected".into(), None)));
    assert_eq!(
        outcome(&r, &exhausted),
        Some(("attemptsExhausted".into(), None))
    );
    assert_eq!(
        outcome(&r, &disconnected),
        Some(("disconnected".into(), None))
    );
    assert_eq!(outcome(&r, &expired), Some(("expired".into(), None)));
    assert_eq!(r.ended_pairs()[0].request_id, expired, "newest first");
    let payload = serde_json::to_string(&r.ended_pairs()).unwrap();
    assert!(!payload.contains(&code) && !payload.contains("Ended"));
    // Bounded by count and age.
    for n in 10..40 {
        let (id, _) = pair(
            &mut r,
            &c,
            later(now, 600),
            &labelled(n, &format!("Ended {}", n)),
        );
        r.close(&peer(n, None).session).unwrap();
        assert_eq!(r.ended_pairs()[0].request_id, id);
    }
    assert_eq!(r.ended_pairs().len(), 16);
    r.prune(&c, later(now, 601)).unwrap();
    assert_eq!(r.ended_pairs().len(), 16);
    r.prune(&c, later(now, 901)).unwrap();
    assert!(r.ended_pairs().is_empty());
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
            Pairing::Unpaired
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
        Pairing::Unpaired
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
    let activity: Vec<_> = store
        .activity()
        .unwrap()
        .into_iter()
        .filter(|line| !line.starts_with("Summary · "))
        .collect();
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

#[test]
fn an_assistant_cannot_flush_its_own_disclosures_from_the_journal() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let path = directory.path().join("external-mcp/grants.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    let clock = Clock::new();
    let g = grant(&clock, clock.now().unwrap());
    let audit = Audit::describe("assistant", &g);
    store
        .scoped(&audit, "describe_object delivered", 3)
        .unwrap();
    // Hundreds of cheap requests used to rotate the disclosure out.
    for _ in 0..300 {
        store.scoped(&audit, "SQL request admitted", 0).unwrap();
        store.scoped(&audit, "Tool request denied", 0).unwrap();
    }
    assert_eq!(
        count("SELECT count(*) FROM events WHERE outcome='describe_object delivered'"),
        1
    );
    assert_eq!(count("SELECT dropped_events FROM journal_state"), 0);
    // Rows leave by age; the removal is counted and the summary stays.
    db.execute(
        "UPDATE events SET utc=strftime('%Y-%m-%dT%H:%M:%fZ','now','-31 days') WHERE outcome='describe_object delivered'",
        [],
    )
    .unwrap();
    store.scoped(&audit, "SQL request admitted", 0).unwrap();
    assert_eq!(
        count("SELECT count(*) FROM events WHERE outcome='describe_object delivered'"),
        0
    );
    assert_eq!(count("SELECT dropped_events FROM journal_state"), 1);
    let summary = |grant: &str| {
        db.query_row(
            "SELECT disclosures, rows_count FROM journal_summary WHERE grant_id=?",
            [grant],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap()
    };
    assert_eq!(summary(&g.id), (1, 0));
    // A byte cap bounds the journal; what it removes is counted too.
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<16000)
         INSERT INTO events(client,outcome,columns_count,utc,grant_id,profile_id,revision)
         SELECT 'assistant','SQL request admitted',0,strftime('%Y-%m-%dT%H:%M:%fZ','now'),'flood'||substr(hex(zeroblob(128)),1,250),'profile',1 FROM n;",
    )
    .unwrap();
    assert!(count("SELECT event_bytes FROM journal_state") <= 4_194_304 + 64 * 512);
    assert_eq!(
        count("SELECT event_bytes FROM journal_state"),
        count("SELECT sum(size) FROM events WHERE routine=0")
    );
    assert!(count("SELECT dropped_events FROM journal_state") > 1000);
    assert_eq!(summary(&g.id), (1, 0));
    let activity = store.activity().unwrap();
    assert!(activity[0].starts_with("Retention removed "));
    assert!(
        activity
            .iter()
            .any(|line| line.starts_with("Summary · Grant ") && line.contains("1 disclosure(s)"))
    );
    // Summaries of ended grants leave only after the retention age.
    db.execute(
        "UPDATE journal_summary SET last_utc=strftime('%Y-%m-%dT%H:%M:%fZ','now','-31 days') WHERE grant_id=?",
        [&g.id],
    )
    .unwrap();
    let live = std::collections::HashSet::from([g.id.clone()]);
    store.prune_summaries(&live).unwrap();
    assert_eq!(summary(&g.id), (1, 0));
    store.prune_summaries(&Default::default()).unwrap();
    assert_eq!(
        count("SELECT count(*) FROM journal_summary WHERE grant_id NOT LIKE 'flood%'"),
        0
    );
}
#[test]
fn repeated_discovery_cannot_push_out_disclosures_or_hide_live_summaries() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let path = directory.path().join("external-mcp/grants.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    let clock = Clock::new();
    let g = grant(&clock, clock.now().unwrap());
    let audit = Audit::describe("assistant", &g);
    store
        .scoped(&audit, "describe_object delivered", 3)
        .unwrap();
    // Session context, many times over, with long ids to fill bytes fast.
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<20000)
         INSERT INTO events(client,outcome,columns_count,utc,grant_id,profile_id,revision)
         SELECT 'assistant','Discovery disclosure admitted',0,strftime('%Y-%m-%dT%H:%M:%fZ','now'),'share'||substr(hex(zeroblob(128)),1,250),'profile',1 FROM n;
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<2000)
         INSERT INTO events(client,outcome,columns_count,utc) SELECT 'assistant','Session context admitted',0,strftime('%Y-%m-%dT%H:%M:%fZ','now') FROM n;",
    )
    .unwrap();
    assert_eq!(
        count("SELECT count(*) FROM events WHERE outcome='describe_object delivered'"),
        1,
        "discovery has its own window"
    );
    assert_eq!(count("SELECT count(*) FROM events WHERE routine=2"), 64);
    assert_eq!(count("SELECT dropped_events FROM journal_state"), 0);
    // The repeated discovery is still counted in its grant's summary.
    assert_eq!(
        count("SELECT disclosures FROM journal_summary WHERE grant_id LIKE 'share%'"),
        20000
    );
    // Twenty newer grants with activity and no disclosure do not hide the
    // summary of a grant that still exists.
    for _ in 0..20 {
        let other = grant(&clock, clock.now().unwrap());
        store
            .scoped(
                &Audit::describe("assistant", &other),
                "Tool request denied",
                0,
            )
            .unwrap();
    }
    db.execute(
        "UPDATE journal_summary SET last_utc='2000-01-01T00:00:00Z' WHERE grant_id=?",
        [&g.id],
    )
    .unwrap();
    let listed = |live: &std::collections::HashSet<String>| {
        store
            .activity_with(live)
            .unwrap()
            .iter()
            .filter(|line| line.starts_with("Summary · "))
            .take(1)
            .any(|line| line.contains(&g.id[..8]))
    };
    assert!(listed(&std::collections::HashSet::from([g.id.clone()])));
}
#[cfg(target_os = "macos")]
#[test]
fn the_approval_store_is_excluded_from_backups() {
    use std::os::unix::ffi::OsStrExt;
    let directory = tempfile::tempdir().unwrap();
    Registry::open(directory.path()).unwrap();
    // Temporary folders are excluded by location anyway, so check the
    // attribute itself, which Time Machine honours wherever the store is.
    let store = directory.path().join("external-mcp");
    let path = std::ffi::CString::new(store.as_os_str().as_bytes()).unwrap();
    let name = c"com.apple.metadata:com_apple_backup_excludeItem";
    let mut value = [0u8; 128];
    // SAFETY: NUL-terminated strings and a buffer of the stated length.
    let size = unsafe {
        libc::getxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    assert!(size > 0, "the store carries no backup exclusion");
    let value = &value[..size as usize];
    assert!(value.starts_with(b"bplist00"));
    assert!(value.windows(17).any(|part| part == b"com.apple.backupd"));
}
#[test]
fn an_ended_grant_with_sql_results_stays_listed_after_newer_discovery() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let clock = Clock::new();
    let session_only = grant(&clock, clock.now().unwrap());
    store
        .scoped(
            &Audit::describe("assistant", &session_only),
            "SQL result delivered to STDIO",
            5,
        )
        .unwrap();
    // Reconnects give a remembered assistant new grants, each with
    // discovery; none of them is live and none disclosed rows.
    for _ in 0..20 {
        let other = grant(&clock, clock.now().unwrap());
        store
            .scoped(
                &Audit::describe("assistant", &other),
                "Discovery disclosure admitted",
                0,
            )
            .unwrap();
    }
    let summaries: Vec<_> = store
        .activity()
        .unwrap()
        .into_iter()
        .filter(|line| line.starts_with("Summary · "))
        .collect();
    assert_eq!(summaries.len(), 16);
    assert!(
        summaries[0].contains(&session_only.id[..8]) && summaries[0].contains("5 row(s)"),
        "{summaries:?}"
    );
}
