use super::*;
use crate::mcp_clients::durable::{Member, Policy, Registration, Target};
use datastratum_core::{
    McpAccessOptions, McpGrantBound, McpGrantDuration, McpSetMode, RestrictedReadCaps,
};

fn approved(r: &mut Registry, c: &Clock) -> Registration {
    let p = peer(1, Some(77));
    let (client, code) = pair(r, c, c.now().unwrap(), &p);
    r.confirm(&client, &code).unwrap();
    let key = r.verified_client_key(&client, &p.session).unwrap();
    let target = Target {
        owner: "main".into(),
        profile: new_id(),
        revision: 1,
        name: "local".into(),
        database: "orders".into(),
        engine: "postgresql".into(),
        environment: "development".into(),
        role: "reader".into(),
        origin: [7; 32],
    };
    let id = new_id();
    Registration {
        members: vec![Member {
            id: id.clone(),
            target: target.clone(),
            options: McpAccessOptions {
                capabilities: vec!["metadata".into()],
                minutes: McpGrantDuration::Bound(McpGrantBound::Persistent),
                permissions: None,
                caps: RestrictedReadCaps::default(),
                automatic_release: false,
                objects: None,
            },
            operations: vec!["list_objects".into()],
            sql: None,
        }],
        target,
        id,
        key,
        client,
        paused: false,
        policy: None,
    }
}

#[test]
fn remember_only_verified_peers_and_recheck_pauses_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let c = Clock::new();
    let mut r = Registry::open(dir.path()).unwrap();
    let item = approved(&mut r, &c);
    r.commit_remembered(None, Some(item.clone()), &[]).unwrap();
    let old = r.remembered[&item.id].clone();
    r.check_restore(&old, &peer(1, None).session).unwrap();
    r.set_pause(&item.client, true).unwrap();
    assert!(r.check_restore(&old, &peer(1, None).session).is_err());
    r.close(&peer(1, None).session).unwrap();
    drop(r);
    let mut r = Registry::open(dir.path()).unwrap();
    assert!(!r.persistent_views()[0].active);
    assert!(r.persistent_views()[0].paused);
    let anonymous = peer(2, None);
    let (label_only, code) = pair(&mut r, &c, c.now().unwrap(), &anonymous);
    r.confirm(&label_only, &code).unwrap();
    assert!(
        r.verified_client_key(&label_only, &anonymous.session)
            .is_err()
    );
    let stored = r.remembered[&item.id].clone();
    assert!(r.check_restore(&stored, &anonymous.session).is_err());
    let p = peer(3, Some(77));
    assert!(matches!(
        r.opened(&c, c.now().unwrap(), &p).unwrap(),
        Pairing::Resumed
    ));
    assert!(r.opened(&c, c.now().unwrap(), &peer(4, Some(77))).is_err());
    assert!(r.check_restore(&stored, &p.session).is_err());
    r.set_pause(&item.client, false).unwrap();
    assert!(r.check_restore(&stored, &p.session).is_err());
    r.check_restore(&r.remembered[&item.id], &p.session)
        .unwrap();
    r.finish(&item.client, "revoked", "Client revoked").unwrap();
    drop(r);
    let mut r = Registry::open(dir.path()).unwrap();
    assert!(r.persistent_views().is_empty());
    pair(&mut r, &c, c.now().unwrap(), &peer(5, Some(77)));
}

#[test]
fn failed_forget_cannot_reactivate_dormant_or_stale_members() {
    let dir = tempfile::tempdir().unwrap();
    let c = Clock::new();
    let mut r = Registry::open(dir.path()).unwrap();
    let mut item = approved(&mut r, &c);
    item.policy = Some(Policy {
        mode: McpSetMode::Future,
        defaults: item.members[0].options.clone(),
        operations: item.members[0].operations.clone(),
        excluded: vec![],
        future_login: None,
        future_sql_disabled: false,
    });
    let child = item.members[0].id.clone();
    item.id = new_id();
    r.commit_remembered(None, Some(item.clone()), &[]).unwrap();
    let db = rusqlite::Connection::open(dir.path().join("external-mcp/grants.sqlite")).unwrap();
    let fail = || {
        db.execute_batch(
            "CREATE TRIGGER block_receipt BEFORE INSERT ON events
         BEGIN SELECT RAISE(ABORT, 'fixture audit unavailable'); END;",
        )
        .unwrap()
    };
    let session = peer(1, None).session;
    for id in [&child, &item.id] {
        let snapshot = r.remembered[&item.id].clone();
        r.check_restore(&snapshot, &session).unwrap();
        fail();
        assert!(r.forget_on_retirement(id, "revoked").is_err());
        assert!(r.check_restore(&snapshot, &session).is_err());
        assert!(r.prune(&c, c.now().unwrap()).is_err());
        assert_eq!(r.store.registrations().unwrap().len(), 1);
        db.execute_batch("DROP TRIGGER block_receipt").unwrap();
        r.prune(&c, c.now().unwrap()).unwrap();
        assert!(r.check_restore(&snapshot, &session).is_err());
        if id == &child {
            let entries = r.store.registrations().unwrap();
            assert!(entries[0].members.is_empty());
            assert_eq!(entries[0].policy.as_ref().unwrap().excluded, ["orders"]);
            assert!(
                r.check_dormant(
                    &item.client,
                    &item.target.profile,
                    "orders",
                    Some(false),
                    None
                )
                .is_ok()
            );
            assert!(
                r.check_dormant(&item.client, &item.target.profile, "new", Some(false), None)
                    .is_err()
            );
        }
    }
    assert!(r.store.registrations().unwrap().is_empty());
    assert!(r.persistent_views().is_empty());
}

#[test]
fn a_weak_stored_key_withdraws_the_approval_for_review() {
    let dir = tempfile::tempdir().unwrap();
    let c = Clock::new();
    let mut r = Registry::open(dir.path()).unwrap();
    let mut item = approved(&mut r, &c);
    // The identity point: any process could "prove" it with R = identity, S = 0.
    item.key = format!("01{}", "00".repeat(31));
    assert!(
        r.commit_remembered(None, Some(item.clone()), &[]).is_err(),
        "A weak key is never remembered"
    );
    // A registration written before this check, or by a damaged store.
    r.store
        .commit_registrations(&[], &[item.clone()], &[])
        .unwrap();
    drop(r);
    let r = Registry::open(dir.path()).unwrap();
    assert!(r.remembered.is_empty());
    assert!(r.persistent_views().is_empty());
    assert!(
        r.store
            .activity()
            .unwrap()
            .iter()
            .any(|a| a.contains(durable::WEAK_KEY))
    );
    drop(r);
    // The withdrawal is durable and the store opens cleanly afterwards.
    let r = Registry::open(dir.path()).unwrap();
    assert!(r.remembered.is_empty());
}

#[test]
fn a_disconnected_remembered_client_can_be_paused_and_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let c = Clock::new();
    let mut r = Registry::open(dir.path()).unwrap();
    let item = approved(&mut r, &c);
    r.commit_remembered(None, Some(item.clone()), &[]).unwrap();
    r.close(&peer(1, None).session).unwrap();
    r.set_pause(&item.client, true).unwrap();
    assert!(r.persistent_views()[0].paused);
    drop(r);
    let mut r = Registry::open(dir.path()).unwrap();
    assert!(r.persistent_views()[0].paused);
    // Reconnecting with the verified key resumes the client, still paused.
    let p = peer(3, Some(77));
    assert!(matches!(
        r.opened(&c, c.now().unwrap(), &p).unwrap(),
        Pairing::Resumed
    ));
    assert!(
        r.check_restore(&r.remembered[&item.id], &p.session)
            .is_err()
    );
    r.close(&p.session).unwrap();
    r.set_pause(&item.client, false).unwrap();
    assert!(!r.persistent_views()[0].paused);
    // A client with nothing remembered and no session is still refused.
    assert!(r.set_pause(&new_id(), true).is_err());
}
